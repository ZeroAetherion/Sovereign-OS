//! The desktop: windows, the bottom bar, the launcher menu and the
//! pointer. Input goes in ([`Desktop::handle`]); damage
//! ([`Desktop::take_damage`]) and pixels ([`Desktop::render`]) come out.
//!
//! The model is deterministic (time only enters through the millisecond
//! clock passed in, the bar clock through [`Desktop::set_clock`]), so the
//! smoke test drives a copy of it alongside the real compositor and
//! compares the screen with its rendering.
//!
//! Until `sovereign-wire` clients exist (milestone 3), the windows are two
//! built-in apps: Welcome and Notes.

use sovereign_gfx::color::Color;
use sovereign_gfx::{Canvas, Damage, Image, Rect};
use sovereign_sdk::power::PowerAction;
use sovereign_sdk::session::Handoff;

use crate::input::{Button, Input, KeyPress, Keyboard, Pointer, keys};
use crate::theme::{self, Metrics};

/// A built-in app.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum App {
    /// What the desktop can do, and its shortcuts.
    Welcome,
    /// A scratch text area (keyboard input).
    Notes,
}

impl App {
    /// Window title.
    pub const fn title(self) -> &'static str {
        match self {
            App::Welcome => "Welcome",
            App::Notes => "Notes",
        }
    }

    /// Content size in character cells.
    const fn cells(self) -> (i32, i32) {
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

/// What a launcher menu item does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuItem {
    /// Open (or raise) an app.
    Open(App),
    /// Hand the console to another session, or power off / restart.
    Session(Handoff),
}

#[derive(Clone, Copy, Debug)]
enum Entry {
    Header(&'static str),
    Item(MenuItem, &'static str),
    Separator,
}

const MENU: [Entry; 7] = [
    Entry::Header("Sovereign OS"),
    Entry::Item(MenuItem::Open(App::Welcome), "Welcome"),
    Entry::Item(MenuItem::Open(App::Notes), "Notes"),
    Entry::Separator,
    Entry::Item(MenuItem::Session(Handoff::Console), "Console session"),
    Entry::Item(MenuItem::Session(Handoff::Power(PowerAction::Reboot)), "Restart"),
    Entry::Item(MenuItem::Session(Handoff::Power(PowerAction::PowerOff)), "Power off"),
];

/// Where a window is, for tests and the smoke test.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WindowInfo {
    /// Whole window, border included.
    pub frame: Rect,
    /// Title bar.
    pub title: Rect,
    /// Close button.
    pub close: Rect,
    /// Content area.
    pub content: Rect,
    /// Whether it has the keyboard (the top visible window).
    pub focused: bool,
    /// Hidden to the bar.
    pub minimized: bool,
}

struct Window {
    id: u32,
    app: App,
    frame: Rect,
    content: Image,
    minimized: bool,
    text: String,
}

#[derive(Clone, Copy)]
struct Drag {
    id: u32,
    dx: i32,
    dy: i32,
}

/// What is under a point.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Hit {
    Apps,
    Task(u32),
    Bar,
    Close(u32),
    Title(u32),
    Content(u32),
    Desktop,
}

/// The desktop state.
pub struct Desktop {
    m: Metrics,
    width: i32,
    height: i32,
    /// Stacking order, bottom first.
    windows: Vec<Window>,
    /// Opening order (bar buttons).
    order: Vec<u32>,
    next_id: u32,
    pointer: Pointer,
    drag: Option<Drag>,
    /// Open menu, with the hovered entry.
    menu: Option<Option<usize>>,
    clock: String,
    keyboard: Keyboard,
    damage: Damage,
    log: Vec<String>,
    exit: Option<Handoff>,
}

impl std::fmt::Debug for Desktop {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Desktop({}x{}, {} windows)", self.width, self.height, self.windows.len())
    }
}

impl Desktop {
    /// The desktop on a `width` x `height` screen: Welcome open, the
    /// pointer in the middle, everything damaged.
    pub fn new(width: u32, height: u32) -> Self {
        let mut d = Self {
            m: Metrics::for_screen(width, height),
            width: width as i32,
            height: height as i32,
            windows: Vec::new(),
            order: Vec::new(),
            next_id: 1,
            pointer: Pointer::new(width, height),
            drag: None,
            menu: None,
            clock: String::new(),
            keyboard: Keyboard::default(),
            damage: Damage::new(width, height),
            log: Vec::new(),
            exit: None,
        };
        d.open(App::Welcome);
        d.damage.add_screen();
        d
    }

    /// Screen size.
    pub const fn size(&self) -> (i32, i32) {
        (self.width, self.height)
    }

    /// Sizes in use.
    pub const fn metrics(&self) -> &Metrics {
        &self.m
    }

    /// Pointer position.
    pub const fn pointer(&self) -> (i32, i32) {
        (self.pointer.x, self.pointer.y)
    }

    /// The session hand-off requested (the compositor then exits with its
    /// code).
    pub const fn exit_request(&self) -> Option<Handoff> {
        self.exit
    }

