//! # sovereign-shell
//!
//! The desktop shell: the compositor's first client. It gives the Apps
//! menu its entries and runs the two built-in apps, Welcome (what the
//! desktop can do) and Notes (a scratch text area), each in a window drawn
//! here and shown by the compositor.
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

use sovereign_gfx::color::{Color, rgb};
use sovereign_gfx::{Damage, Font, Image, Rect};
use sovereign_wire::{Area, Event, KeyState, LaunchEntry, Request, VERSION};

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

/// Linux key codes the apps use.
mod keys {
    pub const BACKSPACE: u16 = 14;
    pub const ENTER: u16 = 28;
}

/// A built-in app; its value is its Apps menu entry id.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum App {
    /// What the desktop can do, and its shortcuts.
    Welcome = 1,
    /// A scratch text area.
    Notes = 2,
}

impl App {
    /// Both, in menu order.
    pub const ALL: [App; 2] = [App::Welcome, App::Notes];

    /// Window title and menu label.
    pub const fn title(self) -> &'static str {
        match self {
            App::Welcome => "Welcome",
            App::Notes => "Notes",
        }
    }

    /// The app behind Apps menu entry `entry`.
    pub fn from_entry(entry: u32) -> Option<App> {
        App::ALL.into_iter().find(|a| *a as u32 == entry)
    }

    /// Content size in character cells.
    const fn cells(self) -> (u32, u32) {
        match self {
            App::Welcome => (46, 11),
            App::Notes => (40, 10),
        }
    }
}

/// The Welcome window's text.
pub const WELCOME: [&str; 11] = [
    "Welcome to Sovereign OS",
    "A pure-Rust desktop on the Popcorn kernel.",
    "",
    "Drag a window by its title bar. The Apps",
    "button (bottom left) opens Notes, and the",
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

struct Window {
    id: u32,
    app: App,
    image: Image,
    text: String,
    damage: Damage,
    /// A commit is out and not yet answered with `Done`.
    waiting: bool,
    focused: bool,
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
        }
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
            Event::Key { id, code, state, ch, .. } => {
                if state != KeyState::Released {
                    self.key(id, code, ch);
                }
            }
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

    /// Open `app` (raise it if it is open).
    fn open(&mut self, app: App) {
        let Some(m) = self.m else { return };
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
            image: Image::new(w, h, WINDOW_BG),
            text: String::new(),
            damage: Damage::new(w, h),
            waiting: false,
            focused: false,
        };
        paint(&m, &mut win);
        win.damage.add_screen();
        self.out.push(Request::CreateWindow { id, title: app.title().into(), width: w, height: h });
        self.out.push(Request::Attach { id, width: w, height: h, stride: w });
        self.windows.push(win);
    }

    fn key(&mut self, id: u32, code: u16, ch: Option<char>) {
        let Some(m) = self.m else { return };
        let Some(w) = self.windows.iter_mut().find(|w| w.id == id && w.app == App::Notes) else { return };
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
        }
        App::Notes => {
            let (cols, rows) = App::Notes.cells();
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
        assert!(matches!(&r[0], Request::Launcher { entries } if entries.len() == 2 && entries[1].label == "Notes"));
        // 46x11 cells of 8x16 plus a cell of padding each side.
        assert_eq!(r[1], Request::CreateWindow { id: 1, title: "Welcome".into(), width: 384, height: 192 });
        assert_eq!(r[2], Request::Attach { id: 1, width: 384, height: 192, stride: 384 });
        assert_eq!(r[3], Request::Commit { id: 1, serial: 1, damage: vec![Area::new(0, 0, 384, 192)] });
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
        assert!(matches!(r[2], Request::Commit { id: 2, serial: 2, .. }));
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
        // Welcome ignores typing.
        key(&mut s, 1, 30, Some('a'));
        assert_eq!(s.notes_text(), Some("Hi\nx"));
        // Closed by the user: forgotten, opened afresh next time.
        s.handle(Event::Closed { id: 2 }).expect("closed");
        assert_eq!(s.window_of(App::Notes), None);
        s.handle(Event::Launch { entry: 2 }).expect("launch");
        assert_eq!(s.window_of(App::Notes), Some(3));
        assert_eq!(s.notes_text(), Some(""));
        assert!(s.handle(Event::Error { message: "no".into() }).is_err());
    }

    #[test]
    fn wrapping() {
        assert_eq!(wrap("", 4, 2), (vec![String::new()], (0, 0)));
        assert_eq!(wrap("abcd", 4, 3), (vec!["abcd".into(), String::new()], (0, 1)));
        assert_eq!(wrap("abcdef\ng", 4, 2), (vec!["ef".into(), "g".into()], (1, 1)));
    }
}
