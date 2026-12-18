use crate::monitors::MonitorInfo;
use serde::Deserialize;

#[derive(Debug, Deserialize)]
pub struct TouchContact {
    pub id: u32,
    pub phase: String, // "down" | "move" | "up" | "cancel"
    pub x: f64,        // normalized 0.0..1.0 within target monitor
    pub y: f64,        // normalized 0.0..1.0 within target monitor
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum InputEvent {
    Touch {
        contacts: Vec<TouchContact>,
    },
    Mouse {
        action: String, // "move" | "down" | "up" | "click" | "dblclick"
        x: f64,         // normalized 0.0..1.0 within target monitor
        y: f64,         // normalized 0.0..1.0 within target monitor
        #[serde(default = "default_left")]
        button: String, // "left" | "right" | "middle"
    },
    MouseRel {
        dx: f64,
        dy: f64,
    },
    Scroll {
        dx: f64,
        dy: f64,
        #[serde(default)]
        x: Option<f64>,
        #[serde(default)]
        y: Option<f64>,
    },
    Text {
        text: String,
    },
    Key {
        key: String,
        #[serde(default)]
        ctrl: bool,
        #[serde(default)]
        alt: bool,
        #[serde(default)]
        shift: bool,
        #[serde(default)]
        meta: bool,
    },
}

fn default_left() -> String {
    "left".to_string()
}

pub fn handle_input(event: InputEvent, monitor: &MonitorInfo) {
    #[cfg(target_os = "windows")]
    windows_impl::handle_input(event, monitor);

    #[cfg(target_os = "linux")]
    linux_impl::handle_input(event, monitor);
}

#[cfg(target_os = "windows")]
mod windows_impl {
    use super::{InputEvent, TouchContact};
    use crate::monitors::MonitorInfo;
    use std::mem::{size_of, zeroed};
    use std::sync::Once;
    use windows_sys::Win32::Foundation::{POINT, RECT};
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYEVENTF_KEYUP,
        KEYEVENTF_UNICODE, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_HWHEEL, MOUSEEVENTF_LEFTDOWN,
        MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE,
        MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_VIRTUALDESK, MOUSEEVENTF_WHEEL,
        MOUSEINPUT, VK_BACK, VK_CONTROL, VK_DELETE, VK_DOWN, VK_END, VK_ESCAPE, VK_HOME, VK_LEFT,
        VK_LWIN, VK_MENU, VK_NEXT, VK_PRIOR, VK_RETURN, VK_RIGHT, VK_SHIFT, VK_SPACE, VK_TAB,
        VK_UP,
    };
    use windows_sys::Win32::UI::Input::Pointer::{
        InitializeTouchInjection, InjectTouchInput, POINTER_FLAG_CANCELED, POINTER_FLAG_DOWN,
        POINTER_FLAG_INCONTACT, POINTER_FLAG_INRANGE, POINTER_FLAG_UP, POINTER_FLAG_UPDATE,
        POINTER_INFO, POINTER_TOUCH_INFO,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetSystemMetrics, PT_TOUCH, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN,
        SM_YVIRTUALSCREEN,
    };

    const TOUCH_FEEDBACK_DEFAULT: u32 = 0x1;
    const TOUCH_MASK_CONTACTAREA: u32 = 0x0000_0004;
    const TOUCH_MASK_PRESSURE: u32 = 0x0000_0008;

    static TOUCH_INIT: Once = Once::new();

    fn ensure_touch_initialized() {
        TOUCH_INIT.call_once(|| unsafe {
            InitializeTouchInjection(10, TOUCH_FEEDBACK_DEFAULT);
        });
    }

