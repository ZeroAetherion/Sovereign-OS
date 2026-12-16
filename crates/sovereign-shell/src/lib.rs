// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! # sovereign-shell
//!
//! The desktop shell: the compositor's first client. It gives the Apps
//! menu its entries and runs the two built-in apps, Welcome (what the
//! desktop can do, with a button per app) and Notes (a scratch text area;
//! Ctrl+C copies all of it, Ctrl+V pastes, through the compositor's
//! clipboard, `sovereign-wire` v4),
//! each in a window drawn here and shown by the compositor. Terminal and
//! Monitor are programs of their own (`/bin/sovereign-terminal`,
//! `/bin/sovereign-monitor`): choosing one asks the binary to start it
//! ([`Shell::take_spawns`]), and it connects to the compositor as a
//! client itself.
//!
//! [`Shell`] is the whole client as a deterministic state machine: events
//! from the compositor go in ([`Shell::handle`]), requests come out
//! ([`Shell::take_requests`]) and every window's pixels live in a private
//! [`Image`] ([`Shell::image`]). The binary (`src/main.rs`) connects it to
//! the compositor: it mirrors each image into a sealed memfd surface and
//! copies the damage into it just before each commit; the smoke test runs
//! the same machine in-process against the compositor's library to compute
//! the expected screens.
//!
//! A window commits again only after the compositor answered the last
//! commit with `Done`, so the surface is never written while the
//! compositor copies it; changes made meanwhile are merged into the next
//! commit.

#![forbid(unsafe_code)]

pub mod open_url;

use sovereign_gfx::color::{Color, rgb};
use sovereign_gfx::{Damage, Font, Image, Rect};
use sovereign_wire::{
    Area, Assembly, Event, KeyState, LaunchEntry, PointerButton, Request, VERSION, clipboard_chunks, mods,
};

/// The name the shell gives the compositor.
pub const NAME: &str = "sovereign-shell";

/// Window body.
pub const WINDOW_BG: Color = rgb(0xf4, 0xf5, 0xf8);
/// Text in window bodies.
pub const WINDOW_TEXT: Color = rgb(0x1c, 0x21, 0x2b);
/// Secondary text in window bodies.
pub const WINDOW_DIM: Color = rgb(0x7a, 0x82, 0x93);
/// Headings and the caret.
pub const ACCENT: Color = rgb(0x4f, 0x8c, 0xff);
/// A Welcome button.
pub const BUTTON: Color = rgb(0xe1, 0xe5, 0xed);
/// A Welcome button under the pointer.
pub const BUTTON_HOVER: Color = rgb(0xcf, 0xdc, 0xf7);
/// Text on a pressed Welcome button (on [`ACCENT`]).
pub const BUTTON_PRESSED_TEXT: Color = rgb(0xff, 0xff, 0xff);

/// Linux key codes the apps use.
mod keys {
    pub const BACKSPACE: u16 = 14;
    pub const ENTER: u16 = 28;
    pub const C: u16 = 46;
    pub const V: u16 = 47;
}

/// An app of the Apps menu; its value is its entry id.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum App {
    /// What the desktop can do, and its shortcuts.
    Welcome = 1,
    /// A scratch text area.
    Notes = 2,
    /// A terminal running `sovereign-sh` (its own program).
    Terminal = 3,
    /// CPU, memory and processes (its own program).
    Monitor = 4,
    /// The file manager (`sovereign-files`, which the shell keeps running:
    /// this entry asks it for its window).
    Files = 5,
    /// Sovereign Browser (its own program, one per launch).
    Browser = 6,
}

impl App {
    /// All, in menu order.
    pub const ALL: [App; 6] = [App::Welcome, App::Notes, App::Terminal, App::Monitor, App::Files, App::Browser];
    /// The buttons of the Welcome window, left to right.
    pub const BUTTONS: [App; 3] = [App::Terminal, App::Monitor, App::Notes];

