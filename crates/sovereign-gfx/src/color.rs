// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! Colours: `0xAARRGGBB` words, the layout of DRM `XRGB8888`/`ARGB8888`.

/// A colour as `0xAARRGGBB`.
pub type Color = u32;

/// An opaque colour.
pub const fn rgb(r: u8, g: u8, b: u8) -> Color {
    0xff00_0000 | (r as u32) << 16 | (g as u32) << 8 | b as u32
}

/// A colour with alpha (`a` = 255 is opaque).
pub const fn argb(a: u8, r: u8, g: u8, b: u8) -> Color {
    (a as u32) << 24 | (r as u32) << 16 | (g as u32) << 8 | b as u32
}

/// Its alpha.
pub const fn alpha(c: Color) -> u8 {
    (c >> 24) as u8
}

/// The colour without alpha, as `0xRRGGBB` (what a screenshot shows).
pub const fn rgb24(c: Color) -> u32 {
    c & 0x00ff_ffff
}

const fn channel(c: Color, shift: u32) -> u32 {
    (c >> shift) & 0xff
}

/// `src` drawn over `dst` with `src`'s alpha; the result is opaque.
pub const fn blend(dst: Color, src: Color) -> Color {
    let a = channel(src, 24);
    match a {
        0 => dst | 0xff00_0000,
        255 => src,
        _ => 0xff00_0000 | over(dst, src, a, 16) << 16 | over(dst, src, a, 8) << 8 | over(dst, src, a, 0),
    }
}

/// The colour `t / max` of the way from `a` to `b` (opaque).
pub const fn lerp(a: Color, b: Color, t: u32, max: u32) -> Color {
    if max == 0 {
        return a | 0xff00_0000;
    }
    let t = if t > max { max } else { t };
    0xff00_0000 | between(a, b, t, max, 16) << 16 | between(a, b, t, max, 8) << 8 | between(a, b, t, max, 0)
}

/// One channel of `src` over `dst` at alpha `a`.
const fn over(dst: Color, src: Color, a: u32, shift: u32) -> u32 {
    (channel(src, shift) * a + channel(dst, shift) * (255 - a) + 127) / 255
}

/// One channel `t / max` of the way from `a` to `b`.
const fn between(a: Color, b: Color, t: u32, max: u32, shift: u32) -> u32 {
    let (a, b) = (channel(a, shift) as u64, channel(b, shift) as u64);
    let (t, max) = (t as u64, max as u64);
    ((a * (max - t) + b * t + max / 2) / max) as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blending() {
        assert_eq!(rgb(1, 2, 3), 0xff01_0203);
        assert_eq!(blend(rgb(0, 0, 0), argb(0, 255, 255, 255)), rgb(0, 0, 0));
        assert_eq!(blend(rgb(0, 0, 0), rgb(9, 9, 9)), rgb(9, 9, 9));
        assert_eq!(blend(rgb(0, 0, 0), argb(128, 255, 255, 255)), rgb(128, 128, 128));
        assert_eq!(lerp(rgb(0, 0, 0), rgb(200, 100, 0), 1, 2), rgb(100, 50, 0));
        assert_eq!(lerp(rgb(0, 0, 0), rgb(200, 100, 0), 9, 2), rgb(200, 100, 0));
        assert_eq!(rgb24(rgb(1, 2, 3)), 0x010203);
    }
}