    fn inject_native_touch(contacts: &[TouchContact], monitor: &MonitorInfo) {
        if contacts.is_empty() {
            return;
        }
        ensure_touch_initialized();

        let mut pt_infos: Vec<POINTER_TOUCH_INFO> = Vec::with_capacity(contacts.len());
        for c in contacts.iter().take(10) {
            let px = monitor.x
                + (c.x.clamp(0.0, 1.0) * (monitor.width.saturating_sub(1)) as f64).round() as i32;
            let py = monitor.y
                + (c.y.clamp(0.0, 1.0) * (monitor.height.saturating_sub(1)) as f64).round() as i32;

            let flags = match c.phase.as_str() {
                "down" => POINTER_FLAG_DOWN | POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT,
                "move" => POINTER_FLAG_UPDATE | POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT,
                "up" => POINTER_FLAG_UP,
                _ => POINTER_FLAG_UP | POINTER_FLAG_CANCELED,
            };

            let mut info: POINTER_TOUCH_INFO = unsafe { zeroed() };
            info.pointerInfo = POINTER_INFO {
                pointerType: PT_TOUCH,
                pointerId: c.id,
                pointerFlags: flags,
                ptPixelLocation: POINT { x: px, y: py },
                ..unsafe { zeroed() }
            };
            info.touchFlags = 0;
            info.touchMask = TOUCH_MASK_CONTACTAREA | TOUCH_MASK_PRESSURE;
            info.rcContact = RECT {
                left: px - 4,
                top: py - 4,
                right: px + 4,
                bottom: py + 4,
            };
            info.pressure = 512;
            pt_infos.push(info);
        }

        unsafe {
            InjectTouchInput(pt_infos.len() as u32, pt_infos.as_ptr());
        }
    }

    fn map_to_virtual_desktop(nx: f64, ny: f64, monitor: &MonitorInfo) -> (i32, i32) {
        let nx = nx.clamp(0.0, 1.0);
        let ny = ny.clamp(0.0, 1.0);

        let abs_px_x = monitor.x as f64 + nx * (monitor.width.saturating_sub(1)) as f64;
        let abs_px_y = monitor.y as f64 + ny * (monitor.height.saturating_sub(1)) as f64;

        unsafe {
            let vx = GetSystemMetrics(SM_XVIRTUALSCREEN) as f64;
            let vy = GetSystemMetrics(SM_YVIRTUALSCREEN) as f64;
            let vw = GetSystemMetrics(SM_CXVIRTUALSCREEN).max(1) as f64;
            let vh = GetSystemMetrics(SM_CYVIRTUALSCREEN).max(1) as f64;

            let norm_x = (((abs_px_x - vx) * 65535.0) / (vw - 1.0).max(1.0)).round() as i32;
            let norm_y = (((abs_px_y - vy) * 65535.0) / (vh - 1.0).max(1.0)).round() as i32;
            (norm_x.clamp(0, 65535), norm_y.clamp(0, 65535))
        }
    }