    /// Window title and menu label.
    pub const fn title(self) -> &'static str {
        match self {
            App::Welcome => "Welcome",
            App::Notes => "Notes",
            App::Terminal => "Terminal",
            App::Monitor => "Monitor",
            App::Files => "Files",
            App::Browser => "Browser",
        }
    }

    /// The program that runs it, for the apps that are not the shell's.
    pub const fn program(self) -> Option<&'static str> {
        match self {
            App::Terminal => Some("/bin/sovereign-terminal"),
            App::Monitor => Some("/bin/sovereign-monitor"),
            App::Files => Some("/bin/sovereign-files"),
            App::Browser => Some("/bin/sovereign-browser"),
            App::Welcome | App::Notes => None,
        }
    }

    /// The app behind Apps menu entry `entry`.
    pub fn from_entry(entry: u32) -> Option<App> {
        App::ALL.into_iter().find(|a| *a as u32 == entry)
    }

    /// Content size in character cells (the shell's own windows).
    const fn cells(self) -> (u32, u32) {
        match self {
            App::Notes => (40, 10),
            _ => (46, 14),
        }
    }
}

/// The Welcome window's text.
pub const WELCOME: [&str; 11] = [
    "Welcome to Sovereign OS",
    "A pure-Rust desktop on the Aetherion kernel.",
    "",
    "Drag a window by its title bar. The Apps",
    "button (bottom left) opens the apps and the",
    "session menu: Console, Restart, Power off.",
    "",
    "Super          Apps menu",
    "Alt+Tab        next window",
    "Alt+F4         close the window",
    "Ctrl+Alt+Bksp  console session",
];

/// Shown in an empty Notes window.
pub const NOTES_HINT: &str = "Type here.";
/// Most characters Notes keeps.
const NOTES_MAX: usize = 4096;
/// Notes' smallest size in cells.
const NOTES_MIN: (u32, u32) = (20, 4);

struct Window {
    id: u32,
    app: App,
    /// Its size in character cells (Notes: as resized).
    cells: (u32, u32),
    image: Image,
    text: String,
    damage: Damage,
    /// A commit is out and not yet answered with `Done`.
    waiting: bool,
    focused: bool,
    /// Welcome: the button under the pointer.
    hover: Option<App>,
    /// Welcome: the button the left button went down on.
    pressed: Option<App>,
}

/// Where Welcome's buttons are, in content pixels.
fn button_rects(m: &Metrics) -> Vec<(App, Rect)> {
    let y = m.pad + 12 * m.fh;
    let h = m.fh + m.fh / 2;
    let mut x = m.pad;
    App::BUTTONS
        .iter()
        .map(|&app| {
            let w = (app.title().len() as i32 + 4) * m.fw;
            let r = Rect::new(x, y, w, h);
            x += w + m.fw;
            (app, r)
        })
        .collect()
}

/// Font sizes for a screen: the compositor's rule (the font from the
/// screen height, one cell of padding).
#[derive(Clone, Copy, Debug)]
struct Metrics {
    font: &'static Font,
    fw: i32,
    fh: i32,
    pad: i32,
}

/// The shell's state.
pub struct Shell {
    m: Option<Metrics>,
    windows: Vec<Window>,
    next_id: u32,
    serial: u32,
    out: Vec<Request>,
    log: Vec<String>,
    spawns: Vec<App>,
    /// A paste arriving, and the serial of the one asked for last.
    paste: Assembly,
    paste_serial: u32,
}

impl std::fmt::Debug for Shell {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Shell({} windows)", self.windows.len())
    }
}

impl Default for Shell {
    fn default() -> Self {
        Self::new()
    }
}

impl Shell {
    /// A shell about to say hello.
    pub fn new() -> Self {
        Self {
            m: None,
            windows: Vec::new(),
            next_id: 1,
            serial: 0,
            out: vec![Request::Hello { version: VERSION, name: NAME.into() }],
            log: Vec::new(),
            spawns: Vec::new(),
            paste: Assembly::new(),
            paste_serial: 0,
        }
    }

    /// Apps whose programs the binary should start, in order.
    pub fn take_spawns(&mut self) -> Vec<App> {
        std::mem::take(&mut self.spawns)
    }

    /// Where Welcome's button for `app` is, in its content (once
    /// connected).
    pub fn button_rect(&self, app: App) -> Option<Rect> {
        button_rects(self.m.as_ref()?).into_iter().find_map(|(a, r)| (a == app).then_some(r))
    }

