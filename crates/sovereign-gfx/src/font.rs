// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! Bitmap fonts: Spleen by Frederic Cambus (BSD-2-Clause, LICENSE-SPLEEN),
//! baked in by `cargo xtask fonts` as a codepoint range table plus packed
//! glyph rows (one bit per pixel, most significant bit leftmost).

mod spleen_12x24;
mod spleen_16x32;
mod spleen_8x16;

pub use spleen_8x16::SPLEEN_8X16;
pub use spleen_12x24::SPLEEN_12X24;
pub use spleen_16x32::SPLEEN_16X32;

/// A monospace bitmap font.
#[derive(Debug)]
pub struct Font {
    /// Name, e.g. `Spleen 12x24`.
    pub name: &'static str,
    /// Cell width in pixels.
    pub width: u32,
    /// Cell height in pixels.
    pub height: u32,
    /// `(first, last, glyph index of first)` codepoint runs, ascending.
    ranges: &'static [(u32, u32, u32)],
    /// Glyph rows, `row_bytes() * height` bytes per glyph.
    bitmaps: &'static [u8],
}

/// Every baked font, smallest first.
pub static FONTS: [&Font; 3] = [&SPLEEN_8X16, &SPLEEN_12X24, &SPLEEN_16X32];

/// Drawn for characters the font lacks.
const REPLACEMENT: char = '?';

impl Font {
    /// Bytes per glyph row.
    pub const fn row_bytes(&self) -> usize {
        self.width.div_ceil(8) as usize
    }

    fn index(&self, c: char) -> Option<usize> {
        let c = c as u32;
        let i = self.ranges.partition_point(|r| r.1 < c);
        let r = self.ranges.get(i)?;
        (r.0 <= c).then(|| (r.2 + c - r.0) as usize)
    }

    /// Whether the font has a glyph for `c`.
    pub fn has(&self, c: char) -> bool {
        self.index(c).is_some()
    }

    /// The glyph rows for `c` (the replacement glyph if missing).
    pub fn glyph(&self, c: char) -> &'static [u8] {
        let size = self.row_bytes() * self.height as usize;
        let i = self.index(c).or_else(|| self.index(REPLACEMENT)).unwrap_or(0);
        self.bitmaps.get(i * size..(i + 1) * size).unwrap_or_default()
    }

    /// Width of `text` on one line, in pixels.
    pub fn text_width(&self, text: &str) -> i32 {
        text.chars().count() as i32 * self.width as i32
    }

    /// The font for a screen `height` pixels tall: 8x16 below 1000 lines,
    /// 12x24 below 2000 (1080p, 1440p), 16x32 above (4K).
    pub fn for_screen(height: u32) -> &'static Font {
        match height {
            0..1000 => &SPLEEN_8X16,
            1000..2000 => &SPLEEN_12X24,
            _ => &SPLEEN_16X32,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn baked_fonts_are_complete() {
        for f in FONTS {
            let size = f.row_bytes() * f.height as usize;
            let glyphs: u32 = f.ranges.iter().map(|r| r.1 - r.0 + 1).sum();
            assert_eq!(f.bitmaps.len(), glyphs as usize * size, "{}", f.name);
            for c in (' '..='~').chain(['×', 'é', '─', '│', '█', '€']) {
                assert!(f.has(c), "{} lacks {c:?}", f.name);
            }
            assert!(!f.has('\u{1F600}'));
            assert_eq!(f.glyph('\u{1F600}'), f.glyph('?'));
            assert!(f.glyph(' ').iter().all(|&b| b == 0));
            assert!(f.glyph('A').iter().any(|&b| b != 0));
        }
        assert_eq!(Font::for_screen(800).name, "Spleen 8x16");
        assert_eq!(Font::for_screen(1440).name, "Spleen 12x24");
        assert_eq!(Font::for_screen(2160).name, "Spleen 16x32");
    }
}
