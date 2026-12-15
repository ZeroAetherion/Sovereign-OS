// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! Owned pixel buffers.

use crate::{Canvas, Color, Rect};

/// An owned `width` x `height` image (stride = width).
#[derive(Clone, PartialEq, Eq)]
pub struct Image {
    width: u32,
    height: u32,
    px: Vec<Color>,
}

impl std::fmt::Debug for Image {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Image({}x{})", self.width, self.height)
    }
}

impl Image {
    /// An image filled with `fill`.
    pub fn new(width: u32, height: u32, fill: Color) -> Self {
        Self { width, height, px: vec![fill; width as usize * height as usize] }
    }

    /// Width in pixels.
    pub const fn width(&self) -> u32 {
        self.width
    }

    /// Height in pixels.
    pub const fn height(&self) -> u32 {
        self.height
    }

    /// Its area at the origin.
    pub const fn rect(&self) -> Rect {
        Rect::new(0, 0, self.width as i32, self.height as i32)
    }

    /// All pixels, row by row.
    pub fn pixels(&self) -> &[Color] {
        &self.px
    }

    /// Row `y` (empty past the bottom).
    pub fn row(&self, y: u32) -> &[Color] {
        let w = self.width as usize;
        self.px.get(y as usize * w..(y as usize + 1) * w).unwrap_or_default()
    }

    /// Row `y`, writable (empty past the bottom).
    pub fn row_mut(&mut self, y: u32) -> &mut [Color] {
        let w = self.width as usize;
        self.px.get_mut(y as usize * w..(y as usize + 1) * w).unwrap_or_default()
    }

    /// The pixel at (`x`, `y`).
    pub fn pixel(&self, x: u32, y: u32) -> Option<Color> {
        if x >= self.width {
            return None;
        }
        self.px.get(y as usize * self.width as usize + x as usize).copied()
    }

    /// A canvas drawing into it.
    pub fn canvas(&mut self) -> Canvas<'_> {
        let (w, h) = (self.width, self.height);
        Canvas::over(&mut self.px, w, h, w as usize)
    }
}