    /// Requests to send, in order. An `Attach` must carry a surface with
    /// [`Shell::image`]'s pixels; before sending a `Commit`, copy its
    /// damage (all of the image if it lists none) into the surface.
    pub fn take_requests(&mut self) -> Vec<Request> {
        let mut out = std::mem::take(&mut self.out);
        for w in self.windows.iter_mut().filter(|w| !w.waiting && !w.damage.is_empty()) {
            self.serial = self.serial.wrapping_add(1);
            let damage = w
                .damage
                .take()
                .into_iter()
                .map(|r| Area::new(r.x as u32, r.y as u32, r.w as u32, r.h as u32))
                .collect();
            out.push(Request::Commit { id: w.id, serial: self.serial, damage });
            w.waiting = true;
        }
        out
    }

    /// Log lines since the last call.
    pub fn take_log(&mut self) -> Vec<String> {
        std::mem::take(&mut self.log)
    }

    /// Window `id`'s pixels.
    pub fn image(&self, id: u32) -> Option<&Image> {
        self.windows.iter().find(|w| w.id == id).map(|w| &w.image)
    }

    /// The window showing `app`, if open.
    pub fn window_of(&self, app: App) -> Option<u32> {
        self.windows.iter().find(|w| w.app == app).map(|w| w.id)
    }

    /// Notes' text, if open.
    pub fn notes_text(&self) -> Option<&str> {
        self.windows.iter().find(|w| w.app == App::Notes).map(|w| w.text.as_str())
    }

    /// Apply one event from the compositor. `Err` means stop: the
    /// compositor refused this client.
    pub fn handle(&mut self, ev: Event) -> Result<(), String> {
        match ev {
            Event::Welcome { version, width, height } => {
                if version != VERSION {
                    return Err(format!("compositor speaks protocol {version}, the shell {VERSION}"));
                }
                if self.m.is_some() {
                    return Ok(());
                }
                let font = Font::for_screen(height);
                let (fw, fh) = (font.width as i32, font.height as i32);
                self.m = Some(Metrics { font, fw, fh, pad: fw });
                self.log.push(format!("connected: {width}x{height}, font {}", font.name));
                let entries = App::ALL.iter().map(|a| LaunchEntry { id: *a as u32, label: a.title().into() }).collect();
                self.out.push(Request::Launcher { entries });
                self.open(App::Welcome);
            }
            Event::Launch { entry } => {
                if let Some(app) = App::from_entry(entry) {
                    self.open(app);
                }
            }
            Event::Focus { id, focused } => {
                if let Some(w) = self.windows.iter_mut().find(|w| w.id == id) {
                    w.focused = focused;
                }
            }
            Event::Key { id, code, state, ch, mods } => {
                if state != KeyState::Released {
                    self.key(id, code, ch, mods);
                }
            }
            Event::Paste { id, serial, total, offset, bytes } if serial == self.paste_serial => {
                match self.paste.push(total, offset, &bytes) {
                    Ok(Some(text)) => self.type_text(id, &text),
                    Ok(None) => {}
                    Err(e) => self.log.push(format!("paste: {e}")),
                }
            }
            Event::Motion { id, x, y, .. } => self.pointer(id, Some((x, y)), None),
            Event::Leave { id } => self.pointer(id, None, None),
            Event::Button { id, x, y, button: PointerButton::Left, pressed } => {
                self.pointer(id, Some((x, y)), Some(pressed));
            }
            Event::Configure { id, width, height, .. } => self.configure(id, width, height),
            Event::Button { .. } | Event::Scroll { .. } | Event::Paste { .. } => {}
            Event::Closed { id } => self.windows.retain(|w| w.id != id),
            Event::Done { id, .. } => {
                if let Some(w) = self.windows.iter_mut().find(|w| w.id == id) {
                    w.waiting = false;
                }
            }
            Event::Error { message } => return Err(format!("the compositor refused the shell: {message}")),
        }
        Ok(())
    }

    /// The compositor resized Notes (only Notes is resizable): as many
    /// cells as fit, the text wrapped again.
    fn configure(&mut self, id: u32, width: u32, height: u32) {
        let Some(m) = self.m else { return };
        let Some(w) = self.windows.iter_mut().find(|w| w.id == id && w.app == App::Notes) else { return };
        if (w.image.width(), w.image.height()) == (width, height) {
            return;
        }
        w.cells =
            (((width as i32 - 2 * m.pad) / m.fw).max(1) as u32, ((height as i32 - 2 * m.pad) / m.fh).max(1) as u32);
        w.image = Image::new(width, height, WINDOW_BG);
        w.damage = Damage::new(width, height);
        paint(&m, w);
        w.damage.add_screen();
        self.out.push(Request::Attach { id, width, height, stride: width });
        self.log.push(format!("Notes resized to {width}x{height}"));
    }

