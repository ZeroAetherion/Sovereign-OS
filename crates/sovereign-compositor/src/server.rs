// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! The compositor's side of `sovereign-wire`: per-client state, and every
//! check that stands between a client's requests and the [`Desktop`].
//!
//! The binary decodes requests off each socket, opens the surface that
//! comes with an `Attach` (`sovereign_sdk::shm::SharedImage`, which
//! checks the memfd and its seals) and hands both to [`Server::handle`].
//! Anything a client may not do is an error: the binary sends
//! [`Event::Error`] and disconnects it. Pixels only ever reach the desktop
//! through [`Pixels::read_row`], which copies them out; a client's surface
//! is never borrowed.
//!
//! The server is generic over [`Pixels`], so tests and the smoke test's
//! model run the same code with in-memory surfaces.
//!
//! Every version from [`MIN_VERSION`] on is served as it was: a request of
//! a later version is a protocol error for a client that said an earlier
//! one in its hello, and it never gets a later event (`Placed`,
//! `Dismissed`: version 5), so Sovereign Browser v0.5.0 (version 4) and
//! older clients see the protocol they were built for.

use std::collections::BTreeMap;

use sovereign_gfx::Rect;
use sovereign_wire::{Area, Assembly, Event, MAX_DAMAGE, MIN_VERSION, Request, VERSION, paste_chunks};

/// The first version with positioned popups.
const POPUPS: u16 = 5;

use crate::desktop::Desktop;

/// Most windows one client may have open.
pub const MAX_WINDOWS: usize = 16;
/// Most window pixels one client may have, in screens (sizes the client
/// chooses; sizes the compositor configures do not count against it).
pub const MAX_SCREENS: u64 = 4;
/// Configured sizes a window may still answer.
const MAX_CONFIGURES: usize = 8;

/// A client surface the compositor can copy rows out of.
pub trait Pixels {
    /// Width and height.
    fn size(&self) -> (u32, u32);
    /// Copy `dst.len()` pixels of row `y` from column `x` into `dst`;
    /// `false` (nothing copied) if the span is outside the surface.
    fn read_row(&self, x: u32, y: u32, dst: &mut [u32]) -> bool;
}

impl Pixels for sovereign_sdk::shm::SharedImage {
    fn size(&self) -> (u32, u32) {
        (self.width(), self.height())
    }

    fn read_row(&self, x: u32, y: u32, dst: &mut [u32]) -> bool {
        sovereign_sdk::shm::SharedImage::read_row(self, x, y, dst)
    }
}

struct Win<P> {
    /// Desktop window id.
    id: u32,
    width: u32,
    height: u32,
    surface: Option<P>,
    shown: bool,
    /// Sizes the compositor configured that the client has not committed
    /// yet, oldest first.
    configured: Vec<(u32, u32)>,
    /// A surface of a configured size, taken at the next commit.
    next: Option<(P, u32, u32)>,
    /// A positioned popup (version 5), not a window.
    popup: bool,
}

struct Client<P> {
    name: Option<String>,
    /// Protocol version from its hello.
    version: u16,
    windows: BTreeMap<u32, Win<P>>,
    out: Vec<Event>,
    /// Pixels copied out of its surfaces since the last [`Server::route`].
    copied: u64,
    /// A clipboard text arriving in chunks.
    clip: Assembly,
}

/// Every connected client.
pub struct Server<P> {
    clients: BTreeMap<u32, Client<P>>,
    next: u32,
    /// Now (ms, monotonic), for the paste gate.
    now: u64,
}

impl<P> std::fmt::Debug for Server<P> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Server({} clients)", self.clients.len())
    }
}

impl<P> Default for Server<P> {
    fn default() -> Self {
        Self { clients: BTreeMap::new(), next: 1, now: 0 }
    }
}

impl<P: Pixels> Server<P> {
    /// No clients.
    pub fn new() -> Self {
        Self::default()
    }

    /// A new client; returns its id.
    pub fn connect(&mut self) -> u32 {
        let id = self.next;
        self.next += 1;
        self.clients.insert(
            id,
            Client {
                name: None,
                version: 0,
                windows: BTreeMap::new(),
                out: Vec::new(),
                copied: 0,
                clip: Assembly::new(),
            },
        );
        id
    }

    /// The time requests are handled at (ms, the clock [`Desktop::handle`]
    /// gets).
    pub fn set_now(&mut self, now: u64) {
        self.now = now;
    }

