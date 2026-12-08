//! Just enough SPA POD (PipeWire's serialization) to ask for raw video and read the answer.
//! Constants come from `spa/utils/type.h`, `spa/param/format.h`, `spa/param/video/raw.h`.

const TYPE_ID: u32 = 3;
const TYPE_RECTANGLE: u32 = 10;
const TYPE_FRACTION: u32 = 11;
const TYPE_OBJECT: u32 = 15;
const TYPE_CHOICE: u32 = 19;
const OBJECT_FORMAT: u32 = 0x40003;
pub const PARAM_ENUM_FORMAT: u32 = 3;
pub const PARAM_FORMAT: u32 = 4;
const CHOICE_RANGE: u32 = 1;
const CHOICE_ENUM: u32 = 3;

const FORMAT_MEDIA_TYPE: u32 = 1;
const FORMAT_MEDIA_SUBTYPE: u32 = 2;
const FORMAT_VIDEO_FORMAT: u32 = 0x20001;
const FORMAT_VIDEO_SIZE: u32 = 0x20003;
const FORMAT_VIDEO_FRAMERATE: u32 = 0x20004;
const MEDIA_TYPE_VIDEO: u32 = 2;
const MEDIA_SUBTYPE_RAW: u32 = 1;

/// The packed 32-bit formats we can turn into BGRA cheaply.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VideoFormat {
    Rgbx = 7,
    Bgrx = 8,
    Rgba = 11,
    Bgra = 12,
    /// Packed 24-bit; not used by compositors, but by PipeWire's videotestsrc (tests).
    Rgb = 15,
}

impl VideoFormat {
    fn from_id(id: u32) -> Option<Self> {
        Some(match id {
            7 => Self::Rgbx,
            8 => Self::Bgrx,
            11 => Self::Rgba,
            12 => Self::Bgra,
            15 => Self::Rgb,
            _ => return None,
        })
    }

    /// Red and blue are swapped relative to BGRA.
    pub fn is_rgb_order(self) -> bool {
        matches!(self, Self::Rgbx | Self::Rgba | Self::Rgb)
    }

    pub fn bytes_per_pixel(self) -> usize {
        if self == Self::Rgb { 3 } else { 4 }
    }
}

#[derive(Default)]
struct Writer(Vec<u8>);

impl Writer {
    fn u32(&mut self, v: u32) {
        self.0.extend_from_slice(&v.to_ne_bytes());
    }

    fn pad8(&mut self) {
        while !self.0.len().is_multiple_of(8) {
            self.0.push(0);
        }
    }

    /// A pod: header + body, padded to 8 bytes.
    fn pod(&mut self, ty: u32, body: &[u8]) {
        self.u32(body.len() as u32);
        self.u32(ty);
        self.0.extend_from_slice(body);
        self.pad8();
    }

    fn prop(&mut self, key: u32, value: impl FnOnce(&mut Writer)) {
        self.u32(key);
        self.u32(0); // flags
        value(self);
    }
}

fn words(values: &[u32]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_ne_bytes()).collect()
}

/// Choice pod body: kind, flags, child header (size + type), then each value's body.
fn choice(w: &mut Writer, kind: u32, child_type: u32, child_size: u32, values: &[u32]) {
    let mut body = words(&[kind, 0, child_size, child_type]);
    body.extend(words(values));
    w.pod(TYPE_CHOICE, &body);
}

