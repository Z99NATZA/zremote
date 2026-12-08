//! Headless modes, used by tests and the perf harness.
//!
//! ```text
//! zremote host    [--listen ADDR] [--pin PIN] [--fps N]
//! zremote connect ADDR --pin PIN [--seconds N] [--json]
//! ```

use std::net::{SocketAddr, ToSocketAddrs};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use zremote_client::{ClientConfig, Session, SessionState};
use zremote_host::{Host, HostConfig, HostState};

pub struct Args(Vec<String>);

impl Args {
    pub fn new(args: Vec<String>) -> Self {
        Self(args)
    }

    fn value(&self, flag: &str) -> Option<&str> {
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
                skip = !matches!(a.as_str(), "--json");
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

pub fn host(args: &Args) -> Result<()> {
    let mut cfg = HostConfig::new(
        args.value("--pin")
            .map(str::to_owned)
            .unwrap_or_else(zremote_net::generate_pin),
    );
    if let Some(l) = args.value("--listen") {
        cfg.listen = l.parse().context("--listen")?;
    }
    if let Some(f) = args.value("--fps") {
        cfg.fps = f.parse().context("--fps")?;
    }
    let pin = cfg.pin.clone();
    let host = Host::start(cfg, || {});
    // Wait until listening so we can print the real address.
    let start = Instant::now();
    loop {
        match host.state() {
            HostState::Listening { addr } => {
                println!("listening on {addr}  PIN {pin}");
                break;
            }
            HostState::Failed(e) => bail!("host failed: {e}"),
            _ if start.elapsed() > Duration::from_secs(5) => bail!("host did not start"),
            _ => std::thread::sleep(Duration::from_millis(20)),
        }
    }
    host.join();
    Ok(())
}

pub fn connect(args: &Args) -> Result<()> {
    let addr = resolve(
        args.positional()
            .context("usage: zremote connect ADDR --pin PIN")?,
    )?;
    let pin = args.value("--pin").context("--pin is required")?.to_owned();
    let seconds: u64 = args
        .value("--seconds")
        .map(str::parse)
        .transpose()?
        .unwrap_or(10);
    let json = args.flag("--json");

    let session = Session::connect(
        ClientConfig {
            addr,
            pin,
            name: zremote_net::local_name(),
        },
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
    if let SessionState::Closed { reason } = session.state() {
        bail!("{}", reason.unwrap_or_else(|| "closed".into()));
    }
    if !json {
        println!("connected in {connected_ms} ms");
    }

    let until = Instant::now() + Duration::from_secs(seconds);
    let mut next_print = Instant::now() + Duration::from_secs(1);
    while Instant::now() < until {
        if let Some(f) = session.take_frame() {
            session.recycle(f.rgba);
        }
        if let SessionState::Closed { reason } = session.state() {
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
        std::thread::sleep(Duration::from_millis(2));
    }

    let s = session.stats().snapshot();
    let mut lat = session.stats().drain_latencies();
    lat.sort_unstable();
    let pct = |p: f64| -> Option<f64> {
        (!lat.is_empty()).then(|| lat[((lat.len() - 1) as f64 * p) as usize] as f64 / 1000.0)
    };
    if json {
        println!(
            "{{\"connect_ms\":{connected_ms},\"frames\":{},\"fps\":{:.2},\"kbps\":{:.0},\"rtt_ms\":{},\"latency_p50_ms\":{},\"latency_p95_ms\":{}}}",
            s.frames_total,
            s.fps,
            s.kbps,
            opt(s.rtt_ms.map(f64::from)),
            opt(pct(0.50)),
            opt(pct(0.95)),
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
    std::thread::sleep(Duration::from_millis(300));
    Ok(())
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
