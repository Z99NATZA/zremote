//! Length-prefixed messages on QUIC streams (format in `zremote_proto::wire`).

use std::marker::PhantomData;

use quinn::{RecvStream, SendStream};
use serde::{Serialize, de::DeserializeOwned};
use zremote_proto::VideoHeader;
use zremote_proto::wire::{self, MAX_CONTROL_LEN, MAX_VIDEO_LEN};

use crate::NetError;

pub struct FramedSend<T> {
    stream: SendStream,
    buf: Vec<u8>,
    _t: PhantomData<fn(T)>,
}

impl<T: Serialize> FramedSend<T> {
    pub fn new(stream: SendStream) -> Self {
        Self {
            stream,
            buf: Vec::new(),
            _t: PhantomData,
        }
    }

    pub async fn send(&mut self, msg: &T) -> Result<(), NetError> {
        self.buf.clear();
        wire::encode(msg, &mut self.buf)?;
        self.stream.write_all(&self.buf).await?;
        Ok(())
    }

    /// Several messages in one write (e.g. a batch of input events).
    pub async fn send_all(&mut self, msgs: &[T]) -> Result<(), NetError> {
        self.buf.clear();
        for m in msgs {
            wire::encode(m, &mut self.buf)?;
        }
        self.stream.write_all(&self.buf).await?;
        Ok(())
    }

    pub fn stream(&self) -> &SendStream {
        &self.stream
    }

    pub fn finish(&mut self) {
        let _ = self.stream.finish();
    }

    /// Finish and wait (bounded) until the peer acknowledged everything we sent.
    /// Use before closing the connection, or the last messages may never arrive.
    pub async fn finish_and_flush(&mut self, max_wait: std::time::Duration) {
        let _ = self.stream.finish();
        let _ = tokio::time::timeout(max_wait, self.stream.stopped()).await;
    }
}

pub struct FramedRecv<T> {
    stream: RecvStream,
    buf: Vec<u8>,
    _t: PhantomData<fn() -> T>,
}

impl<T: DeserializeOwned> FramedRecv<T> {
    pub fn new(stream: RecvStream) -> Self {
        Self {
            stream,
            buf: Vec::new(),
            _t: PhantomData,
        }
    }

    /// Next message; `Err(NetError::Closed)` when the peer finished the stream.
    pub async fn recv(&mut self) -> Result<T, NetError> {
        read_frame(&mut self.stream, &mut self.buf, MAX_CONTROL_LEN).await?;
        let (msg, _) = wire::decode(&self.buf)?.ok_or(NetError::Closed)?;
        Ok(msg)
    }
}

pub struct VideoSend {
    stream: SendStream,
    buf: Vec<u8>,
}

impl VideoSend {
    pub fn new(stream: SendStream) -> Self {
        let _ = stream.set_priority(crate::priority::VIDEO);
        Self {
            stream,
            buf: Vec::new(),
        }
    }

    pub async fn send(&mut self, header: &VideoHeader, payload: &[u8]) -> Result<(), NetError> {
        self.buf.clear();
        wire::encode_video(header, payload, &mut self.buf)?;
        self.stream.write_all(&self.buf).await?;
        Ok(())
    }
}

pub struct VideoRecv {
    stream: RecvStream,
    buf: Vec<u8>,
}

impl VideoRecv {
    pub fn new(stream: RecvStream) -> Self {
        Self {
            stream,
            buf: Vec::new(),
        }
    }

    /// Next frame. The payload is copied into `payload` (reused buffer).
    pub async fn recv(&mut self, payload: &mut Vec<u8>) -> Result<VideoHeader, NetError> {
        read_frame(&mut self.stream, &mut self.buf, MAX_VIDEO_LEN).await?;
        let f = wire::decode_video(&self.buf)?.ok_or(NetError::Closed)?;
        payload.clear();
        payload.extend_from_slice(f.payload);
        Ok(f.header)
    }
}

/// Read one `[len][body]` frame into `buf` (prefix included).
async fn read_frame(
    stream: &mut RecvStream,
    buf: &mut Vec<u8>,
    max: usize,
) -> Result<(), NetError> {
    buf.clear();
    buf.resize(4, 0);
    match stream.read_exact(&mut buf[..4]).await {
        Ok(()) => {}
        Err(quinn::ReadExactError::FinishedEarly(_)) => return Err(NetError::Closed),
        Err(e) => return Err(e.into()),
    }
    let len = wire::frame_len(buf, max)?.ok_or(NetError::Closed)?;
    buf.resize(4 + len, 0);
    match stream.read_exact(&mut buf[4..]).await {
        Ok(()) => Ok(()),
        Err(quinn::ReadExactError::FinishedEarly(_)) => Err(NetError::Closed),
        Err(e) => Err(e.into()),
    }
}
