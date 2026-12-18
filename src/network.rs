use qrcode::{render::svg, render::unicode, QrCode};
use serde::Serialize;
use std::net::IpAddr;

#[derive(Debug, Clone, Serialize)]
pub struct NetworkEndpoint {
    pub interface_name: String,
    pub ip: String,
    pub url: String,
    pub kind: String, // "usb" | "ethernet" | "wifi" | "other"
    pub priority: u8, // lower = higher priority (0 = USB-C)
    pub qr_svg: String,
}

pub fn discover_endpoints(port: u16) -> Vec<NetworkEndpoint> {
    let mut endpoints = Vec::new();

    if let Ok(ifaces) = if_addrs::get_if_addrs() {
        for iface in ifaces {
            if iface.is_loopback() {
                continue;
            }
            let ip = match iface.ip() {
                IpAddr::V4(v4) => v4,
                IpAddr::V6(_) => continue,
            };

            // Skip link-local APIPA addresses (169.254.x.x) unless it's Apple USB
            let octets = ip.octets();
            let name_lower = iface.name.to_lowercase();

            let is_usb = octets[0] == 172 && octets[1] == 20 && octets[2] == 10
                || name_lower.contains("apple")
                || name_lower.contains("usb")
                || name_lower.contains("rndis")
                || name_lower.contains("iphone")
                || name_lower.contains("ipad")
                || name_lower.starts_with("enp") && name_lower.contains('u');

            if octets[0] == 169 && octets[1] == 254 && !is_usb {
                continue;
            }
            // Skip virtual docker/wsl/vEthernet adapters when possible
            let is_virtual = name_lower.contains("vethernet")
                || name_lower.contains("wsl")
                || name_lower.contains("docker")
                || name_lower.contains("hyper-v")
                || name_lower.contains("vmware")
                || name_lower.contains("virtualbox")
                || name_lower.contains("tailscale")
                || name_lower.contains("zerotier")
                || name_lower.starts_with("br-")
                || name_lower.starts_with("veth");

            let (kind, priority) = if is_usb {
                ("usb".to_string(), 0)
            } else if is_virtual {
                ("virtual".to_string(), 4)
            } else if name_lower.contains("wi-fi")
                || name_lower.contains("wifi")
                || name_lower.contains("wlan")
                || name_lower.contains("wireless")
                || name_lower.starts_with("wl")
            {
                ("wifi".to_string(), 2)
            } else if name_lower.contains("eth")
                || name_lower.contains("en")
                || name_lower.contains("lan")
            {
                ("ethernet".to_string(), 1)
            } else {
                ("other".to_string(), 3)
            };

            let ip_str = ip.to_string();
            let url = format!("http://{}:{}", ip_str, port);
            let qr_svg = make_qr_svg(&url);

            endpoints.push(NetworkEndpoint {
                interface_name: iface.name,
                ip: ip_str,
                url,
                kind,
                priority,
                qr_svg,
            });
        }
    }

    endpoints.sort_by_key(|e| (e.priority, e.ip.clone()));
    endpoints
}

pub fn make_qr_svg(data: &str) -> String {
    match QrCode::new(data.as_bytes()) {
        Ok(code) => code
            .render::<svg::Color>()
            .min_dimensions(180, 180)
            .dark_color(svg::Color("#0f172a"))
            .light_color(svg::Color("#ffffff"))
            .quiet_zone(true)
            .build(),
        Err(_) => String::new(),
    }
}

pub fn make_qr_terminal(data: &str) -> String {
    match QrCode::new(data.as_bytes()) {
        Ok(code) => code
            .render::<unicode::Dense1x2>()
            .dark_color(unicode::Dense1x2::Light)
            .light_color(unicode::Dense1x2::Dark)
            .quiet_zone(true)
            .build(),
        Err(_) => String::new(),
    }
}
