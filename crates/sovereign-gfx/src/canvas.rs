// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! Drawing into 32-bit pixels.

use crate::color::{self, Color};
use crate::{Font, Image, Rect};

/// A clipped view of `width` x `height` pixels laid out with `stride`
/// pixels per row. Nothing is drawn outside the clip.
pub struct Canvas<'a> {
    px: &'a mut [Color],
    width: i32,
    height: i32,
    stride: usize,
    clip: Rect,
}

impl std::fmt::Debug for Canvas<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Canvas({}x{}, stride {}, clip {:?})", self.width, self.height, self.stride, self.clip)
    }
}

impl<'a> Canvas<'a> {
    /// A canvas over `px`; `None` if the buffer is too small for the
    /// layout, or the size does not fit an `i32`.
    pub fn new(px: &'a mut [Color], width: u32, height: u32, stride: usize) -> Option<Self> {
        let (_, h) = (i32::try_from(width).ok()?, i32::try_from(height).ok()?);
        let need = if h == 0 { 0 } else { stride.checked_mul(height as usize - 1)?.checked_add(width as usize)? };
        (stride >= width as usize && px.len() >= need).then(|| Self::over(px, width, height, stride))
    }

    /// A canvas with no pixels (draws nothing).
    pub fn empty() -> Canvas<'static> {
        Canvas::over(&mut [], 0, 0, 0)
    }

    /// The canvas for a buffer whose layout is known to fit.
    pub(crate) fn over(px: &'a mut [Color], width: u32, height: u32, stride: usize) -> Self {
        let (w, h) = (width.min(i32::MAX as u32) as i32, height.min(i32::MAX as u32) as i32);
        Self { px, width: w, height: h, stride, clip: Rect::new(0, 0, w, h) }
    }

    /// Width in pixels.
    pub const fn width(&self) -> i32 {
        self.width
    }

    /// Height in pixels.
    pub const fn height(&self) -> i32 {
        self.height
    }

    /// The current clip.
    pub const fn clip(&self) -> Rect {
        self.clip
    }

    /// The same pixels, clipped further to `r`.
    pub fn clipped(&mut self, r: Rect) -> Canvas<'_> {
        let clip = self.clip.intersect(&r);
        Canvas { px: self.px, width: self.width, height: self.height, stride: self.stride, clip }
    }

    /// The pixel at (`x`, `y`), clip ignored.
    pub fn pixel(&self, x: i32, y: i32) -> Option<Color> {
        if !Rect::new(0, 0, self.width, self.height).contains(x, y) {
            return None;
        }
        self.px.get(y as usize * self.stride + x as usize).copied()
    }

    fn row_mut(&mut self, y: i32, x0: i32, x1: i32) -> &mut [Color] {
        let start = y as usize * self.stride;
        &mut self.px[start + x0 as usize..start + x1 as usize]
    }

    /// Fill `r` with `c` (alpha ignored).
    pub fn fill(&mut self, r: Rect, c: Color) {
        let r = r.intersect(&self.clip);
        for y in r.y..r.bottom() {
            self.row_mut(y, r.x, r.right()).fill(c | 0xff00_0000);
        }
    }

    /// Draw `c` over `r` with its alpha.
    pub fn blend(&mut self, r: Rect, c: Color) {
        let r = r.intersect(&self.clip);
        for y in r.y..r.bottom() {
            for p in self.row_mut(y, r.x, r.right()) {
                *p = color::blend(*p, c);
            }
        }
    }

    /// Fill `r` row by row with `row_color(y)` (gradients).
    pub fn fill_rows(&mut self, r: Rect, row_color: impl Fn(i32) -> Color) {
        let r = r.intersect(&self.clip);
        for y in r.y..r.bottom() {
            let c = row_color(y) | 0xff00_0000;
            self.row_mut(y, r.x, r.right()).fill(c);
        }
    }

    /// A `t` pixel border inside `r`.
    pub fn outline(&mut self, r: Rect, t: i32, c: Color) {
        let t = t.min(r.w / 2 + 1).min(r.h / 2 + 1).max(0);
        self.fill(Rect::new(r.x, r.y, r.w, t), c);
        self.fill(Rect::new(r.x, r.bottom() - t, r.w, t), c);
        self.fill(Rect::new(r.x, r.y + t, t, r.h - 2 * t), c);
        self.fill(Rect::new(r.right() - t, r.y + t, t, r.h - 2 * t), c);
    }

    /// Fill `r` with corners rounded to `radius` (no anti-aliasing; `c`'s
    /// alpha is applied).
    pub fn fill_rounded(&mut self, r: Rect, radius: i32, c: Color) {
        let clip = r.intersect(&self.clip);
        for y in clip.y..clip.bottom() {
            let inset = rounded_inset(r, radius, y);
            let (x0, x1) = ((r.x + inset).max(clip.x), (r.right() - inset).min(clip.right()));
            if x0 < x1 {
                for p in self.row_mut(y, x0, x1) {
                    *p = color::blend(*p, c);
                }
            }
        }
    }

    /// Frosted glass: what is already drawn in `source` (the pixels, clip
    /// ignored), blurred `blur` pixels each way (two box-blur passes in each
    /// direction, edges clamped to `source`), then each of `tints` blended
    /// over it in order, goes into `r` with corners rounded to `radius`;
    /// `edge` is blended on its outline. Pure integer arithmetic, so the same
    /// pixels give the same glass. `source` should cover `r` and reach
    /// `2 * blur` beyond it wherever the glass may blur in what lies there;
    /// parts of `r` outside `source` (or the canvas) keep their pixels.
    pub fn frost(&mut self, r: Rect, radius: i32, source: Rect, blur: i32, tints: &[Color], edge: Color) {
        let src = source.intersect(&Rect::new(0, 0, self.width, self.height));
        let target = r.intersect(&self.clip).intersect(&src);
        if target.is_empty() {
            return;
        }
        let (w, h) = (src.w as usize, src.h as usize);
        let mut px = Vec::with_capacity(w * h);
        for y in src.y..src.bottom() {
            let start = y as usize * self.stride + src.x as usize;
            px.extend_from_slice(&self.px[start..start + w]);
        }
        let b = blur.max(0) as usize;
        if b > 0 {
            for _ in 0..2 {
                box_blur(&mut px, w, h, b, 1, w);
                box_blur(&mut px, h, w, b, w, 1);
            }
        }
        for y in target.y..target.bottom() {
            let inset = rounded_inset(r, radius, y);
            let (rx0, rx1) = (r.x + inset, r.right() - inset);
            let (x0, x1) = (rx0.max(target.x), rx1.min(target.right()));
            let rim = y == r.y || y == r.bottom() - 1;
            for x in x0..x1 {
                let mut c = px[(y - src.y) as usize * w + (x - src.x) as usize] | 0xff00_0000;
                for &t in tints {
                    c = color::blend(c, t);
                }
                if rim || x == rx0 || x == rx1 - 1 {
                    c = color::blend(c, edge);
                }
                self.px[y as usize * self.stride + x as usize] = c;
            }
        }
    }

    /// Copy `src` with its top-left corner at (`x`, `y`) (alpha ignored).
    pub fn blit(&mut self, src: &Image, x: i32, y: i32) {
        let dst = Rect::new(x, y, src.width() as i32, src.height() as i32).intersect(&self.clip);
        for row in dst.y..dst.bottom() {
            let s = src.row((row - y) as u32);
            let from = (dst.x - x) as usize;
            let line = &s[from..from + dst.w as usize];
            self.row_mut(row, dst.x, dst.right()).copy_from_slice(line);
            for p in self.row_mut(row, dst.x, dst.right()) {
                *p |= 0xff00_0000;
            }
        }
    }

    /// Draw one glyph cell of `font` at (`x`, `y`), foreground pixels only.
    pub fn glyph(&mut self, font: &Font, x: i32, y: i32, ch: char, c: Color) {
        let cell = Rect::new(x, y, font.width as i32, font.height as i32).intersect(&self.clip);
        if cell.is_empty() {
            return;
        }
        let bits = font.glyph(ch);
        let rb = font.row_bytes();
        for py in cell.y..cell.bottom() {
            let row = &bits[(py - y) as usize * rb..][..rb];
            for px in cell.x..cell.right() {
                let gx = (px - x) as usize;
                if row[gx / 8] & (0x80 >> (gx % 8)) != 0 {
                    let i = py as usize * self.stride + px as usize;
                    self.px[i] = color::blend(self.px[i], c);
                }
            }
        }
    }

    /// Draw `text` from (`x`, `y`) on one line; returns the x after it.
    pub fn text(&mut self, font: &Font, x: i32, y: i32, text: &str, c: Color) -> i32 {
        let mut at = x;
        for ch in text.chars() {
            if at >= self.clip.right() {
                break;
            }
            self.glyph(font, at, y, ch, c);
            at += font.width as i32;
        }
        at
    }

    /// Draw a picture given as text rows, `scale` pixels per cell: each
    /// character maps through `palette` to a colour (`None` = transparent).
    pub fn mask(&mut self, x: i32, y: i32, rows: &[&str], scale: i32, palette: impl Fn(char) -> Option<Color>) {
        let s = scale.max(1);
        for (j, row) in rows.iter().enumerate() {
            for (i, ch) in row.chars().enumerate() {
                if let Some(c) = palette(ch) {
                    self.blend(Rect::new(x + i as i32 * s, y + j as i32 * s, s, s), c);
                }
            }
        }
    }
}

