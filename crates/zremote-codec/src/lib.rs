//! Video codec traits. Implementations: openh264 (CPU) now; NVENC / QSV / AMF / VA-API later,
//! loaded at runtime so the binary does not grow and machines without a GPU still work.

pub mod color;
mod h264;

pub use h264::{OpenH264Decoder, OpenH264Encoder};
use zremote_proto::RawFrame;

#[derive(Debug, thiserror::Error)]
pub enum CodecError {
    #[error("no encoder available")]
    Unavailable,
    #[error("{0}")]
    Other(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EncoderConfig {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bitrate_bps: u32,
}

impl EncoderConfig {
    /// Reasonable starting bitrate for desktop content at this size/fps.
    pub fn for_screen(width: u32, height: u32, fps: u32) -> Self {
        // ~0.06 bits per pixel per frame: 1080p30 ≈ 3.7 Mbps.
        let bps = (f64::from(width) * f64::from(height) * f64::from(fps) * 0.06) as u32;
        Self {
            width,
            height,
            fps,
            bitrate_bps: bps.clamp(500_000, 20_000_000),
        }
    }
}

#[derive(Clone, Debug)]
pub struct EncodedFrame {
    /// H.264 Annex B bitstream.
    pub data: Vec<u8>,
    pub keyframe: bool,
    pub capture_us: u64,
}

/// Low-latency encoder: every input frame produces output immediately
/// (no B-frames, no lookahead).
pub trait VideoEncoder: Send {
    fn name(&self) -> &'static str;

    /// `Ok(None)` when the encoder decided to skip this frame (rate control).
    fn encode(
        &mut self,
        frame: &RawFrame,
        force_keyframe: bool,
    ) -> Result<Option<EncodedFrame>, CodecError>;

    /// Adaptive bitrate: called when network conditions change.
    fn set_bitrate(&mut self, bitrate_bps: u32);

    fn bitrate(&self) -> u32;
}

/// Decoded picture as YUV 4:2:0 planes.
#[derive(Clone, Debug, Default)]
pub struct YuvFrame {
    pub width: u32,
    pub height: u32,
    pub y: Vec<u8>,
    pub u: Vec<u8>,
    pub v: Vec<u8>,
    pub y_stride: usize,
    pub uv_stride: usize,
}

pub trait VideoDecoder: Send {
    fn name(&self) -> &'static str;

    /// Decode one access unit into `out` (reusing its buffers).
    /// Returns `false` when no picture came out yet.
    fn decode(&mut self, data: &[u8], out: &mut YuvFrame) -> Result<bool, CodecError>;
}

/// Best available encoder. Hardware encoders will be tried first once they exist.
pub fn open_encoder(config: EncoderConfig) -> Result<Box<dyn VideoEncoder>, CodecError> {
    Ok(Box::new(OpenH264Encoder::new(config)?))
}

pub fn open_decoder() -> Result<Box<dyn VideoDecoder>, CodecError> {
    Ok(Box::new(OpenH264Decoder::new()?))
}
