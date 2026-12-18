use crate::capture::{EncoderCandidate, StreamConfig, StreamEngine, StreamStatus};
use crate::input::{handle_input, InputEvent};
use crate::monitors::{list_monitors, MonitorInfo};
use crate::network::{discover_endpoints, NetworkEndpoint};
use crate::usb_mux::UsbStatus;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::State;
use axum::http::{header, StatusCode};
use axum::response::{Html, IntoResponse};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use tokio::sync::RwLock;
use tracing::{info, warn};

// Embed web UI assets directly into the binary for zero-dependency single-file deployment!
const IPAD_CLIENT_HTML: &str = include_str!("../web/index.html");
const HOST_DASHBOARD_HTML: &str = include_str!("../web/host.html");
const MANIFEST_JSON: &str = include_str!("../web/manifest.json");
const SERVICE_WORKER_JS: &str = include_str!("../web/sw.js");

pub struct AppState {
    pub port: u16,
    pub engine: Arc<StreamEngine>,
    pub monitors: Arc<RwLock<Vec<MonitorInfo>>>,
    pub connected_clients: Arc<AtomicUsize>,
    pub usb_status: Arc<RwLock<UsbStatus>>,
}

#[derive(Serialize)]
struct InfoResponse {
    os: String,
    port: u16,
    connected_clients: usize,
    usb: UsbStatus,
    endpoints: Vec<NetworkEndpoint>,
    monitors: Vec<MonitorInfo>,
    encoders: Vec<EncoderCandidate>,
    config: StreamConfig,
    status: StreamStatus,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum ClientControlMsg {
    Ping { t: u64 },
    RequestKeyframe,
    #[serde(untagged)]
    Input(InputEvent),
}

pub fn build_router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/", get(serve_ipad_client))
        .route("/host", get(serve_host_dashboard))
        .route("/manifest.json", get(serve_manifest))
        .route("/sw.js", get(serve_sw))
        .route("/api/info", get(api_info))
        .route("/api/monitors/refresh", post(api_refresh_monitors))
        .route("/api/config", post(api_update_config))
        .route("/ws/stream", get(ws_handler))
        .with_state(state)
}

async fn serve_ipad_client() -> Html<&'static str> {
    Html(IPAD_CLIENT_HTML)
}

async fn serve_host_dashboard() -> Html<&'static str> {
    Html(HOST_DASHBOARD_HTML)
}

async fn serve_manifest() -> impl IntoResponse {
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "application/manifest+json")],
        MANIFEST_JSON,
    )
}

async fn serve_sw() -> impl IntoResponse {
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "application/javascript")],
        SERVICE_WORKER_JS,
    )
}

async fn api_info(State(state): State<Arc<AppState>>) -> Json<InfoResponse> {
    let monitors = state.monitors.read().await.clone();
    let config = state.engine.get_config().await;
    let status = state.engine.status.read().await.clone();
    let endpoints = discover_endpoints(state.port);
    let usb = state.usb_status.read().await.clone();
    let connected_clients =
        state.connected_clients.load(Ordering::Relaxed) + usize::from(usb.native_app_connected);

    Json(InfoResponse {
        os: std::env::consts::OS.to_string(),
        port: state.port,
        connected_clients,
        usb,
        endpoints,
        monitors,
        encoders: state.engine.available_encoders.clone(),
        config,
        status,
    })
}

async fn api_refresh_monitors(State(state): State<Arc<AppState>>) -> Json<Vec<MonitorInfo>> {
    let fresh = list_monitors();
    {
        let mut guard = state.monitors.write().await;
        *guard = fresh.clone();
    }
    Json(fresh)
}

async fn api_update_config(
    State(state): State<Arc<AppState>>,
    Json(new_cfg): Json<StreamConfig>,
) -> Json<StreamConfig> {
    state.engine.update_config(new_cfg.clone()).await;
    Json(new_cfg)
}

