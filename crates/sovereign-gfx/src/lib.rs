// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! # sovereign-gfx
//!
//! Software 2D drawing for the Sovereign OS desktop, with no dependencies
//! and no `unsafe`:
//!
//! * [`Rect`]: signed rectangles (windows may hang off screen);
//! * [`color`]: `0xAARRGGBB` colours and integer alpha blending;
//! * [`Canvas`]: a clipped view of 32-bit pixels with a row stride (a
//!   scanout buffer or an [`Image`]): fills, gradients, outlines, rounded
//!   rectangles, blits, text and 1-bit masks;
//! * [`Damage`]: the changed areas of a frame, merged and capped;
//! * [`font`]: the Spleen bitmap fonts (8x16, 12x24, 16x32), baked in by
//!   `cargo xtask fonts`;
//! * [`symbol`]: the dingbats and shapes terminal programs use that Spleen
//!   lacks, drawn by code at any cell size.
//!
//! Every pixel a drawing call produces depends only on its arguments and
//! the clip, so redrawing any damaged area gives the same pixels as a full
//! redraw (the compositor and the smoke test's reference frames rely on it).

#![forbid(unsafe_code)]

mod canvas;
pub mod color;
mod damage;
pub mod font;
mod geom;
mod image;
pub mod symbol;

pub use canvas::{Canvas, rounded_inset};
pub use color::Color;
pub use damage::Damage;
pub use font::Font;
pub use geom::Rect;
pub use image::Image;
