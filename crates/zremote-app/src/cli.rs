//! Headless modes, used by tests and the perf harness.
//!
//! ```text
//! zremote host    [--listen ADDR] [--pin PIN] [--fps N] [--server S]
//! zremote connect ID|ADDR [--pin PIN] [--allow-back] [--server S] [--seconds N] [--json]
//!                 [--measure]
//! ```
//! Without `--pin`, a remembered device (by ID) is reached with the device key.
//! `--measure` reads the glass-to-glass marker painted by `cargo xtask perf`.
//! ```text
//! ```

use std::net::{SocketAddr, ToSocketAddrs};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use zremote_client::{ClientAuth, ClientConfig, Session, SessionState, Target};
use zremote_host::{Host, HostConfig, HostState};
use zremote_net::{Identity, Trust};

use crate::peers::PeerStore;

pub struct Args(Vec<String>);

impl Args {
    pub fn new(args: Vec<String>) -> Self {
        Self(args)
    }

    pub fn value(&self, flag: &str) -> Option<&str> {
        let i = self.0.iter().position(|a| a == flag)?;
        self.0.get(i + 1).map(String::as_str)
    }

    fn flag(&self, flag: &str) -> bool {
        self.0.iter().any(|a| a == flag)
    }

    /// First argument that is neither a flag nor a flag's value.
    fn positional(&self) -> Option<&str> {
        let mut skip = false;
        for a in &self.0 {
            if skip {
                skip = false;
                continue;
            }
            if a.starts_with("--") {
                skip = !matches!(a.as_str(), "--json" | "--measure" | "--allow-back");
                continue;
            }
            return Some(a);
        }
        None
    }
}

/// `"1.2.3.4"`, `"1.2.3.4:5000"`, `"host:5000"` or `"[::1]:5000"` → socket address.
pub fn resolve(addr: &str) -> Result<SocketAddr> {
    let addr = addr.trim();
    let with_port = if addr.parse::<std::net::IpAddr>().is_ok() {
        format!("{addr}:{}", zremote_proto::DEFAULT_PORT)
    } else if addr.contains(':') {
        addr.to_owned()
    } else {
        format!("{addr}:{}", zremote_proto::DEFAULT_PORT)
    };
    with_port
        .to_socket_addrs()
        .with_context(|| format!("resolve {addr}"))?
        .next()
        .with_context(|| format!("no address for {addr}"))
}

/// What the user typed: a 9-digit ID (LAN discovery, then the server if one is set) or an
/// IP / host name.
pub fn target(text: &str, server_flag: Option<&str>, peers: &PeerStore) -> Result<Target> {
    if let Some(id) = zremote_proto::signal::parse_id(text) {
        return Ok(Target::Id {
            id,
            server: crate::config::server(server_flag)?,
            last_addr: peers.get(id).and_then(|p| p.addr),
        });
    }
    Ok(Target::Direct(resolve(text)?))
}

/// The PIN if given, else the device key of a remembered device.
pub fn auth(pin: Option<&str>, target: &Target, peers: &PeerStore) -> Option<ClientAuth> {
    match (pin.map(str::trim).filter(|p| !p.is_empty()), target) {
        (Some(pin), _) => Some(ClientAuth::Pin(pin.to_owned())),
        (None, Target::Id { id, .. }) => peers.get(*id).map(|p| ClientAuth::Key(p.key)),
        (None, Target::Direct(_)) => None,
    }
}

pub fn client_config(target: Target, auth: ClientAuth, identity: Identity) -> ClientConfig {
    ClientConfig {
        target,
        auth,
        name: zremote_net::local_name(),
        identity,
        listen_port: zremote_proto::DEFAULT_PORT,
        discovery_port: crate::config::discovery_port(),
    }
}

/// After connecting: remember the peer. `allow_back` = it may connect back without a PIN
/// (only granted when we used its PIN, i.e. the user just made this choice).
pub fn remember(peers: &PeerStore, session: &Session, allow_back: bool) {
    if let Some(p) = session.peer() {
        peers.remember(&p.device, &p.name, p.direct_addr, allow_back && p.by_pin);
    }
}