async fn ws_handler(
    ws: WebSocketUpgrade,
    State(state): State<Arc<AppState>>,
) -> impl IntoResponse {
    ws.on_upgrade(move |socket| handle_socket(socket, state))
}

async fn handle_socket(socket: WebSocket, state: Arc<AppState>) {
    let count = state.connected_clients.fetch_add(1, Ordering::Relaxed) + 1;
    info!("iPad client connected (active clients: {})", count);

    let (mut ws_tx, mut ws_rx) = socket.split();
    let mut rx = state.engine.tx.subscribe();

    // Send initial stream metadata
    {
        let st = state.engine.status.read().await.clone();
        let cfg = state.engine.get_config().await;
        let monitors = state.monitors.read().await;
        let mon_name = monitors
            .get(cfg.monitor_index)
            .map(|m| m.name.clone())
            .unwrap_or_else(|| "Display".to_string());

        let meta = serde_json::json!({
            "type": "meta",
            "width": st.width,
            "height": st.height,
            "fps": st.fps,
            "encoder": st.active_encoder,
            "capture": st.active_capture,
            "monitor_name": mon_name,
        });
        let _ = ws_tx.send(Message::Text(meta.to_string().into())).await;
    }

    // Send cached latest keyframe immediately so iPad renders in <100ms
    let mut synced_keyframe = false;
    if let Some(kf) = state.engine.latest_keyframe.read().await.clone() {
        if ws_tx.send(Message::Binary(kf.wire_bytes)).await.is_ok() {
            synced_keyframe = true;
        }
    }

    // Channel for sending pong/meta replies from rx task to tx task
    let (ctrl_tx, mut ctrl_rx) = tokio::sync::mpsc::channel::<String>(32);

    // Spawn incoming touch/keyboard/ping handler
    let state_in = state.clone();
    let recv_task = tokio::spawn(async move {
        while let Some(Ok(msg)) = ws_rx.next().await {
            if let Message::Text(txt) = msg {
                match serde_json::from_str::<ClientControlMsg>(&txt) {
                    Ok(ClientControlMsg::Ping { t }) => {
                        let pong = serde_json::json!({ "type": "pong", "t": t }).to_string();
                        let _ = ctrl_tx.try_send(pong);
                    }
                    Ok(ClientControlMsg::RequestKeyframe) => {
                        state_in.engine.trigger_restart();
                    }
                    Ok(ClientControlMsg::Input(input_evt)) => {
                        let cfg = state_in.engine.get_config().await;
                        let monitors = state_in.monitors.read().await;
                        if let Some(mon) = monitors.get(cfg.monitor_index).or_else(|| monitors.first())
                        {
                            let mon_clone = mon.clone();
                            tokio::task::spawn_blocking(move || {
                                handle_input(input_evt, &mon_clone);
                            });
                        }
                    }
                    Err(e) => {
                        warn!("Ignoring unknown WS message: {} ({})", txt, e);
                    }
                }
            } else if matches!(msg, Message::Close(_)) {
                break;
            }
        }
    });

    // Main video frame broadcast loop
    loop {
        tokio::select! {
            Some(ctrl_json) = ctrl_rx.recv() => {
                if ws_tx.send(Message::Text(ctrl_json.into())).await.is_err() {
                    break;
                }
            }
            pkt_res = rx.recv() => {
                match pkt_res {
                    Ok(pkt) => {
                        if !synced_keyframe {
                            if !pkt.is_keyframe {
                                continue;
                            }
                            synced_keyframe = true;
                        }
                        if ws_tx.send(Message::Binary(pkt.wire_bytes)).await.is_err() {
                            break;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(skipped)) => {
                        // Drop old frames and wait for next clean keyframe so latency stays near zero!
                        warn!("Client lagged by {} frames; resyncing on next keyframe", skipped);
                        synced_keyframe = false;
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        }
    }

    recv_task.abort();
    let remaining = state.connected_clients.fetch_sub(1, Ordering::Relaxed) - 1;
    info!("iPad client disconnected (active clients: {})", remaining);
}