    /// Client `client` is gone: its windows and menu entries go too.
    pub fn disconnect(&mut self, desktop: &mut Desktop, client: u32) {
        if self.clients.remove(&client).is_some() {
            desktop.remove_client(client);
        }
    }

    /// The name client `client` gave in its hello.
    pub fn name(&self, client: u32) -> Option<&str> {
        self.clients.get(&client)?.name.as_deref()
    }

    /// Connected clients.
    pub fn len(&self) -> usize {
        self.clients.len()
    }

    /// Whether none are connected.
    pub fn is_empty(&self) -> bool {
        self.clients.is_empty()
    }

    /// Apply one request of `client`. `surface` is the one that came with
    /// an `Attach` (the binary opens it; `None` for other requests).
    pub fn handle(
        &mut self,
        desktop: &mut Desktop,
        client: u32,
        req: Request,
        surface: Option<P>,
    ) -> Result<(), String> {
        let c = self.clients.get_mut(&client).ok_or("unknown client")?;
        if c.name.is_none() {
            let Request::Hello { version, name } = req else { return Err("the first request must be Hello".into()) };
            if !(MIN_VERSION..=VERSION).contains(&version) {
                return Err(format!("protocol version {version}, the compositor speaks {MIN_VERSION} to {VERSION}"));
            }
            c.name = Some(if name.is_empty() { format!("client {client}") } else { name });
            c.version = version;
            desktop.report_places(client, version >= POPUPS);
            let (w, h) = desktop.size();
            c.out.push(Event::Welcome { version, width: w as u32, height: h as u32 });
            return Ok(());
        }
        if req.carries_fd() != surface.is_some() {
            return Err("a surface must come with Attach and only with it".into());
        }
        match req {
            Request::Hello { .. } => Err("Hello sent twice".into()),
            Request::Launcher { entries } => {
                desktop.set_launcher(client, entries.into_iter().map(|e| (e.id, e.label)).collect());
                Ok(())
            }
            Request::CreateWindow { id, title, width, height } => {
                if c.windows.contains_key(&id) {
                    return Err(format!("window {id} exists"));
                }
                if c.windows.len() >= MAX_WINDOWS {
                    return Err(format!("more than {MAX_WINDOWS} windows"));
                }
                let (mw, mh) = desktop.max_content();
                if !(1..=mw).contains(&width) || !(1..=mh).contains(&height) {
                    return Err(format!("window size {width}x{height} (largest {mw}x{mh})"));
                }
                let (sw, sh) = desktop.size();
                let used: u64 = c.windows.values().map(|w| u64::from(w.width) * u64::from(w.height)).sum();
                if used + u64::from(width) * u64::from(height) > MAX_SCREENS * sw as u64 * sh as u64 {
                    return Err(format!("windows larger than {MAX_SCREENS} screens together"));
                }
                let did = desktop.create_window(client, id, &title, width, height);
                c.windows.insert(
                    id,
                    Win {
                        id: did,
                        width,
                        height,
                        surface: None,
                        shown: false,
                        configured: Vec::new(),
                        next: None,
                        popup: false,
                    },
                );
                Ok(())
            }
            Request::CreatePopup { id, parent, x, y, width, height, flags } => {
                if c.version < POPUPS {
                    return Err(format!("CreatePopup needs protocol {POPUPS} (the client said {})", c.version));
                }
                if c.windows.contains_key(&id) {
                    return Err(format!("window {id} exists"));
                }
                if c.windows.len() >= MAX_WINDOWS {
                    return Err(format!("more than {MAX_WINDOWS} windows and popups"));
                }
                let a = desktop.work_area();
                if !(1..=a.w as u32).contains(&width) || !(1..=a.h as u32).contains(&height) {
                    return Err(format!("popup size {width}x{height} (largest {}x{})", a.w, a.h));
                }
                let (sw, sh) = desktop.size();
                let used: u64 = c.windows.values().map(|w| u64::from(w.width) * u64::from(w.height)).sum();
                if used + u64::from(width) * u64::from(height) > MAX_SCREENS * sw as u64 * sh as u64 {
                    return Err(format!("windows larger than {MAX_SCREENS} screens together"));
                }
                // A parent the user closed meanwhile: the popup is gone at once.
                let Some(p) = c.windows.get(&parent) else {
                    c.out.push(Event::Dismissed { id });
                    return Ok(());
                };
                if !p.shown {
                    return Err(format!("popup {id} on window {parent} before its first commit"));
                }
                match desktop.create_popup(client, id, p.id, (x, y), width, height, flags)? {
                    Some(did) => {
                        c.windows.insert(
                            id,
                            Win {
                                id: did,
                                width,
                                height,
                                surface: None,
                                shown: false,
                                configured: Vec::new(),
                                next: None,
                                popup: true,
                            },
                        );
                    }
                    None => c.out.push(Event::Dismissed { id }),
                }
                Ok(())
            }
            Request::Attach { id, width, height, stride: _ } => {
                // A window the user closed meanwhile: drop the surface.
                let Some(w) = c.windows.get_mut(&id) else { return Ok(()) };
                let surface = surface.ok_or("Attach without a surface")?;
                if surface.size() != (width, height) {
                    return Err(format!("Attach says {width}x{height}, the surface is {:?}", surface.size()));
                }
                if (width, height) == (w.width, w.height) {
                    w.surface = Some(surface);
                    w.next = None;
                } else if w.configured.contains(&(width, height)) {
                    w.next = Some((surface, width, height));
                } else {
                    return Err(format!("surface {width}x{height} for a {}x{} window", w.width, w.height));
                }
                Ok(())
            }
            Request::Commit { id, serial, damage } => {
                let Some(w) = c.windows.get_mut(&id) else { return Ok(()) };
                // A surface of a configured size: the window takes that size.
                let resized = match w.next.take() {
                    Some((next, nw, nh)) => {
                        if let Some(at) = w.configured.iter().position(|&s| s == (nw, nh)) {
                            w.configured.drain(..=at);
                        }
                        (w.width, w.height, w.surface) = (nw, nh, Some(next));
                        desktop.resize(w.id, nw, nh);
                        true
                    }
                    None => false,
                };
                let s = w.surface.as_ref().ok_or_else(|| format!("commit to window {id} without a surface"))?;
                // The first commit after showing or resizing (and an empty
                // or over-long list) takes the whole surface.
                let whole = vec![Area::new(0, 0, w.width, w.height)];
                let areas =
                    if !w.shown || resized || damage.is_empty() || damage.len() > MAX_DAMAGE { whole } else { damage };
                // `Done` goes out only after this round (`route`), so a client
                // that waits for it commits each window at most once a round:
                // at most its window pixels, at most MAX_SCREENS screens. One
                // that commits faster is flooding the compositor.
                let pixels: u64 = areas
                    .iter()
                    .filter_map(|a| a.clip(w.width, w.height))
                    .map(|a| u64::from(a.w) * u64::from(a.h))
                    .sum();
                let (sw, sh) = desktop.size();
                c.copied += pixels;
                if c.copied > MAX_SCREENS * sw as u64 * sh as u64 {
                    return Err("commits faster than the compositor answers them".into());
                }
                let img = desktop.content_mut(w.id).ok_or("window without content")?;
                let mut changed = Vec::new();
                for a in areas.into_iter().filter_map(|a| a.clip(w.width, w.height)) {
                    for y in a.y..a.y + a.h {
                        let dst = &mut img.row_mut(y)[a.x as usize..(a.x + a.w) as usize];
                        if !s.read_row(a.x, y, dst) {
                            return Err(format!("surface of window {id} is shorter than it said"));
                        }
                    }
                    changed.push(Rect::new(a.x as i32, a.y as i32, a.w as i32, a.h as i32));
                }
                if !w.shown || resized {
                    w.shown = true;
                    desktop.commit(w.id, Rect::new(0, 0, w.width as i32, w.height as i32));
                } else {
                    for r in changed {
                        desktop.commit(w.id, r);
                    }
                }
                c.out.push(Event::Done { id, serial });
                Ok(())
            }
            Request::SetTitle { id, title } => {
                if let Some(w) = c.windows.get(&id) {
                    desktop.set_title(w.id, &title);
                }
                Ok(())
            }
            Request::Activate { id } => {
                if let Some(w) = c.windows.get(&id) {
                    desktop.activate(w.id);
                }
                Ok(())
            }
            Request::Destroy { id } => {
                if let Some(w) = c.windows.remove(&id) {
                    desktop.destroy(w.id);
                }
                Ok(())
            }
            Request::Resizable { id, min_width, min_height } => {
                if c.version < 3 {
                    return Err(format!("Resizable needs protocol 3 (the client said {})", c.version));
                }
                let Some(w) = c.windows.get(&id) else { return Ok(()) };
                if w.popup {
                    return Err(format!("{id} is a popup: only windows are resizable"));
                }
                if !(1..=w.width).contains(&min_width) || !(1..=w.height).contains(&min_height) {
                    return Err(format!("minimum {min_width}x{min_height} for a {}x{} window", w.width, w.height));
                }
                desktop.set_resizable(w.id, min_width, min_height);
                Ok(())
            }
            Request::SetClipboard { id, total, offset, bytes } => {
                if c.version < 4 {
                    return Err(format!("SetClipboard needs protocol 4 (the client said {})", c.version));
                }
                let text = c.clip.push(total, offset, &bytes)?;
                if let (Some(text), Some(w)) = (text, c.windows.get(&id)) {
                    desktop.set_clipboard(w.id, text);
                }
                Ok(())
            }
            Request::RequestPaste { id, serial } => {
                if c.version < 4 {
                    return Err(format!("RequestPaste needs protocol 4 (the client said {})", c.version));
                }
                let text = c.windows.get(&id).and_then(|w| desktop.take_paste(w.id, self.now)).unwrap_or_default();
                c.out.extend(paste_chunks(id, serial, &text));
                Ok(())
            }
        }
    }

