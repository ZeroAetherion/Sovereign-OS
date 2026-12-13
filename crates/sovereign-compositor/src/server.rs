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

use std::collections::BTreeMap;

use sovereign_gfx::Rect;
use sovereign_wire::{Area, Event, MAX_DAMAGE, Request, VERSION};

use crate::desktop::Desktop;

/// Most windows one client may have open.
pub const MAX_WINDOWS: usize = 16;
/// Most window pixels one client may have, in screens.
pub const MAX_SCREENS: u64 = 4;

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
}

struct Client<P> {
    name: Option<String>,
    windows: BTreeMap<u32, Win<P>>,
    out: Vec<Event>,
    /// Pixels copied out of its surfaces since the last [`Server::route`].
    copied: u64,
}

/// Every connected client.
pub struct Server<P> {
    clients: BTreeMap<u32, Client<P>>,
    next: u32,
}

impl<P> std::fmt::Debug for Server<P> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Server({} clients)", self.clients.len())
    }
}

impl<P> Default for Server<P> {
    fn default() -> Self {
        Self { clients: BTreeMap::new(), next: 1 }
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
        self.clients.insert(id, Client { name: None, windows: BTreeMap::new(), out: Vec::new(), copied: 0 });
        id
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
            if version != VERSION {
                return Err(format!("protocol version {version}, the compositor speaks {VERSION}"));
            }
            c.name = Some(if name.is_empty() { format!("client {client}") } else { name });
            let (w, h) = desktop.size();
            c.out.push(Event::Welcome { version: VERSION, width: w as u32, height: h as u32 });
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
                c.windows.insert(id, Win { id: did, width, height, surface: None, shown: false });
                Ok(())
            }
            Request::Attach { id, width, height, stride: _ } => {
                // A window the user closed meanwhile: drop the surface.
                let Some(w) = c.windows.get_mut(&id) else { return Ok(()) };
                let surface = surface.ok_or("Attach without a surface")?;
                if (width, height) != (w.width, w.height) || surface.size() != (w.width, w.height) {
                    return Err(format!("surface {width}x{height} for a {}x{} window", w.width, w.height));
                }
                w.surface = Some(surface);
                Ok(())
            }
            Request::Commit { id, serial, damage } => {
                let Some(w) = c.windows.get_mut(&id) else { return Ok(()) };
                let s = w.surface.as_ref().ok_or_else(|| format!("commit to window {id} without a surface"))?;
                // The first commit (and an empty or over-long list) takes
                // the whole surface.
                let whole = vec![Area::new(0, 0, w.width, w.height)];
                let areas = if !w.shown || damage.is_empty() || damage.len() > MAX_DAMAGE { whole } else { damage };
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
                if !w.shown {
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
            if let Event::Closed { id } = ev {
                c.windows.remove(&id);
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
    use sovereign_wire::LaunchEntry;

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
        assert_eq!(s.take_events(c), [Event::Focus { id: 5, focused: true }]);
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
}
