mod capture;
mod h264;
mod input;
mod monitors;
mod network;
mod server;
mod usb_mux;

use capture::{StreamConfig, StreamEngine};
use clap::Parser;
use monitors::list_monitors;
use network::{discover_endpoints, make_qr_terminal};
use server::{build_router, AppState};
use std::net::SocketAddr;
use std::sync::atomic::AtomicUsize;
use std::sync::Arc;
use tokio::sync::RwLock;
use tracing::info;
use usb_mux::{start_usb_mux_service, UsbStatus};

#[derive(Parser, Debug)]
#[command(
    name = "ipad-display",
    version,
    about = "Ultra-low-latency extended display host for iPad over USB-C & LAN (Windows & Linux)"
)]
struct Cli {
    /// Port to serve the iPad client and Host Dashboard on
    #[arg(short, long, default_value_t = 8765)]
    port: u16,

    /// Monitor index to stream (defaults to first extended/non-primary display if present, else 0)
    #[arg(short, long)]
    monitor: Option<usize>,

    /// Target framerate (30, 60, 90, 120)
    #[arg(short, long, default_value_t = 60)]
    fps: u32,

    /// Target H.264 bitrate in Mbps
    #[arg(short, long, default_value_t = 8)]
    bitrate: u32,

    /// H.264 encoder (auto, h264_amf, h264_qsv, h264_nvenc, h264_mf, h264_vaapi, libx264)
    #[arg(short, long, default_value = "auto")]
    encoder: String,

    /// Capture backend (auto, ddagrab, gdigrab, x11grab)
    #[arg(long, default_value = "auto")]
    capture: String,

    /// Maximum output width (0 = native monitor resolution)
    #[arg(long, default_value_t = 0)]
    max_width: u32,

    /// Do not automatically open the Host Dashboard in the local browser
    #[arg(long, default_value_t = false)]
    no_open: bool,
}

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "ipad_display=info".into()),
        )
        .init();

    let cli = Cli::parse();

    let detected_monitors = list_monitors();
    // Smart default: if an extended (non-primary) monitor exists, pick it automatically!
    let default_monitor_idx = cli.monitor.unwrap_or_else(|| {
        detected_monitors
            .iter()
            .find(|m| !m.is_primary)
            .map(|m| m.index)
            .unwrap_or(0)
    });

    let monitors_arc = Arc::new(RwLock::new(detected_monitors.clone()));

    let initial_config = StreamConfig {
        monitor_index: default_monitor_idx,
        fps: cli.fps,
        bitrate_mbps: cli.bitrate,
        encoder: cli.encoder.clone(),
        capture_mode: cli.capture.clone(),
        max_width: cli.max_width,
    };

    let engine = StreamEngine::new(initial_config, monitors_arc.clone());
    let usb_status = Arc::new(RwLock::new(UsbStatus::default()));
    start_usb_mux_service(engine.clone(), monitors_arc.clone(), usb_status.clone());

    let state = Arc::new(AppState {
        port: cli.port,
        engine: engine.clone(),
        monitors: monitors_arc,
        connected_clients: Arc::new(AtomicUsize::new(0)),
        usb_status,
    });

    let app = build_router(state);
    let addr = SocketAddr::from(([0, 0, 0, 0], cli.port));

    let endpoints = discover_endpoints(cli.port);

    println!("\n========================================================");
    println!("  iPad Display Host (Rust Ultra-Low-Latency 60fps)");
    println!("========================================================");
    println!("  Host Dashboard : http://localhost:{}/host", cli.port);
    println!("  Monitors found : {}", detected_monitors.len());
    for m in &detected_monitors {
        let marker = if m.index == default_monitor_idx { "*" } else { " " };
        println!(
            "    [{}] #{}: {} ({}x{} @ {}Hz, pos {},{})",
            marker, m.index, m.name, m.width, m.height, m.refresh_rate, m.x, m.y
        );
    }
    println!(
        "  Encoders ready : {}",
        engine
            .available_encoders
            .iter()
            .map(|e| e.name.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    );
    println!("--------------------------------------------------------");
    if endpoints.is_empty() {
        println!("  No external network interfaces detected.");
    } else {
        println!("  Open on iPad Safari (USB-C prioritized first):");
        for ep in &endpoints {
            let tag = match ep.kind.as_str() {
                "usb" => "[USB-C DIRECT]",
                "ethernet" => "[ETHERNET]    ",
                "wifi" => "[WI-FI LAN]   ",
                _ => "[OTHER]       ",
            };
            println!("    {} {}  ({})", tag, ep.url, ep.interface_name);
        }
        if let Some(best) = endpoints.first() {
            println!("\n  Scan QR on iPad ({}):", best.url);
            println!("{}", make_qr_terminal(&best.url));
        }
    }
    println!("========================================================\n");

    let listener = match tokio::net::TcpListener::bind(addr).await {
        Ok(l) => l,
        Err(_) => {
            println!("iPad Display is already running on port {}. Opening Host Dashboard...", cli.port);
            if !cli.no_open {
                let url = format!("http://localhost:{}/host", cli.port);
                open_browser(&url);
            }
            return;
        }
    };

    info!("Server listening on http://0.0.0.0:{}", cli.port);

    if !cli.no_open {
        let url = format!("http://localhost:{}/host", cli.port);
        open_browser(&url);
    }

    axum::serve(listener, app)
        .await
        .expect("Server exited with error");
}

fn open_browser(url: &str) {
    #[cfg(target_os = "windows")]
    {
        let _ = std::process::Command::new("cmd")
            .args(["/C", "start", "", url])
            .spawn();
    }
    #[cfg(target_os = "linux")]
    {
        let _ = std::process::Command::new("xdg-open").arg(url).spawn();
    }
}
