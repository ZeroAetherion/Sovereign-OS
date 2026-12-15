// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! Symbols drawn by code, at any cell size.
//!
//! Terminal programs (Claude Code above all) use a handful of dingbats and
//! geometric shapes the Spleen fonts lack: check marks, ballot crosses,
//! chevrons, triangles, the spinner's asterisks and stars, a record dot.
//! Each is described here as a few shapes on a 1000-unit frame and drawn
//! into the cell with 4x4 supersampling (half coverage is solid), so it scales with the font and
//! stays deterministic (integer arithmetic only: the smoke test compares
//! terminal pixels with reference frames).
//!
//! The frame is the cell itself for symbols that must join their
//! neighbours (`⎿`, `⎯`), else a square of the cell's width (the cell's
//! height for a wide cell), centred vertically.

use crate::{Canvas, Color, Rect};

/// Where a symbol's 1000-unit frame lies in its cell.
#[derive(Clone, Copy)]
enum Frame {
    /// The whole cell.
    Cell,
    /// A centred square.
    Square,
}

/// One shape, in frame units (0..=1000 on each axis).
#[derive(Clone, Copy)]
enum Part {
    /// A stroke from (x0, y0) to (x1, y1), `t` thick, with round ends.
    Seg(i32, i32, i32, i32, i32),
    /// Open (`false`) or closed (`true`) strokes through the points.
    Path(&'static [(i32, i32)], i32, bool),
    /// A filled triangle.
    Tri([(i32, i32); 3]),
    /// A filled polygon, star-shaped around the centre given first.
    Fan((i32, i32), &'static [(i32, i32)]),
    /// A filled disc: centre and radius.
    Disc(i32, i32, i32),
    /// A circle: centre, radius and thickness.
    Ring(i32, i32, i32, i32),
    /// A filled rectangle: left, top, right, bottom.
    Bar(i32, i32, i32, i32),
}

use Part::{Bar, Disc, Fan, Path, Ring, Seg, Tri};

const STAR5: &[(i32, i32)] = &[
    (500, 70),
    (601, 381),
    (928, 381),
    (664, 573),
    (765, 884),
    (500, 692),
    (235, 884),
    (336, 573),
    (72, 381),
    (399, 381),
];
const STAR4: &[(i32, i32)] =
    &[(500, 60), (590, 410), (940, 500), (590, 590), (500, 940), (410, 590), (60, 500), (410, 410)];
const STAR6: &[(i32, i32)] = &[
    (500, 50),
    (610, 309),
    (890, 275),
    (720, 500),
    (890, 725),
    (610, 691),
    (500, 950),
    (390, 691),
    (110, 725),
    (280, 500),
    (110, 275),
    (390, 309),
];
const BOX: &[(i32, i32)] = &[(150, 150), (850, 150), (850, 850), (150, 850)];
const DIAMOND: &[(i32, i32)] = &[(500, 80), (920, 500), (500, 920), (80, 500)];
const UP: &[(i32, i32)] = &[(500, 120), (900, 860), (100, 860)];
const DOWN: &[(i32, i32)] = &[(100, 140), (900, 140), (500, 880)];
const SMALL_RIGHT: &[(i32, i32)] = &[(300, 280), (720, 500), (300, 720)];

/// The parts of `ch`, or `None` when it is not a drawn symbol.
fn parts(ch: char) -> Option<(Frame, &'static [Part])> {
    use Frame::{Cell, Square};
    Some(match ch {
        // Ticks and crosses.
        '✔' => (Square, &[Seg(140, 540, 400, 800, 170), Seg(400, 800, 880, 220, 170)]),
        '✗' | '✕' => (Square, &[Seg(220, 220, 780, 780, 100), Seg(780, 220, 220, 780, 100)]),
        '✘' | '✖' => (Square, &[Seg(200, 200, 800, 800, 170), Seg(800, 200, 200, 800, 170)]),
        '✚' => (Square, &[Bar(380, 100, 620, 900), Bar(100, 380, 900, 620)]),
        // Pointers and triangles.
        '❯' => (Square, &[Seg(300, 170, 720, 500, 150), Seg(720, 500, 300, 830, 150)]),
        '▶' => (Square, &[Tri([(200, 130), (870, 500), (200, 870)])]),
        '►' => (Square, &[Tri([(150, 250), (870, 500), (150, 750)])]),
        '◀' => (Square, &[Tri([(800, 130), (130, 500), (800, 870)])]),
        '▸' => (Square, &[Tri([(300, 280), (720, 500), (300, 720)])]),
        '◂' => (Square, &[Tri([(700, 280), (280, 500), (700, 720)])]),
        '▹' => (Square, &[Path(SMALL_RIGHT, 70, true)]),
        '⏵' => (Square, &[Tri([(250, 200), (800, 500), (250, 800)])]),
        '⏸' => (Square, &[Bar(250, 200, 420, 800), Bar(580, 200, 750, 800)]),
        '△' => (Square, &[Path(UP, 80, true)]),
        '▽' => (Square, &[Path(DOWN, 80, true)]),
        // Dots, squares and diamonds.
        '⏺' => (Square, &[Disc(500, 500, 330)]),
        '◯' => (Square, &[Ring(500, 500, 400, 80)]),
        '◉' => (Square, &[Ring(500, 500, 400, 80), Disc(500, 500, 200)]),
        '◇' => (Square, &[Path(DIAMOND, 80, true)]),
        '▪' => (Square, &[Bar(300, 300, 700, 700)]),
        '▫' => (Square, &[Path(&[(320, 320), (680, 320), (680, 680), (320, 680)], 70, true)]),
        '☐' => (Square, &[Path(BOX, 80, true)]),
        '☒' => (Square, &[Path(BOX, 80, true), Seg(300, 300, 700, 700, 90), Seg(700, 300, 300, 700, 90)]),
        '☑' => (Square, &[Path(BOX, 80, true), Seg(280, 520, 440, 690, 100), Seg(440, 690, 740, 300, 100)]),
        '⧉' => (
            Square,
            &[
                Path(&[(120, 120), (620, 120), (620, 620), (120, 620)], 70, true),
                Path(&[(380, 380), (880, 380), (880, 880), (380, 880)], 70, true),
            ],
        ),
        // Stars and asterisks (Claude Code's spinner runs ✢ ✳ ✶ ✻ ✽).
        '★' => (Square, &[Fan((500, 540), STAR5)]),
        '☆' => (Square, &[Path(STAR5, 60, true)]),
        '✦' => (Square, &[Fan((500, 500), STAR4)]),
        '✧' => (Square, &[Path(STAR4, 60, true)]),
        '✶' => (Square, &[Fan((500, 500), STAR6)]),
        '✢' => (Square, &[Seg(500, 110, 500, 890, 150), Seg(110, 500, 890, 500, 150)]),
        '✳' => (
            Square,
            &[
                Seg(500, 100, 500, 900, 90),
                Seg(100, 500, 900, 500, 90),
                Seg(217, 217, 783, 783, 90),
                Seg(783, 217, 217, 783, 90),
            ],
        ),
        '✻' => (Square, &[Seg(500, 100, 500, 900, 120), Seg(154, 300, 846, 700, 120), Seg(154, 700, 846, 300, 120)]),
        '✽' => (
            Square,
            &[
                Seg(500, 90, 500, 910, 150),
                Seg(90, 500, 910, 500, 150),
                Seg(210, 210, 790, 790, 150),
                Seg(790, 210, 210, 790, 150),
            ],
        ),
        // Arrows and returns.
        '⇅' => (
            Square,
            &[
                Seg(330, 260, 330, 880, 90),
                Tri([(330, 90), (170, 340), (490, 340)]),
                Seg(670, 120, 670, 740, 90),
                Tri([(670, 910), (510, 660), (830, 660)]),
            ],
        ),
        '↵' | '⏎' => (
            Square,
            &[Seg(800, 180, 800, 600, 90), Seg(800, 600, 330, 600, 90), Tri([(150, 600), (400, 400), (400, 800)])],
        ),
        '⚠' => (Square, &[Path(UP, 80, true), Seg(500, 380, 500, 640, 90), Disc(500, 750, 55)]),
        // Connectors that meet their neighbours.
        '⎿' => (Cell, &[Bar(375, 0, 500, 625), Bar(375, 560, 1000, 625)]),
        '⎯' => (Cell, &[Bar(0, 470, 1000, 530)]),
        _ => return None,
    })
}

/// Whether [`draw`] knows `ch`.
pub fn has(ch: char) -> bool {
    parts(ch).is_some()
}

/// Draw `ch` in the cell `r` with `fg`, over what the cell holds; `false`
/// (and nothing drawn) when `ch` is not one of the drawn symbols.
pub fn draw(c: &mut Canvas, r: Rect, ch: char, fg: Color) -> bool {
    let Some((frame, parts)) = parts(ch) else {
        return false;
    };
    if r.w <= 0 || r.h <= 0 {
        return true;
    }
    // Fine units: 8 per pixel; samples at 1, 3, 5, 7 in each pixel.
    let (fx, fy, fw, fh) = match frame {
        Frame::Cell => (0, 0, r.w * 8, r.h * 8),
        Frame::Square => {
            let side = r.w.min(r.h);
            ((r.w - side) * 4, (r.h - side) * 4, side * 8, side * 8)
        }
    };
    let geo = Geo { fx, fy, fw, fh };
    for py in 0..r.h {
        for px in 0..r.w {
            let mut hits = 0u32;
            for sy in [1, 3, 5, 7] {
                for sx in [1, 3, 5, 7] {
                    let p = (i64::from(px * 8 + sx), i64::from(py * 8 + sy));
                    if parts.iter().any(|part| geo.inside(part, p)) {
                        hits += 1;
                    }
                }
            }
            if hits > 0 {
                // Coverage counts double, so a pixel half covered is solid: a
                // one-pixel stroke stays crisp beside the bitmap glyphs.
                let a = ((hits * 2).min(16) * 255 / 16) << 24;
                c.blend(Rect::new(r.x + px, r.y + py, 1, 1), (fg & 0x00ff_ffff) | a);
            }
        }
    }
    true
}

/// The frame in fine units relative to the cell.
struct Geo {
    fx: i32,
    fy: i32,
    fw: i32,
    fh: i32,
}

type Pt = (i64, i64);

impl Geo {
    fn pt(&self, (x, y): (i32, i32)) -> Pt {
        (i64::from(self.fx + (x * self.fw + 500) / 1000), i64::from(self.fy + (y * self.fh + 500) / 1000))
    }

    /// A length in frame units, at least one pixel (8 fine units).
    fn len(&self, n: i32) -> i64 {
        i64::from((n * self.fw.min(self.fh) / 1000).max(8))
    }

    fn inside(&self, part: &Part, p: Pt) -> bool {
        match *part {
            Seg(x0, y0, x1, y1, t) => near(p, self.pt((x0, y0)), self.pt((x1, y1)), self.len(t)),
            Path(pts, t, closed) => {
                let t = self.len(t);
                let n = pts.len();
                let segs = if closed { n } else { n.saturating_sub(1) };
                (0..segs).any(|i| near(p, self.pt(pts[i]), self.pt(pts[(i + 1) % n]), t))
            }
            Tri([a, b, c]) => in_triangle(p, self.pt(a), self.pt(b), self.pt(c)),
            Fan(centre, pts) => {
                let o = self.pt(centre);
                let n = pts.len();
                (0..n).any(|i| in_triangle(p, o, self.pt(pts[i]), self.pt(pts[(i + 1) % n])))
            }
            Disc(x, y, radius) => {
                let (o, r) = (self.pt((x, y)), self.len(radius));
                dist2(p, o) <= r * r
            }
            Ring(x, y, radius, t) => {
                let (o, r, t) = (self.pt((x, y)), self.len(radius), self.len(t));
                let d = dist2(p, o);
                let (lo, hi) = ((r - t / 2).max(0), r + t / 2);
                lo * lo <= d && d <= hi * hi
            }
            Bar(x0, y0, x1, y1) => {
                let (a, b) = (self.pt((x0, y0)), self.pt((x1, y1)));
                a.0 <= p.0 && p.0 < b.0 && a.1 <= p.1 && p.1 < b.1
            }
        }
    }
}

fn dist2(a: Pt, b: Pt) -> i64 {
    (a.0 - b.0).pow(2) + (a.1 - b.1).pow(2)
}

/// Whether `p` lies within `t / 2` of the segment `a`-`b`, exactly.
fn near(p: Pt, a: Pt, b: Pt, t: i64) -> bool {
    let half = i128::from(t);
    let ab = (i128::from(b.0 - a.0), i128::from(b.1 - a.1));
    let ap = (i128::from(p.0 - a.0), i128::from(p.1 - a.1));
    let d = ab.0 * ab.0 + ab.1 * ab.1;
    if d == 0 {
        return 4 * (ap.0 * ap.0 + ap.1 * ap.1) <= half * half;
    }
    let s = (ap.0 * ab.0 + ap.1 * ab.1).clamp(0, d);
    // (p - closest) * d, compared with (t / 2) * d.
    let e = (ap.0 * d - ab.0 * s, ap.1 * d - ab.1 * s);
    4 * (e.0 * e.0 + e.1 * e.1) <= half * half * d * d
}

fn in_triangle(p: Pt, a: Pt, b: Pt, c: Pt) -> bool {
    let side = |u: Pt, v: Pt| (v.0 - u.0) * (p.1 - u.1) - (v.1 - u.1) * (p.0 - u.0);
    let (s0, s1, s2) = (side(a, b), side(b, c), side(c, a));
    (s0 >= 0 && s1 >= 0 && s2 >= 0) || (s0 <= 0 && s1 <= 0 && s2 <= 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Image, font};

    /// The cell as rows of `#` (opaque), `+` (partly covered) and `.`.
    fn render(ch: char, w: u32, h: u32) -> Vec<String> {
        let mut img = Image::new(w, h, 0xff00_0000);
        let mut c = img.canvas();
        assert!(draw(&mut c, Rect::new(0, 0, w as i32, h as i32), ch, 0xffff_ffff));
        (0..h as i32)
            .map(|y| {
                (0..w as i32)
                    .map(|x| match c.pixel(x, y).map(|p| p & 0xff) {
                        Some(0xff) => '#',
                        Some(0) | None => '.',
                        Some(_) => '+',
                    })
                    .collect()
            })
            .collect()
    }

    #[test]
    fn every_symbol_is_missing_from_spleen_and_draws_something() {
        let all = "✔✗✕✘✖✚❯▶►◀▸◂▹⏵⏸△▽⏺◯◉◇▪▫☐☒☑⧉★☆✦✧✶✢✳✻✽⇅↵⏎⚠⎿⎯";
        for ch in all.chars() {
            assert!(has(ch), "{ch}");
            for f in font::FONTS {
                assert!(!f.has(ch), "Spleen {}x{} has {ch}: use the font", f.width, f.height);
                let rows = render(ch, f.width, f.height);
                assert!(rows.iter().any(|r| r.contains('#')), "{ch} at {}x{}: {rows:#?}", f.width, f.height);
            }
        }
        assert!(!has('a'));
        let mut img = Image::new(8, 16, 0xff00_0000);
        assert!(!draw(&mut img.canvas(), Rect::new(0, 0, 8, 16), 'a', 0xffff_ffff));
    }

    #[test]
    fn shapes_sit_where_they_should() {
        // A dot in an 8x16 cell: an 8x8 square centred vertically.
        let dot = render('⏺', 8, 16);
        assert!(dot[..4].iter().chain(&dot[12..]).all(|r| r == "........"), "{dot:#?}");
        assert_eq!(dot[7], ".######.");
        // The connector reaches the top and the right edge of its cell.
        let l = render('⎿', 8, 16);
        assert_eq!(&l[0][2..5], ".#.");
        assert!(l[9].ends_with("##"), "{l:#?}");
        assert!(l[15].chars().all(|c| c == '.'), "{l:#?}");
        // Symmetric shapes stay symmetric.
        for ch in ['⏺', '✳', '✢', '◇', '⏸'] {
            for row in render(ch, 12, 24) {
                assert_eq!(row, row.chars().rev().collect::<String>(), "{ch}");
            }
        }
        // A wide cell draws a square of its height.
        let wide = render('▶', 16, 16);
        assert!(wide[8].starts_with("...#"), "{wide:#?}");
    }
}
