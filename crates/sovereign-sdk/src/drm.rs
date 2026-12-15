// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MIT OR Apache-2.0
//! DRM/KMS display output (`/dev/dri/card0`): find a connected output,
//! allocate CPU-drawn *dumb buffers*, show one, and tell the kernel which
//! rectangles changed (`DIRTYFB`).
//!
//! On Aetherion this drives VirtIO-GPU under QEMU or, on bare metal (any GPU
//! Aetherion has no driver for, e.g. NVIDIA), the firmware framebuffer as a
//! `simpledrm`-style device with one fixed mode. On the GOP device a page
//! flip copies the whole screen while `DIRTYFB` copies only the rectangles
//! named, so a compositor keeps one buffer on screen and calls
//! [`Card::dirty`] with its damage. [`Card::dirty`] coalesces damage to the
//! kernel's limit of [`MAX_DIRTY_RECTS`] rectangles per call.
//!
//! Formats: [`Format::Xrgb8888`] and [`Format::Argb8888`], 32 bits per pixel
//! as `0xAARRGGBB` words (B, G, R, A in memory).
//!
//! The card's file descriptor is never handed out: dumb buffers are exposed
//! as `&mut [u32]` (see `sys::map`), which is sound only while no other
//! process can map them.

use std::fs::OpenOptions;
use std::io;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::fs::OpenOptionsExt;
use std::sync::Arc;

use crate::sys;

/// The primary card.
pub const CARD0: &str = "/dev/dri/card0";
/// Most rectangles one [`Card::dirty`] passes to the kernel.
pub const MAX_DIRTY_RECTS: usize = sys::drm::MAX_CLIPS;

/// `DRM_MODE_CONNECTED`.
const CONNECTED: u32 = 1;

/// A rectangle in pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Rect {
    /// Left edge.
    pub x: u32,
    /// Top edge.
    pub y: u32,
    /// Width.
    pub w: u32,
    /// Height.
    pub h: u32,
}

impl Rect {
    /// A rectangle.
    pub const fn new(x: u32, y: u32, w: u32, h: u32) -> Self {
        Self { x, y, w, h }
    }

    /// Whether it covers no pixel.
    pub const fn is_empty(&self) -> bool {
        self.w == 0 || self.h == 0
    }

    /// Right edge (exclusive), saturating.
    pub const fn right(&self) -> u32 {
        self.x.saturating_add(self.w)
    }

    /// Bottom edge (exclusive), saturating.
    pub const fn bottom(&self) -> u32 {
        self.y.saturating_add(self.h)
    }

    /// The part inside a `width` x `height` area.
    pub fn clip(&self, width: u32, height: u32) -> Rect {
        let (x, y) = (self.x.min(width), self.y.min(height));
        Rect::new(x, y, self.right().min(width) - x, self.bottom().min(height) - y)
    }

    /// The common part (empty if none).
    pub fn intersect(&self, o: &Rect) -> Rect {
        let (x, y) = (self.x.max(o.x), self.y.max(o.y));
        let (r, b) = (self.right().min(o.right()), self.bottom().min(o.bottom()));
        if r <= x || b <= y { Rect::default() } else { Rect::new(x, y, r - x, b - y) }
    }

    /// The smallest rectangle holding both (an empty one adds nothing).
    pub fn union(&self, o: &Rect) -> Rect {
        if self.is_empty() {
            return *o;
        }
        if o.is_empty() {
            return *self;
        }
        let (x, y) = (self.x.min(o.x), self.y.min(o.y));
        Rect::new(x, y, self.right().max(o.right()) - x, self.bottom().max(o.bottom()) - y)
    }

    /// Whether `(px, py)` is inside.
    pub const fn contains(&self, px: u32, py: u32) -> bool {
        px >= self.x && py >= self.y && px < self.right() && py < self.bottom()
    }
}