    fn send_mouse(dx: i32, dy: i32, mouse_data: u32, flags: u32) {
        let input = INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx,
                    dy,
                    mouseData: mouse_data,
                    dwFlags: flags,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        };
        unsafe {
            SendInput(1, &input, size_of::<INPUT>() as i32);
        }
    }

    fn send_vk(vk: u16, up: bool) {
        let flags = if up { KEYEVENTF_KEYUP } else { 0 };
        let input = INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: vk,
                    wScan: 0,
                    dwFlags: flags,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        };
        unsafe {
            SendInput(1, &input, size_of::<INPUT>() as i32);
        }
    }

    fn send_unicode_str(text: &str) {
        let mut inputs: Vec<INPUT> = Vec::with_capacity(text.len() * 2);
        for unit in text.encode_utf16() {
            let mut down: INPUT = unsafe { zeroed() };
            down.r#type = INPUT_KEYBOARD;
            down.Anonymous.ki = KEYBDINPUT {
                wVk: 0,
                wScan: unit,
                dwFlags: KEYEVENTF_UNICODE,
                time: 0,
                dwExtraInfo: 0,
            };
            let mut up = down;
            up.Anonymous.ki.dwFlags = KEYEVENTF_UNICODE | KEYEVENTF_KEYUP;
            inputs.push(down);
            inputs.push(up);
        }
        if !inputs.is_empty() {
            unsafe {
                SendInput(inputs.len() as u32, inputs.as_ptr(), size_of::<INPUT>() as i32);
            }
        }
    }

    pub fn handle_input(event: InputEvent, monitor: &MonitorInfo) {
        match event {
            InputEvent::Touch { contacts } => {
                inject_native_touch(&contacts, monitor);
            }
            InputEvent::Mouse {
                action,
                x,
                y,
                button,
            } => {
                let (vx, vy) = map_to_virtual_desktop(x, y, monitor);
                let move_flags = MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK;

                let (down_flag, up_flag) = match button.as_str() {
                    "right" => (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP),
                    "middle" => (MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP),
                    _ => (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP),
                };

                match action.as_str() {
                    "move" => send_mouse(vx, vy, 0, move_flags),
                    "down" => send_mouse(vx, vy, 0, move_flags | down_flag),
                    "up" => send_mouse(vx, vy, 0, move_flags | up_flag),
                    "click" => {
                        send_mouse(vx, vy, 0, move_flags | down_flag);
                        send_mouse(vx, vy, 0, move_flags | up_flag);
                    }
                    "dblclick" => {
                        for _ in 0..2 {
                            send_mouse(vx, vy, 0, move_flags | down_flag);
                            send_mouse(vx, vy, 0, move_flags | up_flag);
                        }
                    }
                    _ => {}
                }
            }
            InputEvent::MouseRel { dx, dy } => {
                send_mouse(dx.round() as i32, dy.round() as i32, 0, MOUSEEVENTF_MOVE);
            }
            InputEvent::Scroll { dx, dy, x, y } => {
                if let (Some(nx), Some(ny)) = (x, y) {
                    let (vx, vy) = map_to_virtual_desktop(nx, ny, monitor);
                    send_mouse(
                        vx,
                        vy,
                        0,
                        MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
                    );
                }
                if dy.abs() > 0.1 {
                    let delta = (dy.round() as i32) as u32;
                    send_mouse(0, 0, delta, MOUSEEVENTF_WHEEL);
                }
                if dx.abs() > 0.1 {
                    let delta = (dx.round() as i32) as u32;
                    send_mouse(0, 0, delta, MOUSEEVENTF_HWHEEL);
                }
            }
            InputEvent::Text { text } => {
                send_unicode_str(&text);
            }
            InputEvent::Key {
                key,
                ctrl,
                alt,
                shift,
                meta,
            } => {
                let vk = match key.as_str() {
                    "Backspace" => Some(VK_BACK),
                    "Enter" => Some(VK_RETURN),
                    "Tab" => Some(VK_TAB),
                    "Escape" => Some(VK_ESCAPE),
                    "Space" | " " => Some(VK_SPACE),
                    "Delete" => Some(VK_DELETE),
                    "ArrowUp" => Some(VK_UP),
                    "ArrowDown" => Some(VK_DOWN),
                    "ArrowLeft" => Some(VK_LEFT),
                    "ArrowRight" => Some(VK_RIGHT),
                    "Home" => Some(VK_HOME),
                    "End" => Some(VK_END),
                    "PageUp" => Some(VK_PRIOR),
                    "PageDown" => Some(VK_NEXT),
                    s if s.len() == 1 => {
                        let ch = s.chars().next().unwrap().to_ascii_uppercase();
                        if ch.is_ascii_alphanumeric() {
                            Some(ch as u16)
                        } else {
                            None
                        }
                    }
                    _ => None,
                };

                if let Some(vk_code) = vk {
                    if ctrl { send_vk(VK_CONTROL, false); }
                    if alt { send_vk(VK_MENU, false); }
                    if shift { send_vk(VK_SHIFT, false); }
                    if meta { send_vk(VK_LWIN, false); }

                    send_vk(vk_code, false);
                    send_vk(vk_code, true);

                    if meta { send_vk(VK_LWIN, true); }
                    if shift { send_vk(VK_SHIFT, true); }
                    if alt { send_vk(VK_MENU, true); }
                    if ctrl { send_vk(VK_CONTROL, true); }
                } else if !key.is_empty() && key.chars().count() == 1 {
                    send_unicode_str(&key);
                }
            }
        }
    }
}

