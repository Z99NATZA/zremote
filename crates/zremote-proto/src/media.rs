//! Frame types shared by capture, codec and render.

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PixelFormat {
    /// 4 bytes per pixel, B G R A in memory. What DXGI and X11 give us natively.
    Bgra8,
}

impl PixelFormat {
    pub const fn bytes_per_pixel(self) -> usize {
        match self {
            PixelFormat::Bgra8 => 4,
        }
    }
}

/// An uncompressed frame, as produced by capture.
#[derive(Clone, Debug)]
pub struct RawFrame {
    pub width: u32,
    pub height: u32,
    /// Bytes per row; may be larger than `width * bytes_per_pixel` (padding).
    pub stride: usize,
    pub format: PixelFormat,
    pub data: Vec<u8>,
    /// Host monotonic clock, µs, at the moment the frame was captured.
    pub capture_us: u64,
}

impl RawFrame {
    /// Row `y` without padding.
    pub fn row(&self, y: u32) -> &[u8] {
        let start = y as usize * self.stride;
        &self.data[start..start + self.width as usize * self.format.bytes_per_pixel()]
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Codec {
    H264,
}

/// Sent in front of every encoded frame on the video channel.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VideoHeader {
    /// Increments by 1 per frame; a gap tells the client a frame was lost.
    pub seq: u64,
    pub capture_us: u64,
    /// Host monotonic clock, µs, when encoding finished.
    pub encoded_us: u64,
    pub width: u32,
    pub height: u32,
    pub keyframe: bool,
}
