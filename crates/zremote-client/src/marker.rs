//! Glass-to-glass timing marker (perf harness only).
//!
//! The scene generator paints a row of black/white blocks in the top-left corner:
//! `[white][black]` sync, then 48 bits of wall-clock µs (MSB first). The client reads it back
//! from the decoded frame. Blocks are large so H.264 compression cannot flip a bit.

pub const BLOCK: u32 = 16;
pub const SYNC: u32 = 2;
pub const BITS: u32 = 48;

/// Pixel x of block `i` (left edge); all blocks sit at y = 0..BLOCK.
pub fn block_x(i: u32) -> u32 {
    i * BLOCK
}

/// Read the marker from a tightly packed RGBA frame.
pub fn read(rgba: &[u8], width: u32, height: u32) -> Option<u64> {
    if width < (SYNC + BITS) * BLOCK || height < BLOCK {
        return None;
    }
    let bright = |i: u32| {
        let (x, y) = (block_x(i) + BLOCK / 2, BLOCK / 2);
        let p = &rgba[((y * width + x) * 4) as usize..][..3];
        (u32::from(p[0]) + u32::from(p[1]) + u32::from(p[2])) / 3 > 128
    };
    if !bright(0) || bright(1) {
        return None;
    }
    Some((0..BITS).fold(0u64, |v, b| (v << 1) | u64::from(bright(SYNC + b))))
}

/// Value as written by the generator (wall clock µs truncated to 48 bits).
pub fn encode_value(wall_us: u64) -> u64 {
    wall_us & ((1 << BITS) - 1)
}

/// Elapsed µs between a marker value and `now_wall_us`, handling the 48-bit wrap.
pub fn elapsed_us(marker: u64, now_wall_us: u64) -> u64 {
    encode_value(now_wall_us).wrapping_sub(marker) & ((1 << BITS) - 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        let (w, h) = (1000u32, 20u32);
        let mut rgba = vec![0u8; (w * h * 4) as usize];
        let value = encode_value(1_765_000_000_123_456);
        let mut paint = |i: u32, white: bool| {
            for y in 0..BLOCK {
                for x in block_x(i)..block_x(i) + BLOCK {
                    let o = ((y * w + x) * 4) as usize;
                    rgba[o..o + 3].fill(if white { 250 } else { 5 });
                }
            }
        };
        paint(0, true);
        paint(1, false);
        for b in 0..BITS {
            paint(SYNC + b, (value >> (BITS - 1 - b)) & 1 == 1);
        }
        assert_eq!(read(&rgba, w, h), Some(value));
        assert_eq!(elapsed_us(value, 1_765_000_000_123_456 + 30_000), 30_000);
    }
}
