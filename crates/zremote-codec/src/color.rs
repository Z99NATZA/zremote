//! Color conversion (SIMD via yuvutils-rs). BT.709 limited range on both sides.

use yuvutils_rs::{
    BufferStoreMut, YuvConversionMode, YuvPlanarImage, YuvPlanarImageMut, YuvRange,
    YuvStandardMatrix,
};
use zremote_proto::{PixelFormat, RawFrame};

use crate::{CodecError, YuvFrame};

const RANGE: YuvRange = YuvRange::Limited;
const MATRIX: YuvStandardMatrix = YuvStandardMatrix::Bt709;

fn err(e: impl std::fmt::Display) -> CodecError {
    CodecError::Other(format!("color: {e}"))
}

/// H.264 4:2:0 needs even dimensions; odd edges are cropped by one pixel.
pub fn even_size(width: u32, height: u32) -> (u32, u32) {
    (width & !1, height & !1)
}

/// BGRA frame → I420 into `out`, reusing its buffers.
pub fn bgra_to_i420(frame: &RawFrame, out: &mut YuvFrame) -> Result<(), CodecError> {
    let PixelFormat::Bgra8 = frame.format;
    let (w, h) = even_size(frame.width, frame.height);
    if w == 0 || h == 0 {
        return Err(err("empty frame"));
    }
    out.resize(w, h);
    let mut img = YuvPlanarImageMut {
        y_plane: BufferStoreMut::Borrowed(&mut out.y),
        y_stride: out.y_stride as u32,
        u_plane: BufferStoreMut::Borrowed(&mut out.u),
        u_stride: out.uv_stride as u32,
        v_plane: BufferStoreMut::Borrowed(&mut out.v),
        v_stride: out.uv_stride as u32,
        width: w,
        height: h,
    };
    yuvutils_rs::bgra_to_yuv420(
        &mut img,
        &frame.data,
        frame.stride as u32,
        RANGE,
        MATRIX,
        YuvConversionMode::Balanced,
    )
    .map_err(err)
}

/// I420 → RGBA (tightly packed, `width * 4` per row). `out` is resized as needed.
pub fn i420_to_rgba(frame: &YuvFrame, out: &mut Vec<u8>) -> Result<(), CodecError> {
    out.resize(frame.width as usize * frame.height as usize * 4, 0);
    let img = YuvPlanarImage {
        y_plane: &frame.y,
        y_stride: frame.y_stride as u32,
        u_plane: &frame.u,
        u_stride: frame.uv_stride as u32,
        v_plane: &frame.v,
        v_stride: frame.uv_stride as u32,
        width: frame.width,
        height: frame.height,
    };
    yuvutils_rs::yuv420_to_rgba(&img, out, frame.width * 4, RANGE, MATRIX).map_err(err)
}

impl YuvFrame {
    /// Make room for a `width` x `height` I420 picture (tight strides). Keeps allocations.
    pub fn resize(&mut self, width: u32, height: u32) {
        let (w, h) = (width as usize, height as usize);
        let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
        self.width = width;
        self.height = height;
        self.y_stride = w;
        self.uv_stride = cw;
        self.y.resize(w * h, 0);
        self.u.resize(cw * ch, 0);
        self.v.resize(cw * ch, 0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid(w: u32, h: u32, bgra: [u8; 4]) -> RawFrame {
        RawFrame {
            width: w,
            height: h,
            stride: w as usize * 4,
            format: PixelFormat::Bgra8,
            data: bgra.repeat((w * h) as usize),
            capture_us: 0,
        }
    }

    #[test]
    fn roundtrip_keeps_colors_close() {
        for bgra in [
            [0, 0, 255, 255],
            [255, 0, 0, 255],
            [30, 200, 90, 255],
            [255, 255, 255, 255],
        ] {
            let f = solid(65, 33, bgra); // odd → cropped to 64x32
            let mut yuv = YuvFrame::default();
            bgra_to_i420(&f, &mut yuv).unwrap();
            assert_eq!((yuv.width, yuv.height), (64, 32));
            let mut rgba = Vec::new();
            i420_to_rgba(&yuv, &mut rgba).unwrap();
            let px = &rgba[(10 * 64 + 10) * 4..][..4];
            let want = [bgra[2], bgra[1], bgra[0]];
            for c in 0..3 {
                assert!(
                    (i16::from(px[c]) - i16::from(want[c])).abs() <= 4,
                    "{bgra:?} → {px:?}"
                );
            }
        }
    }
}
