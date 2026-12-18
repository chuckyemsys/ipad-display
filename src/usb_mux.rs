use crate::capture::StreamEngine;
use crate::input::{handle_input, InputEvent};
use crate::monitors::MonitorInfo;
use bytes::{BufMut, BytesMut};
use serde::Serialize;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::RwLock;
use tracing::{info, warn};

/// TCP port that our Native iPadOS Swift app listens on inside the iPad.
/// `usbmuxd` forwards our Rust host directly to this port over the USB-C cable!
pub const IPAD_NATIVE_PORT: u16 = 8766;

/// Apple usbmuxd protocol constants
const USBMUX_VERSION_PLIST: u32 = 1;
const USBMUX_MSG_PLIST: u32 = 8;

#[derive(Debug, Clone, Serialize, Default)]
pub struct UsbStatus {
    pub usbmuxd_available: bool,
    pub device_detected: bool,
    pub device_id: Option<u32>,
    pub device_serial: Option<String>,
    pub native_app_connected: bool,
    pub message: String,
}

#[cfg(target_os = "windows")]
async fn connect_usbmuxd() -> std::io::Result<tokio::net::TcpStream> {
    let stream = tokio::net::TcpStream::connect("127.0.0.1:27015").await?;
    let _ = stream.set_nodelay(true);
    Ok(stream)
}

#[cfg(target_os = "linux")]
async fn connect_usbmuxd() -> std::io::Result<tokio::net::UnixStream> {
    tokio::net::UnixStream::connect("/var/run/usbmuxd").await
}

async fn send_plist<S: AsyncWriteExt + Unpin>(stream: &mut S, tag: u32, xml: &str) -> std::io::Result<()> {
    let body = xml.as_bytes();
    let total_len = (16 + body.len()) as u32;
    let mut header = [0u8; 16];
    header[0..4].copy_from_slice(&total_len.to_le_bytes());
    header[4..8].copy_from_slice(&USBMUX_VERSION_PLIST.to_le_bytes());
    header[8..12].copy_from_slice(&USBMUX_MSG_PLIST.to_le_bytes());
    header[12..16].copy_from_slice(&tag.to_le_bytes());
    stream.write_all(&header).await?;
    stream.write_all(body).await?;
    stream.flush().await?;
    Ok(())
}

async fn read_plist<S: AsyncReadExt + Unpin>(stream: &mut S) -> std::io::Result<String> {
    let mut header = [0u8; 16];
    stream.read_exact(&mut header).await?;
    let total_len = u32::from_le_bytes([header[0], header[1], header[2], header[3]]) as usize;
    if total_len < 16 || total_len > 4 * 1024 * 1024 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "Invalid usbmuxd packet length",
        ));
    }
    let body_len = total_len - 16;
    let mut body = vec![0u8; body_len];
    stream.read_exact(&mut body).await?;
    Ok(String::from_utf8_lossy(&body).to_string())
}

fn build_listen_plist() -> String {
    r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>BundleID</key><string>com.ipaddisplay.host</string>
    <key>ClientVersionString</key><string>1.0</string>
    <key>MessageType</key><string>Listen</string>
    <key>ProgName</key><string>ipad-display</string>
</dict>
</plist>"#
        .to_string()
}

fn build_connect_plist(device_id: u32, port: u16) -> String {
    // Apple usbmuxd expects PortNumber in network byte order (big-endian u16 stored as integer)
    let port_be = port.to_be();
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>BundleID</key><string>com.ipaddisplay.host</string>
    <key>ClientVersionString</key><string>1.0</string>
    <key>DeviceID</key><integer>{}</integer>
    <key>MessageType</key><string>Connect</string>
    <key>PortNumber</key><integer>{}</integer>
    <key>ProgName</key><string>ipad-display</string>
</dict>
</plist>"#,
        device_id, port_be
    )
}

