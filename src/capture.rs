use crate::h264::{AnnexBFramer, VideoPacket};
use crate::monitors::MonitorInfo;
use serde::{Deserialize, Serialize};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::{broadcast, RwLock, watch};
use tracing::{error, info, warn};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StreamConfig {
    pub monitor_index: usize,
    pub fps: u32,
    pub bitrate_mbps: u32,
    pub encoder: String,      // "auto" | "h264_amf" | "h264_qsv" | "h264_nvenc" | "h264_mf" | "h264_vaapi" | "libx264"
    pub capture_mode: String, // "auto" | "ddagrab" | "gdigrab" | "x11grab"
    pub max_width: u32,       // 0 = native monitor resolution
}

impl Default for StreamConfig {
    fn default() -> Self {
        Self {
            monitor_index: 0,
            fps: 60,
            bitrate_mbps: 8,
            encoder: "auto".to_string(),
            capture_mode: "auto".to_string(),
            max_width: 0,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct EncoderCandidate {
    pub name: String,
    pub label: String,
    pub hardware: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct StreamStatus {
    pub running: bool,
    pub active_encoder: String,
    pub active_capture: String,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub frames_sent: u64,
    pub last_error: Option<String>,
}

pub struct StreamEngine {
    pub tx: broadcast::Sender<VideoPacket>,
    pub latest_keyframe: Arc<RwLock<Option<VideoPacket>>>,
    pub status: Arc<RwLock<StreamStatus>>,
    pub available_encoders: Vec<EncoderCandidate>,
    restart_tx: watch::Sender<u64>,
    config: Arc<RwLock<StreamConfig>>,
    monitors: Arc<RwLock<Vec<MonitorInfo>>>,
    frames_counter: Arc<AtomicU64>,
}

impl StreamEngine {
    pub fn new(
        initial_config: StreamConfig,
        monitors: Arc<RwLock<Vec<MonitorInfo>>>,
    ) -> Arc<Self> {
        let available_encoders = probe_available_encoders();
        let (tx, _) = broadcast::channel(256);
        let (restart_tx, restart_rx) = watch::channel(0u64);

        let engine = Arc::new(Self {
            tx,
            latest_keyframe: Arc::new(RwLock::new(None)),
            status: Arc::new(RwLock::new(StreamStatus {
                running: false,
                active_encoder: "initializing".to_string(),
                active_capture: "auto".to_string(),
                width: 1920,
                height: 1080,
                fps: initial_config.fps,
                frames_sent: 0,
                last_error: None,
            })),
            available_encoders,
            restart_tx,
            config: Arc::new(RwLock::new(initial_config)),
            monitors,
            frames_counter: Arc::new(AtomicU64::new(0)),
        });

        let engine_clone = engine.clone();
        tokio::spawn(async move {
            engine_clone.run_loop(restart_rx).await;
        });

        engine
    }

    pub async fn get_config(&self) -> StreamConfig {
        self.config.read().await.clone()
    }

    pub async fn update_config(&self, new_cfg: StreamConfig) {
        {
            let mut guard = self.config.write().await;
            *guard = new_cfg;
        }
        self.trigger_restart();
    }

    pub fn trigger_restart(&self) {
        let next = *self.restart_tx.borrow() + 1;
        let _ = self.restart_tx.send(next);
    }

    fn resolve_encoder(&self, requested: &str) -> String {
        if requested != "auto" {
            return requested.to_string();
        }
        self.available_encoders
            .first()
            .map(|e| e.name.clone())
            .unwrap_or_else(|| "libx264".to_string())
    }

    async fn run_loop(self: Arc<Self>, mut restart_rx: watch::Receiver<u64>) {
        let mut ddagrab_failed_once = false;

        loop {
            let cfg = self.config.read().await.clone();
            let monitors = self.monitors.read().await.clone();
            let monitor = monitors
                .get(cfg.monitor_index)
                .or_else(|| monitors.first())
                .cloned()
                .unwrap_or(MonitorInfo {
                    index: 0,
                    name: "Primary".to_string(),
                    x: 0,
                    y: 0,
                    width: 1920,
                    height: 1080,
                    refresh_rate: 60,
                    is_primary: true,
                });

            let encoder = self.resolve_encoder(&cfg.encoder);

            #[cfg(target_os = "windows")]
            let capture_mode = match cfg.capture_mode.as_str() {
                "gdigrab" => "gdigrab".to_string(),
                "ddagrab" => "ddagrab".to_string(),
                _ => {
                    // On multi-GPU / virtual-display Windows setups, DXGI ddagrab output_idx=0
                    // always captures the Primary adapter output. Use zero-copy ddagrab for the
                    // Primary monitor, and coordinate-exact gdigrab for Extended / Virtual displays!
                    if !monitor.is_primary || ddagrab_failed_once {
                        "gdigrab".to_string()
                    } else {
                        "ddagrab".to_string()
                    }
                }
            };

            #[cfg(not(target_os = "windows"))]
            let capture_mode = "x11grab".to_string();

            // Calculate output dimensions (must be even for H.264 yuv420p)
            let (out_w, out_h) = compute_even_dimensions(monitor.width, monitor.height, cfg.max_width);

            info!(
                "Starting FFmpeg stream: monitor='{}' ({}x{} at {},{}) -> {}x{} @ {}fps, {}Mbps, capture={}, encoder={}",
                monitor.name, monitor.width, monitor.height, monitor.x, monitor.y,
                out_w, out_h, cfg.fps, cfg.bitrate_mbps, capture_mode, encoder
            );

            {
                let mut st = self.status.write().await;
                st.running = true;
                st.active_encoder = encoder.clone();
                st.active_capture = capture_mode.clone();
                st.width = out_w;
                st.height = out_h;
                st.fps = cfg.fps;
                st.last_error = None;
            }

            let args = build_ffmpeg_args(&monitor, &cfg, &encoder, &capture_mode, out_w, out_h);
            let ffmpeg_bin = find_ffmpeg_binary();

            let mut cmd = Command::new(&ffmpeg_bin);
            cmd.args(&args)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .kill_on_drop(true);

            #[cfg(target_os = "windows")]
            {
                // Avoid spawning a visible console window on Windows
                const CREATE_NO_WINDOW: u32 = 0x0800_0000;
                cmd.creation_flags(CREATE_NO_WINDOW);
            }

            let mut child = match cmd.spawn() {
                Ok(c) => c,
                Err(e) => {
                    let msg = format!("Failed to start FFmpeg ('{}'): {}", ffmpeg_bin, e);
                    error!("{}", msg);
                    {
                        let mut st = self.status.write().await;
                        st.running = false;
                        st.last_error = Some(msg);
                    }
                    tokio::select! {
                        _ = restart_rx.changed() => { ddagrab_failed_once = false; continue; }
                        _ = tokio::time::sleep(std::time::Duration::from_secs(3)) => { continue; }
                    }
                }
            };

            let mut stdout = child.stdout.take().expect("stdout piped");
            let stderr = child.stderr.take().expect("stderr piped");

            // Collect last stderr lines in background for diagnostics
            let stderr_buf = Arc::new(RwLock::new(String::new()));
            let stderr_buf_clone = stderr_buf.clone();
            tokio::spawn(async move {
                let mut lines = BufReader::new(stderr).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    let mut guard = stderr_buf_clone.write().await;
                    if guard.len() > 4000 {
                        guard.clear();
                    }
                    guard.push_str(&line);
                    guard.push('\n');
                }
            });

            let mut framer = AnnexBFramer::new();
            let mut read_buf = vec![0u8; 64 * 1024];
            let mut frames_this_run: u64 = 0;

            loop {
                tokio::select! {
                    _ = restart_rx.changed() => {
                        info!("Stream restart requested (config changed)");
                        let _ = child.kill().await;
                        ddagrab_failed_once = false;
                        break;
                    }
                    read_res = stdout.read(&mut read_buf) => {
                        match read_res {
                            Ok(0) => {
                                let err_text = stderr_buf.read().await.clone();
                                warn!("FFmpeg exited after {} frames. stderr tail: {}", frames_this_run, err_text.lines().rev().take(4).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join(" | "));
                                if capture_mode == "ddagrab" && frames_this_run == 0 && cfg.capture_mode == "auto" {
                                    warn!("ddagrab failed to capture (common on some virtual/secondary GPUs), falling back to gdigrab automatically...");
                                    ddagrab_failed_once = true;
                                } else {
                                    let mut st = self.status.write().await;
                                    st.running = false;
                                    st.last_error = Some(
                                        err_text.lines().rev().take(3).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join(" | ")
                                    );
                                    tokio::time::sleep(std::time::Duration::from_millis(800)).await;
                                }
                                break;
                            }
                            Ok(n) => {
                                let packets = framer.push(&read_buf[..n]);
                                for pkt in packets {
                                    frames_this_run += 1;
                                    let total = self.frames_counter.fetch_add(1, Ordering::Relaxed) + 1;
                                    if pkt.is_keyframe {
                                        let mut kf = self.latest_keyframe.write().await;
                                        *kf = Some(pkt.clone());
                                    }
                                    if total % 60 == 0 {
                                        let mut st = self.status.write().await;
                                        st.frames_sent = total;
                                    }
                                    let _ = self.tx.send(pkt);
                                }
                            }
                            Err(e) => {
                                error!("Error reading FFmpeg stdout: {}", e);
                                let _ = child.kill().await;
                                break;
                            }
                        }
                    }
                }
            }
        }
    }
}

fn compute_even_dimensions(w: u32, h: u32, max_width: u32) -> (u32, u32) {
    let (mut ow, mut oh) = if max_width > 0 && w > max_width {
        let scale = max_width as f64 / w as f64;
        (max_width, ((h as f64) * scale).round() as u32)
    } else {
        (w, h)
    };
    ow &= !1;
    oh &= !1;
    (ow.max(256), oh.max(256))
}

fn build_ffmpeg_args(
    monitor: &MonitorInfo,
    cfg: &StreamConfig,
    encoder: &str,
    capture_mode: &str,
    out_w: u32,
    out_h: u32,
) -> Vec<String> {
    let mut args: Vec<String> = vec![
        "-hide_banner".into(),
        "-loglevel".into(),
        "warning".into(),
        "-fflags".into(),
        "nobuffer".into(),
        "-flags".into(),
        "low_delay".into(),
    ];

    let fps_str = cfg.fps.to_string();
    let bitrate = format!("{}M", cfg.bitrate_mbps);
    let maxrate = format!("{}M", (cfg.bitrate_mbps * 3 / 2).max(cfg.bitrate_mbps + 4));
    let bufsize = format!("{}M", (cfg.bitrate_mbps / 2).max(2));
    let gop = cfg.fps.to_string(); // 1-second keyframe interval for fast recovery

    #[cfg(target_os = "windows")]
    {
        if capture_mode == "ddagrab" {
            // DXGI Desktop Duplication API (output_idx=0 is always the Primary output on Adapter 0)
            let dda_idx = if monitor.is_primary { 0 } else { monitor.index };
            let filter = if encoder == "h264_amf" {
                // 100% ZERO-COPY GPU pipeline: ddagrab -> vpp_amf (D3D11 NV12) -> h264_amf
                if out_w != monitor.width || out_h != monitor.height {
                    format!(
                        "ddagrab=output_idx={}:framerate={}:draw_mouse=1,vpp_amf=w={}:h={}:format=nv12",
                        dda_idx, cfg.fps, out_w, out_h
                    )
                } else {
                    format!(
                        "ddagrab=output_idx={}:framerate={}:draw_mouse=1,vpp_amf=format=nv12",
                        dda_idx, cfg.fps
                    )
                }
            } else {
                let target_fmt = if encoder == "libx264" { "yuv420p" } else { "nv12" };
                if out_w != monitor.width || out_h != monitor.height {
                    format!(
                        "ddagrab=output_idx={}:framerate={}:draw_mouse=1,hwdownload,format=bgra,scale={}:{}:flags=fast_bilinear,format={}",
                        dda_idx, cfg.fps, out_w, out_h, target_fmt
                    )
                } else {
                    format!(
                        "ddagrab=output_idx={}:framerate={}:draw_mouse=1,hwdownload,format=bgra,format={}",
                        dda_idx, cfg.fps, target_fmt
                    )
                }
            };
            args.extend([
                "-filter_complex".into(),
                filter,
                "-fps_mode".into(),
                "cfr".into(),
            ]);
        } else {
            // gdigrab: universally compatible with virtual displays & multi-GPU
            args.extend([
                "-f".into(),
                "gdigrab".into(),
                "-framerate".into(),
                fps_str.clone(),
                "-draw_mouse".into(),
                "1".into(),
                "-offset_x".into(),
                monitor.x.to_string(),
                "-offset_y".into(),
                monitor.y.to_string(),
                "-video_size".into(),
                format!("{}x{}", monitor.width, monitor.height),
                "-i".into(),
                "desktop".into(),
            ]);
            let target_fmt = if encoder == "libx264" { "yuv420p" } else { "nv12" };
            if out_w != monitor.width || out_h != monitor.height {
                args.extend([
                    "-vf".into(),
                    format!("scale={}:{}:flags=fast_bilinear,format={}", out_w, out_h, target_fmt),
                ]);
            } else {
                args.extend(["-pix_fmt".into(), target_fmt.into()]);
            }
        }
    }

    #[cfg(not(target_os = "windows"))]
    {
        let display = std::env::var("DISPLAY").unwrap_or_else(|_| ":0.0".to_string());
        args.extend([
            "-f".into(),
            "x11grab".into(),
            "-framerate".into(),
            fps_str.clone(),
            "-video_size".into(),
            format!("{}x{}", monitor.width, monitor.height),
            "-i".into(),
            format!("{}+{},{}", display, monitor.x, monitor.y),
        ]);
        if out_w != monitor.width || out_h != monitor.height {
            args.extend(["-vf".into(), format!("scale={}:{},format=yuv420p", out_w, out_h)]);
        } else {
            args.extend(["-pix_fmt".into(), "yuv420p".into()]);
        }
    }

    // Encoder-specific low-latency settings (all zero B-frames for instant decode)
    match encoder {
        "h264_amf" => {
            args.extend([
                "-c:v".into(), "h264_amf".into(),
                "-usage".into(), "ultralowlatency".into(),
                "-quality".into(), "speed".into(),
                "-profile:v".into(), "main".into(),
                "-rc".into(), "vbr_latency".into(),
                "-filler_data".into(), "0".into(),
                "-b:v".into(), bitrate,
                "-maxrate".into(), maxrate,
                "-bufsize".into(), bufsize,
                "-g".into(), gop,
                "-bf".into(), "0".into(),
                "-header_insertion_mode".into(), "idr".into(),
            ]);
        }
        "h264_qsv" => {
            args.extend([
                "-c:v".into(), "h264_qsv".into(),
                "-preset".into(), "veryfast".into(),
                "-look_ahead".into(), "0".into(),
                "-b:v".into(), bitrate,
                "-maxrate".into(), maxrate,
                "-bufsize".into(), bufsize,
                "-g".into(), gop,
                "-bf".into(), "0".into(),
            ]);
        }
        "h264_nvenc" => {
            args.extend([
                "-c:v".into(), "h264_nvenc".into(),
                "-preset".into(), "p1".into(),
                "-tune".into(), "ull".into(),
                "-zerolatency".into(), "1".into(),
                "-rc".into(), "cbr".into(),
                "-b:v".into(), bitrate,
                "-maxrate".into(), maxrate,
                "-bufsize".into(), bufsize,
                "-g".into(), gop,
                "-bf".into(), "0".into(),
            ]);
        }
        "h264_mf" => {
            args.extend([
                "-c:v".into(), "h264_mf".into(),
                "-rate_control".into(), "cbr".into(),
                "-scenario".into(), "display_remoting".into(),
                "-b:v".into(), bitrate,
                "-g".into(), gop,
                "-bf".into(), "0".into(),
            ]);
        }
        "h264_vaapi" => {
            args.extend([
                "-vaapi_device".into(), "/dev/dri/renderD128".into(),
                "-vf".into(), "format=nv12,hwupload".into(),
                "-c:v".into(), "h264_vaapi".into(),
                "-b:v".into(), bitrate,
                "-g".into(), gop,
                "-bf".into(), "0".into(),
            ]);
        }
        _ => {
            // libx264 ultra-low-latency software fallback
            args.extend([
                "-c:v".into(), "libx264".into(),
                "-preset".into(), "ultrafast".into(),
                "-tune".into(), "zerolatency".into(),
                "-profile:v".into(), "main".into(),
                "-b:v".into(), bitrate,
                "-maxrate".into(), maxrate,
                "-bufsize".into(), bufsize,
                "-g".into(), gop,
                "-bf".into(), "0".into(),
                "-x264-params".into(), "repeat-headers=1:scenecut=0".into(),
            ]);
        }
    }

    args.extend([
        "-flush_packets".into(),
        "1".into(),
        "-f".into(),
        "h264".into(),
        "pipe:1".into(),
    ]);

    args
}

/// Find ffmpeg executable (checks PATH, exe dir, and WinGet package folders on Windows).
pub fn find_ffmpeg_binary() -> String {
    if std::process::Command::new("ffmpeg")
        .arg("-version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok()
    {
        return "ffmpeg".to_string();
    }

    #[cfg(target_os = "windows")]
    {
        // 1. Check alongside ipad-display.exe
        if let Ok(exe_path) = std::env::current_exe() {
            if let Some(dir) = exe_path.parent() {
                let beside = dir.join("ffmpeg.exe");
                if beside.exists() {
                    return beside.to_string_lossy().to_string();
                }
            }
        }

        if let Ok(local_app_data) = std::env::var("LOCALAPPDATA") {
            // 2. Check WinGet Links
            let winget_links = format!(r"{}\Microsoft\WinGet\Links\ffmpeg.exe", local_app_data);
            if std::path::Path::new(&winget_links).exists() {
                return winget_links;
            }

            // 3. Scan WinGet Packages for Gyan.FFmpeg*\*\bin\ffmpeg.exe
            let pkgs_dir = std::path::PathBuf::from(&local_app_data)
                .join("Microsoft")
                .join("WinGet")
                .join("Packages");
            if let Ok(entries) = std::fs::read_dir(pkgs_dir) {
                for entry in entries.flatten() {
                    let name = entry.file_name().to_string_lossy().to_lowercase();
                    if name.contains("ffmpeg") {
                        if let Ok(sub_entries) = std::fs::read_dir(entry.path()) {
                            for sub in sub_entries.flatten() {
                                let candidate = sub.path().join("bin").join("ffmpeg.exe");
                                if candidate.exists() {
                                    return candidate.to_string_lossy().to_string();
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    "ffmpeg".to_string()
}

/// Probe which H.264 encoders actually work on this machine's GPU/CPU.
pub fn probe_available_encoders() -> Vec<EncoderCandidate> {
    let ffmpeg = find_ffmpeg_binary();

    #[cfg(target_os = "windows")]
    let candidates = vec![
        ("h264_amf", "AMD AMF (Hardware)", true),
        ("h264_qsv", "Intel QuickSync (Hardware)", true),
        ("h264_nvenc", "NVIDIA NVENC (Hardware)", true),
        ("h264_mf", "Windows Media Foundation (Hardware)", true),
        ("libx264", "x264 Software (Ultrafast CPU)", false),
    ];

    #[cfg(not(target_os = "windows"))]
    let candidates = vec![
        ("h264_nvenc", "NVIDIA NVENC (Hardware)", true),
        ("h264_vaapi", "Linux VA-API (Hardware)", true),
        ("h264_qsv", "Intel QuickSync (Hardware)", true),
        ("libx264", "x264 Software (Ultrafast CPU)", false),
    ];

    let mut working = Vec::new();

    for (name, label, hw) in candidates {
        let mut cmd = std::process::Command::new(&ffmpeg);
        cmd.args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "color=c=black:s=256x256:d=0.05",
            "-vframes",
            "1",
            "-pix_fmt",
            "yuv420p",
            "-c:v",
            name,
            "-f",
            "null",
            "-",
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null());

        #[cfg(target_os = "windows")]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000);
        }

        if let Ok(status) = cmd.status() {
            if status.success() {
                info!("Encoder probe OK: {} ({})", name, label);
                working.push(EncoderCandidate {
                    name: name.to_string(),
                    label: label.to_string(),
                    hardware: hw,
                });
            }
        }
    }

    if working.is_empty() {
        working.push(EncoderCandidate {
            name: "libx264".to_string(),
            label: "x264 Software (Fallback)".to_string(),
            hardware: false,
        });
    }

    working
}
