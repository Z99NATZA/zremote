//! Finding a device by ID on the LAN: the client broadcasts a [`Discovery::Query`] to
//! [`crate::DISCOVERY_PORT`], every host whose ID is listed answers [`Discovery::Here`] to the
//! sender. Answers are not trusted: the session handshake still checks the device (PIN or key).

use serde::{Deserialize, Serialize};

/// First bytes of every discovery packet.
pub const MAGIC: [u8; 4] = *b"\x00ZD1";

/// Most IDs one query may ask about (keeps packets small).
pub const MAX_IDS: usize = 64;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Discovery {
    Query {
        ids: Vec<u64>,
    },
    /// "I am `id`, my host side listens on `port` at the address this came from."
    Here {
        id: u64,
        port: u16,
    },
}

pub fn encode(msg: &Discovery) -> Vec<u8> {
    let mut out = MAGIC.to_vec();
    out.extend(postcard::to_allocvec(msg).unwrap_or_default());
    out
}

pub fn decode(packet: &[u8]) -> Option<Discovery> {
    let msg: Discovery = postcard::from_bytes(packet.strip_prefix(&MAGIC)?).ok()?;
    match &msg {
        Discovery::Query { ids } if ids.len() > MAX_IDS => None,
        _ => Some(msg),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_and_limits() {
        let q = Discovery::Query { ids: vec![1, 2] };
        assert_eq!(decode(&encode(&q)), Some(q));
        let big = Discovery::Query {
            ids: vec![7; MAX_IDS + 1],
        };
        assert_eq!(decode(&encode(&big)), None);
        assert_eq!(decode(b"junk"), None);
    }
}
