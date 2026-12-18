use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MonitorInfo {
    pub index: usize,
    pub name: String,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub refresh_rate: u32,
    pub is_primary: bool,
}

#[cfg(target_os = "windows")]
pub fn list_monitors() -> Vec<MonitorInfo> {
    use std::mem::{size_of, zeroed};
    use windows_sys::Win32::Foundation::{BOOL, LPARAM, RECT};
    use windows_sys::Win32::Graphics::Gdi::{
        EnumDisplayMonitors, EnumDisplaySettingsW, GetMonitorInfoW, DEVMODEW,
        ENUM_CURRENT_SETTINGS, HDC, HMONITOR, MONITORINFOEXW,
    };

    const MONITORINFOF_PRIMARY: u32 = 1;

    unsafe extern "system" fn callback(
        hmonitor: HMONITOR,
        _hdc: HDC,
        _rect: *mut RECT,
        lparam: LPARAM,
    ) -> BOOL {
        let monitors = &mut *(lparam as *mut Vec<MonitorInfo>);
        let mut info: MONITORINFOEXW = zeroed();
        info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;

        if GetMonitorInfoW(hmonitor, &mut info.monitorInfo as *mut _ as *mut _) != 0 {
            let rc = info.monitorInfo.rcMonitor;
            let raw_name = &info.szDevice;
            let len = raw_name.iter().position(|&c| c == 0).unwrap_or(raw_name.len());
            let device_name = String::from_utf16_lossy(&raw_name[..len]);

            let mut devmode: DEVMODEW = zeroed();
            devmode.dmSize = size_of::<DEVMODEW>() as u16;
            let mut width = (rc.right - rc.left).unsigned_abs();
            let mut height = (rc.bottom - rc.top).unsigned_abs();
            let mut refresh_rate = 60u32;

            if EnumDisplaySettingsW(raw_name.as_ptr(), ENUM_CURRENT_SETTINGS, &mut devmode) != 0 {
                if devmode.dmPelsWidth > 0 && devmode.dmPelsHeight > 0 {
                    width = devmode.dmPelsWidth;
                    height = devmode.dmPelsHeight;
                }
                if devmode.dmDisplayFrequency > 0 {
                    refresh_rate = devmode.dmDisplayFrequency;
                }
            }

            let is_primary = (info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY) != 0;
            let idx = monitors.len();
            let friendly = if is_primary {
                format!("Display {} (Primary - {})", idx + 1, device_name.trim_start_matches(r"\\.\"))
            } else {
                format!("Display {} (Extended - {})", idx + 1, device_name.trim_start_matches(r"\\.\"))
            };

            monitors.push(MonitorInfo {
                index: idx,
                name: friendly,
                x: rc.left,
                y: rc.top,
                width,
                height,
                refresh_rate,
                is_primary,
            });
        }
        1
    }

    let mut monitors: Vec<MonitorInfo> = Vec::new();
    unsafe {
        EnumDisplayMonitors(
            std::ptr::null_mut(),
            std::ptr::null(),
            Some(callback),
            &mut monitors as *mut Vec<MonitorInfo> as LPARAM,
        );
    }

    if monitors.is_empty() {
        monitors.push(MonitorInfo {
            index: 0,
            name: "Primary Display".to_string(),
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
            refresh_rate: 60,
            is_primary: true,
        });
    }

    monitors
}

#[cfg(target_os = "linux")]
pub fn list_monitors() -> Vec<MonitorInfo> {
    use std::process::Command;

    let mut monitors = Vec::new();

    // Try xrandr first (X11 and XWayland)
    if let Ok(output) = Command::new("xrandr").arg("--query").output() {
        if output.status.success() {
            let stdout = String::from_utf8_lossy(&output.stdout);
            for line in stdout.lines() {
                if !line.contains(" connected ") {
                    continue;
                }
                let parts: Vec<&str> = line.split_whitespace().collect();
                if parts.is_empty() {
                    continue;
                }
                let name = parts[0].to_string();
                let is_primary = parts.contains(&"primary");
                // Find geometry token like 1920x1080+0+0
                if let Some(geom) = parts.iter().find(|p| p.contains('x') && p.contains('+')) {
                    if let Some((w, h, x, y)) = parse_xrandr_geometry(geom) {
                        let idx = monitors.len();
                        monitors.push(MonitorInfo {
                            index: idx,
                            name: if is_primary {
                                format!("{} (Primary)", name)
                            } else {
                                format!("{} (Extended)", name)
                            },
                            x,
                            y,
                            width: w,
                            height: h,
                            refresh_rate: 60,
                            is_primary,
                        });
                    }
                }
            }
        }
    }

    if monitors.is_empty() {
        monitors.push(MonitorInfo {
            index: 0,
            name: "Default Display (:0.0)".to_string(),
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
            refresh_rate: 60,
            is_primary: true,
        });
    }

    monitors
}

#[cfg(target_os = "linux")]
fn parse_xrandr_geometry(geom: &str) -> Option<(u32, u32, i32, i32)> {
    let mut plus_parts = geom.split('+');
    let wh = plus_parts.next()?;
    let x: i32 = plus_parts.next()?.parse().ok()?;
    let y: i32 = plus_parts.next()?.parse().ok()?;
    let mut wh_parts = wh.split('x');
    let w: u32 = wh_parts.next()?.parse().ok()?;
    let h: u32 = wh_parts.next()?.parse().ok()?;
    Some((w, h, x, y))
}

#[cfg(not(any(target_os = "windows", target_os = "linux")))]
pub fn list_monitors() -> Vec<MonitorInfo> {
    vec![MonitorInfo {
        index: 0,
        name: "Primary Display".to_string(),
        x: 0,
        y: 0,
        width: 1920,
        height: 1080,
        refresh_rate: 60,
        is_primary: true,
    }]
}
