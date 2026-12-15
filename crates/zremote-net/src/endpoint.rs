use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use quinn::{ClientConfig, Connection, Endpoint, IdleTimeout, ServerConfig, TransportConfig};

use crate::{ALPN, NetError, SIGNAL_ALPN, tls};

fn transport() -> Arc<TransportConfig> {
    let mut t = TransportConfig::default();
    t.keep_alive_interval(Some(Duration::from_secs(1)));
    t.max_idle_timeout(Some(IdleTimeout::from(quinn::VarInt::from_u32(5_000))));
    // Delay-based control lives in the app (FrameAck + adaptive bitrate); see cc.rs.
    t.congestion_controller_factory(Arc::new(crate::cc::MediaCcConfig));
    // One keyframe can be ~1 MB; let a full frame be in flight without stalling the stream.
    t.stream_receive_window(quinn::VarInt::from_u32(8 * 1024 * 1024));
    t.receive_window(quinn::VarInt::from_u32(16 * 1024 * 1024));
    t.send_window(16 * 1024 * 1024);
    Arc::new(t)
}

/// `alpn`: [`ALPN`] for sessions, [`SIGNAL_ALPN`] for the rendezvous server.
pub(crate) fn server_config_with_transport(alpn: &[u8]) -> Result<ServerConfig, NetError> {
    let mut cfg = ServerConfig::with_crypto(Arc::new(tls::server_config(alpn)?));
    cfg.transport_config(transport());
    Ok(cfg)
}

pub(crate) fn client_config_with_transport(alpn: &[u8]) -> Result<ClientConfig, NetError> {
    let mut cfg = ClientConfig::new(Arc::new(tls::client_config(alpn)?));
    cfg.transport_config(transport());
    Ok(cfg)
}

/// Host side: listen for clients.
pub fn server_endpoint(addr: SocketAddr) -> Result<Endpoint, NetError> {
    Ok(Endpoint::server(server_config_with_transport(ALPN)?, addr)?)
}

/// Client side: an endpoint on an ephemeral port.
pub fn client_endpoint() -> Result<Endpoint, NetError> {
    let bind: SocketAddr = "[::]:0".parse().expect("valid addr");
    let mut ep = Endpoint::client(bind)
        .or_else(|_| Endpoint::client("0.0.0.0:0".parse().expect("valid addr")))?;
    ep.set_default_client_config(client_config_with_transport(ALPN)?);
    Ok(ep)
}

pub async fn connect(endpoint: &Endpoint, addr: SocketAddr) -> Result<Connection, NetError> {
    Ok(endpoint.connect(addr, "zremote")?.await?)
}

/// Connect to a rendezvous server's signal port.
pub async fn connect_signal(endpoint: &Endpoint, addr: SocketAddr) -> Result<Connection, NetError> {
    let cfg = client_config_with_transport(SIGNAL_ALPN)?;
    Ok(endpoint.connect_with(cfg, addr, "zremote")?.await?)
}
