//! `zremote-server [--signal ADDR] [--relay ADDR]` — defaults 0.0.0.0:21116 / 0.0.0.0:21117.

use std::net::SocketAddr;

use zremote_proto::signal::{DEFAULT_RELAY_PORT, DEFAULT_SIGNAL_PORT};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .init();
    let args: Vec<String> = std::env::args().collect();
    let arg = |flag: &str, default: u16| -> anyhow::Result<SocketAddr> {
        match args.iter().position(|a| a == flag) {
            Some(i) => Ok(args
                .get(i + 1)
                .ok_or_else(|| anyhow::anyhow!("{flag} needs a value"))?
                .parse()?),
            None => Ok(SocketAddr::from(([0, 0, 0, 0], default))),
        }
    };
    let cfg = zremote_server::Config {
        signal: arg("--signal", DEFAULT_SIGNAL_PORT)?,
        relay: arg("--relay", DEFAULT_RELAY_PORT)?,
    };
    let running = zremote_server::start(cfg).await?;
    println!("signal {}  relay {}", running.signal, running.relay);
    running.task.await?;
    Ok(())
}
