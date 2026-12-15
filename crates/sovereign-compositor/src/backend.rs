// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! Display backends: where frames go.
//!
//! The compositor draws with the CPU into the backend's canvas, then calls
//! [`DisplayBackend::present`] with the areas it changed. [`KmsDumb`]
//! (`crate::kms`) is the `/dev/dri/card0` dumb-buffer backend; [`Memory`]
//! keeps frames in RAM for tests and the smoke test's reference frames. A
//! GPU backend (Vulkan, NVIDIA GSP) implements the same trait: it owns its
//! scanout, and `present` flushes the damage however that hardware wants.

use sovereign_gfx::{Canvas, Image, Rect};

use crate::desktop::Desktop;

/// A place frames are drawn and shown.
pub trait DisplayBackend {
    /// What drives the screen, for the log.
    fn describe(&self) -> String;
    /// Screen size in pixels.
    fn size(&self) -> (u32, u32);
    /// The frame to draw into (it keeps its pixels between frames).
    fn canvas(&mut self) -> Canvas<'_>;
    /// Show the frame: `damage` lists every area changed since the last
    /// present (the backend may coalesce it).
    fn present(&mut self, damage: &[Rect]) -> Result<(), String>;
}

/// A backend in memory.
#[derive(Debug)]
pub struct Memory {
    frame: Image,
    presents: usize,
}

impl Memory {
    /// A black `width` x `height` frame.
    pub fn new(width: u32, height: u32) -> Self {
        Self { frame: Image::new(width, height, 0xff00_0000), presents: 0 }
    }

    /// The current frame.
    pub const fn frame(&self) -> &Image {
        &self.frame
    }

    /// How many frames were presented.
    pub const fn presents(&self) -> usize {
        self.presents
    }
}

impl DisplayBackend for Memory {
    fn describe(&self) -> String {
        format!("memory {}x{}", self.frame.width(), self.frame.height())
    }

    fn size(&self) -> (u32, u32) {
        (self.frame.width(), self.frame.height())
    }

    fn canvas(&mut self) -> Canvas<'_> {
        self.frame.canvas()
    }

    fn present(&mut self, _damage: &[Rect]) -> Result<(), String> {
        self.presents += 1;
        Ok(())
    }
}

/// Redraw the desktop's damage into `backend` and present it. Returns
/// whether there was anything to draw.
pub fn draw_frame(desktop: &mut Desktop, backend: &mut dyn DisplayBackend) -> Result<bool, String> {
    let damage = desktop.take_damage();
    if damage.is_empty() {
        return Ok(false);
    }
    {
        let mut canvas = backend.canvas();
        for r in &damage {
            desktop.render(&mut canvas, *r);
        }
    }
    backend.present(&damage)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::Input;

    #[test]
    fn memory_frames() {
        let mut d = Desktop::new(800, 600);
        let mut m = Memory::new(800, 600);
        assert_eq!(draw_frame(&mut d, &mut m), Ok(true));
        assert_eq!(draw_frame(&mut d, &mut m), Ok(false), "nothing changed");
        d.handle(Input::Motion { dx: 5, dy: 5 }, 0);
        assert_eq!(draw_frame(&mut d, &mut m), Ok(true));
        assert_eq!(m.presents(), 2);
        let mut full = Image::new(800, 600, 0);
        d.render(&mut full.canvas(), Rect::new(0, 0, 800, 600));
        assert!(&full == m.frame());
    }
}