/// Lightweight XML plist value extractor for `usbmuxd` responses.
fn extract_plist_value(xml: &str, key: &str, tag: &str) -> Option<String> {
    let key_pattern = format!("<key>{}</key>", key);
    let idx = xml.find(&key_pattern)?;
    let rest = &xml[idx + key_pattern.len()..];
    let open_tag = format!("<{}>", tag);
    let close_tag = format!("</{}>", tag);
    let start = rest.find(&open_tag)? + open_tag.len();
    let end = rest[start..].find(&close_tag)?;
    Some(rest[start..start + end].trim().to_string())
}

/// Spawns the background USB-C `usbmuxd` watcher and direct native-app streamer.
pub fn start_usb_mux_service(
    engine: Arc<StreamEngine>,
    monitors: Arc<RwLock<Vec<MonitorInfo>>>,
    usb_status: Arc<RwLock<UsbStatus>>,
) {
    tokio::spawn(async move {
        loop {
            match connect_usbmuxd().await {
                Ok(mut listen_stream) => {
                    {
                        let mut st = usb_status.write().await;
                        st.usbmuxd_available = true;
                        if !st.device_detected {
                            st.message = "พร้อมใช้งาน USB-C (รอเสียบสาย iPad)".to_string();
                        }
                    }

                    if let Err(e) = send_plist(&mut listen_stream, 1, &build_listen_plist()).await {
                        warn!("usbmuxd Listen send failed: {}", e);
                        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                        continue;
                    }

                    // Active device tracking
                    let active_device_id = Arc::new(RwLock::new(None::<u32>));

                    // Spawn connector loop that keeps trying to connect to the Native iPad App whenever a USB device is attached
                    let eng_c = engine.clone();
                    let mon_c = monitors.clone();
                    let st_c = usb_status.clone();
                    let dev_c = active_device_id.clone();

                    let connector_handle = tokio::spawn(async move {
                        loop {
                            let maybe_id = *dev_c.read().await;
                            if let Some(dev_id) = maybe_id {
                                match connect_and_stream_usb(dev_id, eng_c.clone(), mon_c.clone(), st_c.clone()).await {
                                    Ok(()) => {
                                        info!("USB-C native session ended cleanly");
                                    }
                                    Err(_) => {
                                        // Native iPad app probably not open yet; retry quietly every 1s
                                    }
                                }
                                {
                                    let mut st = st_c.write().await;
                                    st.native_app_connected = false;
                                    if st.device_detected {
                                        st.message = format!(
                                            "พบ iPad ผ่านสาย USB-C แล้ว (เปิดแอป iPad Display บน iPad เพื่อเชื่อมอัตโนมัติ)"
                                        );
                                    }
                                }
                            }
                            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                        }
                    });

                    // Read Attach / Detach events from usbmuxd
                    while let Ok(xml) = read_plist(&mut listen_stream).await {
                        let msg_type = extract_plist_value(&xml, "MessageType", "string")
                            .unwrap_or_default();

                        if msg_type == "Attached" {
                            let conn_type = extract_plist_value(&xml, "ConnectionType", "string")
                                .unwrap_or_else(|| "USB".to_string());
                            if conn_type != "USB" {
                                continue;
                            }
                            if let Some(id_str) = extract_plist_value(&xml, "DeviceID", "integer") {
                                if let Ok(dev_id) = id_str.parse::<u32>() {
                                    let serial = extract_plist_value(&xml, "SerialNumber", "string");
                                    info!(
                                        "USB-C iPad/iOS device attached! DeviceID={}, Serial={:?}",
                                        dev_id, serial
                                    );
                                    *active_device_id.write().await = Some(dev_id);
                                    let mut st = usb_status.write().await;
                                    st.device_detected = true;
                                    st.device_id = Some(dev_id);
                                    st.device_serial = serial;
                                    st.message = "พบ iPad ผ่านสาย USB-C แล้ว (เปิดแอป iPad Display บน iPad เพื่อเชื่อมอัตโนมัติ)".to_string();
                                }
                            }
                        } else if msg_type == "Detached" {
                            if let Some(id_str) = extract_plist_value(&xml, "DeviceID", "integer") {
                                if let Ok(dev_id) = id_str.parse::<u32>() {
                                    let current = *active_device_id.read().await;
                                    if current == Some(dev_id) {
                                        info!("USB-C iPad detached (DeviceID={})", dev_id);
                                        *active_device_id.write().await = None;
                                        let mut st = usb_status.write().await;
                                        st.device_detected = false;
                                        st.device_id = None;
                                        st.device_serial = None;
                                        st.native_app_connected = false;
                                        st.message = "ถอดสาย USB-C แล้ว (สลับใช้ Wi-Fi หรือเสียบสายใหม่)".to_string();
                                    }
                                }
                            }
                        }
                    }

                    connector_handle.abort();
                }
                Err(_) => {
                    let mut st = usb_status.write().await;
                    st.usbmuxd_available = false;
                    st.device_detected = false;
                    st.native_app_connected = false;
                    st.message = "ไม่พบ Apple Mobile Device Service (usbmuxd) — ใช้ Wi-Fi แทน".to_string();
                }
            }
            tokio::time::sleep(std::time::Duration::from_secs(3)).await;
        }
    });
}

