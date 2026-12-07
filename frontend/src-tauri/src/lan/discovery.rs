//! How phones find the desktop: an mDNS/DNS-SD announcement (the standard
//! Bonjour/Android NSD mechanism) named after the store, plus a UDP
//! broadcast responder for networks that drop multicast.

use mdns_sd::{ServiceDaemon, ServiceInfo};
use serde_json::json;
use std::sync::Arc;

use super::{Lan, SERVICE_TYPE};

/// The probe a phone broadcasts to `DISCOVERY_PORT`.
pub const PROBE: &[u8] = b"MARIO_DISCOVER_V1";

#[derive(Default)]
pub struct Advert {
    daemon: Option<ServiceDaemon>,
    /// (name, port) currently announced.
    pub live: Option<(String, u16)>,
    fullname: Option<String>,
}

/// DNS-SD instance names are free text up to 63 bytes; dots would split them.
fn instance_name(name: &str) -> String {
    let mut s: String = name.replace('.', " ");
    while s.len() > 63 {
        s.pop();
    }
    s
}

fn dns_host(host: &str) -> String {
    let h: String = host
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '-' })
        .collect();
    format!("{}.local.", if h.is_empty() { "mario-desktop" } else { &h })
}

impl Advert {
    /// Announce `want` (name, port), or withdraw the announcement when None.
    pub fn update(&mut self, lan: &Lan, want: Option<(String, u16)>) {
        if self.live == want {
            return;
        }
        if let (Some(d), Some(full)) = (&self.daemon, self.fullname.take()) {
            let _ = d.unregister(&full);
        }
        self.live = None;
        let Some((name, port)) = want else { return };
        if self.daemon.is_none() {
            match ServiceDaemon::new() {
                Ok(d) => self.daemon = Some(d),
                Err(e) => eprintln!("[lan] mDNS unavailable: {e}"),
            }
        }
        // UDP discovery still works without mDNS.
        self.live = Some((name.clone(), port));
        let Some(d) = &self.daemon else { return };
        let props = [("id", lan.server_id.as_str()), ("v", "1"), ("name", name.as_str())];
        match ServiceInfo::new(SERVICE_TYPE, &instance_name(&name), &dns_host(&lan.host), "", port, &props[..]) {
            Ok(info) => {
                let info = info.enable_addr_auto();
                let full = info.get_fullname().to_string();
                match d.register(info) {
                    Ok(()) => self.fullname = Some(full),
                    Err(e) => eprintln!("[lan] mDNS register failed: {e}"),
                }
            }
            Err(e) => eprintln!("[lan] mDNS service info: {e}"),
        }
    }
}

impl Advert {
    /// Start over with a fresh mDNS daemon (it skips interfaces that failed
    /// when it started, e.g. before macOS granted Local Network access).
    pub fn restart(&mut self, lan: &Lan) {
        let want = self.live.take();
        if let Some(d) = self.daemon.take() {
            if let Some(full) = self.fullname.take() {
                let _ = d.unregister(&full);
            }
            let _ = d.shutdown();
        }
        self.update(lan, want);
    }
}

/// Whether this computer can currently send mDNS multicast on its primary
/// network (fails without macOS Local Network permission or without Wi-Fi).
pub fn multicast_ok() -> bool {
    let Ok(s) = std::net::UdpSocket::bind("0.0.0.0:0") else { return false };
    // An empty DNS message header: harmless, the same probe mdns-sd uses.
    s.send_to(&[0u8; 12], "224.0.0.251:5353").is_ok()
}

/// Answer phones' broadcast probes with this server's identity.
pub async fn udp_responder(l: Arc<Lan>, port: u16) {
    let sock = match tokio::net::UdpSocket::bind(("0.0.0.0", port)).await {
        Ok(s) => s,
        Err(e) => {
            eprintln!("[lan] UDP discovery unavailable on {port}: {e}");
            return;
        }
    };
    let mut buf = [0u8; 256];
    loop {
        let Ok((n, from)) = sock.recv_from(&mut buf).await else { continue };
        if !buf[..n].starts_with(PROBE) {
            continue;
        }
        let live = l.advert.lock().ok().and_then(|a| a.live.clone());
        let Some((name, port)) = live else { continue };
        let reply = json!({ "serverId": l.server_id, "name": name, "port": port, "host": l.host }).to_string();
        let _ = sock.send_to(reply.as_bytes(), from).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_dns_safe() {
        assert_eq!(instance_name("Mario Juicy - M.G. Road"), "Mario Juicy - M G  Road");
        assert_eq!(instance_name(&"x".repeat(80)).len(), 63);
        assert_eq!(dns_host("Front Counter's PC"), "Front-Counter-s-PC.local.");
        assert_eq!(dns_host(""), "mario-desktop.local.");
    }
}