pub fn host(args: &Args) -> Result<()> {
    let peers = Arc::new(PeerStore::load());
    let mut cfg = HostConfig::new(
        args.value("--pin")
            .map(str::to_owned)
            .unwrap_or_else(zremote_net::generate_pin),
    );
    cfg.identity = crate::config::identity();
    cfg.trust = peers;
    cfg.discovery_port = Some(crate::config::discovery_port());
    if let Some(l) = args.value("--listen") {
        cfg.listen = l.parse().context("--listen")?;
    }
    if let Some(f) = args.value("--fps") {
        cfg.fps = f.parse().context("--fps")?;
    }
    cfg.server = crate::config::server(args.value("--server"))?;
    let with_server = cfg.server.is_some();
    let pin = cfg.pin.clone();
    let host = Host::start(cfg, || {});
    // Wait until listening so we can print the real address.
    let start = Instant::now();
    loop {
        match host.state() {
            HostState::Listening { addr } => {
                println!("listening on {addr}  PIN {pin}");
                println!("ID {}", zremote_proto::signal::format_id(host.id()));
                break;
            }
            HostState::Failed(e) => bail!("host failed: {e}"),
            _ if start.elapsed() > Duration::from_secs(5) => bail!("host did not start"),
            _ => std::thread::sleep(Duration::from_millis(20)),
        }
    }
    if with_server {
        let start = Instant::now();
        while !host.online() && start.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(20));
        }
        if host.online() {
            let identity = host.identity();
            let _ = crate::config::save_identity(&identity);
            println!(
                "online, ID {}",
                zremote_proto::signal::format_id(identity.id)
            );
        } else {
            eprintln!("rendezvous server not reachable yet; retrying in the background");
        }
    }
    host.join();
    Ok(())
}