/// Reduce `damage` inside a `width` x `height` screen to at most `max`
/// rectangles that still cover every damaged pixel.
///
/// Rectangles are clipped to the screen and empty ones dropped. If more than
/// `max` remain, the screen is cut into `max` horizontal bands and each band
/// gets the bounding box of the damage inside it: never more than `max`
/// rectangles, and scattered damage stays far smaller than one bounding box.
pub fn coalesce(damage: &[Rect], width: u32, height: u32, max: usize) -> Vec<Rect> {
    if max == 0 {
        return Vec::new();
    }
    let rects: Vec<Rect> = damage.iter().map(|r| r.clip(width, height)).filter(|r| !r.is_empty()).collect();
    if rects.len() <= max {
        return rects;
    }
    let bands = (max as u32).min(height);
    let band_h = height.div_ceil(bands);
    let mut out = vec![Rect::default(); bands as usize];
    for r in &rects {
        let (first, last) = (r.y / band_h, (r.bottom() - 1) / band_h);
        for b in first..=last.min(bands - 1) {
            let band = Rect::new(0, b * band_h, width, band_h);
            let part = r.intersect(&band);
            out[b as usize] = out[b as usize].union(&part);
        }
    }
    out.retain(|r| !r.is_empty());
    out
}

/// Pixel format of a framebuffer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    /// `XR24`: `0x00RRGGBB`, alpha ignored.
    Xrgb8888,
    /// `AR24`: `0xAARRGGBB`.
    Argb8888,
}

impl Format {
    /// The DRM fourcc code.
    pub const fn fourcc(self) -> u32 {
        match self {
            Format::Xrgb8888 => u32::from_le_bytes(*b"XR24"),
            Format::Argb8888 => u32::from_le_bytes(*b"AR24"),
        }
    }
}

/// A display mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mode {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// Refresh rate in Hz.
    pub refresh: u32,
    raw: sys::drm::ModeInfo,
}

impl Mode {
    fn from_raw(raw: sys::drm::ModeInfo) -> Self {
        Self { width: u32::from(raw.hdisplay), height: u32::from(raw.vdisplay), refresh: raw.vrefresh, raw }
    }

    /// The mode's name, e.g. `2560x1440`.
    pub fn name(&self) -> String {
        let end = self.raw.name.iter().position(|&c| c == 0).unwrap_or(self.raw.name.len());
        String::from_utf8_lossy(&self.raw.name[..end]).into_owned()
    }
}

/// A connected display: connector, the CRTC that can drive it, its
/// preferred (first) mode and physical size.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Output {
    /// Connector id.
    pub connector: u32,
    /// CRTC id.
    pub crtc: u32,
    /// The mode to use.
    pub mode: Mode,
    /// Physical size in millimetres (0 if unknown).
    pub size_mm: (u32, u32),
}

/// A completion event read from the card.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    /// A page flip reached the screen.
    FlipComplete {
        /// The cookie passed to [`Card::page_flip`].
        cookie: u64,
        /// Vblank sequence number.
        sequence: u32,
    },
    /// A vblank event (`WAIT_VBLANK`).
    Vblank {
        /// Its cookie.
        cookie: u64,
        /// Vblank sequence number.
        sequence: u32,
    },
}

/// Decode `struct drm_event_vblank` records.
fn decode_events(b: &[u8]) -> Vec<Event> {
    let mut out = Vec::new();
    let mut at = 0;
    while at + 8 <= b.len() {
        let r32 = |o: usize| u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]);
        let (kind, len) = (r32(at), r32(at + 4) as usize);
        if len < 8 || at + len > b.len() {
            break;
        }
        if len >= 32 {
            let cookie = u64::from_le_bytes(b[at + 8..at + 16].try_into().unwrap_or_default());
            let sequence = r32(at + 24);
            match kind {
                1 => out.push(Event::Vblank { cookie, sequence }),
                2 => out.push(Event::FlipComplete { cookie, sequence }),
                _ => {}
            }
        }
        at += len;
    }
    out
}

