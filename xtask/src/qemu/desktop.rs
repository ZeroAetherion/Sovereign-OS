// SPDX-License-Identifier: GPL-2.0-only
//! The desktop part of the smoke test.
//!
//! Every action is sent twice: over QMP to the guest's USB mouse and
//! keyboard (the real compositor and shell, two processes talking
//! `sovereign-wire` over a socket with memfd surfaces), and as the same
//! input to a [`Model`]: the compositor's own library with the shell's own
//! library as its client, every message encoded and decoded as on the
//! socket. Each checkpoint screenshot must equal the model's frame pixel
//! for pixel, except the clock, so the check covers the wallpaper, windows,
//! title bars, client content, the bar, the menu and the software cursor at
//! once. On a mismatch the reference frame is saved next to the screenshot
//! (`screen-<tag>-<name>-expected.ppm`).

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use sovereign_compositor::desktop::{Desktop, MenuItem};
use sovereign_compositor::input::{Button, Input, keys, us_key};
use sovereign_compositor::server::{Pixels, Server};
use sovereign_gfx::{Image, Rect};
use sovereign_sdk::power::PowerAction;
use sovereign_sdk::session::Handoff;
use sovereign_shell::Shell;
use sovereign_wire::{Area, Decoder, Event, Message, Request};

use super::{Expect, SH_READY, Smoke, text};
use crate::screen::write_ppm;
use crate::{Result, out_dir};

/// The compositor's ready line.
pub const READY: &str = "sovereign-compositor: ready ";
const STEP: Duration = Duration::from_secs(20);

/// `(width, height)` from the compositor's `ready WxH on ...` line.
pub fn parse_ready(log: &str) -> Option<(u32, u32)> {
    let rest = log.lines().find_map(|l| l.split_once(READY).map(|(_, r)| r))?;
    let (w, rest) = rest.split_once('x')?;
    let h: String = rest.chars().take_while(char::is_ascii_digit).collect();
    Some((w.parse().ok()?, h.parse().ok()?))
}

/// A shell surface: the model's memfd.
struct Mem(Rc<RefCell<Image>>);

impl Pixels for Mem {
    fn size(&self) -> (u32, u32) {
        let i = self.0.borrow();
        (i.width(), i.height())
    }

    fn read_row(&self, x: u32, y: u32, dst: &mut [u32]) -> bool {
        let i = self.0.borrow();
        match i.row(y).get(x as usize..x as usize + dst.len()) {
            Some(src) => {
                dst.copy_from_slice(src);
                true
            }
            None => false,
        }
    }
}

/// Encode `m` and decode it again, as the socket does.
fn wire<M: Message>(m: &M) -> Result<M> {
    let mut bytes = Vec::new();
    m.encode(&mut bytes);
    let mut d = Decoder::new();
    d.push(&bytes).map_err(|e| e.to_string())?;
    d.next_message::<M>().map_err(|e| e.to_string())?.ok_or_else(|| "message did not decode whole".into())
}

/// The desktop session as it should be: the compositor's desktop and
/// server with the shell as client 1.
pub struct Model {
    /// The compositor's desktop.
    pub d: Desktop,
    server: Server<Mem>,
    shell: Shell,
    client: u32,
    /// The shell's surfaces, as the shell binary keeps them.
    surfaces: BTreeMap<u32, Rc<RefCell<Image>>>,
    log: Vec<String>,
}

impl Model {
    /// A fresh `width` x `height` session once the shell connected.
    pub fn new(width: u32, height: u32) -> Result<Self> {
        let mut server = Server::new();
        let client = server.connect();
        let mut m = Self {
            d: Desktop::new(width, height),
            server,
            shell: Shell::new(),
            client,
            surfaces: BTreeMap::new(),
            log: Vec::new(),
        };
        m.pump()?;
        Ok(m)
    }

