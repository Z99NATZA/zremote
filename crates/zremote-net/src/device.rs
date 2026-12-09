//! This machine's permanent identity, and what a host needs to know about trusted peers.
//!
//! One 32-byte secret, kept on disk by the app, gives:
//! - the device key (Ed25519, the secret is the seed): proves "I am the same machine as last
//!   time" to remembered peers;
//! - the server token (hash of the secret): proves ownership of the ID to the rendezvous
//!   server. The server never sees the secret, so it cannot impersonate the device.

use std::net::SocketAddr;

use ring::signature::{ED25519, Ed25519KeyPair, KeyPair, UnparsedPublicKey};
use sha2::Digest;
use zremote_proto::DeviceInfo;

/// Stable identity of this machine.
#[derive(Clone, PartialEq, Eq)]
pub struct Identity {
    /// 9-digit ID others type to reach us.
    pub id: u64,
    pub secret: [u8; 32],
}

impl std::fmt::Debug for Identity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Identity").field("id", &self.id).finish()
    }
}

impl Identity {
    pub fn random() -> Self {
        let mut secret = [0u8; 32];
        let _ = getrandom::fill(&mut secret);
        Self {
            id: random_id(),
            secret,
        }
    }

    fn keypair(&self) -> Ed25519KeyPair {
        Ed25519KeyPair::from_seed_unchecked(&self.secret).expect("any 32 bytes are a valid seed")
    }

    /// Ed25519 public key.
    pub fn public_key(&self) -> [u8; 32] {
        let mut out = [0u8; 32];
        out.copy_from_slice(self.keypair().public_key().as_ref());
        out
    }

    pub fn sign(&self, msg: &[u8]) -> Vec<u8> {
        self.keypair().sign(msg).as_ref().to_vec()
    }

    /// What we send to the rendezvous server to own our ID.
    pub fn server_token(&self) -> [u8; 32] {
        let mut h = sha2::Sha256::new();
        h.update(b"zremote/server-token");
        h.update(self.secret);
        h.finalize().into()
    }

    pub fn info(&self, port: u16) -> DeviceInfo {
        DeviceInfo {
            id: self.id,
            key: self.public_key(),
            port,
        }
    }
}

pub fn verify(key: &[u8; 32], msg: &[u8], sig: &[u8]) -> bool {
    UnparsedPublicKey::new(&ED25519, key)
        .verify(msg, sig)
        .is_ok()
}

/// A random 9-digit ID.
pub fn random_id() -> u64 {
    100_000_000 + u64::from(getrandom::u32().unwrap_or(42)) % 900_000_000
}

/// The host's list of remembered devices (kept by the app).
pub trait Trust: Send + Sync {
    /// May this device connect without a PIN?
    fn allows(&self, peer: &DeviceInfo) -> bool;
    /// A device authenticated. `grant` = it used our PIN, so from now on it may connect
    /// without one. `addr` = where its host side can be reached (None if only via server).
    fn remember(&self, peer: &DeviceInfo, name: &str, addr: Option<SocketAddr>, grant: bool);
}

/// Trusts nobody, remembers nothing (tests, one-off sessions).
pub struct NoTrust;

impl Trust for NoTrust {
    fn allows(&self, _: &DeviceInfo) -> bool {
        false
    }
    fn remember(&self, _: &DeviceInfo, _: &str, _: Option<SocketAddr>, _: bool) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sign_verify_and_token() {
        let a = Identity::random();
        let b = Identity::random();
        let sig = a.sign(b"hello");
        assert!(verify(&a.public_key(), b"hello", &sig));
        assert!(!verify(&b.public_key(), b"hello", &sig));
        assert!(!verify(&a.public_key(), b"hellO", &sig));
        assert_ne!(a.server_token(), a.secret);
        assert!((100_000_000..1_000_000_000).contains(&a.id));
    }
}