/// An open DRM card.
#[derive(Debug)]
pub struct Card {
    fd: Arc<OwnedFd>,
}

impl Card {
    /// Open `path` (e.g. [`CARD0`]) read-write and non-blocking. The first
    /// process that does so on Aetherion becomes DRM master.
    pub fn open(path: &str) -> crate::Result<Self> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(i32::try_from(rustix::fs::OFlags::NONBLOCK.bits()).unwrap_or(0))
            .open(path)?;
        Ok(Self { fd: Arc::new(OwnedFd::from(file)) })
    }

    fn raw(&self) -> BorrowedFd<'_> {
        self.fd.as_fd()
    }

    /// Driver `(name, description)`.
    pub fn driver(&self) -> crate::Result<(String, String)> {
        let (_, _, name, desc) = sys::drm::version(self.raw())?;
        Ok((name, desc))
    }

    /// `DRM_CAP_*` value.
    pub fn cap(&self, cap: u64) -> crate::Result<u64> {
        sys::drm::get_cap(self.raw(), cap)
    }

    /// Become DRM master (needed for mode setting and [`Card::dirty`]).
    pub fn set_master(&self) -> crate::Result<()> {
        sys::drm::set_master(self.raw(), true)
    }

    /// Give up DRM master.
    pub fn drop_master(&self) -> crate::Result<()> {
        sys::drm::set_master(self.raw(), false)
    }

    /// The first connected connector with a mode and a usable CRTC.
    pub fn find_output(&self) -> crate::Result<Output> {
        let res = sys::drm::resources(self.raw())?;
        for &id in &res.connectors {
            let c = sys::drm::connector(self.raw(), id)?;
            let Some(&mode) = c.modes.first() else { continue };
            if c.connection != CONNECTED {
                continue;
            }
            // The CRTC the current encoder drives, else any CRTC an encoder
            // of this connector can use.
            let mut crtc = None;
            for enc in std::iter::once(c.encoder).chain(c.encoders.iter().copied()).filter(|&e| e != 0) {
                let (current, possible) = sys::drm::encoder(self.raw(), enc)?;
                crtc = (current != 0)
                    .then_some(current)
                    .or_else(|| res.crtcs.iter().enumerate().find(|(i, _)| possible & (1 << i) != 0).map(|(_, &c)| c));
                if crtc.is_some() {
                    break;
                }
            }
            if let Some(crtc) = crtc {
                return Ok(Output { connector: id, crtc, mode: Mode::from_raw(mode), size_mm: c.mm });
            }
        }
        Err(io::Error::new(io::ErrorKind::NotFound, "no connected display"))
    }

    /// A zeroed 32 bpp dumb buffer of `width` x `height`, mapped.
    pub fn create_dumb(&self, width: u32, height: u32) -> crate::Result<DumbBuffer> {
        let (handle, pitch, size) = sys::drm::create_dumb(self.raw(), width, height, 32)?;
        let mut buf = DumbBuffer { card: self.fd.clone(), handle, width, height, pitch, map: None };
        let offset = sys::drm::map_dumb(self.raw(), handle)?;
        let bytes = usize::try_from(size).map_err(|_| io::Error::from(io::ErrorKind::InvalidData))?;
        if pitch % 4 != 0 || u64::from(pitch) * u64::from(height) > size || pitch / 4 < width {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "dumb buffer layout"));
        }
        buf.map = Some(sys::map::Mapping::dumb(self.raw(), offset, bytes)?);
        Ok(buf)
    }

    /// Make `buffer` a framebuffer in `format`.
    pub fn add_framebuffer(&self, buffer: &DumbBuffer, format: Format) -> crate::Result<Framebuffer> {
        let id =
            sys::drm::add_fb2(self.raw(), (buffer.width, buffer.height), format.fourcc(), buffer.handle, buffer.pitch)?;
        Ok(Framebuffer { card: self.fd.clone(), id, width: buffer.width, height: buffer.height })
    }

    /// Show `fb` on `output` in its mode (mode setting; master only).
    pub fn show(&self, output: &Output, fb: &Framebuffer) -> crate::Result<()> {
        sys::drm::set_crtc(self.raw(), output.crtc, fb.id, (0, 0), &[output.connector], &output.mode.raw)
    }

    /// Tell the kernel that `damage` of `fb` changed (master only). Damage is
    /// coalesced to at most [`MAX_DIRTY_RECTS`] rectangles; an empty list
    /// does nothing (use the whole framebuffer to refresh everything).
    pub fn dirty(&self, fb: &Framebuffer, damage: &[Rect]) -> crate::Result<()> {
        let rects = coalesce(damage, fb.width.min(0xffff), fb.height.min(0xffff), MAX_DIRTY_RECTS);
        if rects.is_empty() {
            return Ok(());
        }
        let clips: Vec<sys::drm::ClipRect> = rects
            .iter()
            .map(|r| sys::drm::ClipRect { x1: r.x as u16, y1: r.y as u16, x2: r.right() as u16, y2: r.bottom() as u16 })
            .collect();
        sys::drm::dirty_fb(self.raw(), fb.id, &clips)
    }

    /// Flip `output` to `fb`; a [`Event::FlipComplete`] with `cookie` becomes
    /// readable at the next vblank ([`Card::read_events`]).
    pub fn page_flip(&self, output: &Output, fb: &Framebuffer, cookie: u64) -> crate::Result<()> {
        sys::drm::page_flip(self.raw(), output.crtc, fb.id, cookie)
    }

    /// Completion events that are due (none if nothing is ready).
    pub fn read_events(&self) -> crate::Result<Vec<Event>> {
        let mut b = [0u8; 1024];
        match rustix::io::read(self.raw(), &mut b) {
            Ok(n) => Ok(decode_events(&b[..n])),
            Err(rustix::io::Errno::AGAIN) => Ok(Vec::new()),
            Err(e) => Err(e.into()),
        }
    }
}