    /// Log lines since the last call.
    pub fn take_log(&mut self) -> Vec<String> {
        std::mem::take(&mut self.log)
    }

    /// Whether anything needs redrawing.
    pub fn has_damage(&self) -> bool {
        !self.damage.is_empty()
    }

    /// The areas to redraw, leaving none.
    pub fn take_damage(&mut self) -> Vec<Rect> {
        self.damage.take()
    }

    /// When [`Desktop::tick`] next has work (ms), if ever.
    pub fn deadline(&self) -> Option<u64> {
        self.keyboard.deadline()
    }

    /// Mark the whole screen for redrawing.
    pub fn damage_screen(&mut self) {
        self.damage.add_screen();
    }

    /// Set the bar clock text (`HH:MM`).
    pub fn set_clock(&mut self, text: &str) {
        if self.clock != text {
            self.clock = text.to_string();
            self.damage.add(self.clock_rect());
        }
    }

    // ---- layout -------------------------------------------------------

    /// The bottom bar.
    pub const fn bar(&self) -> Rect {
        Rect::new(0, self.height - self.m.bar_h, self.width, self.m.bar_h)
    }

    /// The Apps button (left end of the bar).
    pub const fn apps_button(&self) -> Rect {
        let b = self.bar();
        let i = self.m.pad / 2;
        Rect::new(b.x + i, b.y + i, b.h - 2 * i, b.h - 2 * i)
    }

    /// The clock (right end of the bar), sized for `HH:MM`.
    pub const fn clock_rect(&self) -> Rect {
        let w = 5 * self.m.fw;
        Rect::new(self.width - self.m.pad - w, self.bar().y + (self.m.bar_h - self.m.fh) / 2, w, self.m.fh)
    }

    fn task_rects(&self) -> Vec<(u32, Rect)> {
        let a = self.apps_button();
        let limit = self.clock_rect().x - self.m.pad;
        let mut x = a.right() + self.m.pad;
        let mut out = Vec::new();
        for &id in &self.order {
            let Some(w) = self.find(id) else { continue };
            let text = self.m.font.text_width(w.app.title()) + 2 * self.m.pad;
            let width = text.clamp(10 * self.m.fw, 22 * self.m.fw);
            if x + width > limit {
                break;
            }
            out.push((id, Rect::new(x, a.y, width, a.h)));
            x += width + self.m.pad / 2;
        }
        out
    }

    /// Bar buttons of open windows, in opening order.
    pub fn task_buttons(&self) -> Vec<(App, Rect)> {
        self.task_rects().into_iter().filter_map(|(id, r)| Some((self.find(id)?.app, r))).collect()
    }

    fn menu_layout(&self) -> (Rect, Vec<Rect>) {
        let m = &self.m;
        let heights: Vec<i32> =
            MENU.iter().map(|e| if matches!(e, Entry::Separator) { m.pad } else { m.title_h }).collect();
        let total = heights.iter().sum::<i32>() + m.pad;
        let r = Rect::new(m.pad / 2, self.bar().y - m.pad / 2 - total, 22 * m.fw, total);
        let mut y = r.y + m.pad / 2;
        let entries = heights
            .iter()
            .map(|&h| {
                let e = Rect::new(r.x + m.pad / 4, y, r.w - m.pad / 2, h);
                y += h;
                e
            })
            .collect();
        (r, entries)
    }

    /// The launcher menu (whether open or not).
    pub fn menu_rect(&self) -> Rect {
        self.menu_layout().0
    }

    /// Where `item` sits in the launcher menu.
    pub fn menu_item(&self, item: MenuItem) -> Option<Rect> {
        let (_, rects) = self.menu_layout();
        MENU.iter().zip(rects).find_map(|(e, r)| matches!(e, Entry::Item(i, _) if *i == item).then_some(r))
    }

    /// Whether the launcher menu is open.
    pub const fn menu_open(&self) -> bool {
        self.menu.is_some()
    }

    fn menu_entry_at(&self, x: i32, y: i32) -> Option<usize> {
        let (_, rects) = self.menu_layout();
        rects.iter().position(|r| r.contains(x, y)).filter(|&i| matches!(MENU[i], Entry::Item(..)))
    }

    const fn title_rect(&self, f: Rect) -> Rect {
        let b = self.m.border;
        Rect::new(f.x + b, f.y + b, f.w - 2 * b, self.m.title_h)
    }

    const fn close_rect(&self, f: Rect) -> Rect {
        let t = self.title_rect(f);
        Rect::new(t.right() - t.h, t.y, t.h, t.h)
    }

    const fn content_rect(&self, f: Rect) -> Rect {
        let b = self.m.border;
        Rect::new(f.x + b, f.y + b + self.m.title_h, f.w - 2 * b, f.h - 2 * b - self.m.title_h)
    }

    /// The window with its shadow.
    fn outer(&self, f: Rect) -> Rect {
        f.union(&f.offset(self.m.shadow, self.m.shadow))
    }

