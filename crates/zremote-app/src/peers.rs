//! Remembered devices, kept in the config dir file `peers` (one per line):
//! `ID<TAB>device key hex<TAB>trusted 0|1<TAB>address or -<TAB>name`
//!
//! `trusted` = this device may control us without a PIN: set when it used our PIN, or when
//! we connected to it with "allow connecting back" ticked. Forgetting a device removes it.
//! Most recently used first.
//!
//! An ID is whatever a peer claims, so an entry is bound to the key it was first stored
//! with: a different key under a remembered ID is refused (never replaces the entry) until
//! the user removes the old one.
//!
//! The GUI and a headless `zremote host` / `connect` may run at once: every read checks the
//! file's modification time and reloads, and every change re-reads before writing, so a
//! removal in one process is not undone by another.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::SystemTime;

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
    inner: Mutex<Inner>,
    /// Bumped on every change (ours or another process's), so the UI knows when to refresh.
    version: AtomicU64,
}

#[derive(Default)]
struct Inner {
    peers: Vec<Peer>,
    /// Modification time of the file when we last read or wrote it.
    mtime: Option<SystemTime>,
}

impl PeerStore {
    /// Load from the config dir (empty if missing).
    pub fn load() -> Self {
        let store = Self {
            path: crate::config::dir().map(|d| d.join("peers")),
            inner: Mutex::default(),
            version: AtomicU64::new(0),
        };
        drop(store.locked());
        store
    }

    fn mtime(&self) -> Option<SystemTime> {
        std::fs::metadata(self.path.as_ref()?).ok()?.modified().ok()
    }

    /// The list, reloaded first if another process changed the file.
    fn locked(&self) -> std::sync::MutexGuard<'_, Inner> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let now = self.mtime();
        if now != inner.mtime {
            inner.peers = self
                .path
                .as_ref()
                .and_then(|p| std::fs::read_to_string(p).ok())
                .map(|t| t.lines().filter_map(parse_line).collect())
                .unwrap_or_default();
            inner.mtime = now;
            self.version.fetch_add(1, Ordering::SeqCst);
        }
        inner
    }

    pub fn list(&self) -> Vec<Peer> {
        self.locked().peers.clone()
    }

    pub fn get(&self, id: u64) -> Option<Peer> {
        self.locked().peers.iter().find(|p| p.id == id).cloned()
    }

    /// Changes on every update; calling it also picks up changes from other processes.
    pub fn version(&self) -> u64 {
        drop(self.locked());
        self.version.load(Ordering::SeqCst)
    }

    pub fn forget(&self, id: u64) {
        let mut inner = self.locked();
        inner.peers.retain(|p| p.id != id);
        self.save(&mut inner);
    }

    fn save(&self, inner: &mut Inner) {
        self.version.fetch_add(1, Ordering::SeqCst);
        let Some(path) = &self.path else { return };
        let text: String = inner.peers.iter().map(format_line).collect();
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
        inner.mtime = self.mtime();
    }
}

impl Trust for PeerStore {
    fn allows(&self, peer: &DeviceInfo) -> bool {
        self.locked()
            .peers
            .iter()
            .any(|p| p.id == peer.id && p.key == peer.key && p.trusted)
    }

    fn remember(&self, device: &DeviceInfo, name: &str, addr: Option<SocketAddr>, grant: bool) {
        let mut inner = self.locked();
        let peers = &mut inner.peers;
        let old = match peers.iter().position(|p| p.id == device.id) {
            // Someone claims a remembered ID with another key: it could be a reinstalled
            // machine, or someone pretending to be that device. Never overwrite the entry.
            Some(i) if peers[i].key != device.key => {
                tracing::warn!(
                    id = device.id,
                    "not remembering: this ID is remembered with a different device key \
                     (remove the old entry first if the device was reinstalled)"
                );
                return;
            }
            Some(i) => Some(peers.remove(i)),
            None => None,
        };
        let (trusted, old_addr) = old.map_or((false, None), |p| (p.trusted, p.addr));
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
        self.save(&mut inner);
    }
}

/// One line, no tabs, not too long.
fn clean_name(name: &str) -> String {
    let n: String = name.chars().filter(|c| !c.is_control()).take(64).collect();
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
            inner: Mutex::default(),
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
        // Same ID, other key (impostor or reinstall): refused, the entry stays as it was.
        assert!(!s.allows(&device(a.id, 2)));
        s.remember(&device(a.id, 2), "impostor", None, true);
        assert!(!s.allows(&device(a.id, 2)));
        assert!(s.allows(&a));
        assert_eq!(s.get(a.id).unwrap().key, a.key);
        assert_eq!(s.get(a.id).unwrap().name, "a2");
        // After the user removes it, the new key can be remembered.
        s.forget(a.id);
        assert!(s.list().is_empty());
        s.remember(&device(a.id, 2), "reinstalled", None, true);
        assert!(s.allows(&device(a.id, 2)));
    }

    /// Two processes on one file: a removal in one is seen by the other and not undone.
    #[test]
    fn other_process_changes_are_seen() {
        let dir = std::env::temp_dir().join(format!("zremote-peers-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let open = || PeerStore {
            path: Some(dir.join("peers")),
            inner: Mutex::default(),
            version: AtomicU64::new(0),
        };
        let (gui, cli) = (open(), open());
        let x = device(222_222_222, 3);
        let y = device(333_333_333, 4);
        gui.remember(&x, "x", None, true);
        assert!(cli.allows(&x), "cli sees gui's addition");
        // Make sure the next write gets a newer mtime on coarse-clock filesystems.
        std::thread::sleep(std::time::Duration::from_millis(20));
        gui.forget(x.id);
        assert!(!cli.allows(&x), "cli sees the removal");
        std::thread::sleep(std::time::Duration::from_millis(20));
        cli.remember(&y, "y", None, true);
        assert!(
            !gui.allows(&x) && gui.allows(&y),
            "removal not undone by cli's save"
        );
        let _ = std::fs::remove_dir_all(&dir);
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
        assert_eq!(
            (back.id, back.key, back.trusted, back.addr),
            (p.id, p.key, p.trusted, p.addr)
        );
        assert_eq!(parse_line("garbage"), None);
    }
}