    /// The pointer over window `id`: at `at` (`None`: it left), with the
    /// left button going down or up (`press`). Welcome's buttons light up
    /// under it, show pressed, and open their app when released on.
    fn pointer(&mut self, id: u32, at: Option<(u32, u32)>, press: Option<bool>) {
        let Some(m) = self.m else { return };
        let Some(w) = self.windows.iter_mut().find(|w| w.id == id && w.app == App::Welcome) else { return };
        let under = at.and_then(|(x, y)| {
            button_rects(&m).into_iter().find_map(|(a, r)| r.contains(x as i32, y as i32).then_some(a))
        });
        let (hover, mut pressed) = (under, w.pressed);
        let mut launch = None;
        match press {
            Some(true) => pressed = under,
            Some(false) => {
                if pressed.is_some() && pressed == under {
                    launch = under;
                }
                pressed = None;
            }
            None => {}
        }
        if (hover, pressed) != (w.hover, w.pressed) {
            w.hover = hover;
            w.pressed = pressed;
            paint(&m, w);
            for (_, r) in button_rects(&m) {
                w.damage.add(r);
            }
        }
        if let Some(app) = launch {
            self.log.push(format!("button '{}'", app.title()));
            self.open(app);
        }
    }

    /// Open `app` (raise it if it is open; start the program of an app
    /// that has one).
    fn open(&mut self, app: App) {
        let Some(m) = self.m else { return };
        if app.program().is_some() {
            self.spawns.push(app);
            return;
        }
        if let Some(id) = self.window_of(app) {
            self.out.push(Request::Activate { id });
            return;
        }
        let (cols, rows) = app.cells();
        let (w, h) = (cols as i32 * m.fw + 2 * m.pad, rows as i32 * m.fh + 2 * m.pad);
        let id = self.next_id;
        self.next_id += 1;
        let (w, h) = (w as u32, h as u32);
        let mut win = Window {
            id,
            app,
            cells: (cols, rows),
            image: Image::new(w, h, WINDOW_BG),
            text: String::new(),
            damage: Damage::new(w, h),
            waiting: false,
            focused: false,
            hover: None,
            pressed: None,
        };
        paint(&m, &mut win);
        win.damage.add_screen();
        self.out.push(Request::CreateWindow { id, title: app.title().into(), width: w, height: h });
        if app == App::Notes {
            // Notes resizes (maximize, its frame's edges); Welcome keeps
            // its size, as a dialog does.
            let (min_w, min_h) =
                ((NOTES_MIN.0 as i32 * m.fw + 2 * m.pad) as u32, (NOTES_MIN.1 as i32 * m.fh + 2 * m.pad) as u32);
            self.out.push(Request::Resizable { id, min_width: min_w, min_height: min_h });
        }
        self.out.push(Request::Attach { id, width: w, height: h, stride: w });
        self.windows.push(win);
    }

    fn key(&mut self, id: u32, code: u16, ch: Option<char>, held: u8) {
        let Some(m) = self.m else { return };
        let Some(w) = self.windows.iter_mut().find(|w| w.id == id && w.app == App::Notes) else { return };
        if held & (mods::CTRL | mods::ALT | mods::META) == mods::CTRL {
            if code == keys::C
                && let Some(chunks) = clipboard_chunks(id, &w.text)
            {
                self.out.extend(chunks);
                self.log.push(format!("Notes: copied {} bytes", w.text.len()));
            } else if code == keys::V {
                self.paste_serial = self.paste_serial.wrapping_add(1);
                self.out.push(Request::RequestPaste { id, serial: self.paste_serial });
            }
            return;
        }
        let changed = match (code, ch) {
            (keys::BACKSPACE, _) => w.text.pop().is_some(),
            (keys::ENTER, _) if w.text.len() < NOTES_MAX => {
                w.text.push('\n');
                true
            }
            (_, Some(c)) if w.text.len() < NOTES_MAX && !c.is_control() => {
                w.text.push(c);
                true
            }
            _ => false,
        };
        if changed {
            paint(&m, w);
            w.damage.add_screen();
        }
    }
}

