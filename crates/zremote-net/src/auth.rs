//! Session handshake: Hello → SPAKE2 (PIN) → key confirmation bound to the TLS session.
//!
//! ```text
//! client                                   host
//!   Hello ───────────────────────────────►
//!   ◄─────────────────────────────── Hello
//!   AuthStep(spake_c) ───────────────────►
//!   ◄──────────────────── AuthStep(spake_h)
//!   AuthStep(mac_c) ─────────────────────►   host checks mac_c (proves client knows PIN)
//!   ◄───────────────────── AuthStep(mac_h)   client checks mac_h (proves host knows PIN)
//!   ◄─────────────────────── AuthResult(Ok)
//! ```
//! `mac_x = HMAC(spake_key, role || tls_exporter)`. A man-in-the-middle has two different TLS
//! sessions, so the exporters differ and both MACs fail. The PIN never crosses the network and
//! SPAKE2 gives an attacker one guess per connection (rate-limited by [`AuthLimiter`]).

use std::net::IpAddr;
use std::time::{Duration, Instant};

use hmac::{Hmac, Mac};
use quinn::Connection;
use sha2::Sha256;
use spake2::{Ed25519Group, Identity, Password, Spake2};
use zremote_proto::message::AuthError;
use zremote_proto::{Control, PROTOCOL_VERSION};

use crate::{AuthLimiter, FramedRecv, FramedSend, NetError, priority};

const IDENTITY: &[u8] = b"zremote/1";
const EXPORTER_LABEL: &[u8] = b"EXPORTER-zremote-auth";
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);

/// The control channel after a successful handshake.
pub struct Authenticated {
    pub send: FramedSend<Control>,
    pub recv: FramedRecv<Control>,
    pub peer_name: String,
}

fn mac(key: &[u8], role: &[u8], exporter: &[u8]) -> Hmac<Sha256> {
    let mut m = <Hmac<Sha256>>::new_from_slice(key).expect("HMAC takes any key length");
    m.update(role);
    m.update(exporter);
    m
}

fn exporter(conn: &Connection) -> Result<[u8; 32], NetError> {
    let mut out = [0u8; 32];
    conn.export_keying_material(&mut out, EXPORTER_LABEL, b"")
        .map_err(|_| NetError::Protocol("TLS exporter unavailable".into()))?;
    Ok(out)
}

fn spake(pin: &str) -> (Spake2<Ed25519Group>, Vec<u8>) {
    Spake2::<Ed25519Group>::start_symmetric(
        &Password::new(pin.trim().as_bytes()),
        &Identity::new(IDENTITY),
    )
}

async fn expect_step(recv: &mut FramedRecv<Control>) -> Result<Vec<u8>, NetError> {
    match recv.recv().await? {
        Control::AuthStep(b) => Ok(b),
        Control::AuthResult(Err(e)) => Err(NetError::Auth(e)),
        other => Err(NetError::Protocol(format!(
            "expected AuthStep, got {other:?}"
        ))),
    }
}

async fn expect_hello(recv: &mut FramedRecv<Control>) -> Result<String, NetError> {
    match recv.recv().await? {
        Control::Hello { version, peer_name } if version == PROTOCOL_VERSION => Ok(peer_name),
        Control::Hello { .. } => Err(NetError::Auth(AuthError::VersionMismatch)),
        Control::AuthResult(Err(e)) => Err(NetError::Auth(e)),
        other => Err(NetError::Protocol(format!("expected Hello, got {other:?}"))),
    }
}

/// Tell the client why, and make sure it arrives before the connection is dropped.
async fn reject(send: &mut FramedSend<Control>, e: AuthError) {
    let _ = send.send(&Control::AuthResult(Err(e))).await;
    send.finish_and_flush(Duration::from_secs(1)).await;
}

async fn timeout<T>(f: impl Future<Output = Result<T, NetError>>) -> Result<T, NetError> {
    tokio::time::timeout(HANDSHAKE_TIMEOUT, f)
        .await
        .map_err(|_| NetError::Protocol("handshake timed out".into()))?
}