    /// Exchange messages until both sides are idle.
    fn pump(&mut self) -> Result {
        for _ in 0..1000 {
            let reqs = self.shell.take_requests();
            let mut busy = !reqs.is_empty();
            for req in reqs {
                // The shell binary's side.
                let surface = match &req {
                    Request::Attach { id, .. } => {
                        let img = self.shell.image(*id).ok_or("attach without an image")?.clone();
                        let rc = Rc::new(RefCell::new(img));
                        self.surfaces.insert(*id, rc.clone());
                        Some(Mem(rc))
                    }
                    Request::Commit { id, damage, .. } => {
                        if let (Some(img), Some(surf)) = (self.shell.image(*id), self.surfaces.get(id)) {
                            let mut surf = surf.borrow_mut();
                            let whole = [Area::new(0, 0, surf.width(), surf.height())];
                            for a in if damage.is_empty() { &whole[..] } else { &damage[..] } {
                                let Some(a) = a.clip(surf.width(), surf.height()) else { continue };
                                for y in a.y..a.y + a.h {
                                    let (x0, x1) = (a.x as usize, (a.x + a.w) as usize);
                                    surf.row_mut(y)[x0..x1].copy_from_slice(&img.row(y)[x0..x1]);
                                }
                            }
                        }
                        None
                    }
                    _ => None,
                };
                let req = wire(&req)?;
                self.server.handle(&mut self.d, self.client, req, surface).map_err(|e| format!("model: {e}"))?;
            }
            self.server.route(&mut self.d);
            let events = self.server.take_events(self.client);
            busy |= !events.is_empty();
            for ev in events {
                let ev: Event = wire(&ev)?;
                self.shell.handle(ev).map_err(|e| format!("model shell: {e}"))?;
            }
            let shell = &self.shell;
            self.surfaces.retain(|id, _| shell.image(*id).is_some());
            self.log.extend(self.d.take_log());
            if !busy {
                return Ok(());
            }
        }
        Err("model: the shell and the compositor never settle".into())
    }

    /// Apply one input event.
    pub fn input(&mut self, i: Input) -> Result {
        self.d.handle(i, 0);
        self.pump()
    }

    /// The compositor's log lines so far.
    pub fn take_log(&mut self) -> Vec<String> {
        std::mem::take(&mut self.log)
    }

    /// The whole screen.
    pub fn frame(&self) -> Image {
        let (w, h) = self.d.size();
        let mut img = Image::new(w as u32, h as u32, 0);
        self.d.render(&mut img.canvas(), Rect::new(0, 0, w, h));
        img
    }
}

/// One desktop session: the model kept in step with the guest.
struct Session {
    m: Model,
}

impl Session {
    /// Wait for the compositor started after log offset `from` and its
    /// shell's first window.
    fn start(s: &mut Smoke, from: usize) -> Result<Self> {
        // The whole line: it is parsed below, and the serial port may
        // still be carrying its tail when its start arrives.
        s.wait_for(from, &[Expect::Ended(READY.into())], Duration::from_secs(90), "desktop start")?;
        let (w, h) = parse_ready(&s.log.since(from)).ok_or("unreadable compositor `ready` line")?;
        let mut m = Model::new(w, h)?;
        let (x, y) = m.d.pointer();
        if !s.log.since(from).contains(&format!("pointer at {x},{y}")) {
            return Err(format!("compositor pointer does not start at {x},{y}"));
        }
        let welcome =
            m.take_log().into_iter().find(|l| l.starts_with("opened 'Welcome'")).ok_or("model: no Welcome")?;
        s.wait_for(
            from,
            &[
                line_of("started /bin/sovereign-shell"),
                line_of("client 1 is 'sovereign-shell'"),
                text(&format!("sovereign-shell: connected: {w}x{h}")),
                line_of(&welcome),
            ],
            Duration::from_secs(30),
            "the shell's Welcome window",
        )?;
        println!("xtask: smoke  desktop {w}x{h} ({}), shell connected", m.d.metrics().font.name);
        Ok(Self { m })
    }

    fn input(&mut self, i: Input) -> Result {
        self.m.input(i)
    }

    fn d(&self) -> &Desktop {
        &self.m.d
    }

    fn frame(&self) -> Image {
        self.m.frame()
    }

