//! Remembered devices, kept in the config dir file `peers` (one per line):
//! `ID<TAB>device key hex<TAB>trusted 0|1<TAB>address or -<TAB>name`
//!
//! `trusted` = this device may control us without a PIN: set when it used our PIN, or when
//! we connected to it with "allow connecting back" ticked. Forgetting a device removes it.
//! Most recently used first.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use zremote_net::Trust;
use zremote_proto::DeviceInfo;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Peer {
    pub id: u64,
    pub key: [u8; 32],
    pub name: String,
    /// May control this machine without a PIN.
    pub trusted: bool,
    /// Where its host side was last reached directly.
    pub addr: Option<SocketAddr>,
}

pub struct PeerStore {
    path: Option<PathBuf>,
    peers: Mutex<Vec<Peer>>,
    /// Bumped on every change, so the UI knows when to refresh.
    version: AtomicU64,
}

impl PeerStore {
    /// Load from the config dir (empty if missing).
    pub fn load() -> Self {
        let path = crate::config::dir().map(|d| d.join("peers"));
        let peers = path
            .as_ref()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .map(|t| t.lines().filter_map(parse_line).collect())
            .unwrap_or_default();
        Self {
            path,
            peers: Mutex::new(peers),
            version: AtomicU64::new(0),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<Peer>> {
        self.peers.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn list(&self) -> Vec<Peer> {
        self.lock().clone()
    }

    pub fn get(&self, id: u64) -> Option<Peer> {
        self.lock().iter().find(|p| p.id == id).cloned()
    }

    pub fn version(&self) -> u64 {
        self.version.load(Ordering::SeqCst)
    }

    pub fn forget(&self, id: u64) {
        let mut peers = self.lock();
        peers.retain(|p| p.id != id);
        self.save(&peers);
    }

    fn save(&self, peers: &[Peer]) {
        self.version.fetch_add(1, Ordering::SeqCst);
        let Some(path) = &self.path else { return };
        let text: String = peers.iter().map(format_line).collect();
        let write = || -> std::io::Result<()> {
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir)?;
            }
            let tmp = path.with_extension("tmp");
            std::fs::write(&tmp, text)?;
            std::fs::rename(&tmp, path)
        };
        if let Err(e) = write() {
            tracing::warn!("cannot save {}: {e}", path.display());
        }
    }
}

impl Trust for PeerStore {
    fn allows(&self, peer: &DeviceInfo) -> bool {
        self.lock()
            .iter()
            .any(|p| p.id == peer.id && p.key == peer.key && p.trusted)
    }

    fn remember(&self, device: &DeviceInfo, name: &str, addr: Option<SocketAddr>, grant: bool) {
        let mut peers = self.lock();
        let old = peers
            .iter()
            .position(|p| p.id == device.id)
            .map(|i| peers.remove(i));
        // Same device again: keep what we knew. A new key for this ID is a new device (it
        // can only get here through the PIN), so start over.
        let (trusted, old_addr) = match old {
            Some(p) if p.key == device.key => (p.trusted, p.addr),
            _ => (false, None),
        };
        peers.insert(
            0,
            Peer {
                id: device.id,
                key: device.key,
                name: clean_name(name),
                trusted: trusted || grant,
                addr: addr.or(old_addr),
            },
        );
        self.save(&peers);
    }
}

/// One line, no tabs, not too long.
fn clean_name(name: &str) -> String {
    let n: String = name
        .chars()
        .filter(|c| !c.is_control())
        .take(64)
        .collect();
    if n.trim().is_empty() {
        "?".into()
    } else {
        n.trim().to_owned()
    }
}

fn format_line(p: &Peer) -> String {
    let key: String = p.key.iter().map(|b| format!("{b:02x}")).collect();
    let addr = p.addr.map_or_else(|| "-".into(), |a| a.to_string());
    format!(
        "{}\t{key}\t{}\t{addr}\t{}\n",
        p.id,
        u8::from(p.trusted),
        p.name
    )
}

fn parse_line(line: &str) -> Option<Peer> {
    let mut f = line.splitn(5, '\t');
    let id = f.next()?.parse().ok()?;
    let hex = f.next()?;
    let trusted = f.next()? == "1";
    let addr = f.next()?;
    let name = f.next()?.to_owned();
    if hex.len() != 64 {
        return None;
    }
    let mut key = [0u8; 32];
    for (i, b) in key.iter_mut().enumerate() {
        *b = u8::from_str_radix(hex.get(i * 2..i * 2 + 2)?, 16).ok()?;
    }
    Some(Peer {
        id,
        key,
        name,
        trusted,
        addr: addr.parse().ok(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> PeerStore {
        PeerStore {
            path: None,
            peers: Mutex::default(),
            version: AtomicU64::new(0),
        }
    }

    fn device(id: u64, k: u8) -> DeviceInfo {
        DeviceInfo {
            id,
            key: [k; 32],
            port: 21118,
        }
    }

    #[test]
    fn trust_follows_grants_and_keys() {
        let s = store();
        let a = device(111_111_111, 1);
        s.remember(&a, "a", None, false);
        assert!(!s.allows(&a), "seen is not trusted");
        s.remember(&a, "a", Some("10.0.0.2:21118".parse().unwrap()), true);
        assert!(s.allows(&a));
        s.remember(&a, "a2", None, false);
        assert!(s.allows(&a), "a later key login keeps trust");
        assert_eq!(s.get(a.id).unwrap().name, "a2");
        assert!(s.get(a.id).unwrap().addr.is_some(), "address kept");
        // Same ID, other key: not the same device.
        assert!(!s.allows(&device(a.id, 2)));
        s.remember(&device(a.id, 2), "new", None, false);
        assert!(!s.allows(&device(a.id, 2)), "a new key starts untrusted");
        s.forget(a.id);
        assert!(s.list().is_empty());
    }

    #[test]
    fn file_format_roundtrip() {
        let p = Peer {
            id: 123_456_789,
            key: [0xab; 32],
            name: "desk top\u{7}".into(),
            trusted: true,
            addr: Some("192.168.1.20:21118".parse().unwrap()),
        };
        let mut back = parse_line(format_line(&p).trim_end()).unwrap();
        back.name = clean_name(&back.name);
        assert_eq!(back.name, "desk top");
        assert_eq!((back.id, back.key, back.trusted, back.addr), (p.id, p.key, p.trusted, p.addr));
        assert_eq!(parse_line("garbage"), None);
    }
}