/// How far row `y` of `r`, its corners rounded to `radius`, starts in
/// from each side.
pub fn rounded_inset(r: Rect, radius: i32, y: i32) -> i32 {
    let rad = radius.min(r.w / 2).min(r.h / 2).max(0);
    let dy = if y < r.y + rad {
        r.y + rad - y
    } else if y >= r.bottom() - rad {
        y - (r.bottom() - rad - 1)
    } else {
        0
    };
    if dy == 0 { 0 } else { rad - isqrt(rad * rad - (dy - 1) * (dy - 1)).min(rad) }
}

/// One box-blur pass over `lines` lines of `len` pixels each, `step` apart
/// within a line and `pitch` apart between lines: every pixel becomes the
/// mean of the `2 * b + 1` around it on its line (edges clamped).
fn box_blur(px: &mut [Color], len: usize, lines: usize, b: usize, step: usize, pitch: usize) {
    let k = (2 * b + 1) as u32;
    let mut line = vec![0u32; len];
    for l in 0..lines {
        let at = |i: usize| l * pitch + i * step;
        for (i, v) in line.iter_mut().enumerate() {
            *v = px[at(i)];
        }
        let get = |i: isize| line[i.clamp(0, len as isize - 1) as usize];
        let mut sum = [0u32; 3];
        for i in -(b as isize)..=b as isize {
            let c = get(i);
            sum[0] += (c >> 16) & 0xff;
            sum[1] += (c >> 8) & 0xff;
            sum[2] += c & 0xff;
        }
        for i in 0..len {
            px[at(i)] = 0xff00_0000 | ((sum[0] / k) << 16) | ((sum[1] / k) << 8) | (sum[2] / k);
            let (add, sub) = (get(i as isize + b as isize + 1), get(i as isize - b as isize));
            sum[0] = sum[0] + ((add >> 16) & 0xff) - ((sub >> 16) & 0xff);
            sum[1] = sum[1] + ((add >> 8) & 0xff) - ((sub >> 8) & 0xff);
            sum[2] = sum[2] + (add & 0xff) - (sub & 0xff);
        }
    }
}