    /// The screen must show the model's frame (the clock aside).
    fn expect_screen(&self, s: &mut Smoke, name: &str) -> Result {
        let want = self.frame();
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let shot = s.screenshot(name)?;
            if (shot.width, shot.height) != (want.width(), want.height()) {
                return Err(format!(
                    "{name}: screenshot {}x{}, desktop {}x{}",
                    shot.width,
                    shot.height,
                    want.width(),
                    want.height()
                ));
            }
            match shot.compare(&want, &[self.d().clock_rect()]) {
                Ok(()) => {
                    println!("xtask: smoke  screen '{name}' matches the reference frame");
                    return Ok(());
                }
                Err(m) if Instant::now() > deadline => {
                    let path = out_dir().join(format!("screen-{}-{name}-expected.ppm", s.tag));
                    write_ppm(&path, &want)?;
                    let (x, y, got, exp) = m.first;
                    return Err(format!(
                        "screen '{name}': {} pixels differ from the reference frame ({}), first at ({x},{y}): {got:06x}, expected {exp:06x}",
                        m.count,
                        path.display()
                    ));
                }
                Err(_) => std::thread::sleep(Duration::from_millis(200)),
            }
        }
    }

    /// Mouse counts that move `delta` pixels (1:1 up to 1080 lines).
    fn counts(&self, delta: i32) -> i32 {
        let h = i64::from(self.d().size().1).max(1080);
        (i64::from(delta) * 1080 / h) as i32
    }

    fn move_by(&mut self, s: &mut Smoke, dx: i32, dy: i32) -> Result {
        s.qmp()?.mouse_move(dx, dy)?;
        self.input(Input::Motion { dx, dy })
    }

    fn move_to(&mut self, s: &mut Smoke, x: i32, y: i32) -> Result {
        let (px, py) = self.d().pointer();
        let (dx, dy) = (self.counts(x - px), self.counts(y - py));
        self.move_by(s, dx, dy)
    }

    fn button(&mut self, s: &mut Smoke, pressed: bool) -> Result {
        s.qmp()?.mouse_button("left", pressed)?;
        self.input(Input::Button { button: Button::Left, pressed })
    }

    fn click_on(&mut self, s: &mut Smoke, r: Rect) -> Result {
        self.move_to(s, r.x + r.w / 2, r.y + r.h / 2)?;
        self.button(s, true)?;
        self.button(s, false)
    }

    fn press(&mut self, codes: &[u16]) -> Result {
        for &code in codes {
            self.input(Input::Key { code, pressed: true })?;
        }
        for &code in codes.iter().rev() {
            self.input(Input::Key { code, pressed: false })?;
        }
        Ok(())
    }

    fn type_text(&mut self, s: &mut Smoke, t: &str) -> Result {
        s.qmp()?.type_text(t)?;
        for c in t.chars() {
            match c {
                '\n' => self.press(&[keys::ENTER])?,
                _ => match us_key(c).ok_or_else(|| format!("cannot type {c:?}"))? {
                    (code, true) => self.press(&[keys::LEFTSHIFT, code])?,
                    (code, false) => self.press(&[code])?,
                },
            }
        }
        Ok(())
    }

    fn chord(&mut self, s: &mut Smoke, qcodes: &[&str], codes: &[u16]) -> Result {
        s.qmp()?.chord(qcodes)?;
        self.press(codes)
    }
}

fn line_of(what: &str) -> Expect {
    text(&format!("sovereign-compositor: {what}"))
}