impl Shell {
    /// Pasted text into Notes: up to its limit, line breaks kept, other
    /// control characters dropped.
    fn type_text(&mut self, id: u32, text: &str) {
        let Some(m) = self.m else { return };
        let Some(w) = self.windows.iter_mut().find(|w| w.id == id && w.app == App::Notes) else { return };
        let before = w.text.len();
        for c in text.replace("\r\n", "\n").chars() {
            let c = if c == '\r' { '\n' } else { c };
            if w.text.len() + c.len_utf8() > NOTES_MAX {
                break;
            }
            if c == '\n' || !c.is_control() {
                w.text.push(c);
            }
        }
        if w.text.len() != before {
            paint(&m, w);
            w.damage.add_screen();
        }
    }
}

/// Lines of `text` wrapped at `cols`, the last `rows` of them, and the
/// caret's cell (column, row) after the last character.
pub fn wrap(text: &str, cols: usize, rows: usize) -> (Vec<String>, (usize, usize)) {
    let mut lines = vec![String::new()];
    for c in text.chars() {
        if c == '\n' {
            lines.push(String::new());
            continue;
        }
        if lines.last().is_some_and(|l| l.chars().count() >= cols) {
            lines.push(String::new());
        }
        if let Some(l) = lines.last_mut() {
            l.push(c);
        }
    }
    if lines.last().is_some_and(|l| l.chars().count() >= cols) {
        lines.push(String::new());
    }
    let skip = lines.len().saturating_sub(rows.max(1));
    let lines: Vec<String> = lines.into_iter().skip(skip).collect();
    let caret = (lines.last().map_or(0, |l| l.chars().count()), lines.len() - 1);
    (lines, caret)
}