/// EnumFormat: raw video, 32-bit RGB-ish formats, any size, up to 240 fps.
pub fn enum_format(width: u32, height: u32) -> Vec<u8> {
    let mut props = Writer::default();
    props.prop(FORMAT_MEDIA_TYPE, |w| {
        w.pod(TYPE_ID, &words(&[MEDIA_TYPE_VIDEO]))
    });
    props.prop(FORMAT_MEDIA_SUBTYPE, |w| {
        w.pod(TYPE_ID, &words(&[MEDIA_SUBTYPE_RAW]))
    });
    props.prop(FORMAT_VIDEO_FORMAT, |w| {
        let f = [8, 8, 12, 7, 11, 15]; // default BGRx, then BGRx, BGRA, RGBx, RGBA, RGB
        choice(w, CHOICE_ENUM, TYPE_ID, 4, &f);
    });
    props.prop(FORMAT_VIDEO_SIZE, |w| {
        // Unknown size (no portal info): suggest 720p; compositors fixate to the real size.
        let (dw, dh) = if width == 0 || height == 0 {
            (1280, 720)
        } else {
            (width, height)
        };
        choice(
            w,
            CHOICE_RANGE,
            TYPE_RECTANGLE,
            8,
            &[dw, dh, 1, 1, 16384, 16384],
        );
    });
    props.prop(FORMAT_VIDEO_FRAMERATE, |w| {
        choice(w, CHOICE_RANGE, TYPE_FRACTION, 8, &[30, 1, 0, 1, 240, 1]);
    });

    let mut body = words(&[OBJECT_FORMAT, PARAM_ENUM_FORMAT]);
    body.extend_from_slice(&props.0);
    let mut out = Writer::default();
    out.pod(TYPE_OBJECT, &body);
    out.0
}

/// What the compositor picked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Negotiated {
    pub format: VideoFormat,
    pub width: u32,
    pub height: u32,
}

fn rd(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_ne_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

/// Parse a Format object pod (header included). Returns None for anything unexpected.
pub fn parse_format(pod: &[u8]) -> Option<Negotiated> {
    let (size, ty) = (rd(pod, 0)? as usize, rd(pod, 4)?);
    if ty != TYPE_OBJECT || pod.len() < 8 + size {
        return None;
    }
    let body = &pod[8..8 + size];
    let mut at = 8; // skip object type + id
    let (mut format, mut dims) = (None, None);
    while at + 16 <= body.len() {
        let key = rd(body, at)?;
        let vsize = rd(body, at + 8)? as usize;
        let vtype = rd(body, at + 12)?;
        let value = body.get(at + 16..at + 16 + vsize)?;
        // A fixated value may still be wrapped in a Choice of kind None: take the first value.
        let (vtype, value) = if vtype == TYPE_CHOICE {
            let child_size = rd(value, 8)? as usize;
            (rd(value, 12)?, value.get(16..16 + child_size)?)
        } else {
            (vtype, value)
        };
        match (key, vtype) {
            (FORMAT_VIDEO_FORMAT, TYPE_ID) => format = VideoFormat::from_id(rd(value, 0)?),
            (FORMAT_VIDEO_SIZE, TYPE_RECTANGLE) => dims = Some((rd(value, 0)?, rd(value, 4)?)),
            _ => {}
        }
        at += 16 + vsize.next_multiple_of(8);
    }
    let (width, height) = dims?;
    Some(Negotiated {
        format: format?,
        width,
        height,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enum_format_is_well_formed_and_parses() {
        let pod = enum_format(1920, 1080);
        assert_eq!(pod.len() % 8, 0);
        assert_eq!(rd(&pod, 0).unwrap() as usize, pod.len() - 8);
        // Our parser takes the first (default) choice values: BGRx 1920x1080.
        assert_eq!(
            parse_format(&pod),
            Some(Negotiated {
                format: VideoFormat::Bgrx,
                width: 1920,
                height: 1080
            })
        );
    }

    #[test]
    fn parses_a_plain_fixated_format() {
        let mut props = Writer::default();
        props.prop(FORMAT_MEDIA_TYPE, |w| {
            w.pod(TYPE_ID, &words(&[MEDIA_TYPE_VIDEO]))
        });
        props.prop(FORMAT_VIDEO_FORMAT, |w| w.pod(TYPE_ID, &words(&[12])));
        props.prop(FORMAT_VIDEO_SIZE, |w| {
            w.pod(TYPE_RECTANGLE, &words(&[2560, 1440]))
        });
        let mut body = words(&[OBJECT_FORMAT, PARAM_FORMAT]);
        body.extend_from_slice(&props.0);
        let mut out = Writer::default();
        out.pod(TYPE_OBJECT, &body);
        assert_eq!(
            parse_format(&out.0),
            Some(Negotiated {
                format: VideoFormat::Bgra,
                width: 2560,
                height: 1440
            })
        );
    }

    #[test]
    fn rejects_garbage() {
        assert_eq!(parse_format(&[1, 2, 3]), None);
        assert_eq!(parse_format(&[0u8; 64]), None);
    }
}