/// Boot lands on the desktop: drag a window, open Notes from the Apps menu,
/// type, Alt+Tab, close a window, then Ctrl+Alt+Backspace to the console.
pub fn first_session(s: &mut Smoke) -> Result {
    let mut ds = Session::start(s, 0)?;
    ds.expect_screen(s, "desktop")?;

    let w = ds.d().window_titled("Welcome").ok_or("Welcome is not open")?;
    ds.move_to(s, w.title.x + 40, w.title.y + w.title.h / 2)?;
    let from = s.log.len();
    ds.button(s, true)?;
    ds.move_by(s, 120, 72)?;
    ds.button(s, false)?;
    let f = ds.d().window_titled("Welcome").ok_or("Welcome is gone")?.frame;
    s.wait_for(from, &[line_of(&format!("moved 'Welcome' to {},{}", f.x, f.y))], STEP, "drag")?;
    ds.expect_screen(s, "dragged")?;

    let from = s.log.len();
    let apps = ds.d().apps_button();
    ds.click_on(s, apps)?;
    s.wait_for(from, &[line_of("menu opened")], STEP, "Apps button")?;
    ds.expect_screen(s, "menu")?;
    let notes = ds.d().menu_item_labeled("Notes").ok_or("no Notes menu item")?;
    ds.move_to(s, notes.x + notes.w / 2, notes.y + notes.h / 2)?;
    ds.expect_screen(s, "menu-hover")?;
    let from = s.log.len();
    ds.button(s, true)?;
    ds.button(s, false)?;
    let n = ds.d().window_titled("Notes").ok_or("Notes did not open in the model")?.frame;
    s.wait_for(
        from,
        &[line_of("launch 'Notes'"), line_of(&format!("opened 'Notes' at {},{}", n.x, n.y))],
        STEP,
        "open Notes",
    )?;
    ds.expect_screen(s, "notes")?;

    let typed_from = s.log.len();
    ds.type_text(s, TYPED)?;
    ds.expect_screen(s, "typed")?;

    let from = s.log.len();
    ds.chord(s, &["alt", "tab"], &[keys::LEFTALT, keys::TAB])?;
    s.wait_for(from, &[line_of("focus 'Welcome'")], STEP, "Alt+Tab")?;
    ds.expect_screen(s, "alt-tab")?;

    let from = s.log.len();
    let close = ds.d().window_titled("Notes").ok_or("Notes is gone")?.close;
    ds.click_on(s, close)?;
    s.wait_for(from, &[line_of("closed 'Notes'")], STEP, "close button")?;
    ds.expect_screen(s, "closed")?;

    // Leave for the console. The compositor grabs the keyboard, so nothing
    // typed on the desktop reached the console terminal (PUI-7, fixed in
    // Popcorn v3.1.2): no echo on the console, no line for the shell to run.
    let from = s.log.len();
    println!("xtask: smoke  Ctrl+Alt+Backspace");
    ds.chord(s, &["ctrl", "alt", "backspace"], &[keys::LEFTCTRL, keys::LEFTALT, keys::BACKSPACE])?;
    s.wait_for(
        from,
        &[
            text("sovereign-shell: the compositor closed the connection"),
            line_of("exiting: console session requested (exit code 202)"),
            text("ended: exit code 202; switching to the console session"),
            text(SH_READY),
            text("# "),
        ],
        Duration::from_secs(45),
        "switch to the console",
    )?;
    no_console_leak(&s.log.since(typed_from))?;
    println!("xtask: smoke  console session after the desktop; no desktop keystroke reached the console terminal");
    Ok(())
}

/// What the smoke test types into Notes.
const TYPED: &str = "Hello, Sovereign!\nPhase 2 desktop";

/// None of [`TYPED`]'s lines may reach the console while the compositor
/// grabs the keyboard, nor after it hands over to the console session: not
/// as the kernel's echo, not as a line the console shell runs.
fn no_console_leak(log: &str) -> Result {
    for l in TYPED.lines() {
        let word = l.split_whitespace().next().unwrap_or(l);
        if log.contains(l) || log.contains(&format!("sh: {word}: command not found")) {
            return Err(format!("text typed on the desktop reached the console terminal: {l:?} (PUI-7)"));
        }
    }
    Ok(())
}