    const fn content_size(&self, app: App) -> (i32, i32) {
        let (cols, rows) = app.cells();
        (cols * self.m.fw + 2 * self.m.pad, rows * self.m.fh + 2 * self.m.pad)
    }

    const fn frame_size(&self, app: App) -> (i32, i32) {
        let (cw, ch) = self.content_size(app);
        let b = self.m.border;
        (cw + 2 * b, ch + self.m.title_h + 2 * b)
    }

    /// Keep a title bar reachable: on screen above the bar, at least four
    /// title-bar heights of it visible horizontally.
    fn clamp_frame(&self, f: Rect) -> Rect {
        let keep = 4 * self.m.title_h;
        let x = f.x.max(keep.min(f.w) - f.w).min(self.width - keep.min(f.w));
        let y = f.y.min(self.bar().y - self.m.title_h - self.m.border).max(0);
        Rect::new(x, y, f.w, f.h)
    }

    fn default_frame(&self, app: App) -> Rect {
        let (ww, wh) = self.frame_size(App::Welcome);
        let base_x = (self.width - ww) / 2;
        let base_y = ((self.bar().y - wh) / 3).max(self.m.pad);
        let (w, h) = self.frame_size(app);
        let (x, y) = match app {
            App::Welcome => (base_x, base_y),
            // Beside Welcome when the screen has room, else cascaded.
            App::Notes if base_x + ww + 2 * self.m.pad + w <= self.width - self.m.pad => {
                (base_x + ww + 2 * self.m.pad, base_y + 2 * self.m.title_h)
            }
            App::Notes => (base_x + 4 * self.m.title_h, base_y + 2 * self.m.title_h),
        };
        self.clamp_frame(Rect::new(x, y, w, h))
    }

    /// Where `app`'s window is, if open.
    pub fn window(&self, app: App) -> Option<WindowInfo> {
        let top = self.top_id();
        let w = self.windows.iter().find(|w| w.app == app)?;
        Some(WindowInfo {
            frame: w.frame,
            title: self.title_rect(w.frame),
            close: self.close_rect(w.frame),
            content: self.content_rect(w.frame),
            focused: top == Some(w.id),
            minimized: w.minimized,
        })
    }

    /// The software cursor's area.
    pub const fn cursor_rect(&self) -> Rect {
        let s = self.m.cursor_scale;
        Rect::new(self.pointer.x, self.pointer.y, theme::CURSOR_W * s, theme::CURSOR.len() as i32 * s)
    }

    // ---- windows ------------------------------------------------------

    fn find(&self, id: u32) -> Option<&Window> {
        self.windows.iter().find(|w| w.id == id)
    }

    fn index(&self, id: u32) -> Option<usize> {
        self.windows.iter().position(|w| w.id == id)
    }

    /// The focused window: the top one that is not minimized.
    fn top_id(&self) -> Option<u32> {
        self.windows.iter().rev().find(|w| !w.minimized).map(|w| w.id)
    }

