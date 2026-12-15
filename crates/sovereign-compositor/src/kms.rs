// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! The `/dev/dri/card0` backend: one CPU-drawn dumb buffer on screen, and
//! `DIRTYFB` with the damage.
//!
//! The mode is probed, never assumed: the first connected connector's
//! preferred mode (on bare metal Aetherion's GOP device has exactly one, the
//! firmware framebuffer's). On the GOP device the kernel copies the named
//! rectangles to the real framebuffer inside `DIRTYFB`, so drawing into
//! the dumb buffer never tears; `drm::Card::dirty` keeps every call within
//! the kernel's 256-rectangle limit.

use sovereign_gfx::{Canvas, Rect};
use sovereign_sdk::drm::{self, Card, DumbBuffer, Format, Framebuffer, Output};

use crate::backend::DisplayBackend;

/// A KMS dumb-buffer display.
#[derive(Debug)]
pub struct KmsDumb {
    card: Card,
    output: Output,
    // Declared before `buffer`: the framebuffer is removed before the
    // buffer it scans out is destroyed.
    fb: Framebuffer,
    buffer: DumbBuffer,
    driver: String,
    name: String,
}

impl KmsDumb {
    /// Open `path` (normally [`drm::CARD0`]), become DRM master, probe the
    /// output and show a black buffer in its mode.
    pub fn open(path: &str) -> Result<Self, String> {
        let card = Card::open(path).map_err(|e| format!("{path}: {e}"))?;
        let (name, desc) = card.driver().map_err(|e| format!("{path}: version: {e}"))?;
        card.set_master().map_err(|e| format!("{path}: DRM master: {e}"))?;
        let output = card.find_output().map_err(|e| format!("{path}: no usable output: {e}"))?;
        let (w, h) = (output.mode.width, output.mode.height);
        let mut buffer = card.create_dumb(w, h).map_err(|e| format!("dumb buffer {w}x{h}: {e}"))?;
        let stride = buffer.stride();
        if Canvas::new(buffer.pixels_mut(), w, h, stride).is_none() {
            return Err(format!("dumb buffer {w}x{h} stride {stride}: unusable layout"));
        }
        let fb = card.add_framebuffer(&buffer, Format::Xrgb8888).map_err(|e| format!("ADDFB2: {e}"))?;
        card.show(&output, &fb).map_err(|e| format!("SETCRTC: {e}"))?;
        let driver = format!(
            "{name} ({desc}), {w}x{h}@{} on connector {} crtc {}",
            output.mode.refresh, output.connector, output.crtc
        );
        Ok(Self { card, output, fb, buffer, driver, name })
    }

    /// The output in use.
    pub const fn output(&self) -> &Output {
        &self.output
    }

    /// The display as the Workload Decks see it.
    pub fn display(&self) -> sovereign_ai::decks::Display {
        let m = &self.output.mode;
        sovereign_ai::decks::Display { driver: self.name.clone(), width: m.width, height: m.height, refresh: m.refresh }
    }
}

/// Screen rectangles as DRM clip rectangles (clipped to the screen).
pub fn to_drm(damage: &[Rect], width: u32, height: u32) -> Vec<drm::Rect> {
    let screen = Rect::new(0, 0, width as i32, height as i32);
    damage
        .iter()
        .map(|r| r.intersect(&screen))
        .filter(|r| !r.is_empty())
        .map(|r| drm::Rect::new(r.x as u32, r.y as u32, r.w as u32, r.h as u32))
        .collect()
}

impl DisplayBackend for KmsDumb {
    fn describe(&self) -> String {
        self.driver.clone()
    }

    fn size(&self) -> (u32, u32) {
        (self.buffer.width(), self.buffer.height())
    }

    fn canvas(&mut self) -> Canvas<'_> {
        let (w, h, stride) = (self.buffer.width(), self.buffer.height(), self.buffer.stride());
        // The layout was checked in `open`, so this is always `Some`.
        match Canvas::new(self.buffer.pixels_mut(), w, h, stride) {
            Some(c) => c,
            None => Canvas::empty(),
        }
    }

    fn present(&mut self, damage: &[Rect]) -> Result<(), String> {
        let (w, h) = self.size();
        self.card.dirty(&self.fb, &to_drm(damage, w, h)).map_err(|e| format!("DIRTYFB: {e}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn damage_to_drm_clips() {
        let d = [Rect::new(-5, -5, 10, 10), Rect::new(100, 100, 5, 5), Rect::new(10, 790, 20, 20)];
        assert_eq!(
            to_drm(&d, 1280, 800),
            vec![drm::Rect::new(0, 0, 5, 5), drm::Rect::new(100, 100, 5, 5), drm::Rect::new(10, 790, 20, 10)]
        );
        assert!(to_drm(&[Rect::new(2000, 0, 5, 5)], 1280, 800).is_empty());
    }
}
