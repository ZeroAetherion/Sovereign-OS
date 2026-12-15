// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: GPL-2.0-only
//! Screenshots from QMP `screendump`: binary PPM (P6, maxval 255).

use std::path::Path;

use sovereign_gfx::{Image, Rect};

use crate::Result;

/// A decoded screenshot.
#[derive(Debug)]
pub struct Screen {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    rgb: Vec<u8>,
}

impl Screen {
    /// Decode a P6 PPM.
    pub fn parse(ppm: &[u8]) -> Result<Self> {
        // Header: "P6", then width, height, maxval as decimal tokens separated
        // by whitespace (with `#` comments), then one whitespace byte.
        let mut at = 0;
        let mut token = || -> Result<String> {
            loop {
                match ppm.get(at) {
                    Some(b'#') => {
                        while ppm.get(at).is_some_and(|&c| c != b'\n') {
                            at += 1;
                        }
                    }
                    Some(c) if c.is_ascii_whitespace() => at += 1,
                    Some(_) => break,
                    None => return Err("ppm: truncated header".into()),
                }
            }
            let start = at;
            while ppm.get(at).is_some_and(|c| !c.is_ascii_whitespace()) {
                at += 1;
            }
            Ok(String::from_utf8_lossy(&ppm[start..at]).into_owned())
        };
        if token()? != "P6" {
            return Err("ppm: not a binary PPM (P6)".into());
        }
        let num = |t: String| t.parse::<u32>().map_err(|_| format!("ppm: bad number {t:?}"));
        let (width, height, max) = (num(token()?)?, num(token()?)?, num(token()?)?);
        if max != 255 {
            return Err(format!("ppm: maxval {max}, expected 255"));
        }
        let data = ppm.get(at + 1..).ok_or("ppm: no pixel data")?;
        let need = width as usize * height as usize * 3;
        if data.len() < need {
            return Err(format!("ppm: {} bytes of pixels, expected {need}", data.len()));
        }
        Ok(Self { width, height, rgb: data[..need].to_vec() })
    }

    /// The pixel at (`x`, `y`) as `0xRRGGBB`.
    pub fn pixel(&self, x: u32, y: u32) -> Option<u32> {
        if x >= self.width || y >= self.height {
            return None;
        }
        let i = (y as usize * self.width as usize + x as usize) * 3;
        Some(u32::from(self.rgb[i]) << 16 | u32::from(self.rgb[i + 1]) << 8 | u32::from(self.rgb[i + 2]))
    }

    /// Check that (`x`, `y`) is `want`; the error names `what`.
    pub fn expect(&self, x: u32, y: u32, want: u32, what: &str) -> Result {
        match self.pixel(x, y) {
            Some(got) if got == want => Ok(()),
            got => Err(format!("{what}: pixel ({x},{y}) is {got:06x?}, expected {want:06x}")),
        }
    }
}

/// Where a screenshot differs from a reference frame.
#[derive(Debug, PartialEq, Eq)]
pub struct Mismatch {
    /// Differing pixels.
    pub count: usize,
    /// The first one, `(x, y, got, want)` as `0xRRGGBB`.
    pub first: (u32, u32, u32, u32),
}

impl Screen {
    /// Compare with `want` pixel for pixel, except inside `ignore`.
    pub fn compare(&self, want: &Image, ignore: &[Rect]) -> std::result::Result<(), Mismatch> {
        let mut m: Option<Mismatch> = None;
        for y in 0..self.height.min(want.height()) {
            let row = want.row(y);
            for x in 0..self.width.min(want.width()) {
                if ignore.iter().any(|r| r.contains(x as i32, y as i32)) {
                    continue;
                }
                let (got, exp) = (self.pixel(x, y).unwrap_or(0), row[x as usize] & 0x00ff_ffff);
                if got != exp {
                    let e = m.get_or_insert(Mismatch { count: 0, first: (x, y, got, exp) });
                    e.count += 1;
                }
            }
        }
        m.map_or(Ok(()), Err)
    }
}

/// Save `img` as a binary PPM (reference frames next to screenshots).
pub fn write_ppm(path: &Path, img: &Image) -> Result {
    let mut out = format!("P6\n{} {}\n255\n", img.width(), img.height()).into_bytes();
    for p in img.pixels() {
        out.extend_from_slice(&[(p >> 16) as u8, (p >> 8) as u8, *p as u8]);
    }
    std::fs::write(path, out).map_err(|e| format!("{}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_p6() {
        let mut ppm = b"P6\n# qemu\n2 2\n255\n".to_vec();
        ppm.extend_from_slice(&[255, 0, 0, 0, 255, 0, 0, 0, 255, 1, 2, 3]);
        let s = Screen::parse(&ppm).expect("parse");
        assert_eq!((s.width, s.height), (2, 2));
        assert_eq!(s.pixel(0, 0), Some(0xff0000));
        assert_eq!(s.pixel(1, 1), Some(0x010203));
        assert_eq!(s.pixel(2, 0), None);
        assert!(s.expect(1, 0, 0x00ff00, "green").is_ok());
        assert!(s.expect(1, 0, 0x0000ff, "blue").is_err());
        assert!(Screen::parse(b"P6 2 2 255\n\x00").is_err());
        assert!(Screen::parse(b"P3 1 1 255\n").is_err());
    }

    #[test]
    fn compares_with_reference() {
        let mut want = Image::new(2, 2, 0xff00_0000);
        want.canvas().fill(Rect::new(0, 0, 1, 1), 0xffff_0000);
        let mut ppm = b"P6 2 2 255\n".to_vec();
        ppm.extend_from_slice(&[255, 0, 0, 0, 0, 0, 0, 0, 0, 9, 9, 9]);
        let s = Screen::parse(&ppm).expect("parse");
        assert_eq!(s.compare(&want, &[]), Err(Mismatch { count: 1, first: (1, 1, 0x090909, 0) }));
        assert_eq!(s.compare(&want, &[Rect::new(1, 1, 1, 1)]), Ok(()));
    }
}
