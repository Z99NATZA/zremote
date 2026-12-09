//! Session handshake. Both sides first exchange `Hello` (name + device ID + device key), then
//! authenticate in one of two ways, chosen by the client:
//!
//! ```text
//! PIN (first contact)                          Key (remembered device)
//!   AuthStep(spake_c) ──►                        host: is this device trusted? else NotTrusted
//!   ◄── AuthStep(spake_h)
//!   AuthStep(mac_c) ──►   host checks PIN
//!   ◄── AuthStep(mac_h)   client checks host
//! then, in both modes:
//!   ◄── AuthStep(sig_h)   client checks the host owns its device key
//!   AuthStep(sig_c) ──►   host checks the client owns its device key
//!   ◄── AuthResult(Ok)
//! ```
//! The client always waits for the host before its next step, so a refusal (`AuthResult(Err)`)
//! arrives while the client is reading, never while it is writing.
//!
//! `mac_x = HMAC(spake_key, role || tls_exporter)`, `sig_x = Ed25519(label || role ||
//! tls_exporter)`. A man-in-the-middle has two different TLS sessions, so the exporters differ
//! and every MAC and signature fails. The PIN never crosses the network, and SPAKE2 gives an
//! attacker one guess per connection (rate-limited by [`AuthLimiter`]).
//!
//! The PIN round proves the keys in `Hello` belong to whoever knew (or showed) the PIN, so
//! afterwards both sides can remember each other's key and skip the PIN next time.

use std::net::IpAddr;
use std::time::{Duration, Instant};

use hmac::{Hmac, Mac};
use quinn::Connection;
use sha2::Sha256;
use spake2::{Ed25519Group, Identity as SpakeId, Password, Spake2};
use zremote_proto::message::AuthError;
use zremote_proto::{AuthMode, Control, DeviceInfo, PROTOCOL_VERSION};

use crate::device::{Identity, Trust, verify};
use crate::{AuthLimiter, FramedRecv, FramedSend, NetError, priority};

const SPAKE_IDENTITY: &[u8] = b"zremote/2";
const EXPORTER_LABEL: &[u8] = b"EXPORTER-zremote-auth";
const SIGN_LABEL: &[u8] = b"zremote/2 device key ";
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);

/// The control channel after a successful handshake.
pub struct Authenticated {
    pub send: FramedSend<Control>,
    pub recv: FramedRecv<Control>,
    pub peer_name: String,
    pub peer: DeviceInfo,
    /// Authenticated with the PIN (first contact) rather than a remembered key.
    pub by_pin: bool,
}

/// This side of the handshake.
#[derive(Clone, Copy)]
pub struct Me<'a> {
    pub name: &'a str,
    pub identity: &'a Identity,
    /// Port our host side listens on (so the peer can connect back).
    pub port: u16,
}

impl Me<'_> {
    fn hello(&self, auth: AuthMode) -> Control {
        Control::Hello {
            version: PROTOCOL_VERSION,
            peer_name: self.name.into(),
            device: self.identity.info(self.port),
            auth,
        }
    }
}

/// How the client proves itself.
#[derive(Clone, Debug)]
pub enum ClientAuth {
    Pin(String),
    /// Remembered device: the host must present this key.
    Key([u8; 32]),
}

fn mac(key: &[u8], role: &[u8], exporter: &[u8]) -> Hmac<Sha256> {
    let mut m = <Hmac<Sha256>>::new_from_slice(key).expect("HMAC takes any key length");
    m.update(role);
    m.update(exporter);
    m
}