    /// Move the desktop's events into the clients' queues (forgetting
    /// windows the user closed). Ends a round: the commit budgets start over.
    pub fn route(&mut self, desktop: &mut Desktop) {
        for c in self.clients.values_mut() {
            c.copied = 0;
        }
        for (client, ev) in desktop.take_events() {
            let Some(c) = self.clients.get_mut(&client) else { continue };
            match ev {
                Event::Closed { id } | Event::Dismissed { id } => {
                    c.windows.remove(&id);
                }
                // Version 5 events for clients that speak it only (the
                // desktop reports places to those alone).
                Event::Placed { .. } if c.version < POPUPS => continue,
                Event::Configure { id, width, height, .. } => {
                    if let Some(w) = c.windows.get_mut(&id) {
                        if w.configured.len() >= MAX_CONFIGURES {
                            w.configured.remove(0);
                        }
                        w.configured.push((width, height));
                    }
                }
                _ => {}
            }
            c.out.push(ev);
        }
    }

    /// Events queued for `client`.
    pub fn take_events(&mut self, client: u32) -> Vec<Event> {
        self.clients.get_mut(&client).map(|c| std::mem::take(&mut c.out)).unwrap_or_default()
    }

    /// Clients with queued events.
    pub fn pending(&self) -> Vec<u32> {
        self.clients.iter().filter(|(_, c)| !c.out.is_empty()).map(|(&id, _)| id).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::{Button, Input};
    use sovereign_gfx::Image;
    use sovereign_wire::{LaunchEntry, popup};

    /// An in-memory surface.
    struct Mem(Image);

    impl Pixels for Mem {
        fn size(&self) -> (u32, u32) {
            (self.0.width(), self.0.height())
        }
        fn read_row(&self, x: u32, y: u32, dst: &mut [u32]) -> bool {
            let row = self.0.row(y);
            match row.get(x as usize..x as usize + dst.len()) {
                Some(src) => {
                    dst.copy_from_slice(src);
                    true
                }
                None => false,
            }
        }
    }

    fn hello(s: &mut Server<Mem>, d: &mut Desktop) -> u32 {
        let c = s.connect();
        s.handle(d, c, Request::Hello { version: VERSION, name: "test".into() }, None).expect("hello");
        assert_eq!(s.take_events(c), [Event::Welcome { version: VERSION, width: 1280, height: 800 }]);
        c
    }

    fn window(s: &mut Server<Mem>, d: &mut Desktop, c: u32, id: u32, fill: u32) {
        let create = Request::CreateWindow { id, title: format!("W{id}"), width: 40, height: 30 };
        s.handle(d, c, create, None).expect("create");
        let attach = Request::Attach { id, width: 40, height: 30, stride: 40 };
        s.handle(d, c, attach, Some(Mem(Image::new(40, 30, fill)))).expect("attach");
        s.handle(d, c, Request::Commit { id, serial: 1, damage: vec![] }, None).expect("commit");
    }

    #[test]
    fn hello_first_and_once() {
        let mut d = Desktop::new(1280, 800);
        let mut s = Server::<Mem>::new();
        let c = s.connect();
        assert!(s.handle(&mut d, c, Request::Destroy { id: 1 }, None).is_err());
        let c = s.connect();
        assert!(s.handle(&mut d, c, Request::Hello { version: 99, name: String::new() }, None).is_err());
        let c = hello(&mut s, &mut d);
        assert_eq!(s.name(c), Some("test"));
        assert!(s.handle(&mut d, c, Request::Hello { version: VERSION, name: "x".into() }, None).is_err());
    }

    #[test]
    fn windows_show_on_commit_and_copy_damage() {
        let mut d = Desktop::new(1280, 800);
        let mut s = Server::<Mem>::new();
        let c = hello(&mut s, &mut d);
        window(&mut s, &mut d, c, 5, 0xff12_3456);
        assert_eq!(s.take_events(c), [Event::Done { id: 5, serial: 1 }]);
        let w = d.window_titled("W5").expect("shown");
        s.route(&mut d);
        let (x, y) = (w.content.x, w.content.y);
        assert_eq!(s.take_events(c), [Event::Focus { id: 5, focused: true }, Event::Placed { id: 5, x, y }]);
        let mut img = Image::new(1280, 800, 0);
        d.render(&mut img.canvas(), Rect::new(0, 0, 1280, 800));
        assert_eq!(img.pixel(w.content.x as u32 + 3, w.content.y as u32 + 3), Some(0xff12_3456));

        // A later commit copies only its damage.
        let mut surf = Image::new(40, 30, 0xff00_ff00);
        surf.row_mut(2)[4] = 0xffff_0000;
        s.handle(&mut d, c, Request::Attach { id: 5, width: 40, height: 30, stride: 40 }, Some(Mem(surf)))
            .expect("attach");
        d.take_damage();
        s.handle(&mut d, c, Request::Commit { id: 5, serial: 2, damage: vec![Area::new(4, 2, 1, 1)] }, None)
            .expect("commit");
        assert_eq!(d.take_damage(), [Rect::new(w.content.x + 4, w.content.y + 2, 1, 1)]);
        let mut img = Image::new(1280, 800, 0);
        d.render(&mut img.canvas(), Rect::new(0, 0, 1280, 800));
        assert_eq!(img.pixel(w.content.x as u32 + 4, w.content.y as u32 + 2), Some(0xffff_0000));
        assert_eq!(img.pixel(w.content.x as u32 + 5, w.content.y as u32 + 2), Some(0xff12_3456), "not damaged");
    }

    #[test]
    fn refuses_what_a_client_may_not_do() {
        let mut d = Desktop::new(1280, 800);
        let mut s = Server::<Mem>::new();
        let c = hello(&mut s, &mut d);
        let create = |id, width, height| Request::CreateWindow { id, title: String::new(), width, height };
        assert!(s.handle(&mut d, c, create(1, 0, 10), None).is_err(), "empty");
        assert!(s.handle(&mut d, c, create(1, 1281, 10), None).is_err(), "wider than the screen");
        assert!(s.handle(&mut d, c, create(1, 10, 800), None).is_err(), "taller than the desktop");
        s.handle(&mut d, c, create(1, 40, 30), None).expect("create");
        assert!(s.handle(&mut d, c, create(1, 40, 30), None).is_err(), "id in use");
        assert!(
            s.handle(&mut d, c, Request::Commit { id: 1, serial: 0, damage: vec![] }, None).is_err(),
            "commit without a surface"
        );
        let attach = Request::Attach { id: 1, width: 40, height: 30, stride: 40 };
        assert!(s.handle(&mut d, c, attach.clone(), None).is_err(), "Attach without a surface");
        assert!(
            s.handle(&mut d, c, attach.clone(), Some(Mem(Image::new(40, 29, 0)))).is_err(),
            "surface smaller than the window"
        );
        assert!(
            s.handle(&mut d, c, Request::Activate { id: 1 }, Some(Mem(Image::new(40, 30, 0)))).is_err(),
            "a surface with something else"
        );
        // Too many windows, too many pixels.
        let mut d = Desktop::new(1280, 800);
        let mut s = Server::<Mem>::new();
        let c = hello(&mut s, &mut d);
        for id in 0..MAX_WINDOWS as u32 {
            s.handle(&mut d, c, create(id, 10, 10), None).expect("create");
        }
        assert!(s.handle(&mut d, c, create(99, 10, 10), None).is_err());
        let mut d = Desktop::new(1280, 800);
        let mut s = Server::<Mem>::new();
        let c = hello(&mut s, &mut d);
        let (mw, mh) = d.max_content();
        let mut refused = false;
        for id in 0..8 {
            refused |= s.handle(&mut d, c, create(id, mw, mh), None).is_err();
        }
        assert!(refused, "at most {MAX_SCREENS} screens of windows");
    }

    #[test]
    fn commit_floods_are_refused() {
        let mut d = Desktop::new(1280, 800);
        let mut s = Server::<Mem>::new();
        let c = hello(&mut s, &mut d);
        let (mw, mh) = d.max_content();
        s.handle(&mut d, c, Request::CreateWindow { id: 1, title: String::new(), width: mw, height: mh }, None)
            .expect("create");
        let attach = Request::Attach { id: 1, width: mw, height: mh, stride: mw };
        s.handle(&mut d, c, attach, Some(Mem(Image::new(mw, mh, 0)))).expect("attach");
        let commit = |serial| Request::Commit { id: 1, serial, damage: vec![] };
        // One commit per round, as a client waiting for Done sends them: fine.
        for serial in 0..10 {
            s.handle(&mut d, c, commit(serial), None).expect("commit");
            s.route(&mut d);
        }
        // Many in one round: refused.
        let flood = (0..10).map(|serial| s.handle(&mut d, c, commit(serial), None)).find(Result::is_err);
        assert!(flood.is_some(), "a commit flood is a protocol error");
    }

    #[test]
    fn configured_sizes_are_taken_with_a_commit() {
        use crate::input::keys;
        let mut d = Desktop::new(1280, 800);
        let mut s = Server::<Mem>::new();
        let c = hello(&mut s, &mut d);
        window(&mut s, &mut d, c, 1, 0xff00_00ff);
        let resizable = Request::Resizable { id: 1, min_width: 20, min_height: 10 };
        assert!(s.handle(&mut d, c, Request::Resizable { id: 1, min_width: 41, min_height: 10 }, None).is_err());
        s.handle(&mut d, c, resizable, None).expect("resizable");
        s.route(&mut d);
        s.take_events(c);
        // Super+Left: the client hears the half's size.
        for (code, pressed) in
            [(keys::LEFTMETA, true), (keys::LEFT, true), (keys::LEFT, false), (keys::LEFTMETA, false)]
        {
            d.handle(Input::Key { code, pressed }, 0);
        }
        s.route(&mut d);
        let Some(Event::Configure { id: 1, width, height, .. }) =
            s.take_events(c).into_iter().find(|e| matches!(e, Event::Configure { .. }))
        else {
            panic!("no Configure")
        };
        // A size nobody configured is refused; the configured one waits
        // for the commit.
        let attach = |w, h| Request::Attach { id: 1, width: w, height: h, stride: w };
        s.handle(&mut d, c, attach(width, height), Some(Mem(Image::new(width, height, 0xff00_ff00)))).expect("attach");
        assert_eq!(d.content_size(d.window_titled("W1").expect("open").id), Some((40, 30)), "not before the commit");
        s.handle(&mut d, c, Request::Commit { id: 1, serial: 2, damage: vec![Area::new(0, 0, 1, 1)] }, None)
            .expect("commit");
        let w = d.window_titled("W1").expect("open");
        assert_eq!((w.content.w as u32, w.content.h as u32), (width, height));
        let mut img = Image::new(1280, 800, 0);
        d.render(&mut img.canvas(), Rect::new(0, 0, 1280, 800));
        let far = (w.content.right() - 2) as u32;
        assert_eq!(img.pixel(far, w.content.bottom() as u32 - 2), Some(0xff00_ff00), "the whole new surface");
        // The old size is no longer the window's; an unconfigured one never was.
        assert!(s.handle(&mut d, c, attach(40, 30), Some(Mem(Image::new(40, 30, 0)))).is_err());
        let c2 = hello(&mut s, &mut d);
        window(&mut s, &mut d, c2, 1, 0);
        assert!(s.handle(&mut d, c2, attach(50, 30), Some(Mem(Image::new(50, 30, 0)))).is_err());
        // Protocol 2 clients cannot ask to be resizable.
        let c3 = s.connect();
        s.handle(&mut d, c3, Request::Hello { version: 2, name: "old".into() }, None).expect("v2 hello");
        assert_eq!(s.take_events(c3), [Event::Welcome { version: 2, width: 1280, height: 800 }]);
        window(&mut s, &mut d, c3, 1, 0);
        assert!(s.handle(&mut d, c3, Request::Resizable { id: 1, min_width: 1, min_height: 1 }, None).is_err());
    }

    #[test]
    fn the_clipboard_is_set_by_the_focused_window_and_pasted_after_a_press() {
        use sovereign_wire::{MAX_CHUNK, clipboard_chunks};
        let mut d = Desktop::new(1280, 800);
        let mut s = Server::<Mem>::new();
        let a = hello(&mut s, &mut d);
        let b = hello(&mut s, &mut d);
        window(&mut s, &mut d, a, 1, 0);
        window(&mut s, &mut d, b, 1, 0); // b's window is on top
        s.route(&mut d);
        let (_, _) = (s.take_events(a), s.take_events(b));
        let text = "copied ✔ ".repeat(MAX_CHUNK / 4);
        // A window without the keyboard cannot set it.
        for r in clipboard_chunks(1, &text).expect("fits") {
            s.handle(&mut d, a, r, None).expect("chunk");
        }
        assert_eq!(d.clipboard(), "");
        for r in clipboard_chunks(1, &text).expect("fits") {
            s.handle(&mut d, b, r, None).expect("chunk");
        }
        assert_eq!(d.clipboard(), text);
        assert!(d.take_log().iter().any(|l| l == &format!("clipboard: {} bytes from 'W1'", text.len())));
        // Pasting: refused without a recent press in the window...
        s.set_now(10_000);
        let paste = |serial| Request::RequestPaste { id: 1, serial };
        s.handle(&mut d, b, paste(1), None).expect("paste");
        assert_eq!(s.take_events(b), [Event::Paste { id: 1, serial: 1, total: 0, offset: 0, bytes: vec![] }]);
        // ...answered once within a second of one...
        d.handle(Input::Key { code: 30, pressed: true }, 10_000);
        d.handle(Input::Key { code: 30, pressed: false }, 10_050);
        s.route(&mut d);
        s.take_events(b);
        s.set_now(10_900);
        s.handle(&mut d, b, paste(2), None).expect("paste");
        let mut got = Assembly::new();
        let mut whole = None;
        for e in s.take_events(b) {
            let Event::Paste { id: 1, serial: 2, total, offset, bytes } = e else { panic!("{e:?}") };
            whole = got.push(total, offset, &bytes).expect("in order");
        }
        assert_eq!(whole.as_deref(), Some(text.as_str()));
        // ...and only once per press; a late one and another window get nothing.
        s.handle(&mut d, b, paste(3), None).expect("paste");
        assert!(matches!(s.take_events(b).as_slice(), [Event::Paste { total: 0, .. }]));
        d.handle(Input::Key { code: 30, pressed: true }, 20_000);
        s.set_now(21_001);
        s.handle(&mut d, b, paste(4), None).expect("paste");
        assert!(s.take_events(b).iter().any(|e| matches!(e, Event::Paste { total: 0, .. })));
        d.handle(Input::Key { code: 30, pressed: false }, 21_002);
        d.handle(Input::Key { code: 30, pressed: true }, 22_000);
        s.set_now(22_000);
        s.handle(&mut d, a, paste(5), None).expect("paste");
        assert!(s.take_events(a).iter().any(|e| matches!(e, Event::Paste { total: 0, .. })), "not focused");
        // Out-of-order chunks are a protocol error; protocol 3 clients have no clipboard.
        let bad = Request::SetClipboard { id: 1, total: 10, offset: 4, bytes: b"ab".to_vec() };
        assert!(s.handle(&mut d, b, bad, None).is_err());
        let old = s.connect();
        s.handle(&mut d, old, Request::Hello { version: 3, name: "old".into() }, None).expect("v3 hello");
        assert!(s.handle(&mut d, old, paste(1), None).is_err());
        let set = Request::SetClipboard { id: 1, total: 0, offset: 0, bytes: vec![] };
        assert!(s.handle(&mut d, old, set, None).is_err());
    }

    #[test]
    fn closed_windows_and_disconnects() {
        let mut d = Desktop::new(1280, 800);
        let mut s = Server::<Mem>::new();
        let c = hello(&mut s, &mut d);
        let entries = vec![LaunchEntry { id: 1, label: "App".into() }];
        s.handle(&mut d, c, Request::Launcher { entries }, None).expect("launcher");
        window(&mut s, &mut d, c, 1, 0xffff_ffff);
        s.take_events(c);
        // The user closes it: the client hears, later requests are ignored.
        let close = d.window_titled("W1").expect("open").close;
        let (px, py) = d.pointer();
        d.handle(Input::Motion { dx: close.x + 2 - px, dy: close.y + 2 - py }, 0);
        d.handle(Input::Button { button: Button::Left, pressed: true }, 0);
        s.route(&mut d);
        assert!(s.take_events(c).contains(&Event::Closed { id: 1 }));
        s.handle(&mut d, c, Request::Commit { id: 1, serial: 2, damage: vec![] }, None).expect("ignored");
        s.handle(&mut d, c, Request::Attach { id: 1, width: 1, height: 1, stride: 1 }, Some(Mem(Image::new(1, 1, 0))))
            .expect("ignored");
        assert!(s.take_events(c).is_empty(), "no Done for a closed window");
        // Its id can be used again.
        window(&mut s, &mut d, c, 1, 0xffff_ffff);
        assert!(d.window_titled("W1").is_some());
        assert!(d.menu_item_labeled("App").is_some());
        s.disconnect(&mut d, c);
        assert!(d.window_titled("W1").is_none() && d.menu_item_labeled("App").is_none());
        assert!(s.is_empty());
    }

    #[test]
    fn popups_need_protocol_5_and_a_shown_parent() {
        let mut d = Desktop::new(1280, 800);
        let mut s = Server::<Mem>::new();
        let c = hello(&mut s, &mut d);
        let create = |id, parent, flags| Request::CreatePopup { id, parent, x: 4, y: 6, width: 30, height: 20, flags };
        let attach = |id| Request::Attach { id, width: 30, height: 20, stride: 30 };
        // Before its parent's first commit: a protocol error.
        s.handle(&mut d, c, Request::CreateWindow { id: 1, title: "W1".into(), width: 40, height: 30 }, None)
            .expect("create");
        assert!(s.handle(&mut d, c, create(2, 1, popup::GRAB), None).is_err());
        let mut d = Desktop::new(1280, 800);
        let mut s = Server::<Mem>::new();
        let c = hello(&mut s, &mut d);
        window(&mut s, &mut d, c, 1, 0xff00_00ff);
        s.route(&mut d);
        s.take_events(c);
        s.handle(&mut d, c, create(2, 1, popup::GRAB), None).expect("popup");
        assert!(s.handle(&mut d, c, create(2, 1, 0), None).is_err(), "id in use");
        assert!(s.handle(&mut d, c, create(3, 1, 0), None).is_ok());
        let big = Request::CreatePopup { id: 9, parent: 1, x: 0, y: 0, width: 1281, height: 1, flags: 0 };
        assert!(s.handle(&mut d, c, big, None).is_err(), "wider than the screen");
        s.handle(&mut d, c, attach(2), Some(Mem(Image::new(30, 20, 0xff44_5566)))).expect("attach");
        s.handle(&mut d, c, Request::Commit { id: 2, serial: 1, damage: vec![] }, None).expect("commit");
        assert_eq!(s.take_events(c), [Event::Done { id: 2, serial: 1 }]);
        let w = d.window_titled("W1").expect("open");
        let (_, r) = d.popups()[0];
        assert_eq!((r.x, r.y), (w.content.x + 4, w.content.y + 6));
        let mut img = Image::new(1280, 800, 0);
        d.render(&mut img.canvas(), Rect::new(0, 0, 1280, 800));
        assert_eq!(img.pixel(r.x as u32 + 1, r.y as u32 + 1), Some(0xff44_5566));
        s.route(&mut d);
        assert!(s.take_events(c).contains(&Event::Placed { id: 2, x: r.x, y: r.y }));
        assert!(
            s.handle(&mut d, c, Request::Resizable { id: 2, min_width: 1, min_height: 1 }, None).is_err(),
            "a popup is sized by its client"
        );
        // Escape dismisses the menu; its id is free again.
        d.handle(Input::Key { code: crate::input::keys::ESC, pressed: true }, 0);
        d.handle(Input::Key { code: crate::input::keys::ESC, pressed: false }, 0);
        s.route(&mut d);
        assert!(s.take_events(c).contains(&Event::Dismissed { id: 2 }));
        s.handle(&mut d, c, create(2, 1, 0), None).expect("id free again");
        // A parent the user closed: Dismissed at once.
        s.handle(&mut d, c, create(7, 42, 0), None).expect("no error");
        assert_eq!(s.take_events(c), [Event::Dismissed { id: 7 }]);
    }

    #[test]
    fn old_clients_never_see_popups() {
        let mut d = Desktop::new(1280, 800);
        let mut s = Server::<Mem>::new();
        let old = s.connect();
        s.handle(&mut d, old, Request::Hello { version: 4, name: "browser".into() }, None).expect("v4 hello");
        assert_eq!(s.take_events(old), [Event::Welcome { version: 4, width: 1280, height: 800 }]);
        window(&mut s, &mut d, old, 1, 0);
        s.route(&mut d);
        let ev = s.take_events(old);
        assert!(ev.iter().all(|e| !matches!(e, Event::Placed { .. } | Event::Dismissed { .. })), "{ev:?}");
        let create = Request::CreatePopup { id: 2, parent: 1, x: 0, y: 0, width: 10, height: 10, flags: 0 };
        assert!(s.handle(&mut d, old, create, None).is_err());
    }
}
