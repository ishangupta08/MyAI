//! Lets a tablet on the same Wi-Fi use MyAI. Off until switched on.
//!
//! The computer shows a 6-digit code. With it the tablet gets a secret key, sent with every request. Switching
//! off
//! deletes the key.
//!
//! The connection is not encrypted, so use it only at home.

use crate::http::Res;
use crate::settings;
use serde_json::{Value, json};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

/// Wrong codes before pairing closes.
const TRIES: u32 = 10;

/// What only the computer itself may do.
const HERE_ONLY: [&str; 14] = [
    "/api/make", "/api/rest", "/api/update", "/api/usage", "/api/front", "/api/tablet", "/api/chats/folder", "/api/chats/browse", "/api/chats/show", "/api/skills/show", "/api/models/folder", "/api/models/add", "/api/models/show", "/api/create/show",
];

/// The way in for tablets. Exists only while switched on.
pub struct Door {
    pub at: SocketAddr,
    /// The cookie with the key.
    key: String,
    code: String,
    wrong: u32,
    closed: Arc<AtomicBool>,
}

// Stops the listening thread.
impl Drop for Door {
    fn drop(&mut self) {
        self.closed.store(true, Relaxed);
    }
}

/// Random bytes from the system, safe for secrets.
fn random<const N: usize>() -> Res<[u8; N]> {
    let mut b = [0; N];
    getrandom::fill(&mut b).map_err(|e| format!("no random numbers: {e}"))?;
    Ok(b)
}

/// A secret of 64 letters and digits.
fn new_key() -> Res<String> {
    Ok(random::<32>()?.iter().map(|b| format!("{b:02x}")).collect())
}

/// This computer's address at home. VPNs and virtual machines come last.
fn own_address() -> Option<IpAddr> {
    let score = |name: &str, ip: &Ipv4Addr| {
        let name = name.to_lowercase();
        let virt = ["vethernet", "virtual", "vmware", "vbox", "docker", "br-", "vpn", "tun", "tap", "wsl", "tailscale", "zerotier"];
        let home = ["wi-fi", "wifi", "wlan", "wlp", "ethernet", "eth", "en"];
        let kind = if virt.iter().any(|v| name.contains(v)) { 0 } else if home.iter().any(|h| name.starts_with(h)) { 4 } else { 2 };
        kind + u8::from(ip.octets()[0] == 192)
    };
    let all = sysinfo::Networks::new_with_refreshed_list();
    let found = all.iter().flat_map(|(name, n)| n.ip_networks().iter().map(move |x| (name, x.addr)));
    let home = found.filter_map(|(name, ip)| match ip {
        IpAddr::V4(ip) if ip.is_private() => Some((score(name, &ip), ip)),
        _ => None,
    });
    home.max().map(|x| x.1.into())
}

impl Door {
    /// Starts listening. `serve` gets each connection.
    pub fn open(
        home: &Path, address: Option<IpAddr>, port: u16, serve: impl Fn(std::net::TcpStream, SocketAddr) + Send + 'static,
    ) -> Res<Door> {
        let ip = address.or_else(own_address).ok_or("this computer is not on a Wi-Fi or home network")?;
        let listener = TcpListener::bind((ip, port)).map_err(|e| format!("tablets cannot connect at {ip}: {e}"))?;
        let at = listener.local_addr()?;
        listener.set_nonblocking(true)?;
        // The same key keeps tablets paired.
        let key = match settings::read(home)["tablet"].as_str() {
            Some(k) if k.len() == 64 => k.to_string(),
            _ => new_key()?,
        };
        settings::set(home, "tablet", json!(key))?;
        let code = format!("{:06}", u64::from_le_bytes(random()?) % 1_000_000);
        let closed = Arc::new(AtomicBool::new(false));
        let stop = closed.clone();
        std::thread::spawn(move || {
            while !stop.load(Relaxed) {
                match listener.accept() {
                    Ok((s, _)) if s.set_nonblocking(false).is_ok() => serve(s, at),
                    _ => std::thread::sleep(std::time::Duration::from_millis(100)),
                }
            }
        });
        Ok(Door { at, key, code, wrong: 0, closed })
    }

    /// For the page on the computer only.
    pub fn status(&self) -> Value {
        json!({ "on": true, "address": format!("http://{}", self.at), "code": (self.wrong < TRIES).then_some(&self.code) })
    }

    /// Does the request have the right key?
    pub fn knows(&self, cookies: &str) -> bool {
        cookies.split(';').filter_map(|c| c.trim().strip_prefix("myai=")).any(|k| k == self.key)
    }

    /// Gives the key for the right code.
    pub fn pair(&mut self, code: &str) -> Res<String> {
        if self.wrong >= TRIES {
            return Err("Too many wrong codes. On the computer, switch tablet access off and on again.".into());
        }
        if code != self.code {
            self.wrong += 1;
            return Err("That code is not right. Look in Settings on the computer.".into());
        }
        Ok(self.key.clone())
    }
}

/// Is this only for the computer itself?
pub fn here_only(path: &str) -> bool {
    HERE_ONLY.contains(&path)
}

/// Forgets all paired tablets.
pub fn forget(home: &Path) -> Res<()> {
    settings::set(home, "tablet", Value::Null)
}

/// Was access on last time?
pub fn wanted(home: &Path) -> bool {
    settings::read(home)["tablet"].is_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tablet_needs_the_code_and_guessing_ends() {
        let mut d = Door {
            at: "192.168.1.5:8640".parse().unwrap(), key: "k".repeat(64), code: "042137".into(), wrong: 0,
            closed: Default::default(),
        };
        assert!(!d.knows("") && !d.knows("myai=") && !d.knows("other=1; myai=k"));
        let key = d.pair("042137").unwrap();
        assert!(d.knows(&format!("a=b; myai={key}")));
        for _ in 0..TRIES {
            assert!(d.pair("000000").is_err());
        }
        assert!(d.pair("042137").is_err() && d.status()["code"].is_null());
        assert!(d.knows(&format!("myai={key}")));
    }
}