fn paint(m: &Metrics, w: &mut Window) {
    let mut c = w.image.canvas();
    let all = Rect::new(0, 0, c.width(), c.height());
    c.fill(all, WINDOW_BG);
    let (x0, y0) = (m.pad, m.pad);
    let line_y = |i: usize| y0 + i as i32 * m.fh;
    match w.app {
        App::Welcome => {
            for (i, line) in WELCOME.iter().enumerate() {
                c.text(m.font, x0, line_y(i), line, if i == 0 { ACCENT } else { WINDOW_TEXT });
            }
            for (app, r) in button_rects(m) {
                let (bg, ink) = if w.pressed == Some(app) && w.hover == Some(app) {
                    (ACCENT, BUTTON_PRESSED_TEXT)
                } else if w.hover == Some(app) {
                    (BUTTON_HOVER, WINDOW_TEXT)
                } else {
                    (BUTTON, WINDOW_TEXT)
                };
                c.fill_rounded(r, (m.fw / 2).max(2), bg);
                let tw = m.font.text_width(app.title());
                c.text(m.font, r.x + (r.w - tw) / 2, r.y + (r.h - m.fh) / 2, app.title(), ink);
            }
        }
        App::Terminal | App::Monitor | App::Files | App::Browser => {}
        App::Notes => {
            let (cols, rows) = w.cells;
            let (lines, (cx, cy)) = wrap(&w.text, cols as usize, rows as usize);
            if w.text.is_empty() {
                c.text(m.font, x0 + m.fw / 2, y0, NOTES_HINT, WINDOW_DIM);
            }
            for (i, line) in lines.iter().enumerate() {
                c.text(m.font, x0, line_y(i), line, WINDOW_TEXT);
            }
            c.fill(Rect::new(x0 + cx as i32 * m.fw, line_y(cy), (m.fw / 4).max(2), m.fh), ACCENT);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn connected() -> Shell {
        let mut s = Shell::new();
        assert_eq!(s.take_requests(), [Request::Hello { version: VERSION, name: NAME.into() }]);
        s.handle(Event::Welcome { version: VERSION, width: 1280, height: 800 }).expect("welcome");
        s
    }

    fn key(s: &mut Shell, id: u32, code: u16, ch: Option<char>) {
        s.handle(Event::Key { id, code, state: KeyState::Pressed, mods: 0, ch }).expect("key");
    }

    #[test]
    fn opens_welcome_and_lists_its_apps() {
        let mut s = connected();
        let r = s.take_requests();
        assert!(
            matches!(&r[0], Request::Launcher { entries } if entries.len() == 6 && entries[1].label == "Notes" && entries[4].label == "Files" && entries[5].label == "Browser")
        );
        // 46x14 cells of 8x16 plus a cell of padding each side.
        assert_eq!(r[1], Request::CreateWindow { id: 1, title: "Welcome".into(), width: 384, height: 240 });
        assert_eq!(r[2], Request::Attach { id: 1, width: 384, height: 240, stride: 384 });
        assert_eq!(r[3], Request::Commit { id: 1, serial: 1, damage: vec![Area::new(0, 0, 384, 240)] });
        let img = s.image(1).expect("image");
        assert_eq!(img.pixel(1, 1), Some(WINDOW_BG));
        assert!(img.pixels().contains(&ACCENT), "the heading");
        // A second hello answer changes nothing; launching an open app raises it.
        s.handle(Event::Welcome { version: VERSION, width: 1280, height: 800 }).expect("welcome");
        s.handle(Event::Launch { entry: 1 }).expect("launch");
        assert_eq!(s.take_requests(), [Request::Activate { id: 1 }]);
        assert!(s.handle(Event::Welcome { version: 9, width: 1, height: 1 }).is_err());
    }

    #[test]
    fn notes_types_and_waits_for_done() {
        let mut s = connected();
        s.take_requests();
        s.handle(Event::Launch { entry: 2 }).expect("launch");
        let r = s.take_requests();
        assert!(matches!(r[0], Request::CreateWindow { id: 2, .. }));
        assert!(matches!(r[1], Request::Resizable { id: 2, .. }), "Notes resizes");
        assert!(matches!(r[3], Request::Commit { id: 2, serial: 2, .. }));
        for c in "Hi!".chars() {
            key(&mut s, 2, 0, Some(c));
        }
        assert!(s.take_requests().is_empty(), "waiting for Done");
        s.handle(Event::Done { id: 2, serial: 2 }).expect("done");
        assert!(matches!(s.take_requests()[..], [Request::Commit { id: 2, serial: 3, .. }]));
        key(&mut s, 2, keys::BACKSPACE, None);
        key(&mut s, 2, keys::ENTER, None);
        key(&mut s, 2, 45, Some('x'));
        s.handle(Event::Key { id: 2, code: 45, state: KeyState::Released, mods: 0, ch: None }).expect("key");
        key(&mut s, 2, 1, Some('\u{1b}'));
        assert_eq!(s.notes_text(), Some("Hi\nx"));
        // Ctrl+C copies the note, Ctrl+V asks for the clipboard and types it.
        s.take_requests();
        let ctrl = |s: &mut Shell, code| {
            s.handle(Event::Key { id: 2, code, state: KeyState::Pressed, mods: mods::CTRL, ch: None }).expect("key")
        };
        ctrl(&mut s, keys::C);
        assert_eq!(
            s.take_requests()[0],
            Request::SetClipboard { id: 2, total: 4, offset: 0, bytes: b"Hi\nx".to_vec() }
        );
        ctrl(&mut s, keys::V);
        assert_eq!(s.take_requests(), [Request::RequestPaste { id: 2, serial: 1 }]);
        let text = b" pasted\r\nline\x07";
        s.handle(Event::Paste { id: 2, serial: 1, total: text.len() as u32, offset: 0, bytes: text.to_vec() })
            .expect("paste");
        assert_eq!(s.notes_text(), Some("Hi\nx pasted\nline"));
        s.handle(Event::Paste { id: 2, serial: 0, total: 1, offset: 0, bytes: b"z".to_vec() }).expect("stale");
        assert_eq!(s.notes_text(), Some("Hi\nx pasted\nline"));
        // Welcome ignores typing.
        key(&mut s, 1, 30, Some('a'));
        assert_eq!(s.notes_text(), Some("Hi\nx pasted\nline"));
        // Resized: an image of exactly that size, the text kept; Welcome
        // is never resized.
        s.take_requests();
        s.handle(Event::Configure { id: 2, serial: 1, width: 600, height: 300 }).expect("configure");
        s.handle(Event::Configure { id: 1, serial: 1, width: 600, height: 300 }).expect("not Welcome");
        let r = s.take_requests();
        assert_eq!(r[0], Request::Attach { id: 2, width: 600, height: 300, stride: 600 });
        assert!(!r.iter().any(|r| matches!(r, Request::Attach { id: 1, .. })));
        assert_eq!(s.notes_text(), Some("Hi\nx pasted\nline"));
        // Closed by the user: forgotten, opened afresh next time.
        s.handle(Event::Closed { id: 2 }).expect("closed");
        assert_eq!(s.window_of(App::Notes), None);
        s.handle(Event::Launch { entry: 2 }).expect("launch");
        assert_eq!(s.window_of(App::Notes), Some(3));
        assert_eq!(s.notes_text(), Some(""));
        assert!(s.handle(Event::Error { message: "no".into() }).is_err());
    }

    #[test]
    fn terminal_and_monitor_are_programs() {
        let mut s = connected();
        s.take_requests();
        s.handle(Event::Launch { entry: App::Terminal as u32 }).expect("launch");
        s.handle(Event::Launch { entry: App::Monitor as u32 }).expect("launch");
        s.handle(Event::Launch { entry: App::Terminal as u32 }).expect("launch");
        assert!(s.take_requests().is_empty(), "no window of the shell's own");
        assert_eq!(s.take_spawns(), [App::Terminal, App::Monitor, App::Terminal]);
        assert_eq!(App::Terminal.program(), Some("/bin/sovereign-terminal"));
        assert_eq!(App::Notes.program(), None);
    }

    #[test]
    fn welcome_buttons_follow_the_pointer() {
        let mut s = connected();
        s.take_requests();
        s.handle(Event::Done { id: 1, serial: 1 }).expect("done");
        let r = s.button_rect(App::Terminal).expect("button");
        let (x, y) = ((r.x + 3) as u32, (r.y + 3) as u32);
        let before = s.image(1).expect("image").clone();
        s.handle(Event::Motion { id: 1, x, y, buttons: 0 }).expect("motion");
        assert_eq!(s.image(1).expect("image").pixel(x, y), Some(BUTTON_HOVER));
        let reqs = s.take_requests();
        assert!(matches!(&reqs[..], [Request::Commit { id: 1, damage, .. }] if damage.len() == 3), "{reqs:?}");
        // Pressed, dragged off and released elsewhere: nothing opens.
        let press = |pressed, x, y| Event::Button { id: 1, x, y, button: PointerButton::Left, pressed };
        s.handle(press(true, x, y)).expect("press");
        assert_eq!(s.image(1).expect("image").pixel(x, y), Some(ACCENT));
        s.handle(press(false, 1, 1)).expect("release");
        assert!(s.take_spawns().is_empty());
        // Pressed and released on it: Terminal starts.
        s.handle(press(true, x, y)).expect("press");
        s.handle(press(false, x, y)).expect("release");
        assert_eq!(s.take_spawns(), [App::Terminal]);
        assert_eq!(s.take_log(), ["connected: 1280x800, font Spleen 8x16", "button 'Terminal'"]);
        // The Notes button opens the shell's own window; the right button
        // does nothing.
        let n = s.button_rect(App::Notes).expect("button");
        let (nx, ny) = ((n.x + 2) as u32, (n.y + 2) as u32);
        s.handle(Event::Button { id: 1, x: nx, y: ny, button: PointerButton::Right, pressed: true }).expect("right");
        s.handle(press(true, nx, ny)).expect("press");
        s.handle(press(false, nx, ny)).expect("release");
        assert!(s.window_of(App::Notes).is_some());
        // Leaving clears the highlight: the image is as it started.
        s.handle(Event::Leave { id: 1 }).expect("leave");
        assert!(s.image(1).expect("image").pixels() == before.pixels());
    }

    #[test]
    fn wrapping() {
        assert_eq!(wrap("", 4, 2), (vec![String::new()], (0, 0)));
        assert_eq!(wrap("abcd", 4, 3), (vec!["abcd".into(), String::new()], (0, 1)));
        assert_eq!(wrap("abcdef\ng", 4, 2), (vec!["ef".into(), "g".into()], (1, 1)));
    }
}