/// Integer square root (floor).
fn isqrt(v: i32) -> i32 {
    if v <= 0 {
        return 0;
    }
    let mut r = (v as f64).sqrt() as i32;
    while r * r > v {
        r -= 1;
    }
    while (r + 1) * (r + 1) <= v {
        r += 1;
    }
    r
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color::{argb, rgb};
    use crate::font::SPLEEN_8X16;

    fn image() -> Image {
        Image::new(32, 20, rgb(0, 0, 0))
    }

    #[test]
    fn layout_checks() {
        let mut px = vec![0; 99];
        assert!(Canvas::new(&mut px, 10, 10, 10).is_none(), "too small");
        let mut px = vec![0; 100];
        assert!(Canvas::new(&mut px, 10, 10, 9).is_none(), "stride < width");
        assert!(Canvas::new(&mut px, 10, 10, 10).is_some());
        let mut px = vec![0; 2 * 16 + 10];
        assert!(Canvas::new(&mut px, 10, 3, 16).is_some(), "last row needs only width");
    }

    #[test]
    fn fills_respect_the_clip() {
        let mut img = image();
        let mut c = img.canvas();
        c.clipped(Rect::new(4, 4, 4, 4)).fill(Rect::new(-10, -10, 100, 100), rgb(255, 0, 0));
        assert_eq!(img.pixel(4, 4), Some(rgb(255, 0, 0)));
        assert_eq!(img.pixel(7, 7), Some(rgb(255, 0, 0)));
        assert_eq!(img.pixel(8, 8), Some(rgb(0, 0, 0)));
        assert_eq!(img.pixel(3, 4), Some(rgb(0, 0, 0)));
    }

    #[test]
    fn partial_redraw_equals_full_redraw() {
        let draw = |c: &mut Canvas<'_>| {
            c.fill_rows(Rect::new(0, 0, 32, 20), |y| rgb(0, y as u8 * 10, 0));
            c.fill_rounded(Rect::new(2, 2, 20, 14), 5, argb(200, 255, 255, 255));
            c.outline(Rect::new(1, 1, 30, 18), 1, rgb(9, 9, 9));
            c.text(&SPLEEN_8X16, 3, 2, "Ab", rgb(255, 0, 0));
            c.mask(20, 10, &["#.", ".#"], 3, |ch| (ch == '#').then_some(argb(128, 0, 0, 255)));
        };
        let mut full = image();
        draw(&mut full.canvas());
        let mut parts = image();
        for r in [Rect::new(0, 0, 13, 7), Rect::new(13, 0, 19, 7), Rect::new(0, 7, 32, 13)] {
            draw(&mut parts.canvas().clipped(r));
        }
        assert_eq!(full, parts);
    }

    #[test]
    fn text_and_blit() {
        let mut img = image();
        let end = img.canvas().text(&SPLEEN_8X16, 0, 0, "A", rgb(255, 255, 255));
        assert_eq!(end, 8);
        // Spleen 8x16 'A', row 2 is 0x7C: pixels 1..=5 set.
        assert_eq!(img.pixel(0, 2), Some(rgb(0, 0, 0)));
        assert_eq!(img.pixel(1, 2), Some(rgb(255, 255, 255)));
        assert_eq!(img.pixel(5, 2), Some(rgb(255, 255, 255)));
        assert_eq!(img.pixel(6, 2), Some(rgb(0, 0, 0)));
        let mut dst = Image::new(10, 10, rgb(1, 1, 1));
        dst.canvas().blit(&img, -1, 5);
        assert_eq!(dst.pixel(0, 7), Some(rgb(255, 255, 255)), "source x 1");
        assert_eq!(dst.pixel(0, 4), Some(rgb(1, 1, 1)));
    }

    #[test]
    fn rounded_corners() {
        let mut img = Image::new(10, 10, rgb(0, 0, 0));
        img.canvas().fill_rounded(Rect::new(0, 0, 10, 10), 4, rgb(255, 255, 255));
        assert_eq!(img.pixel(0, 0), Some(rgb(0, 0, 0)), "corner cut");
        assert_eq!(img.pixel(5, 5), Some(rgb(255, 255, 255)));
        assert_eq!(img.pixel(0, 5), Some(rgb(255, 255, 255)));
        assert_eq!(img.pixel(9, 9), Some(rgb(0, 0, 0)));
        assert_eq!(rounded_inset(Rect::new(0, 0, 10, 10), 4, 0), 4 - isqrt(7));
        assert_eq!(rounded_inset(Rect::new(0, 0, 10, 10), 4, 5), 0);
        assert_eq!(isqrt(15), 3);
        assert_eq!(isqrt(16), 4);
    }

    #[test]
    fn frost_blurs_tints_and_rounds() {
        // Left half black, right half white.
        let mut img = Image::new(40, 20, rgb(0, 0, 0));
        img.canvas().fill(Rect::new(20, 0, 20, 20), rgb(255, 255, 255));
        let mut a = img.clone();
        a.canvas().frost(Rect::new(4, 4, 32, 12), 3, Rect::new(0, 0, 40, 20), 3, &[], 0);
        // Far from the boundary: unchanged; at it: grey; monotonic across.
        assert_eq!(a.pixel(5, 10), Some(rgb(0, 0, 0)));
        assert_eq!(a.pixel(34, 10), Some(rgb(255, 255, 255)));
        let g = |x: u32| a.pixel(x, 10).map_or(0, |c| c & 0xff);
        assert!(g(19) > 0 && g(19) < 255 && g(20) > 0 && g(20) < 255, "blurred edge");
        assert!((5..35).all(|x| g(x) <= g(x + 1)), "a smooth ramp");
        // Corners stay outside; tints and the edge apply in order.
        assert_eq!(a.pixel(4, 4), Some(rgb(0, 0, 0)), "corner cut (it was black anyway)");
        let mut b = img.clone();
        b.canvas().frost(Rect::new(4, 4, 32, 12), 3, Rect::new(0, 0, 40, 20), 0, &[argb(128, 255, 0, 0)], 0);
        assert_eq!(b.pixel(10, 10), Some(rgb(128, 0, 0)));
        assert_eq!(b.pixel(35, 4), Some(rgb(255, 255, 255)), "rounded corner keeps the backdrop");
        let mut e = img.clone();
        e.canvas().frost(Rect::new(4, 4, 32, 12), 0, Rect::new(0, 0, 40, 20), 0, &[], rgb(0, 0, 255));
        assert_eq!(e.pixel(10, 4), Some(rgb(0, 0, 255)), "top edge");
        assert_eq!(e.pixel(4, 10), Some(rgb(0, 0, 255)), "left edge");
        assert_eq!(e.pixel(10, 10), Some(rgb(0, 0, 0)), "inside");
        // Only the clip changes; the same pixels give the same glass.
        let mut c = img.clone();
        c.canvas().clipped(Rect::new(0, 0, 20, 20)).frost(
            Rect::new(4, 4, 32, 12),
            3,
            Rect::new(0, 0, 40, 20),
            3,
            &[],
            0,
        );
        assert_eq!(c.pixel(19, 10), a.pixel(19, 10));
        assert_eq!(c.pixel(25, 10), Some(rgb(255, 255, 255)), "outside the clip");
        // A source off the canvas is clamped, never read out of bounds.
        let mut d = img.clone();
        d.canvas().frost(Rect::new(-5, -5, 60, 40), 0, Rect::new(-9, -9, 99, 99), 40, &[], 0);
    }
}
