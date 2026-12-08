//! H.264 via OpenH264 (CPU), tuned for screen content and low latency.

use openh264::OpenH264API;
use openh264::decoder::Decoder;
use openh264::encoder::{
    BitRate, Complexity, Encoder, EncoderConfig as OhConfig, FrameRate, FrameType,
    IntraFramePeriod, RateControlMode, UsageType, VuiConfig,
};
use openh264::formats::{YUVSlices, YUVSource};
use zremote_proto::RawFrame;

use crate::color::bgra_to_i420;
use crate::{CodecError, EncodedFrame, EncoderConfig, VideoDecoder, VideoEncoder, YuvFrame};

fn err(e: impl std::fmt::Display) -> CodecError {
    CodecError::Other(format!("openh264: {e}"))
}

pub struct OpenH264Encoder {
    encoder: Encoder,
    config: EncoderConfig,
    yuv: YuvFrame,
    /// Bitrate change requested; applied by recreating the encoder before the next frame.
    pending_bitrate: Option<u32>,
}

fn build(config: &EncoderConfig) -> Result<Encoder, CodecError> {
    let oh = OhConfig::new()
        .usage_type(UsageType::ScreenContentRealTime)
        .rate_control_mode(RateControlMode::Bitrate)
        .bitrate(BitRate::from_bps(config.bitrate_bps))
        .max_frame_rate(FrameRate::from_hz(config.fps as f32))
        // We drop frames ourselves *before* encoding; encoder-side skips just add jitter.
        .skip_frames(false)
        // No periodic keyframes (big bitrate spikes); the client asks when it needs one.
        .intra_frame_period(IntraFramePeriod::from_num_frames(0))
        .complexity(Complexity::Low)
        .vui(VuiConfig::bt709());
    Encoder::with_api_config(OpenH264API::from_source(), oh).map_err(err)
}

impl OpenH264Encoder {
    pub fn new(config: EncoderConfig) -> Result<Self, CodecError> {
        Ok(Self {
            encoder: build(&config)?,
            config,
            yuv: YuvFrame::default(),
            pending_bitrate: None,
        })
    }
}

impl VideoEncoder for OpenH264Encoder {
    fn name(&self) -> &'static str {
        "openh264"
    }

    fn encode(
        &mut self,
        frame: &RawFrame,
        force_keyframe: bool,
    ) -> Result<Option<EncodedFrame>, CodecError> {
        if let Some(bps) = self.pending_bitrate.take() {
            self.config.bitrate_bps = bps;
            self.encoder = build(&self.config)?; // new encoder starts with an IDR
        }
        bgra_to_i420(frame, &mut self.yuv)?;
        if force_keyframe {
            self.encoder.force_intra_frame();
        }
        let src = YUVSlices::new(
            (&self.yuv.y, &self.yuv.u, &self.yuv.v),
            (self.yuv.width as usize, self.yuv.height as usize),
            (self.yuv.y_stride, self.yuv.uv_stride, self.yuv.uv_stride),
        );
        let bs = self.encoder.encode(&src).map_err(err)?;
        let frame_type = bs.frame_type();
        if matches!(frame_type, FrameType::Skip | FrameType::Invalid) {
            return Ok(None);
        }
        let mut data = Vec::new();
        bs.write_vec(&mut data);
        if data.is_empty() {
            return Ok(None);
        }
        Ok(Some(EncodedFrame {
            data,
            keyframe: matches!(frame_type, FrameType::IDR | FrameType::I),
            capture_us: frame.capture_us,
        }))
    }

    fn set_bitrate(&mut self, bitrate_bps: u32) {
        if bitrate_bps != self.config.bitrate_bps {
            self.pending_bitrate = Some(bitrate_bps);
        }
    }
}

pub struct OpenH264Decoder {
    decoder: Decoder,
}

impl OpenH264Decoder {
    pub fn new() -> Result<Self, CodecError> {
        Ok(Self {
            decoder: Decoder::new().map_err(err)?,
        })
    }
}

impl VideoDecoder for OpenH264Decoder {
    fn name(&self) -> &'static str {
        "openh264"
    }

    fn decode(&mut self, data: &[u8], out: &mut YuvFrame) -> Result<bool, CodecError> {
        let Some(pic) = self.decoder.decode(data).map_err(err)? else {
            return Ok(false);
        };
        let (w, h) = pic.dimensions();
        let (ys, us, vs) = pic.strides();
        out.resize(w as u32, h as u32);
        copy_plane(pic.y(), ys, &mut out.y, w, h);
        let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
        copy_plane(pic.u(), us, &mut out.u, cw, ch);
        copy_plane(pic.v(), vs, &mut out.v, cw, ch);
        Ok(true)
    }
}

fn copy_plane(src: &[u8], src_stride: usize, dst: &mut [u8], w: usize, h: usize) {
    for row in 0..h {
        dst[row * w..][..w].copy_from_slice(&src[row * src_stride..][..w]);
    }
}