impl crate::poll::sealed::Source for Card {
    fn source_fd(&self) -> BorrowedFd<'_> {
        self.raw()
    }
}
impl crate::poll::Pollable for Card {}

/// A CPU-drawable dumb buffer, unmapped and destroyed on drop.
#[derive(Debug)]
pub struct DumbBuffer {
    card: Arc<OwnedFd>,
    handle: u32,
    width: u32,
    height: u32,
    pitch: u32,
    map: Option<sys::map::Mapping>,
}

impl DumbBuffer {
    /// Width in pixels.
    pub fn width(&self) -> u32 {
        self.width
    }

    /// Height in pixels.
    pub fn height(&self) -> u32 {
        self.height
    }

    /// Pixels per row (the stride, at least the width).
    pub fn stride(&self) -> usize {
        (self.pitch / 4) as usize
    }

    /// The pixels (`0xAARRGGBB`), `stride()` per row, `height()` rows (and
    /// possibly padding after them).
    pub fn pixels_mut(&mut self) -> &mut [u32] {
        match self.map.as_mut() {
            Some(m) => m.words(),
            None => &mut [],
        }
    }
}

impl Drop for DumbBuffer {
    fn drop(&mut self) {
        // Unmap first, then let the kernel free the buffer.
        self.map = None;
        let _ = sys::drm::destroy_dumb(self.card.as_fd(), self.handle);
    }
}

/// A framebuffer (a dumb buffer registered for scanout), removed on drop;
/// a display showing it is turned off then.
#[derive(Debug)]
pub struct Framebuffer {
    card: Arc<OwnedFd>,
    id: u32,
    width: u32,
    height: u32,
}

impl Framebuffer {
    /// The framebuffer id.
    pub fn id(&self) -> u32 {
        self.id
    }
}

