//! Framing on byte streams.
//!
//! Every message is `[len: u32 LE][body]`.
//! - Control / input body: postcard-encoded message.
//! - Video body: `[header_len: u16 LE][postcard VideoHeader][H.264 payload]`. The payload is
//!   copied as-is (no per-byte serde work).

use serde::{Serialize, de::DeserializeOwned};

use crate::media::VideoHeader;

/// Largest control/input message we accept. Anything bigger is a bug or an attack.
pub const MAX_CONTROL_LEN: usize = 64 * 1024;
/// Largest video frame we accept (a 4K keyframe at high quality fits comfortably).
pub const MAX_VIDEO_LEN: usize = 16 * 1024 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum WireError {
    #[error("message too large: {len} > {max}")]
    TooLarge { len: usize, max: usize },
    #[error("malformed message: {0}")]
    Malformed(#[from] postcard::Error),
    #[error("truncated video frame")]
    Truncated,
}

/// Append one framed message to `out`.
pub fn encode<T: Serialize>(msg: &T, out: &mut Vec<u8>) -> Result<(), WireError> {
    let start = out.len();
    out.extend_from_slice(&[0; 4]);
    let body = postcard::to_extend(msg, std::mem::take(out))?;
    *out = body;
    finish_len(out, start, MAX_CONTROL_LEN)
}

/// Try to take one message from the front of `buf`.
/// Returns `Ok(None)` if more bytes are needed, otherwise the message and bytes consumed.
pub fn decode<T: DeserializeOwned>(buf: &[u8]) -> Result<Option<(T, usize)>, WireError> {
    let Some(body) = split_frame(buf, MAX_CONTROL_LEN)? else {
        return Ok(None);
    };
    Ok(Some((postcard::from_bytes(body)?, 4 + body.len())))
}

/// Append one framed video frame to `out`.
pub fn encode_video(
    header: &VideoHeader,
    payload: &[u8],
    out: &mut Vec<u8>,
) -> Result<(), WireError> {
    let start = out.len();
    out.extend_from_slice(&[0; 6]);
    let mut v = postcard::to_extend(header, std::mem::take(out))?;
    let header_len = (v.len() - start - 6) as u16;
    v[start + 4..start + 6].copy_from_slice(&header_len.to_le_bytes());
    v.extend_from_slice(payload);
    *out = v;
    finish_len(out, start, MAX_VIDEO_LEN)
}

/// A decoded video frame; `payload` borrows from the input buffer.
#[derive(Debug)]
pub struct VideoFrame<'a> {
    pub header: VideoHeader,
    pub payload: &'a [u8],
    /// Bytes consumed from the input buffer.
    pub consumed: usize,
}

/// Like [`decode`] for video frames.
pub fn decode_video(buf: &[u8]) -> Result<Option<VideoFrame<'_>>, WireError> {
    let Some(body) = split_frame(buf, MAX_VIDEO_LEN)? else {
        return Ok(None);
    };
    let header_len = u16::from_le_bytes(
        body.get(..2)
            .ok_or(WireError::Truncated)?
            .try_into()
            .unwrap(),
    ) as usize;
    let header_bytes = body.get(2..2 + header_len).ok_or(WireError::Truncated)?;
    let header = postcard::from_bytes(header_bytes)?;
    Ok(Some(VideoFrame {
        header,
        payload: &body[2 + header_len..],
        consumed: 4 + body.len(),
    }))
}

/// Read the length prefix of the frame at the front of `buf`, if complete.
pub fn frame_len(buf: &[u8], max: usize) -> Result<Option<usize>, WireError> {
    let Some(len) = buf.get(..4) else {
        return Ok(None);
    };
    let len = u32::from_le_bytes(len.try_into().unwrap()) as usize;
    if len > max {
        return Err(WireError::TooLarge { len, max });
    }
    Ok(Some(len))
}

fn split_frame(buf: &[u8], max: usize) -> Result<Option<&[u8]>, WireError> {
    let Some(len) = frame_len(buf, max)? else {
        return Ok(None);
    };
    Ok(buf.get(4..4 + len))
}

fn finish_len(out: &mut Vec<u8>, start: usize, max: usize) -> Result<(), WireError> {
    let len = out.len() - start - 4;
    if len > max {
        out.truncate(start);
        return Err(WireError::TooLarge { len, max });
    }
    out[start..start + 4].copy_from_slice(&(len as u32).to_le_bytes());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Control, InputEvent, KeyCode, NormPos};

    #[test]
    fn control_roundtrip_and_partial_reads() {
        let msgs = vec![
            Control::Hello {
                version: 2,
                peer_name: "ทดสอบ".into(),
                device: crate::DeviceInfo {
                    id: 123_456_789,
                    key: [9; 32],
                    port: 21118,
                },
                auth: crate::AuthMode::Key,
            },
            Control::Ping { client_us: 42 },
            Control::RequestKeyframe,
        ];
        let mut buf = Vec::new();
        for m in &msgs {
            encode(m, &mut buf).unwrap();
        }
        // Every prefix shorter than the first frame must ask for more bytes.
        let (_, first_len) = decode::<Control>(&buf).unwrap().unwrap();
        for cut in 0..first_len {
            assert!(decode::<Control>(&buf[..cut]).unwrap().is_none());
        }
        let mut rest = &buf[..];
        let mut got = Vec::new();
        while let Some((m, n)) = decode::<Control>(rest).unwrap() {
            got.push(m);
            rest = &rest[n..];
        }
        assert_eq!(got, msgs);
        assert!(rest.is_empty());
    }

    #[test]
    fn input_events_are_small() {
        let mut buf = Vec::new();
        encode(
            &InputEvent::MouseMove(NormPos { x: 40000, y: 20000 }),
            &mut buf,
        )
        .unwrap();
        assert!(buf.len() <= 12, "mouse move is {} bytes", buf.len());
        buf.clear();
        encode(
            &InputEvent::Key {
                code: KeyCode::A,
                pressed: true,
            },
            &mut buf,
        )
        .unwrap();
        assert!(buf.len() <= 8, "key event is {} bytes", buf.len());
    }

    #[test]
    fn video_roundtrip() {
        let h = VideoHeader {
            seq: 7,
            capture_us: 1_000,
            encoded_us: 1_500,
            width: 1920,
            height: 1080,
            keyframe: true,
        };
        let payload: Vec<u8> = (0..5000u32).map(|i| i as u8).collect();
        let mut buf = vec![9, 9]; // existing data must be preserved
        encode_video(&h, &payload, &mut buf).unwrap();
        let f = decode_video(&buf[2..]).unwrap().unwrap();
        assert_eq!(f.header, h);
        assert_eq!(f.payload, &payload[..]);
        assert_eq!(f.consumed, buf.len() - 2);
        assert_eq!(&buf[..2], &[9, 9]);
    }

    #[test]
    fn rejects_oversized_length_prefix() {
        let buf = (MAX_CONTROL_LEN as u32 + 1).to_le_bytes();
        assert!(matches!(
            decode::<Control>(&buf),
            Err(WireError::TooLarge { .. })
        ));
    }
}