pub fn connect(args: &Args) -> Result<()> {
    let peers = PeerStore::load();
    let target = target(
        args.positional()
            .context("usage: zremote connect ID|ADDR [--pin PIN] [--server S]")?,
        args.value("--server"),
        &peers,
    )?;
    let auth = auth(args.value("--pin"), &target, &peers)
        .context("--pin is required (this device is not remembered)")?;
    let allow_back = args.flag("--allow-back");
    let seconds: u64 = args
        .value("--seconds")
        .map(str::parse)
        .transpose()?
        .unwrap_or(10);
    let json = args.flag("--json");
    let measure = args.flag("--measure");
    let mut g2g_us: Vec<u64> = Vec::new();
    let mut frame_times: Vec<Instant> = Vec::new();

    let session = Session::connect(
        client_config(target, auth, crate::config::identity()),
        || {},
    );
    let start = Instant::now();
    while session.state() == SessionState::Connecting {
        if start.elapsed() > Duration::from_secs(15) {
            bail!("connect timed out");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let connected_ms = start.elapsed().as_millis();
    if let SessionState::Closed { reason, .. } = session.state() {
        bail!("{}", reason.unwrap_or_else(|| "closed".into()));
    }
    remember(&peers, &session, allow_back);
    if !json {
        println!("connected in {connected_ms} ms");
    }

    let until = Instant::now() + Duration::from_secs(seconds);
    let mut next_print = Instant::now() + Duration::from_secs(1);
    while Instant::now() < until {
        if let Some(f) = session.take_frame() {
            let now = Instant::now();
            if measure && let Some(m) = zremote_client::marker::read(&f.rgba, f.width, f.height) {
                let wall = zremote_proto::clock::wall_us();
                g2g_us.push(zremote_client::marker::elapsed_us(m, wall));
            }
            frame_times.push(now);
            session.recycle(f.rgba);
        }
        if let SessionState::Closed { reason, .. } = session.state() {
            bail!("session closed: {}", reason.unwrap_or_default());
        }
        if !json && Instant::now() >= next_print {
            next_print += Duration::from_secs(1);
            let s = session.stats().snapshot();
            println!(
                "fps {:5.1}  latency {}  rtt {}  {:6.0} kbps  frames {}",
                s.fps,
                fmt_ms(s.latency_ms),
                fmt_ms(s.rtt_ms),
                s.kbps,
                s.frames_total
            );
        }
        std::thread::sleep(Duration::from_micros(if measure { 500 } else { 2000 }));
    }

    let s = session.stats().snapshot();
    let mut lat = session.stats().drain_latencies();
    lat.sort_unstable();
    let pct = |p: f64| percentile_ms(&lat, p);
    g2g_us.sort_unstable();
    // Frame pacing: how far each frame interval strays from the median interval.
    let mut intervals: Vec<u64> = frame_times
        .windows(2)
        .map(|w| (w[1] - w[0]).as_micros() as u64)
        .collect();
    intervals.sort_unstable();
    let median = intervals.get(intervals.len() / 2).copied().unwrap_or(0);
    let mut jitter: Vec<u64> = intervals.iter().map(|i| i.abs_diff(median)).collect();
    jitter.sort_unstable();
    let max_gap_ms = intervals.last().map_or(0.0, |v| *v as f64 / 1000.0);
    if json {
        println!(
            "{{\"connect_ms\":{connected_ms},\"frames\":{},\"fps\":{:.2},\"kbps\":{:.0},\"rtt_ms\":{},\"latency_p50_ms\":{},\"latency_p95_ms\":{},\"g2g_p50_ms\":{},\"g2g_p95_ms\":{},\"jitter_p95_ms\":{},\"max_gap_ms\":{max_gap_ms:.1}}}",
            s.frames_total,
            s.fps,
            s.kbps,
            opt(s.rtt_ms.map(f64::from)),
            opt(pct(0.50)),
            opt(pct(0.95)),
            opt(percentile_ms(&g2g_us, 0.50)),
            opt(percentile_ms(&g2g_us, 0.95)),
            opt(percentile_ms(&jitter, 0.95)),
        );
    } else {
        println!(
            "done: {} frames, capture→decoded p50 {} p95 {}",
            s.frames_total,
            fmt_ms(pct(0.5).map(|v| v as f32)),
            fmt_ms(pct(0.95).map(|v| v as f32))
        );
    }
    session.disconnect();
    // Let the host see the Bye before the process exits (else it waits for the idle timeout).
    let start = Instant::now();
    while !matches!(session.state(), SessionState::Closed { .. })
        && start.elapsed() < Duration::from_secs(2)
    {
        std::thread::sleep(Duration::from_millis(5));
    }
    Ok(())
}

/// `p`-th percentile of sorted µs samples, in ms.
fn percentile_ms(sorted_us: &[u64], p: f64) -> Option<f64> {
    (!sorted_us.is_empty())
        .then(|| sorted_us[((sorted_us.len() - 1) as f64 * p).round() as usize] as f64 / 1000.0)
}

fn fmt_ms(v: Option<f32>) -> String {
    v.map_or_else(|| "  -  ".into(), |v| format!("{v:5.1} ms"))
}

fn opt(v: Option<f64>) -> String {
    v.map_or_else(|| "null".into(), |v| format!("{v:.2}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_adds_default_port() {
        assert_eq!(
            resolve("127.0.0.1").unwrap().port(),
            zremote_proto::DEFAULT_PORT
        );
        assert_eq!(resolve("127.0.0.1:9000").unwrap().port(), 9000);
        assert_eq!(resolve("::1").unwrap().port(), zremote_proto::DEFAULT_PORT);
        assert_eq!(resolve("[::1]:9000").unwrap().port(), 9000);
    }

    #[test]
    fn positional_skips_flag_values() {
        let a = Args::new(vec!["--pin".into(), "123".into(), "10.0.0.2".into()]);
        assert_eq!(a.positional(), Some("10.0.0.2"));
    }
}
