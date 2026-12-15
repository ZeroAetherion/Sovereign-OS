// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! Rectangles.

/// A rectangle with a signed origin; width and height are never negative.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Rect {
    /// Left edge.
    pub x: i32,
    /// Top edge.
    pub y: i32,
    /// Width (>= 0).
    pub w: i32,
    /// Height (>= 0).
    pub h: i32,
}

impl Rect {
    /// A rectangle; a negative size becomes 0.
    pub const fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self { x, y, w: if w < 0 { 0 } else { w }, h: if h < 0 { 0 } else { h } }
    }

    /// The rectangle from (`x0`, `y0`) to (`x1`, `y1`) exclusive.
    pub const fn from_edges(x0: i32, y0: i32, x1: i32, y1: i32) -> Self {
        Self::new(x0, y0, x1.saturating_sub(x0), y1.saturating_sub(y0))
    }

    /// Whether it covers no pixel.
    pub const fn is_empty(&self) -> bool {
        self.w <= 0 || self.h <= 0
    }

    /// Right edge (exclusive).
    pub const fn right(&self) -> i32 {
        self.x.saturating_add(self.w)
    }

    /// Bottom edge (exclusive).
    pub const fn bottom(&self) -> i32 {
        self.y.saturating_add(self.h)
    }

    /// Whether (`px`, `py`) is inside.
    pub const fn contains(&self, px: i32, py: i32) -> bool {
        px >= self.x && py >= self.y && px < self.right() && py < self.bottom()
    }

    /// The common part (empty if none).
    pub fn intersect(&self, o: &Rect) -> Rect {
        let r = Rect::from_edges(
            self.x.max(o.x),
            self.y.max(o.y),
            self.right().min(o.right()),
            self.bottom().min(o.bottom()),
        );
        if r.is_empty() { Rect::default() } else { r }
    }

    /// The bounding box of both (an empty side is ignored).
    pub fn union(&self, o: &Rect) -> Rect {
        if self.is_empty() {
            return *o;
        }
        if o.is_empty() {
            return *self;
        }
        Rect::from_edges(self.x.min(o.x), self.y.min(o.y), self.right().max(o.right()), self.bottom().max(o.bottom()))
    }

    /// Whether the two overlap or share an edge.
    pub const fn touches(&self, o: &Rect) -> bool {
        !self.is_empty()
            && !o.is_empty()
            && self.x <= o.right()
            && o.x <= self.right()
            && self.y <= o.bottom()
            && o.y <= self.bottom()
    }

    /// Moved by (`dx`, `dy`).
    pub const fn offset(&self, dx: i32, dy: i32) -> Rect {
        Rect { x: self.x.saturating_add(dx), y: self.y.saturating_add(dy), w: self.w, h: self.h }
    }

    /// Shrunk by `n` on every side (grown if `n` is negative).
    pub const fn inset(&self, n: i32) -> Rect {
        Rect::new(self.x + n, self.y + n, self.w - 2 * n, self.h - 2 * n)
    }

    /// Number of pixels.
    pub const fn area(&self) -> i64 {
        self.w as i64 * self.h as i64
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn math() {
        let a = Rect::new(-10, -10, 30, 20);
        let b = Rect::new(0, 0, 100, 100);
        assert_eq!(a.intersect(&b), Rect::new(0, 0, 20, 10));
        assert_eq!(a.union(&b), Rect::new(-10, -10, 110, 110));
        assert!(a.intersect(&Rect::new(50, 50, 1, 1)).is_empty());
        assert_eq!(Rect::default().union(&a), a);
        assert!(Rect::new(0, 0, 10, 10).touches(&Rect::new(10, 0, 5, 5)), "shared edge");
        assert!(!Rect::new(0, 0, 10, 10).touches(&Rect::new(11, 0, 5, 5)));
        assert_eq!(Rect::new(0, 0, -5, 3), Rect::new(0, 0, 0, 3));
        assert_eq!(b.inset(10), Rect::new(10, 10, 80, 80));
        assert!(b.contains(99, 0) && !b.contains(100, 0));
        assert_eq!(a.offset(10, 10).area(), 600);
    }
}
