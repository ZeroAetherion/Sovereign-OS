// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! What `drmtest` draws, kept free of system calls so the host tests and
//! xtask's screenshot check use the very same definitions.
//!
//! * Eight vertical colour bars across the whole screen ([`BARS`]): bar `i`
//!   covers `x * 8 / width == i`. Pure colours, so any 8-bit-per-channel
//!   conversion (the GOP blit, QEMU's screendump) keeps them exact.
//! * A [`CURSOR_SIZE`] square of [`CURSOR`] whose top-left corner is the
//!   pointer. It starts at the centre and follows relative mouse motion
//!   one-to-one (no acceleration), clamped to the screen.

#![forbid(unsafe_code)]

use sovereign_sdk::drm::Rect;

/// The bars, left to right (`0x00RRGGBB`): white, yellow, cyan, green,
/// magenta, red, blue, black.
pub const BARS: [u32; 8] = [0xffffff, 0xffff00, 0x00ffff, 0x00ff00, 0xff00ff, 0xff0000, 0x0000ff, 0x000000];
/// The pointer square's colour (orange).
pub const CURSOR: u32 = 0xff8000;
/// The pointer square's side in pixels.
pub const CURSOR_SIZE: u32 = 16;

/// The bar colour at column `x` of a `width`-pixel screen.
pub fn bar_color(x: u32, width: u32) -> u32 {
    let i = (u64::from(x) * 8 / u64::from(width.max(1))).min(7) as usize;
    BARS[i]
}

/// Draw the bars over `rect` of a buffer with `stride` pixels per row.
pub fn draw_pattern(px: &mut [u32], stride: usize, width: u32, rect: Rect) {
    for y in rect.y..rect.bottom() {
        let row = y as usize * stride;
        for x in rect.x..rect.right() {
            if let Some(p) = px.get_mut(row + x as usize) {
                *p = bar_color(x, width);
            }
        }
    }
}

/// Fill `rect` with the pointer colour.
pub fn draw_cursor(px: &mut [u32], stride: usize, rect: Rect) {
    for y in rect.y..rect.bottom() {
        let row = y as usize * stride;
        for x in rect.x..rect.right() {
            if let Some(p) = px.get_mut(row + x as usize) {
                *p = CURSOR;
            }
        }
    }
}

/// The pointer, in screen pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pointer {
    /// Column.
    pub x: u32,
    /// Row.
    pub y: u32,
    width: u32,
    height: u32,
}

impl Pointer {
    /// At the centre of a `width` x `height` screen.
    pub fn centred(width: u32, height: u32) -> Self {
        Self { x: width / 2, y: height / 2, width: width.max(1), height: height.max(1) }
    }

    /// Move by (`dx`, `dy`), clamped to the screen.
    pub fn moved(self, dx: i64, dy: i64) -> Self {
        let clamp = |v: u32, d: i64, max: u32| (i64::from(v) + d).clamp(0, i64::from(max) - 1) as u32;
        Self { x: clamp(self.x, dx, self.width), y: clamp(self.y, dy, self.height), ..self }
    }

    /// The square drawn for it, clipped to the screen.
    pub fn square(&self) -> Rect {
        Rect::new(self.x, self.y, CURSOR_SIZE, CURSOR_SIZE).clip(self.width, self.height)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bars_split_the_width_in_eight() {
        assert_eq!(bar_color(0, 800), BARS[0]);
        assert_eq!(bar_color(99, 800), BARS[0]);
        assert_eq!(bar_color(100, 800), BARS[1]);
        assert_eq!(bar_color(799, 800), BARS[7]);
        assert_eq!(bar_color(5000, 800), BARS[7]);
    }

    #[test]
    fn pointer_moves_and_clamps() {
        let p = Pointer::centred(1280, 800);
        assert_eq!((p.x, p.y), (640, 400));
        let q = p.moved(40, -24);
        assert_eq!((q.x, q.y), (680, 376));
        let edge = p.moved(10_000, -10_000);
        assert_eq!((edge.x, edge.y), (1279, 0));
        assert_eq!(edge.square(), Rect::new(1279, 0, 1, 16));
    }

    #[test]
    fn drawing_stays_in_the_rect() {
        let (w, h, stride) = (16u32, 4u32, 20usize);
        let mut px = vec![1u32; stride * h as usize];
        draw_pattern(&mut px, stride, w, Rect::new(0, 0, w, h));
        assert_eq!(px[0], BARS[0]);
        assert_eq!(px[15], BARS[7]);
        assert_eq!(px[16], 1, "stride padding untouched");
        draw_cursor(&mut px, stride, Rect::new(2, 1, 2, 2));
        assert_eq!((px[stride + 2], px[stride + 4], px[2]), (CURSOR, BARS[2], BARS[1]));
    }
}