    fn name(&self, id: u32) -> &'static str {
        self.find(id).map_or("?", |w| w.app.title())
    }

    /// Damage what a focus change repaints: both title bars and the bar.
    fn focus_changed(&mut self, before: Option<u32>) {
        let after = self.top_id();
        if before == after {
            return;
        }
        for id in [before, after].into_iter().flatten() {
            if let Some(w) = self.find(id) {
                self.damage.add(self.outer(w.frame));
            }
        }
        self.damage.add(self.bar());
        if let Some(id) = after {
            let name = self.name(id);
            self.log.push(format!("focus '{name}'"));
        }
    }

    fn open(&mut self, app: App) {
        if let Some(id) = self.windows.iter().find(|w| w.app == app).map(|w| w.id) {
            self.raise(id);
            return;
        }
        let before = self.top_id();
        let frame = self.default_frame(app);
        let (cw, ch) = self.content_size(app);
        let id = self.next_id;
        self.next_id += 1;
        let mut w = Window {
            id,
            app,
            frame,
            content: Image::new(cw as u32, ch as u32, theme::WINDOW_BG),
            minimized: false,
            text: String::new(),
        };
        paint_content(&self.m, &mut w);
        self.damage.add(self.outer(frame));
        self.damage.add(self.bar());
        self.windows.push(w);
        self.order.push(id);
        self.log.push(format!("opened '{}' at {},{}", app.title(), frame.x, frame.y));
        self.focus_changed(before);
    }

    /// Bring window `id` to the top (restoring it if minimized).
    fn raise(&mut self, id: u32) {
        let before = self.top_id();
        let Some(i) = self.index(id) else { return };
        let mut w = self.windows.remove(i);
        let moved = i != self.windows.len() || w.minimized;
        w.minimized = false;
        let outer = self.outer(w.frame);
        self.windows.push(w);
        if moved {
            self.damage.add(outer);
            self.damage.add(self.bar());
        }
        self.focus_changed(before);
    }

    fn minimize(&mut self, id: u32) {
        let before = self.top_id();
        let Some(i) = self.index(id) else { return };
        self.windows[i].minimized = true;
        self.damage.add(self.outer(self.windows[i].frame));
        self.damage.add(self.bar());
        self.log.push(format!("minimized '{}'", self.windows[i].app.title()));
        self.focus_changed(before);
    }

    fn close(&mut self, id: u32) {
        let before = self.top_id();
        let Some(i) = self.index(id) else { return };
        let w = self.windows.remove(i);
        self.order.retain(|&o| o != id);
        if self.drag.is_some_and(|d| d.id == id) {
            self.drag = None;
        }
        self.damage.add(self.outer(w.frame));
        self.damage.add(self.bar());
        self.log.push(format!("closed '{}'", w.app.title()));
        self.focus_changed(before);
    }

    /// Alt+Tab: raise the bottom visible window (cycles through all).
    fn cycle(&mut self) {
        let visible: Vec<u32> = self.windows.iter().filter(|w| !w.minimized).map(|w| w.id).collect();
        if visible.len() >= 2 {
            self.raise(visible[0]);
        }
    }

    // ---- menu ---------------------------------------------------------

    fn menu_damage(&mut self) {
        let r = self.menu_rect();
        self.damage.add(r.union(&r.offset(self.m.shadow, self.m.shadow)));
        self.damage.add(self.apps_button());
    }

    fn set_menu(&mut self, open: bool) {
        if open == self.menu.is_some() {
            return;
        }
        self.menu = open.then(|| self.menu_entry_at(self.pointer.x, self.pointer.y));
        self.menu_damage();
        self.log.push(format!("menu {}", if open { "opened" } else { "closed" }));
    }

    fn activate(&mut self, item: MenuItem) {
        match item {
            MenuItem::Open(app) => self.open(app),
            MenuItem::Session(h) => self.request(h, "menu"),
        }
    }

    fn request(&mut self, h: Handoff, from: &str) {
        if self.exit.is_none() {
            self.exit = Some(h);
            self.log.push(format!("{h} requested ({from})"));
        }
    }

    // ---- input --------------------------------------------------------

    /// Apply one input event at `now` (ms, monotonic).
    pub fn handle(&mut self, input: Input, now: u64) {
        match input {
            Input::Motion { dx, dy } => self.motion(dx, dy),
            Input::Button { button: Button::Left, pressed: true } => self.click(),
            Input::Button { button: Button::Left, pressed: false } => self.release(),
            Input::Button { .. } | Input::Wheel(_) => {}
            Input::Key { code, pressed } => {
                let m = self.keyboard.mods();
                if pressed && matches!(code, keys::LEFTMETA | keys::RIGHTMETA) && !(m.ctrl || m.alt || m.shift) {
                    self.set_menu(self.menu.is_none());
                }
                if let Some(p) = self.keyboard.key(code, pressed, now) {
                    self.key(p);
                }
            }
        }
    }

    /// Run timers due at `now` (key repeat).
    pub fn tick(&mut self, now: u64) {
        for p in self.keyboard.due(now) {
            self.key(p);
        }
    }

    fn motion(&mut self, dx: i32, dy: i32) {
        let old = self.cursor_rect();
        self.pointer.move_by(dx, dy);
        let new = self.cursor_rect();
        if old == new {
            return;
        }
        self.damage.add(old);
        self.damage.add(new);
        let (x, y) = self.pointer();
        if let Some(d) = self.drag
            && let Some(i) = self.index(d.id)
        {
            let f = self.windows[i].frame;
            let to = self.clamp_frame(Rect::new(x - d.dx, y - d.dy, f.w, f.h));
            if to != f {
                self.damage.add(self.outer(f));
                self.damage.add(self.outer(to));
                self.windows[i].frame = to;
            }
        }
        if let Some(hover) = self.menu {
            let now = self.menu_entry_at(x, y);
            if now != hover {
                self.menu = Some(now);
                self.menu_damage();
            }
        }
    }

    fn hit(&self, x: i32, y: i32) -> Hit {
        if self.bar().contains(x, y) {
            if self.apps_button().contains(x, y) {
                return Hit::Apps;
            }
            return self
                .task_rects()
                .into_iter()
                .find(|(_, r)| r.contains(x, y))
                .map_or(Hit::Bar, |(id, _)| Hit::Task(id));
        }
        for w in self.windows.iter().rev().filter(|w| !w.minimized) {
            if !w.frame.contains(x, y) {
                continue;
            }
            return if self.close_rect(w.frame).contains(x, y) {
                Hit::Close(w.id)
            } else if self.title_rect(w.frame).contains(x, y) || !self.content_rect(w.frame).contains(x, y) {
                // The border drags too.
                Hit::Title(w.id)
            } else {
                Hit::Content(w.id)
            };
        }
        Hit::Desktop
    }

    fn click(&mut self) {
        let (x, y) = self.pointer();
        if self.menu.is_some() {
            let item = self.menu_entry_at(x, y);
            self.set_menu(false);
            if let Some(i) = item
                && let Entry::Item(it, _) = MENU[i]
            {
                self.activate(it);
            }
            return;
        }
        match self.hit(x, y) {
            Hit::Apps => self.set_menu(true),
            Hit::Task(id) => {
                if self.top_id() == Some(id) {
                    self.minimize(id);
                } else {
                    self.raise(id);
                }
            }
            Hit::Close(id) => self.close(id),
            Hit::Title(id) => {
                self.raise(id);
                if let Some(w) = self.find(id) {
                    self.drag = Some(Drag { id, dx: x - w.frame.x, dy: y - w.frame.y });
                }
            }
            Hit::Content(id) => self.raise(id),
            Hit::Bar | Hit::Desktop => {}
        }
    }

    fn release(&mut self) {
        if let Some(d) = self.drag.take()
            && let Some(w) = self.find(d.id)
        {
            self.log.push(format!("moved '{}' to {},{}", w.app.title(), w.frame.x, w.frame.y));
        }
    }

    fn key(&mut self, p: KeyPress) {
        let m = p.mods;
        if m.ctrl && m.alt && p.code == keys::BACKSPACE {
            self.request(Handoff::Console, "Ctrl+Alt+Backspace");
            return;
        }
        if m.alt && p.code == keys::F4 {
            if let Some(id) = self.top_id() {
                self.close(id);
            }
            return;
        }
        if m.alt && p.code == keys::TAB {
            self.cycle();
            return;
        }
        if p.code == keys::ESC && self.menu.is_some() {
            self.set_menu(false);
            return;
        }
        let Some(i) = self.top_id().and_then(|id| self.index(id)) else { return };
        let w = &mut self.windows[i];
        if w.app != App::Notes {
            return;
        }
        let changed = match (p.code, p.ch) {
            (keys::BACKSPACE, _) => w.text.pop().is_some(),
            (keys::ENTER, _) if w.text.len() < NOTES_MAX => {
                w.text.push('\n');
                true
            }
            (_, Some(c)) if w.text.len() < NOTES_MAX => {
                w.text.push(c);
                true
            }
            _ => false,
        };
        if changed {
            paint_content(&self.m, w);
            let r = self.content_rect(self.windows[i].frame);
            self.damage.add(r);
        }
    }

    // ---- rendering ----------------------------------------------------

    /// Draw everything inside `area` (a full redraw of that area).
    pub fn render(&self, canvas: &mut Canvas<'_>, area: Rect) {
        let mut c = canvas.clipped(area);
        if c.clip().is_empty() {
            return;
        }
        let h = self.height;
        c.fill_rows(Rect::new(0, 0, self.width, self.height), |y| theme::wallpaper(y, h));
        let top = self.top_id();
        for w in self.windows.iter().filter(|w| !w.minimized) {
            if self.outer(w.frame).intersect(&c.clip()).is_empty() {
                continue;
            }
            self.paint_window(&mut c, w, top == Some(w.id));
        }
        self.paint_bar(&mut c, top);
        if let Some(hover) = self.menu {
            self.paint_menu(&mut c, hover);
        }
        let s = self.m.cursor_scale;
        c.mask(self.pointer.x, self.pointer.y, &theme::CURSOR, s, theme::cursor_color);
    }

    fn paint_window(&self, c: &mut Canvas<'_>, w: &Window, focused: bool) {
        let (m, f) = (&self.m, w.frame);
        c.blend(f.offset(m.shadow, m.shadow), theme::SHADOW);
        c.fill(f, if focused { theme::ACCENT } else { theme::BORDER });
        let t = self.title_rect(f);
        c.fill(t, if focused { theme::TITLE_FOCUSED } else { theme::TITLE });
        let ink = if focused { theme::TEXT } else { theme::TEXT_DIM };
        let ty = t.y + (t.h - m.fh) / 2;
        c.clipped(Rect::new(t.x, t.y, t.w - t.h, t.h)).text(m.font, t.x + m.pad, ty, w.app.title(), ink);
        let x = self.close_rect(f);
        c.glyph(m.font, x.x + (x.w - m.fw) / 2, ty, '×', ink);
        let r = self.content_rect(f);
        c.blit(&w.content, r.x, r.y);
    }

    fn paint_bar(&self, c: &mut Canvas<'_>, top: Option<u32>) {
        let m = &self.m;
        let b = self.bar();
        if b.intersect(&c.clip()).is_empty() {
            return;
        }
        c.fill(b, theme::BAR);
        c.fill(Rect::new(b.x, b.y, b.w, 1), theme::BAR_EDGE);
        let a = self.apps_button();
        c.fill_rounded(a, m.radius, if self.menu.is_some() { theme::BUTTON_ACTIVE } else { theme::BUTTON });
        // A 3x3 grid of dots.
        let d = (a.h / 8).max(2);
        let (gx, gy) = (a.x + (a.w - 5 * d) / 2, a.y + (a.h - 5 * d) / 2);
        for i in 0..3 {
            for j in 0..3 {
                c.fill(Rect::new(gx + 2 * d * i, gy + 2 * d * j, d, d), theme::TEXT);
            }
        }
        for (id, r) in self.task_rects() {
            let Some(w) = self.find(id) else { continue };
            let focused = top == Some(id);
            c.fill_rounded(r, m.radius, if focused { theme::BUTTON_ACTIVE } else { theme::BUTTON });
            let ink = if w.minimized { theme::TEXT_DIM } else { theme::TEXT };
            c.clipped(r.inset(m.pad / 2)).text(m.font, r.x + m.pad, r.y + (r.h - m.fh) / 2, w.app.title(), ink);
            let mark = (m.pad / 4).max(2);
            if focused {
                c.fill(Rect::new(r.x + m.pad, r.bottom() - mark - 1, r.w - 2 * m.pad, mark), theme::ACCENT);
            } else if !w.minimized {
                c.fill(Rect::new(r.x + r.w / 2 - mark, r.bottom() - mark - 1, 2 * mark, mark), theme::TEXT_DIM);
            }
        }
        let k = self.clock_rect();
        c.text(m.font, k.x, k.y, &self.clock, theme::TEXT);
    }

    fn paint_menu(&self, c: &mut Canvas<'_>, hover: Option<usize>) {
        let m = &self.m;
        let (r, rects) = self.menu_layout();
        c.blend(r.offset(m.shadow, m.shadow), theme::SHADOW);
        c.fill_rounded(r, m.radius, theme::MENU_BG);
        for (i, (e, er)) in MENU.iter().zip(rects).enumerate() {
            let ty = er.y + (er.h - m.fh) / 2;
            match e {
                Entry::Header(text) => {
                    c.text(m.font, er.x + m.pad, ty, text, theme::ACCENT);
                }
                Entry::Item(_, text) => {
                    if hover == Some(i) {
                        c.fill_rounded(er, m.radius, theme::BUTTON_ACTIVE);
                    }
                    c.text(m.font, er.x + m.pad, ty, text, theme::TEXT);
                }
                Entry::Separator => {
                    c.fill(Rect::new(er.x + m.pad / 2, er.y + er.h / 2, er.w - m.pad, 1), theme::BAR_EDGE);
                }
            }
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

fn paint_content(m: &Metrics, w: &mut Window) {
    let (app, text) = (w.app, w.text.clone());
    let mut c = w.content.canvas();
    let all = Rect::new(0, 0, c.width(), c.height());
    c.fill(all, theme::WINDOW_BG);
    let (x0, y0) = (m.pad, m.pad);
    let line_y = |i: usize| y0 + i as i32 * m.fh;
    match app {
        App::Welcome => {
            for (i, line) in WELCOME.iter().enumerate() {
                let ink: Color = if i == 0 { theme::ACCENT } else { theme::WINDOW_TEXT };
                c.text(m.font, x0, line_y(i), line, ink);
            }
        }
        App::Notes => {
            let (cols, rows) = app.cells();
            let (lines, (cx, cy)) = wrap(&text, cols as usize, rows as usize);
            if text.is_empty() {
                c.text(m.font, x0 + m.fw / 2, y0, NOTES_HINT, theme::WINDOW_DIM);
            }
            for (i, line) in lines.iter().enumerate() {
                c.text(m.font, x0, line_y(i), line, theme::WINDOW_TEXT);
            }
            c.fill(Rect::new(x0 + cx as i32 * m.fw, line_y(cy), (m.fw / 4).max(2), m.fh), theme::ACCENT);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::us_key;
    use sovereign_gfx::Image;

    fn render_full(d: &Desktop) -> Image {
        let (w, h) = d.size();
        let mut img = Image::new(w as u32, h as u32, 0);
        d.render(&mut img.canvas(), Rect::new(0, 0, w, h));
        img
    }

    /// Move the pointer onto (`x`, `y`).
    fn point(d: &mut Desktop, x: i32, y: i32) {
        let (px, py) = d.pointer();
        d.handle(Input::Motion { dx: x - px, dy: y - py }, 0);
        assert_eq!(d.pointer(), (x, y));
    }

    fn click(d: &mut Desktop, r: Rect) {
        point(d, r.x + r.w / 2, r.y + r.h / 2);
        d.handle(Input::Button { button: Button::Left, pressed: true }, 0);
        d.handle(Input::Button { button: Button::Left, pressed: false }, 0);
    }

    fn type_text(d: &mut Desktop, s: &str) {
        for c in s.chars() {
            if c == '\n' {
                chord(d, &[keys::ENTER]);
                continue;
            }
            let (code, shift) = us_key(c).expect("US key");
            if shift {
                d.handle(Input::Key { code: keys::LEFTSHIFT, pressed: true }, 0);
            }
            d.handle(Input::Key { code, pressed: true }, 0);
            d.handle(Input::Key { code, pressed: false }, 0);
            if shift {
                d.handle(Input::Key { code: keys::LEFTSHIFT, pressed: false }, 0);
            }
        }
    }

    fn chord(d: &mut Desktop, codes: &[u16]) {
        for &code in codes {
            d.handle(Input::Key { code, pressed: true }, 0);
        }
        for &code in codes.iter().rev() {
            d.handle(Input::Key { code, pressed: false }, 0);
        }
    }

    fn px(img: &Image, x: i32, y: i32) -> Color {
        img.pixel(x as u32, y as u32).expect("on screen")
    }

    #[test]
    fn initial_screen() {
        let d = Desktop::new(1280, 800);
        let img = render_full(&d);
        assert_eq!(px(&img, 0, 0), theme::WALL_TOP);
        let bar = d.bar();
        assert_eq!(bar, Rect::new(0, 800 - 32, 1280, 32));
        assert_eq!(px(&img, bar.x + bar.w / 2, bar.y + bar.h / 2), theme::BAR);
        let w = d.window(App::Welcome).expect("welcome open");
        assert!(w.focused);
        assert_eq!(px(&img, w.title.x + 1, w.title.y + 1), theme::TITLE_FOCUSED);
        assert_eq!(px(&img, w.content.right() - 2, w.content.bottom() - 2), theme::WINDOW_BG);
        let (x, y) = d.pointer();
        assert_eq!((x, y), (640, 400));
        assert_eq!(px(&img, x, y), 0xff00_0000, "cursor outline at the hotspot");
        assert_eq!(px(&img, x + 1, y + 3), 0xffff_ffff, "cursor fill");
        assert_eq!(d.task_buttons().len(), 1);
    }

    #[test]
    fn windows_fit_any_screen() {
        for (w, h) in [(640, 480), (1024, 768), (1280, 800), (1920, 1080), (2560, 1440), (3840, 2160)] {
            let mut d = Desktop::new(w, h);
            d.handle(Input::Key { code: keys::LEFTMETA, pressed: true }, 0);
            d.activate(MenuItem::Open(App::Notes));
            let screen = Rect::new(0, 0, w as i32, h as i32);
            for app in [App::Welcome, App::Notes] {
                let f = d.window(app).expect("open").frame;
                assert!(f.y >= 0 && f.y + d.metrics().title_h < d.bar().y, "{w}x{h} {app:?} {f:?}");
                assert!(!f.intersect(&screen).is_empty());
            }
            assert!(d.menu_rect().y >= 0, "{w}x{h} menu fits");
            let _ = render_full(&d);
        }
    }

    #[test]
    fn drag_moves_and_clamps() {
        let mut d = Desktop::new(1280, 800);
        let w = d.window(App::Welcome).expect("open");
        point(&mut d, w.title.x + 40, w.title.y + 5);
        d.handle(Input::Button { button: Button::Left, pressed: true }, 0);
        d.handle(Input::Motion { dx: 100, dy: 60 }, 0);
        d.handle(Input::Button { button: Button::Left, pressed: false }, 0);
        assert_eq!(d.window(App::Welcome).expect("open").frame, w.frame.offset(100, 60));
        assert!(d.take_log().iter().any(|l| l.starts_with("moved 'Welcome' to ")));
        // Dragged far down, the title bar stays above the bottom bar.
        point(&mut d, w.title.x + 140, w.title.y + 65);
        d.handle(Input::Button { button: Button::Left, pressed: true }, 0);
        d.handle(Input::Motion { dx: 0, dy: 5000 }, 0);
        d.handle(Input::Button { button: Button::Left, pressed: false }, 0);
        let f = d.window(App::Welcome).expect("open").frame;
        assert!(f.y + d.metrics().title_h <= d.bar().y);
    }

    #[test]
    fn menu_opens_apps_and_sessions() {
        let mut d = Desktop::new(1280, 800);
        {
            let r = d.apps_button();
            click(&mut d, r);
        }
        assert!(d.menu_open());
        let notes = d.menu_item(MenuItem::Open(App::Notes)).expect("item");
        click(&mut d, notes);
        assert!(!d.menu_open());
        let n = d.window(App::Notes).expect("notes open");
        assert!(n.focused);
        assert!(!d.window(App::Welcome).expect("open").focused);
        assert_eq!(d.task_buttons().len(), 2);
        // A click outside closes the menu without doing anything else.
        {
            let r = d.apps_button();
            click(&mut d, r);
        }
        click(&mut d, Rect::new(5, 5, 1, 1));
        assert!(!d.menu_open());
        assert_eq!(d.exit_request(), None);
        for (item, want) in [
            (MenuItem::Session(Handoff::Console), 202),
            (MenuItem::Session(Handoff::Power(PowerAction::Reboot)), 201),
            (MenuItem::Session(Handoff::Power(PowerAction::PowerOff)), 200),
        ] {
            let mut d = Desktop::new(1280, 800);
            {
                let r = d.apps_button();
                click(&mut d, r);
            }
            {
                let r = d.menu_item(item).expect("item");
                click(&mut d, r);
            }
            assert_eq!(d.exit_request().map(Handoff::exit_code), Some(want));
        }
    }

    #[test]
    fn keyboard_shortcuts() {
        let mut d = Desktop::new(1280, 800);
        d.handle(Input::Key { code: keys::LEFTMETA, pressed: true }, 0);
        assert!(d.menu_open(), "Super opens the menu");
        chord(&mut d, &[keys::ESC]);
        assert!(!d.menu_open(), "Esc closes it");
        d.open(App::Notes);
        assert!(d.window(App::Notes).expect("open").focused);
        chord(&mut d, &[keys::LEFTALT, keys::TAB]);
        assert!(d.window(App::Welcome).expect("open").focused, "Alt+Tab");
        chord(&mut d, &[keys::LEFTALT, keys::F4]);
        assert!(d.window(App::Welcome).is_none(), "Alt+F4 closed it");
        assert!(d.window(App::Notes).expect("open").focused);
        assert_eq!(d.exit_request(), None);
        chord(&mut d, &[keys::LEFTCTRL, keys::LEFTALT, keys::BACKSPACE]);
        assert_eq!(d.exit_request(), Some(Handoff::Console));
    }

    #[test]
    fn notes_typing_and_repeat() {
        let mut d = Desktop::new(1280, 800);
        d.open(App::Notes);
        type_text(&mut d, "Hi!");
        let idx = d.windows.iter().position(|w| w.app == App::Notes).expect("notes");
        assert_eq!(d.windows[idx].text, "Hi!");
        chord(&mut d, &[keys::BACKSPACE]);
        chord(&mut d, &[keys::ENTER]);
        assert_eq!(d.windows[idx].text, "Hi\n");
        // Hold "x": one press, then repeats after the delay.
        d.handle(Input::Key { code: 45, pressed: true }, 1000);
        d.tick(1000 + crate::input::REPEAT_DELAY_MS);
        d.tick(1000 + crate::input::REPEAT_DELAY_MS + crate::input::REPEAT_INTERVAL_MS);
        d.handle(Input::Key { code: 45, pressed: false }, 2000);
        assert_eq!(d.windows[idx].text, "Hi\nxxx");
        assert!(d.take_log().iter().all(|l| !l.contains("Hi")), "typed text is never logged");
        // Welcome ignores typing.
        let mut d = Desktop::new(1280, 800);
        type_text(&mut d, "abc");
        assert!(d.windows[0].text.is_empty());
    }

    #[test]
    fn bar_buttons_minimize_and_restore() {
        let mut d = Desktop::new(1280, 800);
        let (_, b) = d.task_buttons()[0];
        click(&mut d, b);
        assert!(d.window(App::Welcome).expect("open").minimized);
        click(&mut d, b);
        let w = d.window(App::Welcome).expect("open");
        assert!(!w.minimized && w.focused);
        click(&mut d, w.close);
        assert!(d.window(App::Welcome).is_none());
        assert!(d.task_buttons().is_empty());
    }

    #[test]
    fn wrapping() {
        assert_eq!(wrap("", 4, 2), (vec![String::new()], (0, 0)));
        assert_eq!(wrap("abcd", 4, 3), (vec!["abcd".into(), String::new()], (0, 1)));
        assert_eq!(wrap("abcdef\ng", 4, 2), (vec!["ef".into(), "g".into()], (1, 1)));
    }

    /// Redrawing only the damage after each event gives the same screen as
    /// a full redraw: the compositor's frames equal the reference frames.
    #[test]
    fn incremental_frames_match_full_render() {
        let mut d = Desktop::new(1280, 800);
        let mut screen = Image::new(1280, 800, 0);
        type Step = Box<dyn Fn(&mut Desktop)>;
        let mut steps: Vec<Step> = Vec::new();
        steps.push(Box::new(|d| d.set_clock("12:34")));
        steps.push(Box::new(|d| {
            let w = d.window(App::Welcome).expect("open");
            point(d, w.title.x + 30, w.title.y + 4);
            d.handle(Input::Button { button: Button::Left, pressed: true }, 0);
        }));
        steps.push(Box::new(|d| d.handle(Input::Motion { dx: -70, dy: 33 }, 0)));
        steps.push(Box::new(|d| d.handle(Input::Button { button: Button::Left, pressed: false }, 0)));
        steps.push(Box::new(|d| click(d, d.apps_button())));
        steps.push(Box::new(|d| point(d, 30, d.menu_item(MenuItem::Open(App::Notes)).expect("item").y + 3)));
        steps.push(Box::new(|d| click(d, d.menu_item(MenuItem::Open(App::Notes)).expect("item"))));
        steps.push(Box::new(|d| type_text(d, "Hello, Sovereign!\nLine two")));
        steps.push(Box::new(|d| chord(d, &[keys::LEFTALT, keys::TAB])));
        steps.push(Box::new(|d| click(d, d.task_buttons()[1].1)));
        steps.push(Box::new(|d| d.set_clock("12:35")));
        for (i, step) in steps.iter().enumerate() {
            step(&mut d);
            for r in d.take_damage() {
                d.render(&mut screen.canvas(), r);
            }
            assert!(screen == render_full(&d), "frame after step {i} differs from a full redraw");
        }
    }
}
