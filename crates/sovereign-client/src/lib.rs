// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! # sovereign-client
//!
//! The client side of `sovereign-wire` that every desktop program shares
//! (`sovereign-shell`, `sovereign-terminal`, `sovereign-monitor`): a
//! [`Connection`] to the compositor's socket that
//!
//! * sends requests, giving each `Attach` a new sealed memfd surface
//!   (`sovereign_sdk::shm::Surface`) filled from the window's image, and
//!   copying a `Commit`'s damage from the image into the surface just
//!   before the commit goes out;
//! * receives and decodes events (descriptors never come back: any are
//!   closed).
//!
//! A program keeps each window's pixels in a private [`Image`] and only
//! writes it between commits; the surface changes only here, while no
//! commit of that window is in flight (the program waits for `Done`).

#![forbid(unsafe_code)]

use std::cell::Cell;
use std::collections::BTreeMap;
use std::io::ErrorKind;
use std::time::{Duration, Instant};

use sovereign_gfx::Image;
use sovereign_sdk::poll::Poller;
use sovereign_sdk::shm::Surface;
use sovereign_sdk::unix::Stream;
use sovereign_wire::{Area, Decoder, Event, Message, Request, SOCKET};

/// A connection to the compositor.
#[derive(Debug)]
pub struct Connection {
    stream: Stream,
    decoder: Decoder,
    buf: Vec<u8>,
    surfaces: BTreeMap<u32, Surface>,
    /// The compositor went away while a request was being sent (`EPIPE`,
    /// `ECONNRESET`): further requests are dropped and [`Connection::recv`]
    /// reports the close, as it does when the close is read first.
    closed: Cell<bool>,
}

/// Whether a socket error means the compositor closed the connection.
fn closed_by_peer(kind: ErrorKind) -> bool {
    matches!(kind, ErrorKind::BrokenPipe | ErrorKind::ConnectionReset)
}

/// Copy `area` of `img` into `surface` (same size).
fn copy(img: &Image, surface: &mut Surface, area: Area) {
    let Some(a) = area.clip(surface.width().min(img.width()), surface.height().min(img.height())) else { return };
    let stride = surface.width() as usize;
    let px = surface.pixels();
    for y in a.y..a.y + a.h {
        let (x0, x1) = (a.x as usize, (a.x + a.w) as usize);
        let at = y as usize * stride;
        px[at + x0..at + x1].copy_from_slice(&img.row(y)[x0..x1]);
    }
}

impl Connection {
    /// Connect, retrying for up to `wait` (the compositor may still be
    /// starting).
    pub fn connect(wait: Duration) -> Result<Self, String> {
        let start = Instant::now();
        let stream = loop {
            match Stream::connect(SOCKET) {
                Ok(s) => break s,
                Err(e) if start.elapsed() > wait => return Err(format!("connect to @{SOCKET}: {e}")),
                Err(_) => std::thread::sleep(Duration::from_millis(100)),
            }
        };
        Ok(Self::over(stream))
    }

    fn over(stream: Stream) -> Self {
        Self {
            stream,
            decoder: Decoder::new(),
            buf: vec![0; 16 << 10],
            surfaces: BTreeMap::new(),
            closed: Cell::new(false),
        }
    }

    /// Watch the connection in `poller` as `token`.
    pub fn watch(&self, poller: &Poller, token: u64) -> Result<(), String> {
        poller.add(&self.stream, token).map_err(|e| format!("epoll: {e}"))
    }

    fn send_all(&self, mut bytes: &[u8], mut surface: Option<&Surface>) -> Result<(), String> {
        while !bytes.is_empty() && !self.closed.get() {
            let n = match self.stream.send(bytes, surface) {
                Ok(n) => n,
                Err(e) if closed_by_peer(e.kind()) => 0,
                Err(e) => return Err(format!("send: {e}")),
            };
            if n == 0 {
                // The compositor closed the connection (it is ending the
                // session): not this program's error.
                self.closed.set(true);
                break;
            }
            bytes = &bytes[n..];
            surface = None;
        }
        Ok(())
    }

    /// Send `requests`. `image` gives each window's pixels: an `Attach`
    /// gets a new surface holding them, a `Commit` first copies its damage
    /// (all of it if it lists none) into the surface.
    /// Once the compositor has closed the connection the requests are
    /// dropped (`Ok`), and [`Connection::recv`] returns `Ok(None)`.
    pub fn send<'a>(&mut self, requests: Vec<Request>, image: impl Fn(u32) -> Option<&'a Image>) -> Result<(), String> {
        for req in requests {
            if self.closed.get() {
                return Ok(());
            }
            let mut attach = None;
            match &req {
                Request::Attach { id, width, height, .. } => {
                    let img = image(*id).ok_or("attach for a window without an image")?;
                    let mut s = Surface::new(*width, *height).map_err(|e| format!("surface: {e}"))?;
                    copy(img, &mut s, Area::new(0, 0, *width, *height));
                    self.surfaces.insert(*id, s);
                    attach = Some(*id);
                }
                Request::Commit { id, damage, .. } => {
                    let (Some(img), Some(s)) = (image(*id), self.surfaces.get_mut(id)) else { continue };
                    let whole = [Area::new(0, 0, s.width(), s.height())];
                    for a in if damage.is_empty() { &whole[..] } else { &damage[..] } {
                        copy(img, s, *a);
                    }
                }
                Request::Destroy { id } => {
                    self.surfaces.remove(id);
                }
                _ => {}
            }
            let mut bytes = Vec::new();
            req.encode(&mut bytes);
            self.send_all(&bytes, attach.and_then(|id| self.surfaces.get(&id)))?;
        }
        Ok(())
    }

    /// Drop the surfaces of windows `open` says are gone (closed by the
    /// user).
    pub fn retain_windows(&mut self, open: impl Fn(u32) -> bool) {
        self.surfaces.retain(|id, _| open(*id));
    }

    /// Wait for what the compositor sent (one read) and decode it.
    /// `Ok(None)`: it closed the connection.
    pub fn recv(&mut self) -> Result<Option<Vec<Event>>, String> {
        if self.closed.get() {
            return Ok(None);
        }
        let mut fds = Vec::new();
        let n = match self.stream.recv(&mut self.buf, &mut fds) {
            Ok(n) => n,
            Err(e) if closed_by_peer(e.kind()) => 0,
            Err(e) => return Err(format!("recv: {e}")),
        };
        if n == 0 {
            return Ok(None);
        }
        // The compositor never sends descriptors: drop (close) any.
        drop(fds);
        self.decoder.push(&self.buf[..n]).map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        while let Some(ev) = self.decoder.next_message::<Event>().map_err(|e| e.to_string())? {
            out.push(ev);
        }
        Ok(Some(out))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn title(text: &str) -> Vec<Request> {
        vec![Request::SetTitle { id: 1, title: text.into() }]
    }

    /// The compositor ending the session while a client sends (the
    /// monitor's once-a-second commit racing Ctrl+Alt+Backspace): the send
    /// is not an error, and the close is reported once, by `recv`.
    #[test]
    fn a_compositor_that_went_away_is_a_close_not_an_error() {
        let (client, compositor) = Stream::pair().expect("socketpair");
        let mut conn = Connection::over(client);
        conn.send(title("one"), |_| None).expect("send while open");
        drop(compositor);
        conn.send(title("two"), |_| None).expect("send after the close");
        conn.send(title("three"), |_| None).expect("dropped once closed");
        assert_eq!(conn.recv(), Ok(None));
        assert_eq!(conn.recv(), Ok(None));
    }
}