/// `desktop` from the shell brings a fresh desktop back; its menu powers
/// the machine off.
pub fn second_session(s: &mut Smoke) -> Result {
    let from = s.log.len();
    println!("xtask: smoke  $ desktop");
    s.qmp()?.type_text("desktop\n")?;
    s.wait_for(
        from,
        &[
            text("sh: asking init to start the desktop session"),
            text("ended: exit code 203; switching to the desktop session"),
        ],
        Duration::from_secs(30),
        "desktop",
    )?;
    let mut ds = Session::start(s, from)?;
    ds.expect_screen(s, "desktop-again")?;

    let from = s.log.len();
    ds.chord(s, &["meta_l"], &[keys::LEFTMETA])?;
    s.wait_for(from, &[line_of("menu opened")], STEP, "Super key")?;
    ds.expect_screen(s, "super-menu")?;
    let off = ds.d().menu_item(MenuItem::Session(Handoff::Power(PowerAction::PowerOff))).ok_or("no Power off item")?;
    let from = s.log.len();
    println!("xtask: smoke  Apps menu: Power off");
    ds.click_on(s, off)?;
    s.wait_for(
        from,
        &[
            line_of("exiting: power off requested (exit code 200)"),
            text("sovereign-init: shutdown requested: power off"),
            text("ACPI S5"),
        ],
        Duration::from_secs(45),
        "power off from the desktop",
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_desktop_line_on_the_console_is_a_leak() {
        assert!(super::no_console_leak("sovereign-compositor: focus 'Welcome'\r\n# ").is_ok());
        assert!(super::no_console_leak("Hello, Sovereign!\r\nPhase 2 desktop\tsovereign-compositor: focus").is_err());
        assert!(super::no_console_leak("# sh: Phase: command not found\r\n").is_err());
    }

    use super::*;
    use sovereign_compositor::backend::{Memory, draw_frame};

    fn click(m: &mut Model, r: Rect) {
        let (px, py) = m.d.pointer();
        m.input(Input::Motion { dx: r.x + r.w / 2 - px, dy: r.y + r.h / 2 - py }).expect("move");
        m.input(Input::Button { button: Button::Left, pressed: true }).expect("press");
        m.input(Input::Button { button: Button::Left, pressed: false }).expect("release");
    }

    /// The smoke test's first session on the model: the shell's windows
    /// appear, take keys and close, and the compositor's incremental frames
    /// (what the real one presents) always equal a full redraw.
    #[test]
    fn model_session() {
        let mut m = Model::new(1280, 800).expect("model");
        let mut screen = Memory::new(1280, 800);
        let log = m.take_log();
        assert_eq!(log[0], "opened 'Welcome' at 447,183");
        assert!(m.d.window_titled("Welcome").expect("open").focused);
        let check = |m: &mut Model, screen: &mut Memory, what: &str| {
            draw_frame(&mut m.d, screen).expect("draw");
            assert!(screen.frame() == &m.frame(), "{what}: incremental frame differs");
        };
        check(&mut m, &mut screen, "start");
        let r = m.d.apps_button();
        click(&mut m, r);
        let r = m.d.menu_item_labeled("Notes").expect("Notes entry");
        click(&mut m, r);
        let n = m.d.window_titled("Notes").expect("Notes opened through the shell");
        assert!(n.focused);
        check(&mut m, &mut screen, "notes");
        for c in "Hi!".chars() {
            let (code, shift) = us_key(c).expect("key");
            if shift {
                m.input(Input::Key { code: keys::LEFTSHIFT, pressed: true }).expect("key");
            }
            m.input(Input::Key { code, pressed: true }).expect("key");
            m.input(Input::Key { code, pressed: false }).expect("key");
            if shift {
                m.input(Input::Key { code: keys::LEFTSHIFT, pressed: false }).expect("key");
            }
        }
        assert_eq!(m.shell.notes_text(), Some("Hi!"));
        check(&mut m, &mut screen, "typed");
        // The text is on screen, in the window's content area.
        let frame = m.frame();
        let ink = (n.content.y..n.content.bottom())
            .flat_map(|y| (n.content.x..n.content.right()).map(move |x| (x, y)))
            .filter(|&(x, y)| frame.pixel(x as u32, y as u32) == Some(sovereign_shell::WINDOW_TEXT))
            .count();
        assert!(ink > 20, "typed text drawn ({ink} pixels)");
        click(&mut m, n.close);
        assert!(m.d.window_titled("Notes").is_none());
        assert_eq!(m.shell.notes_text(), None, "the shell heard the close");
        check(&mut m, &mut screen, "closed");
        assert!(m.take_log().iter().all(|l| !l.contains("Hi")), "typed text is never logged");
    }

    #[test]
    fn ready_line() {
        let log = "x\r\nsovereign-compositor: ready 1280x800 on simpledrm (GOP), 1280x800@60 on connector 96 crtc 32, font Spleen 8x16, pointer at 640,400\r\n";
        assert_eq!(parse_ready(log), Some((1280, 800)));
        assert_eq!(parse_ready("nothing"), None);
    }
}
