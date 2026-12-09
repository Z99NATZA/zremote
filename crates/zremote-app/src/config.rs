//! Small persistent settings in the user's config dir:
//! - `identity`: this machine's ID + secret (device key seed), created on first run
//! - `server`: rendezvous server address (`host` or `host:port`)
//! - `peers`: remembered devices (see `peers.rs`)
//!
//! Linux: `$XDG_CONFIG_HOME/zremote` (or `~/.config/zremote`); Windows: `%APPDATA%\zremote`.

use std::net::ToSocketAddrs;
use std::path::PathBuf;

use anyhow::{Context, Result};
use zremote_net::rendezvous::{Identity, ServerAddrs};
use zremote_proto::signal::DEFAULT_SIGNAL_PORT;

pub fn dir() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("APPDATA").map(PathBuf::from))
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    Some(base.join("zremote"))
}

fn read(name: &str) -> Option<String> {
    std::fs::read_to_string(dir()?.join(name))
        .ok()
        .map(|s| s.trim().to_owned())
}

fn write(name: &str, value: &str) -> Result<()> {
    let d = dir().context("no config dir")?;
    std::fs::create_dir_all(&d)?;
    std::fs::write(d.join(name), value)?;
    Ok(())
}

/// The saved identity, or a new random one (saved right away).
///
/// File: `v2 ID secret_hex`. A file without `v2` comes from a build that sent the secret
/// itself to the rendezvous server; since the secret is now the device's private key, such a
/// secret is replaced (the ID is kept).
pub fn identity() -> Identity {
    let (id, changed) = identity_from(&read("identity").unwrap_or_default());
    if changed {
        let _ = save_identity(&id);
    }
    id
}

/// Identity from the file's text, and whether it is new (must be saved).
fn identity_from(text: &str) -> (Identity, bool) {
    if let Some(rest) = text.strip_prefix("v2 ")
        && let Some(id) = parse_identity(rest)
    {
        return (id, false);
    }
    let mut id = Identity::random();
    if let Some(old) = parse_identity(text) {
        id.id = old.id;
    }
    (id, true)
}

pub fn save_identity(id: &Identity) -> Result<()> {
    let hex: String = id.secret.iter().map(|b| format!("{b:02x}")).collect();
    write("identity", &format!("v2 {} {hex}\n", id.id))
}

fn parse_identity(text: &str) -> Option<Identity> {
    let (id, hex) = text.trim().split_once(' ')?;
    let mut secret = [0u8; 32];
    if hex.len() != 64 {
        return None;
    }
    for (i, b) in secret.iter_mut().enumerate() {
        *b = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(Identity {
        id: id.parse().ok()?,
        secret,
    })
}

/// LAN discovery port: `ZREMOTE_DISCOVERY_PORT` (tests, two apps on one machine) or default.
pub fn discovery_port() -> u16 {
    std::env::var("ZREMOTE_DISCOVERY_PORT")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(zremote_proto::DISCOVERY_PORT)
}

/// Rendezvous server: `--server` flag, else `ZREMOTE_SERVER`, else the `server` file.
pub fn server(flag: Option<&str>) -> Result<Option<ServerAddrs>> {
    let text = flag
        .map(str::to_owned)
        .or_else(|| {
            std::env::var("ZREMOTE_SERVER")
                .ok()
                .filter(|s| !s.trim().is_empty())
        })
        .or_else(|| read("server").filter(|s| !s.is_empty()));
    text.map(|t| parse_server(&t)).transpose()
}

/// `host` or `host:port`; the relay listens on the next port up.
pub fn parse_server(text: &str) -> Result<ServerAddrs> {
    let text = text.trim();
    let with_port = if text
        .rsplit_once(':')
        .is_some_and(|(_, p)| p.parse::<u16>().is_ok())
        && !text.ends_with(']')
    {
        text.to_owned()
    } else {
        format!("{text}:{DEFAULT_SIGNAL_PORT}")
    };
    let signal = with_port
        .to_socket_addrs()
        .with_context(|| format!("server address {text}"))?
        .next()
        .with_context(|| format!("server address {text}"))?;
    let mut relay = signal;
    relay.set_port(signal.port() + 1);
    Ok(ServerAddrs { signal, relay })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_roundtrip() {
        let id = Identity::random();
        let hex: String = id.secret.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(
            parse_identity(format!("{} {hex}\n", id.id).trim()),
            Some(id.clone())
        );
        assert_eq!(parse_identity("garbage"), None);

        // Current file: used as is.
        let v2 = format!("v2 {} {hex}\n", id.id);
        assert_eq!(identity_from(&v2), (id.clone(), false));
        // Old file (its secret went to the server): same ID, new secret.
        let (new, changed) = identity_from(&format!("{} {hex}\n", id.id));
        assert!(changed);
        assert_eq!(new.id, id.id);
        assert_ne!(new.secret, id.secret);
        // Nothing yet: a fresh identity.
        assert!(identity_from("").1);
    }

    #[test]
    fn server_ports() {
        let s = parse_server("127.0.0.1").unwrap();
        assert_eq!((s.signal.port(), s.relay.port()), (21116, 21117));
        let s = parse_server("127.0.0.1:4000").unwrap();
        assert_eq!((s.signal.port(), s.relay.port()), (4000, 4001));
    }
}