/// Binary wire framing for Native iPad App over USB-C (and raw TCP):
/// [0]     : packet_type (0x01 = Keyframe, 0x02 = Delta, 0x03 = Meta JSON, 0x04 = Pong JSON)
/// [1..5]  : payload_len (u32 little-endian)
/// [5..]   : payload bytes
///   For 0x01/0x02: payload is exact `wire_bytes` from VideoPacket ([type_u8][ts_u64_le][annexb_h264])
async fn write_native_frame<W: AsyncWriteExt + Unpin>(
    writer: &mut W,
    kind: u8,
    payload: &[u8],
) -> std::io::Result<()> {
    let mut hdr = BytesMut::with_capacity(5);
    hdr.put_u8(kind);
    hdr.put_u32_le(payload.len() as u32);
    // Strict 2-second write timeout so a locked/sleeping iPad NEVER hangs the USB-C tunnel half-open!
    let fut = async {
        writer.write_all(&hdr).await?;
        writer.write_all(payload).await?;
        Ok::<(), std::io::Error>(())
    };
    match tokio::time::timeout(std::time::Duration::from_secs(2), fut).await {
        Ok(res) => res,
        Err(_) => Err(std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            "USB-C write timed out (iPad locked/backgrounded)",
        )),
    }
}

async fn connect_and_stream_usb(
    device_id: u32,
    engine: Arc<StreamEngine>,
    monitors: Arc<RwLock<Vec<MonitorInfo>>>,
    usb_status: Arc<RwLock<UsbStatus>>,
) -> std::io::Result<()> {
    let mut stream = connect_usbmuxd().await?;
    send_plist(&mut stream, 2, &build_connect_plist(device_id, IPAD_NATIVE_PORT)).await?;
    let resp = read_plist(&mut stream).await?;

    let result_num = extract_plist_value(&resp, "Number", "integer")
        .and_then(|s| s.parse::<i32>().ok())
        .unwrap_or(-1);

    if result_num != 0 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::ConnectionRefused,
            format!("usbmuxd Connect refused (code {})", result_num),
        ));
    }

    info!(
        "USB-C DIRECT TUNNEL CONNECTED to Native iPad App (DeviceID={}, port={})!",
        device_id, IPAD_NATIVE_PORT
    );
    {
        let mut st = usb_status.write().await;
        st.native_app_connected = true;
        st.message = "เชื่อมต่อ iPad ผ่านสาย USB-C โดยตรงแล้ว (60fps Zero-Wi-Fi)!".to_string();
    }

    let (mut reader, mut writer) = tokio::io::split(stream);
    let mut rx = engine.tx.subscribe();

    // Send initial stream metadata
    {
        let st = engine.status.read().await.clone();
        let cfg = engine.get_config().await;
        let mons = monitors.read().await;
        let mon_name = mons
            .get(cfg.monitor_index)
            .map(|m| m.name.clone())
            .unwrap_or_else(|| "Display".to_string());
        let meta = serde_json::json!({
            "type": "meta",
            "width": st.width,
            "height": st.height,
            "fps": st.fps,
            "encoder": st.active_encoder,
            "transport": "usb-c",
            "monitor_name": mon_name,
        })
        .to_string();
        write_native_frame(&mut writer, 0x03, meta.as_bytes()).await?;
    }

    // Send cached keyframe immediately so iPad displays in <50ms
    let mut synced_keyframe = false;
    if let Some(kf) = engine.latest_keyframe.read().await.clone() {
        write_native_frame(&mut writer, 0x01, &kf.wire_bytes).await?;
        synced_keyframe = true;
    }

    // Channel for pong replies from reader -> writer
    let (pong_tx, mut pong_rx) = tokio::sync::mpsc::channel::<String>(32);
    // Track last ping/activity from iPad to detect silent sleep/lock within 6 seconds
    let last_client_activity = Arc::new(std::sync::atomic::AtomicU64::new(now_ms()));
    let last_act_in = last_client_activity.clone();

    // Spawn touch/keyboard reader task from Native iPad App
    let eng_in = engine.clone();
    let mon_in = monitors.clone();
    let read_task = tokio::spawn(async move {
        let mut len_buf = [0u8; 4];
        loop {
            if reader.read_exact(&mut len_buf).await.is_err() {
                break;
            }
            let len = u32::from_le_bytes(len_buf) as usize;
            if len == 0 || len > 65536 {
                break;
            }
            let mut body = vec![0u8; len];
            if reader.read_exact(&mut body).await.is_err() {
                break;
            }
            last_act_in.store(now_ms(), std::sync::atomic::Ordering::Relaxed);
            if let Ok(text) = std::str::from_utf8(&body) {
                if let Ok(val) = serde_json::from_str::<serde_json::Value>(text) {
                    let msg_type = val.get("type").and_then(|v| v.as_str());
                    if msg_type == Some("ping") {
                        let t = val.get("t").and_then(|v| v.as_u64()).unwrap_or(0);
                        let pong = serde_json::json!({ "type": "pong", "t": t }).to_string();
                        let _ = pong_tx.try_send(pong);
                        continue;
                    } else if msg_type == Some("request_keyframe") {
                        eng_in.trigger_restart();
                        continue;
                    }
                }
                if let Ok(evt) = serde_json::from_str::<InputEvent>(text) {
                    let cfg = eng_in.get_config().await;
                    let mons = mon_in.read().await;
                    if let Some(mon) = mons.get(cfg.monitor_index).or_else(|| mons.first()) {
                        let mon_clone = mon.clone();
                        tokio::task::spawn_blocking(move || {
                            handle_input(evt, &mon_clone);
                        });
                    }
                }
            }
        }
    });

    // Main zero-latency USB-C video frame pump + 6-second heartbeat watchdog
    let mut watchdog = tokio::time::interval(std::time::Duration::from_secs(2));
    watchdog.tick().await; // skip initial immediate tick

    loop {
        tokio::select! {
            _ = watchdog.tick() => {
                // iPad sends a ping every 1 second; if silent > 6s (e.g. screen locked), close dead socket so we reconnect immediately on unlock!
                let elapsed = now_ms().saturating_sub(last_client_activity.load(std::sync::atomic::Ordering::Relaxed));
                if elapsed > 6000 {
                    warn!("USB-C iPad heartbeat timed out ({}ms silent); closing stale tunnel to allow instant reconnect", elapsed);
                    break;
                }
            }
            Some(pong_json) = pong_rx.recv() => {
                if write_native_frame(&mut writer, 0x04, pong_json.as_bytes()).await.is_err() {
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
                        let kind = if pkt.is_keyframe { 0x01 } else { 0x02 };
                        if write_native_frame(&mut writer, kind, &pkt.wire_bytes).await.is_err() {
                            break;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                        synced_keyframe = false;
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        }
    }

    read_task.abort();
    Ok(())
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}