fn signed_message(role: &[u8], exporter: &[u8]) -> Vec<u8> {
    [SIGN_LABEL, role, exporter].concat()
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
        &SpakeId::new(SPAKE_IDENTITY),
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

async fn expect_hello(
    recv: &mut FramedRecv<Control>,
) -> Result<(String, DeviceInfo, AuthMode), NetError> {
    match recv.recv().await? {
        Control::Hello {
            version,
            peer_name,
            device,
            auth,
        } if version == PROTOCOL_VERSION => Ok((peer_name, device, auth)),
        Control::Hello { .. } => Err(NetError::Auth(AuthError::VersionMismatch)),
        Control::AuthResult(Err(e)) => Err(NetError::Auth(e)),
        other => Err(NetError::Protocol(format!("expected Hello, got {other:?}"))),
    }
}

/// Tell the client why, and make sure it arrives before the connection is dropped.
async fn reject(send: &mut FramedSend<Control>, e: AuthError) -> NetError {
    let _ = send.send(&Control::AuthResult(Err(e))).await;
    send.finish_and_flush(Duration::from_secs(1)).await;
    NetError::Auth(e)
}

async fn timeout<T>(f: impl Future<Output = Result<T, NetError>>) -> Result<T, NetError> {
    tokio::time::timeout(HANDSHAKE_TIMEOUT, f)
        .await
        .map_err(|_| NetError::Protocol("handshake timed out".into()))?
}

/// `expect_id`: the device ID the user asked for (connecting by ID); a host with another ID
/// is the wrong device ([`NetError::WrongDevice`], try the next address).
pub async fn client_handshake(
    conn: &Connection,
    me: Me<'_>,
    auth: &ClientAuth,
    expect_id: Option<u64>,
) -> Result<Authenticated, NetError> {
    timeout(async {
        let (s, r) = conn.open_bi().await?;
        let _ = s.set_priority(priority::CONTROL);
        let (mut send, mut recv) = (FramedSend::new(s), FramedRecv::new(r));

        let mode = match auth {
            ClientAuth::Pin(_) => AuthMode::Pin,
            ClientAuth::Key(_) => AuthMode::Key,
        };
        send.send(&me.hello(mode)).await?;
        let (peer_name, peer, _) = expect_hello(&mut recv).await?;
        if expect_id.is_some_and(|id| id != peer.id)
            || matches!(auth, ClientAuth::Key(k) if *k != peer.key)
        {
            return Err(NetError::WrongDevice);
        }
        let exp = exporter(conn)?;

        if let ClientAuth::Pin(pin) = auth {
            let (state, msg) = spake(pin);
            send.send(&Control::AuthStep(msg)).await?;
            let theirs = expect_step(&mut recv).await?;
            // A malformed SPAKE message means the peer is not a real host. Never continue with
            // an empty key: anyone can compute HMAC("", …) and would pass the host check below.
            let key = state
                .finish(&theirs)
                .map_err(|_| NetError::HostNotAuthentic)?;
            let mac_c = mac(&key, b"client", &exp).finalize().into_bytes().to_vec();
            send.send(&Control::AuthStep(mac_c)).await?;
            let mac_h = expect_step(&mut recv).await?;
            if mac(&key, b"host", &exp).verify_slice(&mac_h).is_err() {
                return Err(NetError::HostNotAuthentic);
            }
        }

        let sig_h = expect_step(&mut recv).await?;
        if !verify(&peer.key, &signed_message(b"host", &exp), &sig_h) {
            return Err(NetError::HostNotAuthentic);
        }
        let sig_c = me.identity.sign(&signed_message(b"client", &exp));
        send.send(&Control::AuthStep(sig_c)).await?;
        match recv.recv().await? {
            Control::AuthResult(Ok(())) => Ok(Authenticated {
                send,
                recv,
                peer_name,
                peer,
                by_pin: mode == AuthMode::Pin,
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
    me: Me<'_>,
    pin: &str,
    trust: &dyn Trust,
    limiter: &AuthLimiter,
) -> Result<Authenticated, NetError> {
    let ip: IpAddr = conn.remote_address().ip();
    timeout(async {
        let (s, r) = conn.accept_bi().await?;
        let _ = s.set_priority(priority::CONTROL);
        let (mut send, mut recv) = (FramedSend::new(s), FramedRecv::new(r));

        let (peer_name, peer, mode) = match expect_hello(&mut recv).await {
            Ok(h) => h,
            Err(NetError::Auth(AuthError::VersionMismatch)) => {
                return Err(reject(&mut send, AuthError::VersionMismatch).await);
            }
            Err(e) => return Err(e),
        };
        // PIN guessing (from anyone) must not lock out remembered devices: they skip the
        // limiter. A bad signature from them still counts as a failure below.
        let remembered = mode == AuthMode::Key && trust.allows(&peer);
        if !remembered && let Err(secs) = limiter.check(ip, Instant::now()) {
            let e = AuthError::RateLimited {
                retry_after_s: secs,
            };
            return Err(reject(&mut send, e).await);
        }
        send.send(&me.hello(mode)).await?;
        let exp = exporter(conn)?;

        match mode {
            AuthMode::Pin => {
                let theirs = expect_step(&mut recv).await?;
                let (state, msg) = spake(pin);
                send.send(&Control::AuthStep(msg)).await?;
                let key = state.finish(&theirs).unwrap_or_default();
                let mac_c = expect_step(&mut recv).await?;
                if key.is_empty() || mac(&key, b"client", &exp).verify_slice(&mac_c).is_err() {
                    limiter.failure(ip, Instant::now());
                    return Err(reject(&mut send, AuthError::WrongPassword).await);
                }
                let mac_h = mac(&key, b"host", &exp).finalize().into_bytes().to_vec();
                send.send(&Control::AuthStep(mac_h)).await?;
            }
            AuthMode::Key => {
                if !remembered {
                    return Err(reject(&mut send, AuthError::NotTrusted).await);
                }
            }
        }

        let sig_h = me.identity.sign(&signed_message(b"host", &exp));
        send.send(&Control::AuthStep(sig_h)).await?;
        let sig_c = expect_step(&mut recv).await?;
        if !verify(&peer.key, &signed_message(b"client", &exp), &sig_c) {
            limiter.failure(ip, Instant::now());
            return Err(reject(&mut send, AuthError::NotTrusted).await);
        }
        limiter.success(ip);
        send.send(&Control::AuthResult(Ok(()))).await?;
        Ok(Authenticated {
            send,
            recv,
            peer_name,
            peer,
            by_pin: mode == AuthMode::Pin,
        })
    })
    .await
}
