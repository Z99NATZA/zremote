//! Small persistent settings in the user's config dir:
//! - `identity`: this machine's ID + secret for the rendezvous server
//! - `server`: rendezvous server address (`host` or `host:port`)
//! - `allow`: the owner's keyboard / mouse switches, e.g. `keyboard=on mouse=off`
//! - `fps`: frame rate to ask for when controlling another machine, e.g. `30`
//!
//! Linux: `$XDG_CONFIG_HOME/zremote` (or `~/.config/zremote`); Windows: `%APPDATA%\zremote`.

use std::net::ToSocketAddrs;
use std::path::PathBuf;

use anyhow::{Context, Result};
use zremote_host::Allow;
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
pub fn identity() -> Identity {
    if let Some(text) = read("identity")
        && let Some(id) = parse_identity(&text)
    {
        return id;
    }
    let id = Identity::random();
    let _ = save_identity(&id);
    id
}

pub fn save_identity(id: &Identity) -> Result<()> {
    let hex: String = id.secret.iter().map(|b| format!("{b:02x}")).collect();
    write("identity", &format!("{} {hex}\n", id.id))
}

fn parse_identity(text: &str) -> Option<Identity> {
    let (id, hex) = text.split_once(' ')?;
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

/// The owner's keyboard / mouse switches; both on when never set.
pub fn allow() -> Allow {
    read("allow").map_or_else(Allow::default, |t| parse_allow(&t))
}

pub fn save_allow(a: Allow) -> Result<()> {
    let on = |b: bool| if b { "on" } else { "off" };
    write(
        "allow",
        &format!("keyboard={} mouse={}\n", on(a.keyboard), on(a.mouse)),
    )
}

fn parse_allow(text: &str) -> Allow {
    let mut a = Allow::default();
    for part in text.split_whitespace() {
        match part.split_once('=') {
            Some(("keyboard", v)) => a.keyboard = v != "off",
            Some(("mouse", v)) => a.mouse = v != "off",
            _ => {}
        }
    }
    a
}

/// Frame rates offered on the home screen.
pub const FPS_CHOICES: [u32; 3] = [15, 30, 60];

/// Frame rate to ask for when controlling another machine; 30 when never set.
pub fn fps() -> u32 {
    read("fps").map_or(30, |t| parse_fps(&t))
}

pub fn save_fps(fps: u32) -> Result<()> {
    write("fps", &format!("{fps}\n"))
}

fn parse_fps(text: &str) -> u32 {
    text.trim()
        .parse()
        .ok()
        .filter(|f| FPS_CHOICES.contains(f))
        .unwrap_or(30)
}

/// Server built into the binary (`ZREMOTE_DEFAULT_SERVER` at build time, set in
/// `.cargo/config.toml`), so customers need no setup.
const BUILT_IN_SERVER: Option<&str> = match option_env!("ZREMOTE_DEFAULT_SERVER") {
    Some(s) if !s.is_empty() => Some(s),
    _ => None,
};

/// Rendezvous server: `--server` flag, else `ZREMOTE_SERVER`, else the `server` file,
/// else the built-in one. `none` at any of these levels turns ID connections off.
pub fn server(flag: Option<&str>) -> Result<Option<ServerAddrs>> {
    let text = flag
        .map(str::to_owned)
        .or_else(|| {
            std::env::var("ZREMOTE_SERVER")
                .ok()
                .filter(|s| !s.trim().is_empty())
        })
        .or_else(|| read("server").filter(|s| !s.is_empty()))
        .or_else(|| BUILT_IN_SERVER.map(str::to_owned));
    match text {
        Some(t) if t.trim().eq_ignore_ascii_case("none") => Ok(None),
        t => t.map(|t| parse_server(&t)).transpose(),
    }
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
            Some(id)
        );
        assert_eq!(parse_identity("garbage"), None);
    }

    #[test]
    fn allow_roundtrip_and_defaults() {
        let off = Allow {
            keyboard: false,
            mouse: true,
        };
        assert_eq!(parse_allow("keyboard=off mouse=on\n"), off);
        assert_eq!(parse_allow(""), Allow::default());
        assert_eq!(parse_allow("garbage"), Allow::default());
    }

    #[test]
    fn fps_only_offered_values() {
        assert_eq!(parse_fps("60\n"), 60);
        assert_eq!(parse_fps("45"), 30);
        assert_eq!(parse_fps("garbage"), 30);
    }

    #[test]
    fn server_ports() {
        let s = parse_server("127.0.0.1").unwrap();
        assert_eq!((s.signal.port(), s.relay.port()), (21116, 21117));
        let s = parse_server("127.0.0.1:4000").unwrap();
        assert_eq!((s.signal.port(), s.relay.port()), (4000, 4001));
    }
}