#[cfg(target_os = "linux")]
mod linux_impl {
    use super::InputEvent;
    use crate::monitors::MonitorInfo;
    use std::process::Command;

    fn run_xdotool(args: &[&str]) {
        let _ = Command::new("xdotool").args(args).status();
    }

    pub fn handle_input(event: InputEvent, monitor: &MonitorInfo) {
        match event {
            InputEvent::Touch { contacts } => {
                if let Some(c) = contacts.first() {
                    let px = (monitor.x + (c.x.clamp(0.0, 1.0) * monitor.width as f64) as i32).to_string();
                    let py = (monitor.y + (c.y.clamp(0.0, 1.0) * monitor.height as f64) as i32).to_string();
                    match c.phase.as_str() {
                        "down" => run_xdotool(&["mousemove", &px, &py, "mousedown", "1"]),
                        "move" => run_xdotool(&["mousemove", &px, &py]),
                        "up" | "cancel" => run_xdotool(&["mousemove", &px, &py, "mouseup", "1"]),
                        _ => {}
                    }
                }
            }
            InputEvent::Mouse {
                action,
                x,
                y,
                button,
            } => {
                let px = monitor.x + (x.clamp(0.0, 1.0) * monitor.width as f64) as i32;
                let py = monitor.y + (y.clamp(0.0, 1.0) * monitor.height as f64) as i32;
                let btn = match button.as_str() {
                    "right" => "3",
                    "middle" => "2",
                    _ => "1",
                };
                let xs = px.to_string();
                let ys = py.to_string();
                match action.as_str() {
                    "move" => run_xdotool(&["mousemove", &xs, &ys]),
                    "down" => run_xdotool(&["mousemove", &xs, &ys, "mousedown", btn]),
                    "up" => run_xdotool(&["mousemove", &xs, &ys, "mouseup", btn]),
                    "click" => run_xdotool(&["mousemove", &xs, &ys, "click", btn]),
                    "dblclick" => run_xdotool(&["mousemove", &xs, &ys, "click", "--repeat", "2", btn]),
                    _ => {}
                }
            }
            InputEvent::MouseRel { dx, dy } => {
                let xs = (dx.round() as i32).to_string();
                let ys = (dy.round() as i32).to_string();
                run_xdotool(&["mousemove_relative", "--", &xs, &ys]);
            }
            InputEvent::Scroll { dy, x, y, .. } => {
                if let (Some(nx), Some(ny)) = (x, y) {
                    let px = (monitor.x + (nx.clamp(0.0, 1.0) * monitor.width as f64) as i32).to_string();
                    let py = (monitor.y + (ny.clamp(0.0, 1.0) * monitor.height as f64) as i32).to_string();
                    run_xdotool(&["mousemove", &px, &py]);
                }
                let btn = if dy > 0.0 { "4" } else { "5" };
                let clicks = ((dy.abs() / 60.0).ceil() as u32).clamp(1, 8).to_string();
                run_xdotool(&["click", "--repeat", &clicks, btn]);
            }
            InputEvent::Text { text } => {
                run_xdotool(&["type", "--clearmodifiers", "--delay", "0", &text]);
            }
            InputEvent::Key {
                key,
                ctrl,
                alt,
                shift,
                meta,
            } => {
                let mapped = match key.as_str() {
                    "Backspace" => "BackSpace",
                    "Enter" => "Return",
                    "Escape" => "Escape",
                    "ArrowUp" => "Up",
                    "ArrowDown" => "Down",
                    "ArrowLeft" => "Left",
                    "ArrowRight" => "Right",
                    " " => "space",
                    other => other,
                };
                let mut combo = Vec::new();
                if ctrl { combo.push("ctrl"); }
                if alt { combo.push("alt"); }
                if shift { combo.push("shift"); }
                if meta { combo.push("super"); }
                combo.push(mapped);
                let joined = combo.join("+");
                run_xdotool(&["key", &joined]);
            }
        }
    }
}