pub async fn client_handshake(
    conn: &Connection,
    pin: &str,
    name: &str,
) -> Result<Authenticated, NetError> {
    timeout(async {
        let (s, r) = conn.open_bi().await?;
        let _ = s.set_priority(priority::CONTROL);
        let (mut send, mut recv) = (FramedSend::new(s), FramedRecv::new(r));

        send.send(&Control::Hello {
            version: PROTOCOL_VERSION,
            peer_name: name.into(),
        })
        .await?;
        let peer_name = expect_hello(&mut recv).await?;

        let (state, msg) = spake(pin);
        send.send(&Control::AuthStep(msg)).await?;
        let theirs = expect_step(&mut recv).await?;
        // A malformed SPAKE message means the peer is not a real host. Never continue with an
        // empty key: anyone can compute HMAC("", …) and would pass the host check below.
        let key = state
            .finish(&theirs)
            .map_err(|_| NetError::HostNotAuthentic)?;
        let exp = exporter(conn)?;

        let mac_c = mac(&key, b"client", &exp).finalize().into_bytes().to_vec();
        send.send(&Control::AuthStep(mac_c)).await?;
        let mac_h = expect_step(&mut recv).await?;
        if mac(&key, b"host", &exp).verify_slice(&mac_h).is_err() {
            return Err(NetError::HostNotAuthentic);
        }
        match recv.recv().await? {
            Control::AuthResult(Ok(())) => Ok(Authenticated {
                send,
                recv,
                peer_name,
            }),
            Control::AuthResult(Err(e)) => Err(NetError::Auth(e)),
            other => Err(NetError::Protocol(format!(
                "expected AuthResult, got {other:?}"
            ))),
        }
    })
    .await
}

pub async fn host_handshake(
    conn: &Connection,
    pin: &str,
    name: &str,
    limiter: &AuthLimiter,
) -> Result<Authenticated, NetError> {
    let ip: IpAddr = conn.remote_address().ip();
    timeout(async {
        let (s, r) = conn.accept_bi().await?;
        let _ = s.set_priority(priority::CONTROL);
        let (mut send, mut recv) = (FramedSend::new(s), FramedRecv::new(r));

        let peer_name = match expect_hello(&mut recv).await {
            Ok(n) => n,
            Err(NetError::Auth(AuthError::VersionMismatch)) => {
                reject(&mut send, AuthError::VersionMismatch).await;
                return Err(NetError::Auth(AuthError::VersionMismatch));
            }
            Err(e) => return Err(e),
        };
        if let Err(secs) = limiter.check(ip, Instant::now()) {
            let e = AuthError::RateLimited {
                retry_after_s: secs,
            };
            reject(&mut send, e).await;
            return Err(NetError::Auth(e));
        }
        send.send(&Control::Hello {
            version: PROTOCOL_VERSION,
            peer_name: name.into(),
        })
        .await?;

        let theirs = expect_step(&mut recv).await?;
        let (state, msg) = spake(pin);
        send.send(&Control::AuthStep(msg)).await?;
        let key = state.finish(&theirs).unwrap_or_default();
        let exp = exporter(conn)?;

        let mac_c = expect_step(&mut recv).await?;
        if key.is_empty() || mac(&key, b"client", &exp).verify_slice(&mac_c).is_err() {
            limiter.failure(ip, Instant::now());
            reject(&mut send, AuthError::WrongPassword).await;
            return Err(NetError::Auth(AuthError::WrongPassword));
        }
        limiter.success(ip);
        let mac_h = mac(&key, b"host", &exp).finalize().into_bytes().to_vec();
        send.send(&Control::AuthStep(mac_h)).await?;
        send.send(&Control::AuthResult(Ok(()))).await?;
        Ok(Authenticated {
            send,
            recv,
            peer_name,
        })
    })
    .await
}
