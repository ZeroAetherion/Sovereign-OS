// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! Changed areas of a frame.

use crate::Rect;

/// More separate rectangles than this collapse into their bounding box.
const MAX_RECTS: usize = 32;

/// The areas that changed since the last frame: clipped to the screen,
/// touching rectangles merged, at most 32 of them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Damage {
    screen: Rect,
    rects: Vec<Rect>,
}

impl Damage {
    /// No damage on a `width` x `height` screen.
    pub fn new(width: u32, height: u32) -> Self {
        Self { screen: Rect::new(0, 0, width as i32, height as i32), rects: Vec::new() }
    }

    /// The whole screen.
    pub const fn screen(&self) -> Rect {
        self.screen
    }

    /// Mark `r` changed.
    pub fn add(&mut self, r: Rect) {
        let mut r = r.intersect(&self.screen);
        if r.is_empty() {
            return;
        }
        while let Some(i) = self.rects.iter().position(|o| o.touches(&r)) {
            r = r.union(&self.rects.swap_remove(i));
        }
        self.rects.push(r);
        if self.rects.len() > MAX_RECTS {
            let all = self.rects.iter().fold(Rect::default(), |a, b| a.union(b));
            self.rects = vec![all];
        }
    }

    /// Mark the whole screen changed.
    pub fn add_screen(&mut self) {
        self.rects = vec![self.screen];
    }

    /// Whether nothing changed.
    pub fn is_empty(&self) -> bool {
        self.rects.is_empty()
    }

    /// The changed areas so far.
    pub fn rects(&self) -> &[Rect] {
        &self.rects
    }

    /// The changed areas, leaving no damage.
    pub fn take(&mut self) -> Vec<Rect> {
        std::mem::take(&mut self.rects)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merges_clips_and_caps() {
        let mut d = Damage::new(100, 100);
        d.add(Rect::new(-5, -5, 10, 10));
        assert_eq!(d.rects(), &[Rect::new(0, 0, 5, 5)]);
        d.add(Rect::new(4, 4, 10, 10));
        assert_eq!(d.rects(), &[Rect::new(0, 0, 14, 14)], "overlap merges");
        d.add(Rect::new(50, 50, 5, 5));
        assert_eq!(d.rects().len(), 2);
        d.add(Rect::new(200, 200, 5, 5));
        assert_eq!(d.rects().len(), 2, "off screen ignored");
        assert_eq!(d.take().len(), 2);
        assert!(d.is_empty());
        for i in 0..40 {
            d.add(Rect::new(i * 2, i * 2, 1, 1));
        }
        assert!(d.rects().len() <= MAX_RECTS);
        let all = d.rects().iter().fold(Rect::default(), |a, b| a.union(b));
        assert!(all.contains(0, 0) && all.contains(78, 78));
    }
}
