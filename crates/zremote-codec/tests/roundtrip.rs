//! Encode → decode a moving 1080p scene; report per-frame timings.

use std::time::{Duration, Instant};

use zremote_codec::{EncoderConfig, YuvFrame, color, open_decoder, open_encoder};
use zremote_proto::{PixelFormat, RawFrame};

/// Desktop-like scene: flat background, a "window" and a block of "text" that moves.
fn scene(w: u32, h: u32, t: u32) -> RawFrame {
    let mut data = vec![0u8; (w * h * 4) as usize];
    for y in 0..h {
        for x in 0..w {
            let i = ((y * w + x) * 4) as usize;
            let mut px = [235, 225, 215, 255]; // light background
            if (200..900).contains(&x) && (150..800).contains(&y) {
                px = [255, 255, 255, 255]; // window
                let tx = x.wrapping_add(t * 7) % 9;
                if (220..880).contains(&x)
                    && (y / 14) % 2 == 0
                    && tx < 5
                    && !(y + t).is_multiple_of(3)
                {
                    px = [40, 40, 40, 255]; // text-ish
                }
            }
            data[i..i + 4].copy_from_slice(&px);
        }
    }
    RawFrame {
        width: w,
        height: h,
        stride: (w * 4) as usize,
        format: PixelFormat::Bgra8,
        data,
        capture_us: u64::from(t) * 33_333,
    }
}

#[test]
fn encode_decode_1080p() {
    let (w, h) = (1920, 1080);
    let mut enc = open_encoder(EncoderConfig::for_screen(w, h, 30)).unwrap();
    let mut dec = open_decoder().unwrap();
    let mut yuv = YuvFrame::default();
    let (mut enc_t, mut dec_t, mut bytes) = (Vec::new(), Vec::new(), 0usize);

    let frames: Vec<_> = (0..30).map(|t| scene(w, h, t)).collect();
    let mut produced = 0;
    for (i, f) in frames.iter().enumerate() {
        let t = Instant::now();
        // Rate control may skip a frame right after the big first keyframe.
        let Some(e) = enc.encode(f, false).unwrap() else {
            continue;
        };
        enc_t.push(t.elapsed());
        assert_eq!(e.keyframe, produced == 0, "frame {i}");
        produced += 1;
        bytes += e.data.len();

        let t = Instant::now();
        assert!(
            dec.decode(&e.data, &mut yuv).unwrap(),
            "no picture for frame {i}"
        );
        dec_t.push(t.elapsed());
        assert_eq!((yuv.width, yuv.height), (w, h));
    }

    assert!(
        produced >= 20,
        "only {produced}/30 frames encoded at 1080p30"
    );

    // Forced keyframe works mid-stream (give the rate controller a moment of budget).
    let mut later = scene(w, h, 0);
    later.capture_us = 60 * 33_333;
    let e = enc
        .encode(&later, true)
        .unwrap()
        .expect("forced keyframe skipped");
    assert!(e.keyframe);

    // Decoded colors match the source (background pixel).
    let mut rgba = Vec::new();
    color::i420_to_rgba(&yuv, &mut rgba).unwrap();
    let px = &rgba[(50 * w as usize + 50) * 4..][..3];
    assert!(
        px.iter()
            .zip([215u8, 225, 235])
            .all(|(a, b)| a.abs_diff(b) <= 6),
        "{px:?}"
    );

    let p50 = |v: &mut Vec<Duration>| {
        v.sort();
        v[v.len() / 2]
    };
    eprintln!(
        "1080p: encode p50 {:?}, decode p50 {:?}, avg {} KB/frame (≈{:.1} Mbps @30fps)",
        p50(&mut enc_t[1..].to_vec()),
        p50(&mut dec_t),
        bytes / produced / 1024,
        bytes as f64 * 8.0 / 1e6
    );
}

/// Lowering the bitrate mid-stream shrinks the frames, with no keyframe.
#[test]
fn runtime_bitrate_change() {
    let (w, h) = (1920, 1080);
    let mut enc = open_encoder(EncoderConfig::for_screen(w, h, 30)).unwrap();
    let sizes = |enc: &mut Box<dyn zremote_codec::VideoEncoder>, range: std::ops::Range<u32>| {
        let mut bytes = 0;
        let mut keyframes = 0;
        for t in range {
            if let Some(e) = enc.encode(&scene(w, h, t), false).unwrap() {
                bytes += e.data.len();
                keyframes += usize::from(e.keyframe);
            }
        }
        (bytes, keyframes)
    };
    let (high, _) = sizes(&mut enc, 0..60);
    let start = enc.bitrate();
    enc.set_bitrate(start / 5);
    assert_eq!(enc.bitrate(), start / 5);
    let (low, keyframes) = sizes(&mut enc, 60..120);
    assert_eq!(keyframes, 0, "bitrate change must not force a keyframe");
    eprintln!(
        "60 frames: {} KB at {} kbps, {} KB at {} kbps",
        high / 1024,
        start / 1000,
        low / 1024,
        start / 5000
    );
    assert!(
        low < high * 2 / 3,
        "lower bitrate should shrink output ({high} → {low})"
    );
}
