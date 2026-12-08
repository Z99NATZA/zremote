//! H.264 via OpenH264 (CPU), tuned for screen content and low latency.

use openh264::decoder::Decoder;
use openh264::encoder::{
    BitRate, Complexity, Encoder, EncoderConfig as OhConfig, FrameRate, FrameType,
    IntraFramePeriod, RateControlMode, UsageType, VuiConfig,
};
use openh264::formats::{YUVSlices, YUVSource};
use openh264::{OpenH264API, Timestamp};
use openh264_sys2::{ENCODER_OPTION_BITRATE, SBitrateInfo, SPATIAL_LAYER_ALL};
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
    /// The encoder only accepts runtime options after its first frame.
    started: bool,
}

fn build(config: &EncoderConfig) -> Result<Encoder, CodecError> {
    let oh = OhConfig::new()
        .usage_type(UsageType::ScreenContentRealTime)
        .rate_control_mode(RateControlMode::Bitrate)
        .bitrate(BitRate::from_bps(config.bitrate_bps))
        .max_frame_rate(FrameRate::from_hz(config.fps as f32))
        // No frame skipping: a skipped frame is a visible stutter. Rate control still lowers
        // quality (QP) when the host lowers the bitrate at runtime; frames may overshoot a bit.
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
            started: false,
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
        bgra_to_i420(frame, &mut self.yuv)?;
        if force_keyframe {
            self.encoder.force_intra_frame();
        }
        let src = YUVSlices::new(
            (&self.yuv.y, &self.yuv.u, &self.yuv.v),
            (self.yuv.width as usize, self.yuv.height as usize),
            (self.yuv.y_stride, self.yuv.uv_stride, self.yuv.uv_stride),
        );
        // Real timestamps: rate control budgets bits per elapsed time, not per call.
        let ts = Timestamp::from_millis(frame.capture_us / 1000);
        let bs = self.encoder.encode_at(&src, ts).map_err(err)?;
        self.started = true;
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

    /// Takes effect on the next frame, without a keyframe. Cannot exceed the starting bitrate
    /// (openh264 caps it at the configured maximum).
    fn set_bitrate(&mut self, bitrate_bps: u32) {
        if bitrate_bps == self.config.bitrate_bps {
            return;
        }
        if !self.started {
            // Nothing encoded yet: just start over with the new target.
            let cfg = EncoderConfig {
                bitrate_bps,
                ..self.config
            };
            if let Ok(e) = build(&cfg) {
                self.encoder = e;
                self.config = cfg;
            }
            return;
        }
        let mut info = SBitrateInfo {
            iLayer: SPATIAL_LAYER_ALL,
            iBitrate: bitrate_bps.min(i32::MAX as u32) as i32,
        };
        // SAFETY: ENCODER_OPTION_BITRATE takes a pointer to SBitrateInfo, valid for the call.
        let rc = unsafe {
            self.encoder
                .raw_api()
                .set_option(ENCODER_OPTION_BITRATE, (&raw mut info).cast())
        };
        if rc == 0 {
            self.config.bitrate_bps = bitrate_bps;
        } else {
            tracing::debug!(rc, "openh264 rejected bitrate {bitrate_bps}");
        }
    }

    fn bitrate(&self) -> u32 {
        self.config.bitrate_bps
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