impl Drop for Framebuffer {
    fn drop(&mut self) {
        let _ = sys::drm::rm_fb(self.card.as_fd(), self.id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every pixel of `damage` (clipped) is inside some rectangle of `out`.
    fn covers(damage: &[Rect], out: &[Rect], w: u32, h: u32) -> bool {
        damage
            .iter()
            .map(|r| r.clip(w, h))
            .all(|r| (r.y..r.bottom()).all(|y| (r.x..r.right()).all(|x| out.iter().any(|o| o.contains(x, y)))))
    }

    #[test]
    fn rect_math() {
        let a = Rect::new(10, 10, 20, 20);
        assert_eq!(a.intersect(&Rect::new(25, 25, 10, 10)), Rect::new(25, 25, 5, 5));
        assert!(a.intersect(&Rect::new(30, 0, 5, 5)).is_empty());
        assert_eq!(a.union(&Rect::new(0, 0, 1, 1)), Rect::new(0, 0, 30, 30));
        assert_eq!(a.union(&Rect::default()), a);
        assert_eq!(Rect::new(90, 90, 50, 50).clip(100, 100), Rect::new(90, 90, 10, 10));
        assert!(Rect::new(200, 0, 5, 5).clip(100, 100).is_empty());
    }

    #[test]
    fn coalesce_keeps_small_damage_as_is() {
        let d = [Rect::new(0, 0, 4, 4), Rect::new(500, 500, 0, 9), Rect::new(90, 90, 20, 20)];
        assert_eq!(coalesce(&d, 100, 100, 256), vec![Rect::new(0, 0, 4, 4), Rect::new(90, 90, 10, 10)]);
    }

    #[test]
    fn coalesce_caps_and_covers() {
        // 1000 scattered 3x3 squares on a 640x480 screen, capped at 16.
        let d: Vec<Rect> = (0..1000u32).map(|i| Rect::new((i * 37) % 637, (i * 91) % 477, 3, 3)).collect();
        let out = coalesce(&d, 640, 480, 16);
        assert!(out.len() <= 16);
        assert!(covers(&d, &out, 640, 480));
        // A rectangle spanning several bands is split between them.
        let tall = [Rect::new(5, 0, 2, 480), Rect::new(600, 10, 3, 3), Rect::new(10, 400, 3, 3)];
        let out = coalesce(&tall, 640, 480, 2);
        assert!(out.len() <= 2 && covers(&tall, &out, 640, 480));
        // Aetherion's real limit.
        let many: Vec<Rect> = (0..300).map(|i| Rect::new(i, i, 1, 1)).collect();
        let out = coalesce(&many, 2560, 1440, MAX_DIRTY_RECTS);
        assert!(out.len() <= MAX_DIRTY_RECTS && covers(&many, &out, 2560, 1440));
    }

    #[test]
    fn flip_events_decode() {
        let mut b = vec![0u8; 64];
        b[0..4].copy_from_slice(&2u32.to_le_bytes());
        b[4..8].copy_from_slice(&32u32.to_le_bytes());
        b[8..16].copy_from_slice(&0xfeedu64.to_le_bytes());
        b[24..28].copy_from_slice(&7u32.to_le_bytes());
        b[32..36].copy_from_slice(&1u32.to_le_bytes());
        b[36..40].copy_from_slice(&32u32.to_le_bytes());
        assert_eq!(
            decode_events(&b),
            vec![Event::FlipComplete { cookie: 0xfeed, sequence: 7 }, Event::Vblank { cookie: 0, sequence: 0 }]
        );
        assert!(decode_events(&b[..20]).is_empty());
    }

    #[test]
    fn fourcc_codes() {
        assert_eq!(Format::Xrgb8888.fourcc(), 0x3432_5258);
        assert_eq!(Format::Argb8888.fourcc(), 0x3432_5241);
    }
}
