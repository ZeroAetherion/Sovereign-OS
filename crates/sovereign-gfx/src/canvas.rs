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
        let rad = radius.min(r.w / 2).min(r.h / 2).max(0);
        let clip = r.intersect(&self.clip);
        for y in clip.y..clip.bottom() {
            // Horizontal inset of this row from the corner circles.
            let dy = if y < r.y + rad {
                r.y + rad - y
            } else if y >= r.bottom() - rad {
                y - (r.bottom() - rad - 1)
            } else {
                0
            };
            let inset = if dy == 0 { 0 } else { rad - isqrt(rad * rad - (dy - 1) * (dy - 1)).min(rad) };
            let (x0, x1) = ((r.x + inset).max(clip.x), (r.right() - inset).min(clip.right()));
            if x0 < x1 {
                for p in self.row_mut(y, x0, x1) {
                    *p = color::blend(*p, c);
                }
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
        assert_eq!(isqrt(15), 3);
        assert_eq!(isqrt(16), 4);
    }
}
