// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! The desktop: windows, the bottom bar, the launcher menu and the
//! pointer. Input goes in ([`Desktop::handle`]); damage
//! ([`Desktop::take_damage`]), pixels ([`Desktop::render`]) and events for
//! clients ([`Desktop::take_events`]) come out.
//!
//! Every window belongs to a client (`sovereign-wire`): the desktop draws
//! its frame, title bar and shadow around a private copy of its content
//! ([`Desktop::content_mut`]), which [`crate::server`] fills from the
//! client's surface. A window is shown at its first commit. The bar (with
//! the CPU/RAM tray, [`Desktop::set_tray`]), the launcher menu (with each
//! client's entries above the session items), the cursor and the session
//! hand-off stay here: no client can draw over them or request a hand-off.
//!
//! New windows open fully inside the work area (the screen above the
//! bar), so their title bar and close button can always be reached.
//! Super+Left / Super+Right, or dropping a dragged window with the pointer
//! on the left / right screen edge, snaps it to that half of the work area;
//! the opposite shortcut puts it back. A window its owner declared
//! resizable (`sovereign-wire` v3) is configured to fill the half, and back
//! to its own size when restored or dragged away; it takes a new size only
//! with the owner's commit of that size ([`Desktop::resize`]). Other
//! windows are moved, never resized. Super alone, pressed and released,
//! opens the Apps menu.
//!
//! A resizable window also has a maximize button beside its close button
//! (a double click on its title bar and Super+Up do the same; the button,
//! the double click and Super+Down restore it), and its edges and corners
//! resize it: the pointer turns into a resize arrow there, and a drag asks
//! the owner for the size under the pointer, one `Configure` at a time
//! (the next once the owner committed the last), so a slow client is
//! never flooded; an outline shows the size asked for until it arrives.
//! The edge opposite the one dragged stays put.
//!
//! The Sovereign AI Quick Box ([`crate::quickbox`]) opens with Ctrl+Space
//! (or the AI / assistant key) as frosted glass above the bar. While it is
//! open it has the keyboard (the focused window is told it lost it), the
//! pointer belongs to no client, and a click outside closes it. The
//! conversation with `/bin/sovereign-ai` ([`quickbox::Assistant`]) stays
//! while it is closed; an action waiting for approval opens it, and then
//! Enter approves and Esc denies.
//!
//! Pointer events go to the window whose content is under the pointer
//! (motion coalesced, `Leave` when it moves off); a button pressed there
//! holds the pointer for that window until every button is up. A press
//! anywhere else (title bar, bar, desktop, menu) holds it for nobody.
//!
//! Positioned popups (`sovereign-wire` v5, [`Desktop::create_popup`]) are
//! frameless surfaces drawn just above the window they belong to (their
//! *root*; a popup may open on another popup of the same window) and moved
//! with it. One is placed exactly where its owner asked, moved only as far
//! as it must to lie inside the work area. A grabbing popup (a menu) takes
//! the keyboard while it is the topmost one; a press outside every
//! grabbing popup dismisses them all (and goes nowhere else), Escape the
//! topmost one, and so do the Apps menu, the Quick Box and the focus going
//! to another window. A passive one (a tooltip) takes no input. A popup the
//! desktop removes, with every popup opened on it, is answered with
//! `Dismissed`; closing or minimizing its window removes it too.
//! `Placed` tells version 5 clients where their content lies on the screen.
//!
//! The model is deterministic (time only enters through the millisecond
//! clock passed in, the bar clock through [`Desktop::set_clock`]), so the
//! smoke test drives a copy of it, with a copy of the shell, alongside the
//! real session and compares the screen with its rendering.

use std::collections::{BTreeMap, BTreeSet};

use sovereign_gfx::{Canvas, Damage, Image, Rect};
use sovereign_sdk::power::PowerAction;
use sovereign_sdk::session::Handoff;
use sovereign_wire::{Event, KeyState, MAX_POPUP_DEPTH, PointerButton, mods, popup};

use crate::input::{Button, Input, KeyPress, Keyboard, Mods, Pointer, is_modifier, keys};
use crate::quickbox::{self, Action, Assistant, Click, Hotkey, QuickBox, Tab};
use crate::theme::{self, Metrics};
use sovereign_ai::ipc;

/// What a launcher menu item does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuItem {
    /// A client's entry: tell the client.
    Launch {
        /// Client.
        owner: u32,
        /// The client's entry id.
        entry: u32,
    },
    /// Hand the console to another session, or power off / restart.
    Session(Handoff),
}

#[derive(Clone, Debug)]
enum Entry {
    Header(&'static str),
    Item(MenuItem, String),
    Separator,
}

/// Characters of the bar's CPU/RAM tray.
pub const TRAY_CHARS: i32 = 26;

/// The session part of the menu.
const SESSIONS: [(Handoff, &str); 3] = [
    (Handoff::Console, "Console session"),
    (Handoff::Power(PowerAction::Reboot), "Restart"),
    (Handoff::Power(PowerAction::PowerOff), "Power off"),
];

/// A half of the work area a window snaps to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Half {
    /// The left half.
    Left,
    /// The right half.
    Right,
}

impl Half {
    const fn name(self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Right => "right",
        }
    }
}

/// Where a window is, for tests and the smoke test.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WindowInfo {
    /// Desktop window id.
    pub id: u32,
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
    /// The half it is snapped to.
    pub snapped: Option<Half>,
    /// Its maximize / restore button (empty: not resizable).
    pub maximize: Rect,
    /// Maximized.
    pub maximized: bool,
}

struct Window {
    id: u32,
    owner: u32,
    /// The owner's id for it.
    cid: u32,
    title: String,
    frame: Rect,
    content: Image,
    minimized: bool,
    /// Snapped to a half, with the frame to restore.
    snap: Option<(Half, Rect)>,
    /// Its owner may be asked to resize it: the smallest content size.
    resizable: Option<(u32, u32)>,
    /// Where to put it once the restored size arrives.
    restore_at: Option<(i32, i32)>,
    /// `Configure`s sent.
    configures: u32,
    /// Maximized, with the frame to restore.
    max: Option<Rect>,
    /// The frames `Configure`s asked for, oldest first: a commit of one's
    /// size puts the window there.
    want: Vec<Rect>,
    /// The content size last configured and not committed yet.
    asked: Option<(u32, u32)>,
    /// The frame a drag of its edges wants (outlined until it has it).
    goal: Option<Rect>,
}

/// A positioned popup (wire v5).
struct Popup {
    id: u32,
    owner: u32,
    cid: u32,
    /// The window it belongs to.
    root: u32,
    /// The window or popup it opened on.
    parent: u32,
    /// Where its owner asked for it: in the parent's content, or on the
    /// screen.
    at: (i32, i32),
    flags: u8,
    /// Its place relative to its root's content, once shown.
    rel: Option<(i32, i32)>,
    content: Image,
}

impl Popup {
    const fn grabs(&self) -> bool {
        self.flags & popup::GRAB != 0
    }

    const fn passive(&self) -> bool {
        self.flags & popup::PASSIVE != 0
    }
}

/// Which edges of a frame a resize drag moves ([`edge`] bits).
type Edges = u8;

/// The edge bits.
mod edge {
    pub const LEFT: u8 = 1;
    pub const RIGHT: u8 = 2;
    pub const TOP: u8 = 4;
    pub const BOTTOM: u8 = 8;
}

/// A drag of a window's edges or corner.
#[derive(Clone, Copy, Debug)]
struct Sizing {
    id: u32,
    edges: Edges,
    /// The pointer and the frame where it started.
    x: i32,
    y: i32,
    from: Rect,
}

#[derive(Clone, Copy)]
struct Drag {
    id: u32,
    dx: i32,
    dy: i32,
    /// The frame before the drag (restored after a drop-to-edge snap).
    from: Rect,
}

/// Two presses on a title bar this close together (ms) are a double
/// click.
const DOUBLE_CLICK_MS: u64 = 400;

/// What is under a point.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Hit {
    Apps,
    Task(u32),
    Bar,
    Close(u32),
    Maximize(u32),
    /// A resizable window's edges or corner.
    Edge(u32, Edges),
    Title(u32),
    Content(u32),
    /// A popup that takes input.
    Popup(u32),
    Desktop,
}

/// What the cursor looks like.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cursor {
    /// The arrow.
    Arrow,
    /// Left-right (a vertical edge).
    Horizontal,
    /// Up-down (a horizontal edge).
    Vertical,
    /// Top-left to bottom-right (those corners).
    Falling,
    /// Bottom-left to top-right (those corners).
    Rising,
}

impl Cursor {
    fn of(edges: Edges) -> Self {
        let (h, v) = (edges & (edge::LEFT | edge::RIGHT), edges & (edge::TOP | edge::BOTTOM));
        match (h, v) {
            (0, 0) => Self::Arrow,
            (_, 0) => Self::Horizontal,
            (0, _) => Self::Vertical,
            _ if (edges & edge::LEFT != 0) == (edges & edge::TOP != 0) => Self::Falling,
            _ => Self::Rising,
        }
    }
}

/// The desktop state.
pub struct Desktop {
    m: Metrics,
    width: i32,
    height: i32,
    /// Shown windows in stacking order, bottom first.
    windows: Vec<Window>,
    /// Created, not committed yet.
    pending: Vec<Window>,
    /// Popups, bottom first (each drawn above its root window).
    popups: Vec<Popup>,
    /// Clients told where their content lies (wire v5).
    reports: BTreeSet<u32>,
    /// The content origin last reported for each window and popup.
    placed: BTreeMap<u32, (i32, i32)>,
    /// Opening order (bar buttons).
    order: Vec<u32>,
    next_id: u32,
    pointer: Pointer,
    drag: Option<Drag>,
    /// A drag of a window's edges.
    sizing: Option<Sizing>,
    /// The cursor's shape now.
    cursor: Cursor,
    /// The last press on a title bar (window, time): a second one soon
    /// after is a double click.
    title_click: Option<(u32, u64)>,
    /// The window taking pointer events (it got the last `Motion`).
    hover: Option<u32>,
    /// The window a held button belongs to (`None` while buttons are
    /// held: pressed outside any window's content).
    grab: Option<u32>,
    /// Buttons held ([`PointerButton::bit`]s).
    buttons: u8,
    /// The bar's CPU/RAM text.
    tray: String,
    /// Super is down and nothing else was pressed since: its release
    /// toggles the Apps menu.
    super_tap: bool,
    /// A key the desktop took as a shortcut: its release is not sent.
    swallowed: Option<u16>,
    /// Open menu, with the hovered entry.
    menu: Option<Option<usize>>,
    /// The Quick Box, while open.
    quick: Option<QuickBox>,
    /// The conversation with the AI service.
    ai: Assistant,
    /// The Health deck's last log line.
    health_logged: String,
    /// The window last told it has the keyboard.
    kb_focus: Option<u32>,
    /// Apps menu entries per client.
    launchers: BTreeMap<u32, Vec<(u32, String)>>,
    clock: String,
    keyboard: Keyboard,
    damage: Damage,
    log: Vec<String>,
    events: Vec<(u32, Event)>,
    exit: Option<Handoff>,
    /// The clipboard (wire v4): text only, in RAM.
    clipboard: String,
    /// The time of the input being handled (ms, monotonic).
    now: u64,
    /// The window the last key or button press went to, and when: the one
    /// paste it allows ([`Desktop::take_paste`]).
    pressed: Option<(u32, u64)>,
}

/// How long after a key or button press its window may read the clipboard.
pub const PASTE_WINDOW_MS: u64 = 1000;

impl std::fmt::Debug for Desktop {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Desktop({}x{}, {} windows)", self.width, self.height, self.windows.len())
    }
}

/// `sovereign-wire` modifier bits.
fn wire_mods(m: Mods) -> u8 {
    [(m.shift, mods::SHIFT), (m.ctrl, mods::CTRL), (m.alt, mods::ALT), (m.meta, mods::META), (m.caps, mods::CAPS)]
        .iter()
        .filter(|(on, _)| *on)
        .fold(0, |a, (_, b)| a | b)
}

impl Desktop {
    /// An empty desktop on a `width` x `height` screen: the pointer in the
    /// middle, everything damaged.
    pub fn new(width: u32, height: u32) -> Self {
        let mut d = Self {
            m: Metrics::for_screen(width, height),
            width: width as i32,
            height: height as i32,
            windows: Vec::new(),
            pending: Vec::new(),
            popups: Vec::new(),
            reports: BTreeSet::new(),
            placed: BTreeMap::new(),
            order: Vec::new(),
            next_id: 1,
            pointer: Pointer::new(width, height),
            drag: None,
            sizing: None,
            cursor: Cursor::Arrow,
            title_click: None,
            hover: None,
            grab: None,
            buttons: 0,
            tray: String::new(),
            super_tap: false,
            swallowed: None,
            menu: None,
            quick: None,
            ai: Assistant::new(),
            health_logged: String::new(),
            kb_focus: None,
            launchers: BTreeMap::new(),
            clock: String::new(),
            keyboard: Keyboard::default(),
            damage: Damage::new(width, height),
            log: Vec::new(),
            events: Vec::new(),
            exit: None,
            clipboard: String::new(),
            now: 0,
            pressed: None,
        };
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

    /// Events for clients since the last call: `(client, event)`.
    pub fn take_events(&mut self) -> Vec<(u32, Event)> {
        self.send_places();
        std::mem::take(&mut self.events)
    }

    /// Tell client `owner` where its windows' and popups' content lies on
    /// the screen, from now on (`Placed`, wire v5), or stop.
    pub fn report_places(&mut self, owner: u32, on: bool) {
        if on {
            self.reports.insert(owner);
        } else {
            self.reports.remove(&owner);
        }
    }

    /// A `Placed` for every shown window and popup of a reported client
    /// whose content moved since the last one.
    fn send_places(&mut self) {
        let mut now = BTreeMap::new();
        for w in self.windows.iter().filter(|w| !w.minimized && self.reports.contains(&w.owner)) {
            let c = self.content_rect(w.frame);
            now.insert(w.id, (w.owner, w.cid, (c.x, c.y)));
        }
        for p in self.popups.iter().filter(|p| self.reports.contains(&p.owner)) {
            if let Some(r) = self.popup_rect(p) {
                now.insert(p.id, (p.owner, p.cid, (r.x, r.y)));
            }
        }
        self.placed.retain(|id, _| now.contains_key(id));
        for (id, (owner, cid, (x, y))) in now {
            if self.placed.insert(id, (x, y)) != Some((x, y)) {
                self.events.push((owner, Event::Placed { id: cid, x, y }));
            }
        }
    }

    /// Whether anything needs redrawing.
    pub fn has_damage(&self) -> bool {
        !self.damage.is_empty()
    }

    /// The areas to redraw, leaving none. While the Quick Box is open, a
    /// change anywhere its glass blurs redraws the whole box.
    pub fn take_damage(&mut self) -> Vec<Rect> {
        if self.quick.is_some() {
            let l = self.quick_layout();
            if self.damage.rects().iter().any(|d| !d.intersect(&l.source).is_empty()) {
                self.damage.add(l.frame);
            }
        }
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

    /// Set the bar's CPU/RAM text (at most [`TRAY_CHARS`] characters,
    /// right-aligned left of the clock; see [`crate::tray_text`]).
    pub fn set_tray(&mut self, text: &str) {
        let text: String = text.chars().take(TRAY_CHARS as usize).collect();
        if self.tray != text {
            self.tray = text;
            self.damage.add(self.tray_rect());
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

    /// The CPU/RAM tray, left of the clock.
    pub const fn tray_rect(&self) -> Rect {
        let k = self.clock_rect();
        let w = TRAY_CHARS * self.m.fw;
        Rect::new(k.x - 2 * self.m.pad - w, k.y, w, k.h)
    }

    /// The work area: the screen above the bar, where windows open and
    /// snap.
    pub const fn work_area(&self) -> Rect {
        Rect::new(0, 0, self.width, self.bar().y)
    }

    /// Where the Quick Box goes (whether open or not), as tall as the
    /// conversation.
    pub fn quick_layout(&self) -> quickbox::Layout {
        let bar_y = self.bar().y;
        let cells = quickbox::Layout::new(&self.m, self.width, bar_y, 0).cells(&self.m);
        quickbox::Layout::new(&self.m, self.width, bar_y, self.ai.lines(cells).len())
    }

    /// Whether the Quick Box is open.
    pub const fn quick_open(&self) -> bool {
        self.quick.is_some()
    }

    /// The Quick Box's line and status, while it is open.
    pub fn quick_state(&self) -> Option<(&str, String)> {
        self.quick.as_ref().map(|q| (q.text(), self.ai.status()))
    }

    /// The conversation with the AI service.
    pub const fn assistant(&self) -> &Assistant {
        &self.ai
    }

    /// Requests for the AI service since the last call (only while
    /// [`Desktop::set_ai_online`] says one is connected).
    pub fn take_ai_requests(&mut self) -> Vec<ipc::Request> {
        self.ai.take_requests()
    }

    /// The hardware profile the Workload Decks are tailored to (probed
    /// once at start; sent to the AI service on every connection).
    pub fn set_profile(&mut self, p: sovereign_ai::decks::Profile) {
        self.ai_changed(|a| a.set_profile(p));
    }

    /// Whether the Quick Box shows the System Health deck (the binary then
    /// reads the Kingdom's state about once a second).
    pub fn health_shown(&self) -> bool {
        self.quick.is_some() && self.ai.tab() == quickbox::Tab::Deck(sovereign_ai::decks::DeckId::Health)
    }

    /// What the Health deck shows of the Kingdom: init's record, the index,
    /// uptime. Logs [`Assistant::health_summary`] when it changes.
    pub fn set_kingdom(&mut self, k: crate::health::Kingdom) {
        // The deck's height does not depend on what it shows.
        if self.ai.set_kingdom(k) && self.quick.is_some() {
            self.damage.add(self.quick_layout().frame);
        }
        let summary = self.ai.health_summary();
        if summary != self.health_logged {
            self.log.push(summary.clone());
            self.health_logged = summary;
        }
    }

    /// Whether a Sovereign AI service is connected.
    pub fn set_ai_online(&mut self, online: bool) {
        if online != self.ai.online() {
            self.ai_changed(|a| a.set_online(online));
        }
    }

    /// An event from the AI service. An action waiting for approval
    /// opens the Quick Box.
    pub fn ai_event(&mut self, e: ipc::Event) {
        let approval = matches!(e, ipc::Event::Approval { .. });
        self.ai_changed(|a| a.event(e));
        if approval && self.quick.is_none() {
            self.open_quick("approval");
        }
    }

    /// Change the conversation; redraw the box where it was and is.
    fn ai_changed(&mut self, f: impl FnOnce(&mut Assistant)) {
        let before = self.quick_layout().frame;
        f(&mut self.ai);
        self.log.extend(self.ai.take_log());
        if self.quick.is_some() {
            self.damage.add(before);
            self.damage.add(self.quick_layout().frame);
        }
    }

    /// The largest window content a client may ask for.
    pub const fn max_content(&self) -> (u32, u32) {
        let b = self.m.border;
        let w = self.width - 2 * b;
        let h = self.bar().y - self.m.title_h - 2 * b;
        (if w > 1 { w as u32 } else { 1 }, if h > 1 { h as u32 } else { 1 })
    }

    fn task_rects(&self) -> Vec<(u32, Rect)> {
        let a = self.apps_button();
        let limit = self.tray_rect().x - self.m.pad;
        let mut x = a.right() + self.m.pad;
        let mut out = Vec::new();
        for &id in &self.order {
            let Some(w) = self.find(id) else { continue };
            let text = self.m.font.text_width(&w.title) + 2 * self.m.pad;
            let width = text.clamp(10 * self.m.fw, 22 * self.m.fw);
            if x + width > limit {
                break;
            }
            out.push((id, Rect::new(x, a.y, width, a.h)));
            x += width + self.m.pad / 2;
        }
        out
    }

    /// Bar buttons of open windows, in opening order: `(title, button)`.
    pub fn task_buttons(&self) -> Vec<(String, Rect)> {
        self.task_rects().into_iter().filter_map(|(id, r)| Some((self.find(id)?.title.clone(), r))).collect()
    }

    fn menu_entries(&self) -> Vec<Entry> {
        let mut out = vec![Entry::Header("Sovereign OS")];
        for (&owner, entries) in &self.launchers {
            for (entry, label) in entries {
                out.push(Entry::Item(MenuItem::Launch { owner, entry: *entry }, label.clone()));
            }
        }
        out.push(Entry::Separator);
        for (h, label) in SESSIONS {
            out.push(Entry::Item(MenuItem::Session(h), label.to_string()));
        }
        out
    }

    fn menu_layout(&self) -> (Rect, Vec<(Entry, Rect)>) {
        let m = &self.m;
        let entries = self.menu_entries();
        let height = |e: &Entry| if matches!(e, Entry::Separator) { m.pad } else { m.title_h };
        let total = entries.iter().map(height).sum::<i32>() + m.pad;
        let r = Rect::new(m.pad / 2, self.bar().y - m.pad / 2 - total, 22 * m.fw, total);
        let mut y = r.y + m.pad / 2;
        let placed = entries
            .into_iter()
            .map(|e| {
                let h = height(&e);
                let er = Rect::new(r.x + m.pad / 4, y, r.w - m.pad / 2, h);
                y += h;
                (e, er)
            })
            .collect();
        (r, placed)
    }

    /// The launcher menu (whether open or not).
    pub fn menu_rect(&self) -> Rect {
        self.menu_layout().0
    }

    /// Where `item` sits in the launcher menu.
    pub fn menu_item(&self, item: MenuItem) -> Option<Rect> {
        self.menu_layout().1.into_iter().find_map(|(e, r)| matches!(e, Entry::Item(i, _) if i == item).then_some(r))
    }

    /// Where the item labelled `label` sits in the launcher menu.
    pub fn menu_item_labeled(&self, label: &str) -> Option<Rect> {
        self.menu_layout().1.into_iter().find_map(|(e, r)| matches!(&e, Entry::Item(_, l) if l == label).then_some(r))
    }

    /// Whether the launcher menu is open.
    pub const fn menu_open(&self) -> bool {
        self.menu.is_some()
    }

    /// The label of the highlighted menu entry (pointer or keyboard).
    pub fn menu_highlighted(&self) -> Option<String> {
        let h = self.menu.flatten()?;
        match self.menu_layout().1.into_iter().nth(h)? {
            (Entry::Item(_, label), _) => Some(label),
            _ => None,
        }
    }

    fn menu_entry_at(&self, x: i32, y: i32) -> Option<usize> {
        self.menu_layout().1.iter().position(|(e, r)| r.contains(x, y) && matches!(e, Entry::Item(..)))
    }

    const fn title_rect(&self, f: Rect) -> Rect {
        let b = self.m.border;
        Rect::new(f.x + b, f.y + b, f.w - 2 * b, self.m.title_h)
    }

    const fn close_rect(&self, f: Rect) -> Rect {
        let t = self.title_rect(f);
        Rect::new(t.right() - t.h, t.y, t.h, t.h)
    }

    /// The maximize / restore button, left of the close button (empty for
    /// a window that is not resizable).
    fn max_rect(&self, w: &Window) -> Rect {
        let c = self.close_rect(w.frame);
        if w.resizable.is_none() { Rect::new(c.x, c.y, 0, 0) } else { Rect::new(c.x - c.w, c.y, c.w, c.h) }
    }

    /// How far outside its frame a resizable window's edges can be
    /// grabbed.
    const fn grip(&self) -> i32 {
        let g = self.m.fw / 2;
        if g < 4 { 4 } else { g }
    }

    /// The edges of resizable, unmaximized window `w` at `x`, `y` (0: not
    /// on them): the frame's border and a [`Desktop::grip`]-wide band
    /// outside it, the corners a little longer along each edge.
    fn edges_at(&self, w: &Window, x: i32, y: i32) -> Edges {
        if w.resizable.is_none() || w.max.is_some() || w.minimized {
            return 0;
        }
        let (f, g, b) = (w.frame, self.grip(), self.m.border);
        let outer = Rect::new(f.x - g, f.y - g, f.w + 2 * g, f.h + 2 * g);
        let inner = Rect::new(f.x + b, f.y + b, f.w - 2 * b, f.h - 2 * b);
        if !outer.contains(x, y) || inner.contains(x, y) {
            return 0;
        }
        let corner = 2 * g + b;
        let mut e = 0;
        if x < f.x + b {
            e |= edge::LEFT;
        }
        if x >= f.right() - b {
            e |= edge::RIGHT;
        }
        if y < f.y + b {
            e |= edge::TOP;
        }
        if y >= f.bottom() - b {
            e |= edge::BOTTOM;
        }
        if e & (edge::LEFT | edge::RIGHT) != 0 {
            if y < f.y + corner {
                e |= edge::TOP;
            } else if y >= f.bottom() - corner {
                e |= edge::BOTTOM;
            }
        }
        if e & (edge::TOP | edge::BOTTOM) != 0 {
            if x < f.x + corner {
                e |= edge::LEFT;
            } else if x >= f.right() - corner {
                e |= edge::RIGHT;
            }
        }
        e
    }
    const fn content_rect(&self, f: Rect) -> Rect {
        let b = self.m.border;
        Rect::new(f.x + b, f.y + b + self.m.title_h, f.w - 2 * b, f.h - 2 * b - self.m.title_h)
    }

    /// The window with its shadow.
    fn outer(&self, f: Rect) -> Rect {
        f.union(&f.offset(self.m.shadow, self.m.shadow))
    }

    /// Keep a title bar reachable: on screen above the bar, at least four
    /// title-bar heights of it visible horizontally.
    fn clamp_frame(&self, f: Rect) -> Rect {
        let keep = 4 * self.m.title_h;
        let x = f.x.max(keep.min(f.w) - f.w).min(self.width - keep.min(f.w));
        let y = f.y.min(self.bar().y - self.m.title_h - self.m.border).max(0);
        Rect::new(x, y, f.w, f.h)
    }

    /// `f` moved (never resized) to lie wholly inside the work area; a
    /// frame larger than it keeps its top-left corner in it. (Clients
    /// cannot ask for more than [`Desktop::max_content`], which fits.)
    fn fit_frame(&self, f: Rect) -> Rect {
        let a = self.work_area();
        let x = f.x.min(a.right() - f.w).max(a.x);
        let y = f.y.min(a.bottom() - f.h).max(a.y);
        Rect::new(x, y, f.w, f.h)
    }

    /// Where a new window with a `w` x `h` frame goes, always wholly in the
    /// work area: the first one centred (a third of the way down), later
    /// ones beside the oldest visible window when the screen has room, else
    /// cascaded over it, and a cascade that would leave the work area
    /// starts again from its top-left corner.
    fn place(&self, w: i32, h: i32) -> Rect {
        let (m, t) = (&self.m, self.m.title_h);
        let a = self.work_area();
        let fits = |x: i32, y: i32| x >= a.x && y >= a.y && x + w <= a.right() && y + h <= a.bottom();
        let anchor = self.order.iter().filter_map(|&id| self.find(id)).find(|w| !w.minimized);
        let (x, y) = match anchor {
            None => ((self.width - w) / 2, ((a.bottom() - h) / 3).max(m.pad)),
            Some(f) => {
                let f = f.frame;
                let k = self.order.len() as i32 - 1;
                let beside = (f.right() + 2 * m.pad + k * t, f.y + 2 * t + k * t);
                let cascade = (f.x + 4 * t + 2 * k * t, f.y + 2 * t + 2 * k * t);
                if beside.0 + w <= self.width - m.pad && fits(beside.0, beside.1) {
                    beside
                } else if fits(cascade.0, cascade.1) {
                    cascade
                } else {
                    (a.x + m.pad + k * t, a.y + m.pad + k * t)
                }
            }
        };
        self.fit_frame(Rect::new(x, y, w, h))
    }

    /// Where frame `f` goes snapped to `half`: at the top of the work area,
    /// against that half's screen edge (a frame wider than the half reaches
    /// over the middle; it is never resized).
    fn snapped_frame(&self, half: Half, f: Rect) -> Rect {
        let a = self.work_area();
        let x = match half {
            Half::Left => a.x,
            Half::Right => a.right() - f.w,
        };
        self.fit_frame(Rect::new(x, a.y, f.w, f.h))
    }

    /// Move window `i` to `to`, damaging both places (its popups move
    /// with it).
    fn move_window(&mut self, i: usize, to: Rect) {
        let f = self.windows[i].frame;
        if to != f {
            let id = self.windows[i].id;
            self.damage_popups(id);
            self.damage.add(self.outer(f));
            self.damage.add(self.outer(to));
            self.windows[i].frame = to;
            self.damage_popups(id);
        }
    }

    /// Super+Left / Super+Right on window `id`: snap it to that half, or,
    /// snapped to the other half, put it back where it was.
    fn snap_key(&mut self, id: u32, half: Half) {
        let Some(i) = self.index(id) else { return };
        if self.windows[i].max.is_some() {
            let back = self.windows[i].max.unwrap_or(self.windows[i].frame);
            self.snap(i, half, back);
            return;
        }
        let w = &self.windows[i];
        match w.snap {
            Some((h, _)) if h == half => {}
            Some((_, back)) => {
                self.windows[i].snap = None;
                let size = self.content_of(back);
                if self.configure(i, size) {
                    // It moves back with the commit of its own size.
                    self.windows[i].restore_at = Some((back.x, back.y));
                    self.log.push(format!("restoring '{}'", self.windows[i].title));
                    return;
                }
                let to = self.fit_frame(back);
                self.move_window(i, to);
                let w = &self.windows[i];
                self.log.push(format!("restored '{}' to {},{}", w.title, w.frame.x, w.frame.y));
            }
            None => {
                let from = w.frame;
                self.snap(i, half, from);
            }
        }
    }

    /// Snap window `i` to `half`, to go back to `back` later (a resizable
    /// window is also asked to fill the half).
    fn snap(&mut self, i: usize, half: Half, back: Rect) {
        // A maximized window snaps to the half, to go back to its own frame.
        let back = self.windows[i].max.take().unwrap_or(back);
        self.set_goal(i, None);
        let to = self.snapped_frame(half, self.windows[i].frame);
        self.windows[i].snap = Some((half, back));
        self.windows[i].restore_at = None;
        self.move_window(i, to);
        let w = &self.windows[i];
        self.log.push(format!("snapped '{}' {} at {},{}", w.title, half.name(), w.frame.x, w.frame.y));
        let size = self.half_content(half);
        self.configure(i, size);
    }

    /// Content size of a window with frame `f`.
    const fn content_of(&self, f: Rect) -> (u32, u32) {
        let c = self.content_rect(f);
        (if c.w > 1 { c.w as u32 } else { 1 }, if c.h > 1 { c.h as u32 } else { 1 })
    }

    /// The content size of a window filling `half` of the work area.
    fn half_content(&self, half: Half) -> (u32, u32) {
        let a = self.work_area();
        let w = match half {
            Half::Left => a.w / 2,
            Half::Right => a.w - a.w / 2,
        };
        self.content_of(Rect::new(0, 0, w, a.h))
    }

    /// Ask the owner of resizable window `i` for content size `size`
    /// (clamped to its minimum and the screen). Whether it was asked: not
    /// when the window is not resizable or already has that size.
    fn configure(&mut self, i: usize, size: (u32, u32)) -> bool {
        let w = &self.windows[i];
        let Some((min_w, min_h)) = w.resizable else { return false };
        let (mw, mh) = self.max_content();
        let size = (size.0.max(min_w).min(mw), size.1.max(min_h).min(mh));
        if size == (w.content.width(), w.content.height()) {
            return false;
        }
        let serial = w.configures.wrapping_add(1);
        self.windows[i].configures = serial;
        self.windows[i].asked = Some(size);
        let (width, height) = size;
        self.send(self.windows[i].id, |cid| Event::Configure { id: cid, serial, width, height });
        true
    }

    /// Ask the owner of window `i` for frame `to` (its content size; the
    /// commit of that size puts the window at `to`'s place). Whether it
    /// was asked.
    fn configure_to(&mut self, i: usize, to: Rect) -> bool {
        if !self.configure(i, self.content_of(to)) {
            return false;
        }
        let want = &mut self.windows[i].want;
        if want.len() >= 8 {
            want.remove(0);
        }
        want.push(to);
        true
    }

    /// The work area as a window frame (a maximized window's).
    const fn max_frame(&self) -> Rect {
        self.work_area()
    }

    /// Maximize window `id`, or restore it when it is maximized (the
    /// button, a double click on the title bar).
    fn toggle_max(&mut self, id: u32) {
        let Some(i) = self.index(id) else { return };
        if self.windows[i].resizable.is_none() {
            return;
        }
        if self.windows[i].max.is_some() {
            self.restore_max(i);
        } else {
            self.maximize(i);
        }
    }

    /// Maximize window `i` (resizable): it fills the work area.
    fn maximize(&mut self, i: usize) {
        let w = &self.windows[i];
        if w.resizable.is_none() || w.max.is_some() {
            return;
        }
        let back = w.snap.map_or(w.frame, |(_, back)| back);
        self.windows[i].snap = None;
        self.windows[i].restore_at = None;
        self.windows[i].max = Some(back);
        self.set_goal(i, None);
        let to = self.max_frame();
        // Up to the corner at once; the size comes with the owner's commit.
        let at = Rect::new(to.x, to.y, self.windows[i].frame.w, self.windows[i].frame.h);
        self.move_window(i, at);
        self.configure_to(i, to);
        let w = &self.windows[i];
        self.log.push(format!("maximized '{}'", w.title));
    }

    /// Give maximized window `i` its frame from before back.
    fn restore_max(&mut self, i: usize) {
        let Some(back) = self.windows[i].max.take() else { return };
        let back = self.fit_frame(back);
        if !self.configure_to(i, back) {
            self.move_window(i, back);
        }
        let w = &self.windows[i];
        self.log.push(format!("restored '{}' from maximized", w.title));
    }

    /// The frame a drag of `edges` from `from` gives with the pointer moved
    /// by `dx`, `dy`: the opposite edges stay, within the window's minimum,
    /// the largest content and the work area.
    fn sized_frame(&self, w: &Window, edges: Edges, from: Rect, dx: i32, dy: i32) -> Rect {
        let (b, t) = (self.m.border, self.m.title_h);
        let (min_w, min_h) = w.resizable.unwrap_or((1, 1));
        let (max_w, max_h) = self.max_content();
        let (lo_w, hi_w) = (min_w.min(max_w) as i32 + 2 * b, max_w as i32 + 2 * b);
        let (lo_h, hi_h) = (min_h.min(max_h) as i32 + t + 2 * b, max_h as i32 + t + 2 * b);
        let a = self.work_area();
        let (mut l, mut r, mut top, mut bot) = (from.x, from.right(), from.y, from.bottom());
        if edges & edge::LEFT != 0 {
            l = (from.x + dx).clamp(r - hi_w, r - lo_w);
        }
        if edges & edge::RIGHT != 0 {
            r = (from.right() + dx).clamp(l + lo_w, l + hi_w);
        }
        if edges & edge::TOP != 0 {
            top = (from.y + dy).clamp((bot - hi_h).max(a.y), bot - lo_h);
        }
        if edges & edge::BOTTOM != 0 {
            bot = (from.bottom() + dy).clamp(top + lo_h, (top + hi_h).min(a.bottom()));
        }
        Rect::new(l, top, r - l, bot - top)
    }

    /// Set (or clear) window `i`'s resize goal, damaging its outline.
    fn set_goal(&mut self, i: usize, goal: Option<Rect>) {
        let old = self.windows[i].goal;
        if old == goal {
            return;
        }
        for r in [old, goal].into_iter().flatten() {
            self.damage.add(r);
        }
        self.windows[i].goal = goal;
    }

    /// Ask for window `i`'s goal if nothing is asked already; the goal ends
    /// once the window has it.
    fn chase_goal(&mut self, i: usize) {
        let Some(goal) = self.windows[i].goal else { return };
        if self.content_of(goal) == self.content_of(self.windows[i].frame) {
            // Its size; the place follows (a drag of the left or top edge).
            self.move_window(i, goal);
            self.set_goal(i, None);
            return;
        }
        if self.windows[i].asked.is_none() && !self.configure_to(i, goal) {
            // Refused (the minimum, the screen): it stays as it is.
            self.set_goal(i, None);
        }
    }

    fn info(&self, w: &Window) -> WindowInfo {
        WindowInfo {
            id: w.id,
            frame: w.frame,
            title: self.title_rect(w.frame),
            close: self.close_rect(w.frame),
            content: self.content_rect(w.frame),
            focused: self.top_id() == Some(w.id),
            minimized: w.minimized,
            snapped: w.snap.map(|(h, _)| h),
            maximize: self.max_rect(w),
            maximized: w.max.is_some(),
        }
    }

    /// The shown window titled `title` (the oldest, if several).
    pub fn window_titled(&self, title: &str) -> Option<WindowInfo> {
        let id = self.order.iter().copied().find(|&id| self.find(id).is_some_and(|w| w.title == title))?;
        self.find(id).map(|w| self.info(w))
    }

    /// Every shown window titled `title`, oldest first.
    pub fn windows_titled(&self, title: &str) -> Vec<WindowInfo> {
        self.order.iter().filter_map(|&id| self.find(id)).filter(|w| w.title == title).map(|w| self.info(w)).collect()
    }

    /// Shown window `id`.
    pub fn window(&self, id: u32) -> Option<WindowInfo> {
        self.find(id).map(|w| self.info(w))
    }

    /// The cursor's picture and hotspot.
    fn cursor_picture(&self) -> (&'static [&'static str], i32, i32) {
        match self.cursor {
            Cursor::Arrow => (&theme::CURSOR, 0, 0),
            Cursor::Horizontal => (&theme::CURSOR_HORIZONTAL, 7, 3),
            Cursor::Vertical => (&theme::CURSOR_VERTICAL, 3, 7),
            Cursor::Falling => (&theme::CURSOR_FALLING, 5, 5),
            Cursor::Rising => (&theme::CURSOR_RISING, 5, 5),
        }
    }

    /// The cursor's shape now.
    pub const fn cursor(&self) -> Cursor {
        self.cursor
    }

    /// The software cursor's area.
    pub fn cursor_rect(&self) -> Rect {
        let s = self.m.cursor_scale;
        let (rows, hx, hy) = self.cursor_picture();
        let w = rows.iter().map(|r| r.len()).max().unwrap_or(0) as i32;
        let w = if self.cursor == Cursor::Arrow { theme::CURSOR_W } else { w };
        Rect::new(self.pointer.x - hx * s, self.pointer.y - hy * s, w * s, rows.len() as i32 * s)
    }

    /// The shape the cursor should have: a resize arrow over a resizable
    /// window's edges and while dragging them.
    fn wanted_cursor(&self) -> Cursor {
        if let Some(sz) = self.sizing {
            return Cursor::of(sz.edges);
        }
        if self.menu.is_some() || self.drag.is_some() || self.quick.is_some() {
            return Cursor::Arrow;
        }
        match self.hit(self.pointer.x, self.pointer.y) {
            Hit::Edge(_, e) => Cursor::of(e),
            _ => Cursor::Arrow,
        }
    }

    /// Give the cursor the shape it should have, damaging both pictures.
    fn refresh_cursor(&mut self) {
        let want = self.wanted_cursor();
        if want != self.cursor {
            self.damage.add(self.cursor_rect());
            self.cursor = want;
            self.damage.add(self.cursor_rect());
        }
    }

    // ---- client requests ---------------------------------------------

    /// A new window of client `owner` (its id `cid`) with a `width` x
    /// `height` content area (within [`Desktop::max_content`]; the server
    /// checks), hidden until [`Desktop::commit`]. Returns its id.
    pub fn create_window(&mut self, owner: u32, cid: u32, title: &str, width: u32, height: u32) -> u32 {
        let id = self.next_id;
        self.next_id += 1;
        let b = self.m.border;
        let frame = Rect::new(0, 0, width as i32 + 2 * b, height as i32 + self.m.title_h + 2 * b);
        let content = Image::new(width, height, theme::WINDOW_BG);
        self.pending.push(Window {
            id,
            owner,
            cid,
            title: title.into(),
            frame,
            content,
            minimized: false,
            snap: None,
            resizable: None,
            restore_at: None,
            configures: 0,
            max: None,
            want: Vec::new(),
            asked: None,
            goal: None,
        });
        id
    }

    /// The content of window `id` (shown or not), to copy a commit into.
    pub fn content_mut(&mut self, id: u32) -> Option<&mut Image> {
        if let Some(p) = self.popups.iter_mut().find(|p| p.id == id) {
            return Some(&mut p.content);
        }
        self.windows.iter_mut().chain(self.pending.iter_mut()).find(|w| w.id == id).map(|w| &mut w.content)
    }

    /// Window `id` may be resized by its owner's commits, never below
    /// `min_w` x `min_h` content (the server checks the request).
    pub fn set_resizable(&mut self, id: u32, min_w: u32, min_h: u32) {
        if let Some(w) = self.windows.iter_mut().chain(self.pending.iter_mut()).find(|w| w.id == id) {
            w.resizable = Some((min_w, min_h));
        }
    }

    /// Window `id`'s content size.
    pub fn content_size(&self, id: u32) -> Option<(u32, u32)> {
        if let Some(p) = self.popup(id) {
            return Some((p.content.width(), p.content.height()));
        }
        let w = self.windows.iter().chain(self.pending.iter()).find(|w| w.id == id)?;
        Some((w.content.width(), w.content.height()))
    }

    /// Window `id`'s owner committed a surface of the configured size
    /// `width` x `height` (within [`Desktop::max_content`]; the server
    /// checks): its content becomes that size (blank until the commit's
    /// pixels are copied in), snapped windows stay against their edge, a
    /// restored one goes back where it was.
    pub fn resize(&mut self, id: u32, width: u32, height: u32) {
        let Some(i) = self.index(id) else { return };
        let b = self.m.border;
        let old = self.windows[i].frame;
        let size = Rect::new(old.x, old.y, width as i32 + 2 * b, height as i32 + self.m.title_h + 2 * b);
        let w = &mut self.windows[i];
        w.content = Image::new(width, height, theme::WINDOW_BG);
        // The owner answered: the next size may be asked for.
        w.asked = None;
        // The frame a Configure asked for with this size, if any.
        let wanted = w.want.iter().position(|f| (f.w, f.h) == (size.w, size.h)).map(|at| {
            let f = w.want[at];
            w.want.drain(..=at);
            f
        });
        let dragged = self.drag.filter(|d| d.id == id);
        let w = &mut self.windows[i];
        let to = match (w.snap, dragged, wanted, w.restore_at.take()) {
            (Some((half, _)), _, _, _) => self.snapped_frame(half, size),
            // Restored by a drag of the title bar: under the pointer.
            (None, Some(d), _, _) => {
                let (px, py) = self.pointer();
                let dx = d.dx.min(size.w - 2 * self.m.title_h).max(0);
                self.clamp_frame(Rect::new(px - dx, py - d.dy, size.w, size.h))
            }
            (None, None, Some(f), _) => f,
            (None, None, None, Some((x, y))) => self.fit_frame(Rect::new(x, y, size.w, size.h)),
            (None, None, None, None) => self.fit_frame(size),
        };
        if let Some(d) = self.drag.as_mut().filter(|d| d.id == id) {
            d.dx = self.pointer.x - to.x;
        }
        self.damage_popups(id);
        self.damage.add(self.outer(old));
        self.damage.add(self.outer(to));
        self.windows[i].frame = to;
        self.damage_popups(id);
        let w = &self.windows[i];
        self.log.push(format!("resized '{}' to {width}x{height} at {},{}", w.title, to.x, to.y));
        self.chase_goal(i);
        self.update_pointer(false);
    }

    /// Window `id`'s content changed in `area` (content coordinates): show
    /// it if this is its first commit, else redraw that area.
    pub fn commit(&mut self, id: u32, area: Rect) {
        if let Some(i) = self.popups.iter().position(|p| p.id == id) {
            return self.commit_popup(i, area);
        }
        if let Some(i) = self.pending.iter().position(|w| w.id == id) {
            let before = self.top_id();
            let mut w = self.pending.remove(i);
            w.frame = self.place(w.frame.w, w.frame.h);
            self.damage.add(self.outer(w.frame));
            self.damage.add(self.bar());
            self.log.push(format!("opened '{}' at {},{}", w.title, w.frame.x, w.frame.y));
            self.order.push(id);
            self.windows.push(w);
            self.focus_changed(before);
            self.update_pointer(false);
            return;
        }
        let Some(w) = self.find(id) else { return };
        if w.minimized {
            return;
        }
        let c = self.content_rect(w.frame);
        let r = area.offset(c.x, c.y).intersect(&c);
        if !r.is_empty() {
            self.damage.add(r);
        }
    }

    /// New title for window `id`.
    pub fn set_title(&mut self, id: u32, title: &str) {
        if let Some(w) = self.pending.iter_mut().find(|w| w.id == id) {
            w.title = title.into();
            return;
        }
        let Some(i) = self.index(id) else { return };
        self.windows[i].title = title.into();
        let t = self.title_rect(self.windows[i].frame);
        self.damage.add(t);
        self.damage.add(self.bar());
    }

    /// Raise and focus window `id` (restoring it if minimized).
    pub fn activate(&mut self, id: u32) {
        self.raise(id);
        self.update_pointer(false);
    }

    /// Remove window `id` at its owner's request.
    pub fn destroy(&mut self, id: u32) {
        if self.popup(id).is_some() {
            self.drop_popup(id, false, "");
            self.update_pointer(false);
            return;
        }
        self.pending.retain(|w| w.id != id);
        self.close(id, false);
        self.update_pointer(false);
    }

    /// Set client `owner`'s Apps menu entries.
    pub fn set_launcher(&mut self, owner: u32, entries: Vec<(u32, String)>) {
        let open = self.menu.is_some();
        if open {
            self.menu_damage();
        }
        if entries.is_empty() {
            self.launchers.remove(&owner);
        } else {
            self.launchers.insert(owner, entries);
        }
        if open {
            self.menu = Some(self.menu_entry_at(self.pointer.x, self.pointer.y));
            self.menu_damage();
        }
    }

    /// Client `owner` is gone: remove its windows and menu entries.
    pub fn remove_client(&mut self, owner: u32) {
        self.pending.retain(|w| w.owner != owner);
        let ids: Vec<u32> = self.windows.iter().filter(|w| w.owner == owner).map(|w| w.id).collect();
        for id in ids {
            self.close(id, false);
        }
        let left: Vec<u32> = self.popups.iter().filter(|p| p.owner == owner).map(|p| p.id).collect();
        for id in left {
            self.drop_popup(id, false, "");
        }
        self.reports.remove(&owner);
        self.set_launcher(owner, Vec::new());
        self.update_pointer(false);
        self.events.retain(|(o, _)| *o != owner);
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

    fn name(&self, id: u32) -> String {
        if let Some(p) = self.popup(id) {
            return format!("a popup of '{}'", self.name(p.root));
        }
        self.find(id).map_or_else(|| "?".into(), |w| w.title.clone())
    }

    /// Window or popup `id`: its owner, the owner's id for it, and the
    /// window whose keyboard and clipboard rights it shares (itself, or a
    /// popup's root).
    fn target(&self, id: u32) -> Option<(u32, u32, u32)> {
        match self.popup(id) {
            Some(p) => Some((p.owner, p.cid, p.root)),
            None => self.find(id).map(|w| (w.owner, w.cid, w.id)),
        }
    }

    fn send(&mut self, id: u32, event: impl FnOnce(u32) -> Event) {
        if let Some((owner, cid, root)) = self.target(id) {
            let ev = event(cid);
            if matches!(
                ev,
                Event::Key { state: KeyState::Pressed | KeyState::Repeated, .. } | Event::Button { pressed: true, .. }
            ) {
                // A press in a popup (a menu's "Paste") counts as one in
                // its window.
                self.pressed = Some((root, self.now));
            }
            self.events.push((owner, ev));
        }
    }

    // ---- popups (wire v5) ----------------------------------------------

    fn popup(&self, id: u32) -> Option<&Popup> {
        self.popups.iter().find(|p| p.id == id)
    }

    /// Popup `p` on the screen, while it is shown and its window too.
    fn popup_rect(&self, p: &Popup) -> Option<Rect> {
        let (dx, dy) = p.rel?;
        let w = self.find(p.root).filter(|w| !w.minimized)?;
        let c = self.content_rect(w.frame);
        Some(Rect::new(c.x + dx, c.y + dy, p.content.width() as i32, p.content.height() as i32))
    }

    /// Popup `id` on the screen, while shown (for tests and the smoke
    /// test).
    pub fn popup_area(&self, id: u32) -> Option<Rect> {
        self.popup_rect(self.popup(id)?)
    }

    /// Shown popups, bottom first: `(id, screen area)`.
    pub fn popups(&self) -> Vec<(u32, Rect)> {
        self.popups.iter().filter_map(|p| Some((p.id, self.popup_rect(p)?))).collect()
    }

    /// Damage where window `root`'s popups are.
    fn damage_popups(&mut self, root: u32) {
        let areas: Vec<Rect> =
            self.popups.iter().filter(|p| p.root == root).filter_map(|p| self.popup_rect(p)).collect();
        for r in areas {
            self.damage.add(r);
        }
    }

    /// The topmost grabbing popup on the screen.
    fn top_grab(&self) -> Option<u32> {
        self.popups.iter().rev().find(|p| p.grabs() && self.popup_rect(p).is_some()).map(|p| p.id)
    }

    /// A popup of client `owner` (its id `cid`), `width` x `height` (the
    /// server checks the size), on window or popup `parent`, at `x`, `y` in
    /// the parent's content (with [`popup::SCREEN`]: on the screen); hidden
    /// until [`Desktop::commit`]. `Ok(None)`: it cannot open (its parent
    /// went away, or a grabbing one for a window without the keyboard): the
    /// owner is told `Dismissed`. `Err`: a protocol error (too deep, a
    /// parent not shown yet).
    #[allow(clippy::too_many_arguments)]
    pub fn create_popup(
        &mut self,
        owner: u32,
        cid: u32,
        parent: u32,
        (x, y): (i32, i32),
        width: u32,
        height: u32,
        flags: u8,
    ) -> Result<Option<u32>, String> {
        let (root, depth) = if let Some(p) = self.popup(parent) {
            if p.rel.is_none() {
                return Err("a popup on a popup not shown yet".into());
            }
            let mut depth = 1;
            let mut at = p;
            while let Some(up) = self.popup(at.parent) {
                depth += 1;
                at = up;
            }
            (p.root, depth + 1)
        } else if self.find(parent).is_some() {
            (parent, 1)
        } else if self.pending.iter().any(|w| w.id == parent) {
            return Err("a popup on a window not shown yet".into());
        } else {
            return Ok(None);
        };
        if depth > MAX_POPUP_DEPTH {
            return Err(format!("popups more than {MAX_POPUP_DEPTH} deep"));
        }
        let grabs = flags & popup::GRAB != 0;
        if grabs && (self.top_id() != Some(root) || self.menu.is_some() || self.quick.is_some()) {
            let name = self.name(root);
            self.log.push(format!("refused a menu of '{name}': it does not have the keyboard"));
            return Ok(None);
        }
        let id = self.next_id;
        self.next_id += 1;
        self.popups.push(Popup {
            id,
            owner,
            cid,
            root,
            parent,
            at: (x, y),
            flags,
            rel: None,
            content: Image::new(width, height, theme::WINDOW_BG),
        });
        Ok(Some(id))
    }

    /// Popup `i`'s content changed in `area`: the first commit shows it
    /// where its owner asked, moved only as far as it must to lie in the
    /// work area.
    fn commit_popup(&mut self, i: usize, area: Rect) {
        let p = &self.popups[i];
        if p.rel.is_some() {
            if let Some(r) = self.popup_rect(p) {
                let d = area.offset(r.x, r.y).intersect(&r);
                if !d.is_empty() {
                    self.damage.add(d);
                }
            }
            return;
        }
        let Some(root) = self.find(p.root) else { return };
        let rc = self.content_rect(root.frame);
        let origin = if p.flags & popup::SCREEN != 0 {
            (0, 0)
        } else if let Some(up) = self.popup(p.parent) {
            match self.popup_rect(up) {
                Some(r) => (r.x, r.y),
                None => return,
            }
        } else {
            (rc.x, rc.y)
        };
        let (w, h) = (p.content.width() as i32, p.content.height() as i32);
        let a = self.work_area();
        let x = origin.0.saturating_add(p.at.0).min(a.right() - w).max(a.x);
        let y = origin.1.saturating_add(p.at.1).min(a.bottom() - h).max(a.y);
        let kind = if p.grabs() {
            "menu"
        } else if p.passive() {
            "tooltip"
        } else {
            "popup"
        };
        let line = format!("{kind} of '{}' at {x},{y} ({w}x{h})", root.title);
        self.popups[i].rel = Some((x - rc.x, y - rc.y));
        self.damage.add(Rect::new(x, y, w, h));
        self.log.push(line);
        self.update_pointer(false);
    }

    /// Remove popup `id` and every popup opened on it, topmost first, each
    /// told `Dismissed` (`id` itself only when `tell`: the compositor, not
    /// its owner, removed it), and say `why` in the log.
    fn drop_popup(&mut self, id: u32, tell: bool, why: &str) {
        let Some(root) = self.popup(id).map(|p| p.root) else { return };
        let gone: Vec<u32> = self.popups.iter().rev().filter(|p| self.opened_on(p, id)).map(|p| p.id).collect();
        for g in gone {
            let Some(i) = self.popups.iter().position(|p| p.id == g) else { continue };
            if let Some(r) = self.popup_rect(&self.popups[i]) {
                self.damage.add(r);
            }
            let p = self.popups.remove(i);
            if self.hover == Some(g) {
                self.hover = None;
            }
            if self.grab == Some(g) {
                self.grab = None;
            }
            if g != id || tell {
                self.events.push((p.owner, Event::Dismissed { id: p.cid }));
            }
        }
        if tell {
            let name = self.name(root);
            self.log.push(format!("dismissed a popup of '{name}' ({why})"));
        }
    }

    /// Whether popup `p` is popup `id` or opened on it (or on one above
    /// it).
    fn opened_on<'a>(&'a self, mut p: &'a Popup, id: u32) -> bool {
        loop {
            if p.id == id {
                return true;
            }
            match self.popup(p.parent) {
                Some(up) => p = up,
                None => return false,
            }
        }
    }

    /// Remove every popup of window `root`.
    fn dismiss_popups_of(&mut self, root: u32, why: &str) {
        let first: Vec<u32> = self.popups.iter().filter(|p| p.root == root && p.parent == root).map(|p| p.id).collect();
        for id in first {
            self.drop_popup(id, true, why);
        }
    }

    /// Remove every grabbing popup (and what opened on them).
    fn dismiss_grabs(&mut self, why: &str) {
        while let Some(id) =
            self.popups.iter().find(|p| p.grabs() && !self.popup(p.parent).is_some_and(Popup::grabs)).map(|p| p.id)
        {
            self.drop_popup(id, true, why);
        }
    }

    // ---- clipboard (wire v4) ------------------------------------------

    /// The clipboard's text.
    pub fn clipboard(&self) -> &str {
        &self.clipboard
    }

    /// Window `id` sets the clipboard: only while it has the keyboard (the
    /// Quick Box closed). Logged by size and window, never by content.
    pub fn set_clipboard(&mut self, id: u32, text: String) -> bool {
        let name = self.name(id);
        if self.quick.is_some() || self.top_id() != Some(id) {
            self.log.push(format!("clipboard: '{name}' does not have the keyboard; not set"));
            return false;
        }
        self.log.push(format!("clipboard: {} bytes from '{name}'", text.len()));
        self.clipboard = text;
        true
    }

    /// The clipboard for window `id` at `now`, if it may read it: it has
    /// the keyboard and a key or button press reached it within
    /// [`PASTE_WINDOW_MS`]. Each press allows one paste.
    pub fn take_paste(&mut self, id: u32, now: u64) -> Option<String> {
        let recent = self.pressed.is_some_and(|(w, t)| w == id && now.saturating_sub(t) <= PASTE_WINDOW_MS);
        if self.quick.is_some() || self.top_id() != Some(id) || !recent {
            let name = self.name(id);
            self.log.push(format!("paste: refused for '{name}' (no key or click in it within {PASTE_WINDOW_MS} ms)"));
            return None;
        }
        self.pressed = None;
        let name = self.name(id);
        self.log.push(format!("paste: {} bytes to '{name}'", self.clipboard.len()));
        Some(self.clipboard.clone())
    }

    /// Damage what a focus change repaints (both title bars and the bar)
    /// and tell both owners.
    fn focus_changed(&mut self, before: Option<u32>) {
        let after = self.top_id();
        if before == after {
            return;
        }
        // A menu belongs to the window with the keyboard.
        let others: Vec<u32> = self
            .popups
            .iter()
            .filter(|p| p.grabs() && Some(p.root) != after && !self.popup(p.parent).is_some_and(Popup::grabs))
            .map(|p| p.id)
            .collect();
        for id in others {
            self.drop_popup(id, true, "the focus moved to another window");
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
        self.sync_keyboard();
    }

    /// Tell windows about keyboard focus: the top window has it, unless the
    /// Quick Box is open. (A closed window hears nothing.)
    fn sync_keyboard(&mut self) {
        let want = if self.quick.is_some() { None } else { self.top_id() };
        if want == self.kb_focus {
            return;
        }
        if let Some(old) = self.kb_focus {
            self.send(old, |cid| Event::Focus { id: cid, focused: false });
        }
        if let Some(new) = want {
            self.send(new, |cid| Event::Focus { id: cid, focused: true });
        }
        self.kb_focus = want;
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
            self.damage_popups(id);
        }
        self.focus_changed(before);
    }

    fn minimize(&mut self, id: u32) {
        let before = self.top_id();
        let Some(i) = self.index(id) else { return };
        self.dismiss_popups_of(id, "its window was minimized");
        self.windows[i].minimized = true;
        self.damage.add(self.outer(self.windows[i].frame));
        self.damage.add(self.bar());
        self.log.push(format!("minimized '{}'", self.windows[i].title));
        self.focus_changed(before);
    }

    /// Remove window `id`; `by_user`: tell its owner.
    fn close(&mut self, id: u32, by_user: bool) {
        let before = self.top_id();
        let Some(i) = self.index(id) else { return };
        self.dismiss_popups_of(id, "its window closed");
        if by_user {
            self.send(id, |cid| Event::Closed { id: cid });
        }
        let w = self.windows.remove(i);
        self.order.retain(|&o| o != id);
        if self.drag.is_some_and(|d| d.id == id) {
            self.drag = None;
        }
        if self.sizing.is_some_and(|d| d.id == id) {
            self.sizing = None;
        }
        if let Some(g) = w.goal {
            self.damage.add(g);
        }
        // A closed window gets no more pointer events (no Leave either).
        if self.hover == Some(id) {
            self.hover = None;
        }
        if self.grab == Some(id) {
            self.grab = None;
        }
        self.damage.add(self.outer(w.frame));
        self.damage.add(self.bar());
        self.log.push(format!("closed '{}'", w.title));
        // A closed window takes no focus-loss event.
        self.focus_changed(if before == Some(id) { None } else { before });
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
        if open {
            self.close_quick();
            self.dismiss_grabs("the Apps menu opened");
        }
        self.menu = open.then(|| self.menu_entry_at(self.pointer.x, self.pointer.y));
        self.menu_damage();
        self.log.push(format!("menu {}", if open { "opened" } else { "closed" }));
    }

    /// A key while the menu is open, `hover` its highlighted entry.
    fn menu_key(&mut self, code: u16, hover: Option<usize>, state: KeyState) {
        let entries = self.menu_layout().1;
        let items: Vec<usize> =
            entries.iter().enumerate().filter(|(_, (e, _))| matches!(e, Entry::Item(..))).map(|(i, _)| i).collect();
        let (Some(&first), Some(&last)) = (items.first(), items.last()) else { return };
        let at = hover.and_then(|h| items.iter().position(|&i| i == h));
        let to = match code {
            keys::DOWN => Some(at.map_or(first, |a| items[(a + 1) % items.len()])),
            keys::UP => Some(at.map_or(last, |a| items[(a + items.len() - 1) % items.len()])),
            keys::HOME => Some(first),
            keys::END => Some(last),
            keys::ESC if state == KeyState::Pressed => {
                self.set_menu(false);
                return;
            }
            keys::ENTER | keys::KPENTER if state == KeyState::Pressed => {
                if let Some(h) = hover
                    && let Some((Entry::Item(it, label), _)) = entries.into_iter().nth(h)
                {
                    self.set_menu(false);
                    self.choose(it, &label);
                }
                return;
            }
            _ => None,
        };
        if let Some(to) = to
            && hover != Some(to)
        {
            self.menu = Some(Some(to));
            self.menu_damage();
        }
    }

    fn choose(&mut self, item: MenuItem, label: &str) {
        match item {
            MenuItem::Launch { owner, entry } => {
                self.log.push(format!("launch '{label}'"));
                self.events.push((owner, Event::Launch { entry }));
            }
            MenuItem::Session(h) => self.request(h, "menu"),
        }
    }

    fn request(&mut self, h: Handoff, from: &str) {
        if self.exit.is_none() {
            self.exit = Some(h);
            self.log.push(format!("{h} requested ({from})"));
        }
    }

    // ---- the Quick Box -------------------------------------------------

    fn toggle_quick(&mut self, how: Hotkey) {
        if self.quick.is_some() {
            self.close_quick();
            return;
        }
        self.open_quick(how.name());
    }

    fn open_quick(&mut self, how: &str) {
        self.set_menu(false);
        self.dismiss_grabs("the Quick Box opened");
        self.quick = Some(QuickBox::new());
        self.damage.add(self.quick_layout().frame);
        self.log.push(format!("quick box opened ({how})"));
        self.sync_keyboard();
    }

    fn close_quick(&mut self) {
        if self.quick.take().is_some() {
            self.damage.add(self.quick_layout().frame);
            self.log.push("quick box closed".into());
            self.sync_keyboard();
        }
    }

    /// A key for the open Quick Box (never logged). While an action waits,
    /// Enter approves it and Esc denies it.
    fn quick_key(&mut self, p: KeyPress, state: KeyState) {
        if self.ai.approval().is_some()
            && state == KeyState::Pressed
            && matches!(p.code, keys::ENTER | keys::KPENTER | keys::ESC)
        {
            self.swallowed = Some(p.code);
            let approve = p.code != keys::ESC;
            self.ai_changed(|a| a.decide(approve));
            return;
        }
        let pressed = state == KeyState::Pressed;
        let deck = matches!(self.ai.tab(), Tab::Deck(_));
        let empty = self.quick.as_ref().is_some_and(|q| q.text().trim().is_empty());
        match p.code {
            // Tab / Shift+Tab: the workspace's tabs.
            keys::TAB if pressed && !p.mods.alt && !p.mods.ctrl && !p.mods.meta => {
                self.swallowed = Some(p.code);
                let back = p.mods.shift;
                self.ai_changed(|a| a.set_tab(a.tab().next(back)));
                return;
            }
            keys::UP | keys::DOWN if deck => {
                let delta = if p.code == keys::UP { -1 } else { 1 };
                self.ai_changed(|a| {
                    a.select(delta);
                });
                return;
            }
            keys::ENTER | keys::KPENTER if pressed && deck && empty => {
                self.swallowed = Some(p.code);
                self.ai_changed(|a| a.run_card(None));
                return;
            }
            _ => {}
        }
        let Some(q) = self.quick.as_mut() else { return };
        // Ctrl+V (Ctrl+Shift+V) or Shift+Insert pastes the clipboard into
        // the field: the compositor's own, so no client reads it.
        let paste = (p.code == keys::V && p.mods.ctrl && !p.mods.alt) || (p.code == keys::INSERT && p.mods.shift);
        let action = if paste {
            if state == KeyState::Pressed { q.paste(&self.clipboard) } else { Action::None }
        } else {
            q.key(&p, state == KeyState::Repeated)
        };
        match action {
            Action::None => {}
            Action::Edited => {
                let f = self.quick_layout().field;
                self.damage.add(f);
            }
            Action::Close => {
                self.swallowed = Some(p.code);
                self.close_quick();
            }
            Action::Submit(line) => {
                self.ai_changed(|a| a.submit(&line));
            }
        }
    }

    // ---- input --------------------------------------------------------

    /// Apply one input event at `now` (ms, monotonic).
    pub fn handle(&mut self, input: Input, now: u64) {
        self.now = now;
        match input {
            Input::Motion { dx, dy } => {
                let moved = self.motion(dx, dy);
                self.update_pointer(moved);
                return;
            }
            Input::Button { button, pressed } => self.button(button, pressed),
            Input::Wheel(detents) => {
                if let Some(id) = self.pointer_target()
                    && let Some((x, y)) = self.content_pos(id)
                {
                    let delta = detents.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16;
                    self.send(id, |cid| Event::Scroll { id: cid, x, y, delta });
                }
            }
            Input::Key { code, pressed } => {
                let m = self.keyboard.mods();
                let is_super = matches!(code, keys::LEFTMETA | keys::RIGHTMETA);
                if pressed {
                    // Super alone (released with nothing pressed meanwhile)
                    // toggles the menu; Super+key is a shortcut instead.
                    self.super_tap = is_super && !(m.ctrl || m.alt || m.shift);
                } else if is_super && std::mem::take(&mut self.super_tap) {
                    self.set_menu(self.menu.is_none());
                }
                if let Some(p) = self.keyboard.key(code, pressed, now) {
                    self.key(p, KeyState::Pressed);
                } else if !pressed && self.swallowed == Some(code) {
                    self.swallowed = None;
                } else if !pressed && !is_modifier(code) && self.quick.is_none() {
                    let mods = wire_mods(self.keyboard.mods());
                    if let Some(id) = self.key_target() {
                        self.send(id, |cid| Event::Key { id: cid, code, state: KeyState::Released, mods, ch: None });
                    }
                }
            }
        }
        // Clicks and keys change what is under the pointer (raise, close,
        // minimize, the menu).
        self.update_pointer(false);
    }

    /// The window that takes pointer events now: while buttons are held,
    /// the one they were pressed in (if any); else the one whose content
    /// is under the pointer. Nobody while the menu is open or a window is
    /// dragged.
    fn pointer_target(&self) -> Option<u32> {
        if self.menu.is_some() || self.drag.is_some() || self.sizing.is_some() || self.quick.is_some() {
            return None;
        }
        if self.buttons != 0 {
            return self.grab;
        }
        match self.hit(self.pointer.x, self.pointer.y) {
            Hit::Content(id) | Hit::Popup(id) => Some(id),
            _ => None,
        }
    }

    /// Where window or popup `id`'s content is on the screen.
    fn content_of_id(&self, id: u32) -> Option<Rect> {
        match self.popup(id) {
            Some(p) => self.popup_rect(p),
            None => Some(self.content_rect(self.find(id)?.frame)),
        }
    }

    /// The pointer in window (or popup) `id`'s content coordinates,
    /// clamped to it.
    fn content_pos(&self, id: u32) -> Option<(u32, u32)> {
        let c = self.content_of_id(id)?;
        let x = (self.pointer.x - c.x).clamp(0, (c.w - 1).max(0));
        let y = (self.pointer.y - c.y).clamp(0, (c.h - 1).max(0));
        Some((x as u32, y as u32))
    }

    /// Tell the window under the pointer (or holding it) where it is: a
    /// `Leave` to the one it left, a `Motion` to one it entered or (when
    /// `moved`) moved over. A run of motion reaches a client as one
    /// `Motion`.
    fn update_pointer(&mut self, moved: bool) {
        self.refresh_cursor();
        let target = self.pointer_target();
        if target != self.hover {
            if let Some(old) = self.hover {
                self.send(old, |cid| Event::Leave { id: cid });
            }
            self.hover = target;
        } else if !moved {
            return;
        }
        let Some(id) = target else { return };
        let (Some((x, y)), Some((owner, cid, _))) = (self.content_pos(id), self.target(id)) else { return };
        let buttons = self.buttons;
        if let Some((o, Event::Motion { id: last, .. })) = self.events.last()
            && *o == owner
            && *last == cid
        {
            self.events.pop();
        }
        self.events.push((owner, Event::Motion { id: cid, x, y, buttons }));
    }

    /// A pointer button went down or up.
    fn button(&mut self, button: Button, pressed: bool) {
        let wire = match button {
            Button::Left => PointerButton::Left,
            Button::Right => PointerButton::Right,
            Button::Middle => PointerButton::Middle,
        };
        let bit = wire.bit();
        if pressed {
            self.super_tap = false;
            if self.buttons & bit != 0 {
                return;
            }
            let first = self.buttons == 0;
            // What the press lands on, before it raises or closes anything.
            let on = if self.menu.is_some() || self.drag.is_some() || self.sizing.is_some() || self.quick.is_some() {
                Hit::Desktop
            } else {
                self.hit(self.pointer.x, self.pointer.y)
            };
            // A press outside every grabbing popup (a menu) dismisses
            // them, and goes nowhere else.
            let in_grab = matches!(on, Hit::Popup(id) if self.popup(id).is_some_and(Popup::grabs));
            if first && !in_grab && self.popups.iter().any(|p| p.grabs() && p.rel.is_some()) {
                self.dismiss_grabs("a press outside it");
                return;
            }
            if button == Button::Left {
                self.click();
            } else if let Hit::Content(id) = on {
                self.raise(id);
            } else if let Hit::Popup(id) = on
                && let Some(p) = self.popup(id)
            {
                self.raise(p.root);
            }
            if first {
                self.grab = match on {
                    Hit::Content(id) | Hit::Popup(id) => Some(id),
                    _ => None,
                };
                if self.grab != self.hover {
                    // Leave the old window before the press reaches the new one.
                    self.update_pointer(false);
                }
            }
            self.buttons |= bit;
        } else {
            if button == Button::Left {
                self.release();
            }
            if self.buttons & bit == 0 {
                return;
            }
            self.buttons &= !bit;
        }
        if let Some(id) = self.grab
            && let Some((x, y)) = self.content_pos(id)
        {
            self.send(id, |cid| Event::Button { id: cid, x, y, button: wire, pressed });
        }
        if self.buttons == 0 {
            self.grab = None;
        }
    }

    /// Run timers due at `now` (key repeat).
    pub fn tick(&mut self, now: u64) {
        self.now = now;
        for p in self.keyboard.due(now) {
            self.key(p, KeyState::Repeated);
        }
    }

    /// Move the pointer; whether it moved.
    fn motion(&mut self, dx: i32, dy: i32) -> bool {
        let old = self.cursor_rect();
        self.pointer.move_by(dx, dy);
        self.cursor = self.wanted_cursor();
        let new = self.cursor_rect();
        if old == new {
            return false;
        }
        self.damage.add(old);
        self.damage.add(new);
        let (x, y) = self.pointer();
        if let Some(d) = self.drag
            && let Some(i) = self.index(d.id)
        {
            if let Some(back) = self.windows[i].max.take() {
                // Dragged away from maximized: its own size again, under
                // the pointer at the same share of its width.
                let f = self.windows[i].frame;
                let dx = (i64::from(d.dx) * i64::from(back.w) / i64::from(f.w.max(1))) as i32;
                let to = self.clamp_frame(Rect::new(x - dx, y - d.dy, back.w, back.h));
                self.log.push(format!("restored '{}' from maximized", self.windows[i].title));
                if self.configure_to(i, to)
                    && let Some(dr) = self.drag.as_mut()
                {
                    dr.dx = (dx).min(f.w - 1);
                }
            }
            let f = self.windows[i].frame;
            let d = self.drag.unwrap_or(d);
            let to = self.clamp_frame(Rect::new(x - d.dx, y - d.dy, f.w, f.h));
            self.move_window(i, to);
        }
        if let Some(sz) = self.sizing
            && let Some(i) = self.index(sz.id)
        {
            let goal = self.sized_frame(&self.windows[i], sz.edges, sz.from, x - sz.x, y - sz.y);
            self.set_goal(i, Some(goal));
            self.chase_goal(i);
        }
        if let Some(hover) = self.menu {
            let now = self.menu_entry_at(x, y);
            if now != hover {
                self.menu = Some(now);
                self.menu_damage();
            }
        }
        true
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
            // Its popups lie above it.
            for p in self.popups.iter().rev().filter(|p| p.root == w.id && !p.passive()) {
                if self.popup_rect(p).is_some_and(|r| r.contains(x, y)) {
                    return Hit::Popup(p.id);
                }
            }
            let edges = self.edges_at(w, x, y);
            if edges != 0 {
                return Hit::Edge(w.id, edges);
            }
            if !w.frame.contains(x, y) {
                continue;
            }
            return if self.close_rect(w.frame).contains(x, y) {
                Hit::Close(w.id)
            } else if self.max_rect(w).contains(x, y) {
                Hit::Maximize(w.id)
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
        if self.quick.is_some() {
            // A click outside closes the box; inside, tabs and deck cards
            // answer it.
            let l = self.quick_layout();
            if !l.frame.contains(x, y) {
                self.close_quick();
                return;
            }
            match quickbox::click_at(&self.m, &l, &self.ai, x, y) {
                Click::Tab(t) => self.ai_changed(|a| a.set_tab(t)),
                Click::Card(i) => self.ai_changed(|a| a.run_card(Some(i))),
                Click::None => {}
            }
            return;
        }
        if self.menu.is_some() {
            let item = self.menu_entry_at(x, y);
            self.set_menu(false);
            if let Some(i) = item
                && let Some((Entry::Item(it, label), _)) = self.menu_layout().1.into_iter().nth(i)
            {
                self.choose(it, &label);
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
            Hit::Close(id) => self.close(id, true),
            Hit::Maximize(id) => {
                self.raise(id);
                self.toggle_max(id);
            }
            Hit::Edge(id, edges) => {
                self.raise(id);
                if let Some(i) = self.index(id) {
                    let from = self.windows[i].frame;
                    // A snapped window resized by hand is no longer snapped.
                    self.windows[i].snap = None;
                    self.sizing = Some(Sizing { id, edges, x, y, from });
                }
            }
            Hit::Title(id) => {
                self.raise(id);
                let double =
                    self.title_click.is_some_and(|(w, at)| w == id && self.now.saturating_sub(at) <= DOUBLE_CLICK_MS);
                if double && self.find(id).is_some_and(|w| w.resizable.is_some()) {
                    self.title_click = None;
                    self.toggle_max(id);
                    return;
                }
                self.title_click = Some((id, self.now));
                if let Some(w) = self.find(id) {
                    // A snapped window dragged away goes back to its own
                    // place only by another snap and restore; a maximized
                    // one is restored as it starts to move.
                    let from = w.max.or(w.snap.map(|(_, back)| back)).unwrap_or(w.frame);
                    self.drag = Some(Drag { id, dx: x - w.frame.x, dy: y - w.frame.y, from });
                }
            }
            Hit::Content(id) => self.raise(id),
            Hit::Popup(id) => {
                if let Some(p) = self.popup(id) {
                    self.raise(p.root);
                }
            }
            Hit::Bar | Hit::Desktop => {}
        }
    }

    /// The left button went up: a drag ends, snapped to a half when the
    /// pointer is on the left or right screen edge.
    fn release(&mut self) {
        if let Some(sz) = self.sizing.take() {
            // The goal stays until the owner has committed it.
            if let Some(w) = self.find(sz.id) {
                let f = w.goal.unwrap_or(w.frame);
                self.log.push(format!("sized '{}' by its frame to {}x{}", w.title, f.w, f.h));
            }
            return;
        }
        let Some(d) = self.drag.take() else { return };
        let Some(i) = self.index(d.id) else { return };
        let edge = match self.pointer.x {
            0 => Some(Half::Left),
            x if x == self.width - 1 => Some(Half::Right),
            _ => None,
        };
        if let Some(half) = edge {
            self.snap(i, half, d.from);
            return;
        }
        // Still where its snap put it, it stays snapped; dragged away, a
        // resizable window gets its own size back.
        if let Some((half, back)) = self.windows[i].snap
            && self.windows[i].frame != self.snapped_frame(half, self.windows[i].frame)
        {
            self.windows[i].snap = None;
            let size = self.content_of(back);
            self.configure(i, size);
        }
        let w = &self.windows[i];
        self.log.push(format!("moved '{}' to {},{}", w.title, w.frame.x, w.frame.y));
    }

    fn key(&mut self, p: KeyPress, state: KeyState) {
        let m = p.mods;
        if m.ctrl && m.alt && p.code == keys::BACKSPACE {
            self.request(Handoff::Console, "Ctrl+Alt+Backspace");
            return;
        }
        if let Some(how) = Hotkey::of(&p) {
            self.swallowed = Some(p.code);
            if state == KeyState::Pressed {
                self.toggle_quick(how);
            }
            return;
        }
        if self.quick.is_some() {
            self.quick_key(p, state);
            return;
        }
        if m.alt && p.code == keys::F4 {
            self.swallowed = Some(p.code);
            if state == KeyState::Pressed
                && let Some(id) = self.top_id()
            {
                self.close(id, true);
            }
            return;
        }
        if m.alt && p.code == keys::TAB {
            self.swallowed = Some(p.code);
            self.cycle();
            return;
        }
        if m.meta && !(m.ctrl || m.alt) && matches!(p.code, keys::UP | keys::DOWN) {
            // Super+Up maximizes, Super+Down restores (a maximized or
            // snapped window).
            self.swallowed = Some(p.code);
            if state == KeyState::Pressed
                && let Some(id) = self.top_id()
                && let Some(i) = self.index(id)
            {
                if p.code == keys::UP {
                    self.maximize(i);
                } else if self.windows[i].max.is_some() {
                    self.restore_max(i);
                } else if let Some((half, _)) = self.windows[i].snap {
                    let other = if half == Half::Left { Half::Right } else { Half::Left };
                    self.snap_key(id, other);
                }
            }
            return;
        }
        if m.meta && !(m.ctrl || m.alt) && matches!(p.code, keys::LEFT | keys::RIGHT) {
            self.swallowed = Some(p.code);
            let half = if p.code == keys::LEFT { Half::Left } else { Half::Right };
            if state == KeyState::Pressed
                && let Some(id) = self.top_id()
            {
                self.snap_key(id, half);
            }
            return;
        }
        if let Some(hover) = self.menu {
            // The open menu takes the keyboard: Up/Down (Home/End) move the
            // highlight, Enter launches it, Esc closes; nothing reaches a
            // window meanwhile.
            self.swallowed = Some(p.code);
            self.menu_key(p.code, hover, state);
            return;
        }
        // The topmost menu takes the keyboard; Escape dismisses it.
        if p.code == keys::ESC
            && let Some(id) = self.top_grab()
        {
            self.swallowed = Some(p.code);
            if state == KeyState::Pressed {
                self.drop_popup(id, true, "Escape");
            }
            return;
        }
        // Everything else goes to the focused window's owner (never to the
        // log: typed text stays private).
        let mods = wire_mods(m);
        if let Some(id) = self.key_target() {
            self.send(id, |cid| Event::Key { id: cid, code: p.code, state, mods, ch: p.ch });
        }
    }

    /// Who gets keys: the topmost grabbing popup, else the focused window.
    fn key_target(&self) -> Option<u32> {
        self.top_grab().or_else(|| self.top_id())
    }

    // ---- rendering ----------------------------------------------------

    /// Draw everything inside `area` (a full redraw of that area).
    pub fn render(&self, canvas: &mut Canvas<'_>, area: Rect) {
        // The glass blurs what lies around it: redraw all of that with it.
        let quick = self.quick.as_ref().map(|q| (q, self.quick_layout()));
        let area = match &quick {
            Some((_, l)) if !area.intersect(&l.frame).is_empty() => area.union(&l.source),
            _ => area,
        };
        let mut c = canvas.clipped(area);
        if c.clip().is_empty() {
            return;
        }
        let h = self.height;
        c.fill_rows(Rect::new(0, 0, self.width, self.height), |y| theme::wallpaper(y, h));
        let top = self.top_id();
        for w in self.windows.iter().filter(|w| !w.minimized) {
            let popped = self.popups.iter().any(|p| p.root == w.id);
            if !popped && self.outer(w.frame).intersect(&c.clip()).is_empty() {
                continue;
            }
            self.paint_window(&mut c, w, top == Some(w.id));
            for p in self.popups.iter().filter(|p| p.root == w.id) {
                if let Some(r) = self.popup_rect(p)
                    && !r.intersect(&c.clip()).is_empty()
                {
                    c.clipped(r).blit(&p.content, r.x, r.y);
                }
            }
        }
        if let Some((q, l)) = &quick
            && !l.frame.intersect(&c.clip()).is_empty()
        {
            quickbox::paint(&mut c, &self.m, l, q, &self.ai);
        }
        self.paint_bar(&mut c, top);
        if let Some(hover) = self.menu {
            self.paint_menu(&mut c, hover);
        }
        // A window's resize goal, outlined until it has that size.
        for w in self.windows.iter().filter(|w| !w.minimized) {
            if let Some(g) = w.goal {
                c.outline(g, 2, theme::ACCENT);
            }
        }
        let s = self.m.cursor_scale;
        let (rows, hx, hy) = self.cursor_picture();
        c.mask(self.pointer.x - hx * s, self.pointer.y - hy * s, rows, s, theme::cursor_color);
    }

    fn paint_window(&self, c: &mut Canvas<'_>, w: &Window, focused: bool) {
        let (m, f) = (&self.m, w.frame);
        c.blend(f.offset(m.shadow, m.shadow), theme::SHADOW);
        c.fill(f, if focused { theme::ACCENT } else { theme::BORDER });
        let t = self.title_rect(f);
        c.fill(t, if focused { theme::TITLE_FOCUSED } else { theme::TITLE });
        let ink = if focused { theme::TEXT } else { theme::TEXT_DIM };
        let ty = t.y + (t.h - m.fh) / 2;
        let mx = self.max_rect(w);
        let buttons = t.h + mx.w;
        c.clipped(Rect::new(t.x, t.y, t.w - buttons, t.h)).text(m.font, t.x + m.pad, ty, &w.title, ink);
        let x = self.close_rect(f);
        c.glyph(m.font, x.x + (x.w - m.fw) / 2, ty, '×', ink);
        if mx.w > 0 {
            // A square to maximize; two overlapping ones to restore.
            let side = (m.fh / 2) | 1;
            let (bx, by) = (mx.x + (mx.w - side) / 2, mx.y + (mx.h - side) / 2);
            if w.max.is_some() {
                let k = (side / 4).max(2);
                c.outline(Rect::new(bx + k, by - k, side, side), 1, ink);
                c.fill(Rect::new(bx, by, side, side), if focused { theme::TITLE_FOCUSED } else { theme::TITLE });
                c.outline(Rect::new(bx, by, side, side), 1, ink);
            } else {
                c.outline(Rect::new(bx, by, side, side), 1, ink);
                c.fill(Rect::new(bx, by, side, 2), ink);
            }
        }
        let r = self.content_rect(f);
        c.clipped(r).blit(&w.content, r.x, r.y);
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
            c.clipped(r.inset(m.pad / 2)).text(m.font, r.x + m.pad, r.y + (r.h - m.fh) / 2, &w.title, ink);
            let mark = (m.pad / 4).max(2);
            if focused {
                c.fill(Rect::new(r.x + m.pad, r.bottom() - mark - 1, r.w - 2 * m.pad, mark), theme::ACCENT);
            } else if !w.minimized {
                c.fill(Rect::new(r.x + r.w / 2 - mark, r.bottom() - mark - 1, 2 * mark, mark), theme::TEXT_DIM);
            }
        }
        let k = self.clock_rect();
        c.text(m.font, k.x, k.y, &self.clock, theme::TEXT);
        let t = self.tray_rect();
        let tw = m.font.text_width(&self.tray);
        c.clipped(t).text(m.font, t.right() - tw, t.y, &self.tray, theme::TEXT_DIM);
    }

    fn paint_menu(&self, c: &mut Canvas<'_>, hover: Option<usize>) {
        let m = &self.m;
        let (r, entries) = self.menu_layout();
        c.blend(r.offset(m.shadow, m.shadow), theme::SHADOW);
        c.fill_rounded(r, m.radius, theme::MENU_BG);
        for (i, (e, er)) in entries.iter().enumerate() {
            let ty = er.y + (er.h - m.fh) / 2;
            match e {
                Entry::Header(text) => {
                    c.text(m.font, er.x + m.pad, ty, text, theme::ACCENT);
                }
                Entry::Item(_, text) => {
                    if hover == Some(i) {
                        c.fill_rounded(*er, m.radius, theme::BUTTON_ACTIVE);
                    }
                    c.clipped(*er).text(m.font, er.x + m.pad, ty, text, theme::TEXT);
                }
                Entry::Separator => {
                    c.fill(Rect::new(er.x + m.pad / 2, er.y + er.h / 2, er.w - m.pad, 1), theme::BAR_EDGE);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::us_key;
    use sovereign_ai::ipc as ai;
    use sovereign_ai::provider::ProviderId;
    use sovereign_ai::tools::Tier;
    use sovereign_gfx::color::Color;

    const OWNER: u32 = 1;

    fn render_full(d: &Desktop) -> Image {
        let (w, h) = d.size();
        let mut img = Image::new(w as u32, h as u32, 0);
        d.render(&mut img.canvas(), Rect::new(0, 0, w, h));
        img
    }

    /// What a client does: create, fill, commit. Returns the window id.
    fn open(d: &mut Desktop, cid: u32, title: &str, w: u32, h: u32, fill: Color) -> u32 {
        let id = d.create_window(OWNER, cid, title, w, h);
        let img = d.content_mut(id).expect("content");
        for y in 0..h {
            img.row_mut(y).fill(fill);
        }
        d.commit(id, Rect::new(0, 0, w as i32, h as i32));
        id
    }

    fn welcome(d: &mut Desktop) -> u32 {
        open(d, 1, "Welcome", 384, 192, 0xffaa_bbcc)
    }

    fn notes(d: &mut Desktop) -> u32 {
        open(d, 2, "Notes", 336, 176, 0xff11_2233)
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

    fn launcher(d: &mut Desktop) {
        d.set_launcher(OWNER, vec![(1, "Welcome".into()), (2, "Notes".into())]);
    }

    #[test]
    fn initial_screen_and_first_window() {
        let mut d = Desktop::new(1280, 800);
        let img = render_full(&d);
        assert_eq!(px(&img, 0, 0), theme::WALL_TOP);
        let bar = d.bar();
        assert_eq!(bar, Rect::new(0, 800 - 32, 1280, 32));
        assert_eq!(px(&img, bar.x + bar.w / 2, bar.y + bar.h / 2), theme::BAR);
        let (x, y) = d.pointer();
        assert_eq!((x, y), (640, 400));
        assert_eq!(px(&img, x, y), 0xff00_0000, "cursor outline at the hotspot");
        assert_eq!(px(&img, x + 1, y + 3), 0xffff_ffff, "cursor fill");
        assert!(d.task_buttons().is_empty());

        // Created windows stay hidden until their first commit.
        let id = d.create_window(OWNER, 1, "Welcome", 384, 192);
        assert!(d.window(id).is_none() && d.window_titled("Welcome").is_none());
        d.commit(id, Rect::new(0, 0, 1, 1));
        let w = d.window_titled("Welcome").expect("shown");
        assert!(w.focused);
        assert_eq!(w.content.w, 384);
        assert_eq!(w.frame.x, (1280 - w.frame.w) / 2);
        assert_eq!(d.take_log(), ["opened 'Welcome' at 447,183", "focus 'Welcome'"]);
        assert_eq!(d.take_events(), [(OWNER, Event::Focus { id: 1, focused: true })]);
        let img = render_full(&d);
        assert_eq!(px(&img, w.title.x + 1, w.title.y + 1), theme::TITLE_FOCUSED);
        assert_eq!(px(&img, w.content.right() - 2, w.content.bottom() - 2), theme::WINDOW_BG);
        assert_eq!(d.task_buttons().len(), 1);
    }

    #[test]
    fn windows_fit_any_screen() {
        for (w, h) in [(640, 480), (1024, 768), (1280, 800), (1920, 1080), (2560, 1440), (3840, 2160)] {
            let mut d = Desktop::new(w, h);
            let fw = d.metrics().fw as u32;
            let fh = d.metrics().fh as u32;
            open(&mut d, 1, "Welcome", 48 * fw, 13 * fh, 0xffff_ffff);
            open(&mut d, 2, "Notes", 42 * fw, 12 * fh, 0xffff_ffff);
            let (mw, mh) = d.max_content();
            open(&mut d, 3, "Huge", mw, mh, 0xffff_ffff);
            let area = d.work_area();
            for title in ["Welcome", "Notes", "Huge"] {
                let f = d.window_titled(title).expect("open").frame;
                assert_eq!(f.intersect(&area), f, "{w}x{h} {title} {f:?} inside the work area");
            }
            launcher(&mut d);
            assert!(d.menu_rect().y >= 0, "{w}x{h} menu fits");
            let _ = render_full(&d);
        }
    }

    #[test]
    fn second_window_goes_beside_the_first_or_over_it() {
        let mut d = Desktop::new(1920, 1080);
        welcome(&mut d);
        notes(&mut d);
        let (a, b) = (d.window_titled("Welcome").expect("open"), d.window_titled("Notes").expect("open"));
        assert_eq!(b.frame.x, a.frame.right() + 2 * d.metrics().pad);
        let mut d = Desktop::new(800, 600);
        welcome(&mut d);
        notes(&mut d);
        let (a, b) = (d.window_titled("Welcome").expect("open"), d.window_titled("Notes").expect("open"));
        assert!(b.frame.x > a.frame.x && b.frame.y > a.frame.y && b.frame.x < a.frame.right());
    }

    /// Every window a client can open lands wholly in the work area, its
    /// close button clickable, however many cascade (the smoke test's
    /// second terminal used to open with its close button off the screen).
    #[test]
    fn cascaded_windows_stay_in_the_work_area() {
        for (sw, sh) in [(640, 480), (800, 600), (1024, 768), (1280, 800), (1920, 1080), (2560, 1440)] {
            let mut d = Desktop::new(sw, sh);
            let (fw, fh) = (d.metrics().fw as u32, d.metrics().fh as u32);
            let (mw, mh) = d.max_content();
            // Welcome, Monitor- and Terminal-sized windows, then more
            // terminals than the screen has room for side by side.
            let sizes = [(46 * fw, 14 * fh), (76 * fw, 30 * fh), (80 * fw, 24 * fh)];
            for cid in 1..=16 {
                let (w, h) = sizes[(cid as usize - 1).min(2)];
                open(&mut d, cid, &format!("W{cid}"), w.min(mw), h.min(mh), 0xffff_ffff);
            }
            let area = d.work_area();
            for cid in 1..=16 {
                let i = d.window_titled(&format!("W{cid}")).expect("open");
                assert_eq!(i.frame.intersect(&area), i.frame, "{sw}x{sh} W{cid} {:?}", i.frame);
                let c = i.close;
                assert!(area.contains(c.x, c.y) && area.contains(c.right() - 1, c.bottom() - 1), "{sw}x{sh} W{cid}");
                // and nothing covers its close button once it is on top.
                d.activate(i.id);
                assert_eq!(d.hit(c.x + c.w / 2, c.y + c.h / 2), Hit::Close(i.id), "{sw}x{sh} W{cid}");
            }
            // Closing the top one by its button works (`point` moves 1:1
            // only up to 1080 lines).
            if sh <= 1080 {
                let top = d.window_titled("W16").expect("open");
                click(&mut d, top.close);
                assert!(d.window_titled("W16").is_none(), "{sw}x{sh}");
            }
        }
        // The fit itself: moved, never resized.
        let d = Desktop::new(1280, 800);
        let a = d.work_area();
        assert_eq!(a, Rect::new(0, 0, 1280, d.bar().y));
        assert_eq!(d.fit_frame(Rect::new(1200, 700, 300, 200)), Rect::new(980, a.bottom() - 200, 300, 200));
        assert_eq!(d.fit_frame(Rect::new(-50, -9, 300, 200)), Rect::new(0, 0, 300, 200));
        assert_eq!(d.fit_frame(Rect::new(10, 20, 300, 200)), Rect::new(10, 20, 300, 200));
        assert_eq!(d.fit_frame(Rect::new(40, 20, 2000, 200)), Rect::new(0, 20, 2000, 200));
    }

    #[test]
    fn super_arrows_snap_to_halves_and_back() {
        let mut d = Desktop::new(1280, 800);
        let a = d.work_area();
        welcome(&mut d);
        let id = notes(&mut d);
        let n = d.window_titled("Notes").expect("open");
        d.take_events();
        d.take_log();
        chord(&mut d, &[keys::LEFTMETA, keys::LEFT]);
        assert!(!d.menu_open(), "Super+Left is no menu tap");
        let l = d.window_titled("Notes").expect("open");
        assert_eq!(l.snapped, Some(Half::Left));
        assert_eq!(l.frame, Rect::new(0, 0, n.frame.w, n.frame.h), "top-left of the work area");
        assert!(l.frame.right() <= a.w / 2, "within the left half");
        assert_eq!(d.take_log(), ["snapped 'Notes' left at 0,0"]);
        assert!(d.take_events().is_empty(), "the client sees neither the press nor the release");
        // Again: nothing more.
        chord(&mut d, &[keys::LEFTMETA, keys::LEFT]);
        assert_eq!(d.window_titled("Notes").expect("open").frame, l.frame);
        // The other way from a snap: back where it was.
        chord(&mut d, &[keys::LEFTMETA, keys::RIGHT]);
        let back = d.window_titled("Notes").expect("open");
        assert_eq!((back.frame, back.snapped), (n.frame, None));
        // And again: the right half, against the right edge.
        chord(&mut d, &[keys::LEFTMETA, keys::RIGHT]);
        let r = d.window_titled("Notes").expect("open");
        assert_eq!(r.frame, Rect::new(a.right() - n.frame.w, 0, n.frame.w, n.frame.h));
        assert!(r.frame.x >= a.w / 2, "within the right half");
        assert_eq!(r.snapped, Some(Half::Right));
        // Two windows tile side by side without overlapping.
        chord(&mut d, &[keys::LEFTALT, keys::TAB]);
        chord(&mut d, &[keys::RIGHTMETA, keys::LEFT]);
        let w = d.window_titled("Welcome").expect("open");
        assert_eq!(w.snapped, Some(Half::Left));
        assert!(w.frame.intersect(&r.frame).is_empty());
        assert!(w.frame.y == 0 && r.frame.y == 0);
        // Damage covers the old and new places.
        let _ = d.take_damage();
        chord(&mut d, &[keys::LEFTMETA, keys::RIGHT]);
        let dmg = d.take_damage();
        assert!(dmg.iter().any(|r| r.contains(w.frame.x, w.frame.y)));
        // Wider than a half: against its edge, reaching over the middle,
        // still wholly on the screen.
        let wide = open(&mut d, 9, "Wide", 900, 300, 0xffff_ffff);
        chord(&mut d, &[keys::LEFTMETA, keys::RIGHT]);
        let f = d.window(wide).expect("open").frame;
        assert_eq!((f.x, f.right(), f.y), (a.right() - f.w, 1280, 0));
        let _ = id;
    }

    #[test]
    fn dropping_on_a_screen_edge_snaps() {
        let mut d = Desktop::new(1280, 800);
        welcome(&mut d);
        let w = d.window_titled("Welcome").expect("open");
        d.take_log();
        // Drag by the title bar until the pointer hits the left edge.
        point(&mut d, w.title.x + 40, w.title.y + 5);
        d.handle(Input::Button { button: Button::Left, pressed: true }, 0);
        d.handle(Input::Motion { dx: -5000, dy: 0 }, 0);
        assert_eq!(d.pointer().0, 0);
        d.handle(Input::Button { button: Button::Left, pressed: false }, 0);
        let l = d.window_titled("Welcome").expect("open");
        assert_eq!((l.frame.x, l.frame.y, l.snapped), (0, 0, Some(Half::Left)));
        assert_eq!(d.take_log(), ["snapped 'Welcome' left at 0,0"]);
        // From there to the right edge: the right half.
        point(&mut d, l.title.x + 40, l.title.y + 5);
        d.handle(Input::Button { button: Button::Left, pressed: true }, 0);
        d.handle(Input::Motion { dx: 5000, dy: 100 }, 0);
        d.handle(Input::Button { button: Button::Left, pressed: false }, 0);
        let r = d.window_titled("Welcome").expect("open");
        assert_eq!((r.frame.right(), r.frame.y, r.snapped), (1280, 0, Some(Half::Right)));
        // Super+Left from there restores where it was before the first drag.
        chord(&mut d, &[keys::LEFTMETA, keys::LEFT]);
        let back = d.window_titled("Welcome").expect("open");
        assert_eq!((back.frame, back.snapped), (w.frame, None));
        // A drag that ends off the edges is a plain move and unsnaps.
        chord(&mut d, &[keys::LEFTMETA, keys::LEFT]);
        let s = d.window_titled("Welcome").expect("open");
        point(&mut d, s.title.x + 40, s.title.y + 5);
        d.handle(Input::Button { button: Button::Left, pressed: true }, 0);
        d.handle(Input::Motion { dx: 200, dy: 100 }, 0);
        d.handle(Input::Button { button: Button::Left, pressed: false }, 0);
        let m = d.window_titled("Welcome").expect("open");
        assert_eq!((m.frame, m.snapped), (s.frame.offset(200, 100), None));
        // A click on a snapped window's title bar keeps it snapped.
        chord(&mut d, &[keys::LEFTMETA, keys::RIGHT]);
        let s = d.window_titled("Welcome").expect("open");
        click(&mut d, Rect::new(s.title.x + 40, s.title.y + 5, 1, 1));
        assert_eq!(d.window_titled("Welcome").expect("open").snapped, Some(Half::Right));
    }

    #[test]
    fn drag_moves_and_clamps() {
        let mut d = Desktop::new(1280, 800);
        welcome(&mut d);
        let w = d.window_titled("Welcome").expect("open");
        point(&mut d, w.title.x + 40, w.title.y + 5);
        d.handle(Input::Button { button: Button::Left, pressed: true }, 0);
        d.handle(Input::Motion { dx: 100, dy: 60 }, 0);
        d.handle(Input::Button { button: Button::Left, pressed: false }, 0);
        assert_eq!(d.window_titled("Welcome").expect("open").frame, w.frame.offset(100, 60));
        assert!(d.take_log().iter().any(|l| l.starts_with("moved 'Welcome' to ")));
        // Dragged far down, the title bar stays above the bottom bar.
        point(&mut d, w.title.x + 140, w.title.y + 65);
        d.handle(Input::Button { button: Button::Left, pressed: true }, 0);
        d.handle(Input::Motion { dx: 0, dy: 5000 }, 0);
        d.handle(Input::Button { button: Button::Left, pressed: false }, 0);
        let f = d.window_titled("Welcome").expect("open").frame;
        assert!(f.y + d.metrics().title_h <= d.bar().y);
    }

    #[test]
    fn menu_launches_client_entries_and_sessions() {
        let mut d = Desktop::new(1280, 800);
        assert!(d.menu_item_labeled("Notes").is_none());
        launcher(&mut d);
        {
            let r = d.apps_button();
            click(&mut d, r);
        }
        assert!(d.menu_open());
        let notes = d.menu_item_labeled("Notes").expect("item");
        assert_eq!(d.menu_item(MenuItem::Launch { owner: OWNER, entry: 2 }), Some(notes));
        click(&mut d, notes);
        assert!(!d.menu_open());
        assert_eq!(d.take_events(), [(OWNER, Event::Launch { entry: 2 })]);
        // A click outside closes the menu without doing anything else.
        {
            let r = d.apps_button();
            click(&mut d, r);
        }
        click(&mut d, Rect::new(5, 5, 1, 1));
        assert!(!d.menu_open());
        assert!(d.take_events().is_empty());
        assert_eq!(d.exit_request(), None);
        // A client going away takes its entries with it.
        d.remove_client(OWNER);
        assert!(d.menu_item_labeled("Notes").is_none());
        for (item, want) in [
            (MenuItem::Session(Handoff::Console), 202),
            (MenuItem::Session(Handoff::Power(PowerAction::Reboot)), 201),
            (MenuItem::Session(Handoff::Power(PowerAction::PowerOff)), 200),
        ] {
            let mut d = Desktop::new(1280, 800);
            launcher(&mut d);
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
    fn keyboard_drives_the_menu() {
        let mut d = Desktop::new(1280, 800);
        launcher(&mut d);
        welcome(&mut d);
        d.take_events();
        chord(&mut d, &[keys::LEFTMETA]);
        assert!(d.menu_open());
        assert_eq!(d.menu_highlighted(), None, "nothing highlighted until a key or the pointer moves");
        // Enter with nothing highlighted keeps the menu open.
        chord(&mut d, &[keys::ENTER]);
        assert!(d.menu_open());
        let walk = |d: &mut Desktop, code: u16| {
            chord(d, &[code]);
            d.menu_highlighted().expect("highlighted")
        };
        assert_eq!(walk(&mut d, keys::DOWN), "Welcome");
        assert_eq!(walk(&mut d, keys::DOWN), "Notes");
        // Down skips the separator into the session items, and wraps.
        assert_eq!(walk(&mut d, keys::DOWN), "Console session");
        assert_eq!(walk(&mut d, keys::DOWN), "Restart");
        assert_eq!(walk(&mut d, keys::DOWN), "Power off");
        assert_eq!(walk(&mut d, keys::DOWN), "Welcome");
        assert_eq!(walk(&mut d, keys::UP), "Power off");
        assert_eq!(walk(&mut d, keys::HOME), "Welcome");
        assert_eq!(walk(&mut d, keys::END), "Power off");
        // Key repeat moves the highlight too.
        d.handle(Input::Key { code: keys::UP, pressed: true }, 0);
        assert_eq!(d.menu_highlighted().as_deref(), Some("Restart"));
        d.tick(crate::input::REPEAT_DELAY_MS);
        assert_eq!(d.menu_highlighted().as_deref(), Some("Console session"));
        d.handle(Input::Key { code: keys::UP, pressed: false }, crate::input::REPEAT_DELAY_MS);
        // No key reached the focused window while the menu was open.
        assert!(d.take_events().is_empty(), "the open menu keeps the keyboard");
        // Enter launches the highlighted client entry.
        chord(&mut d, &[keys::HOME]);
        assert_eq!(walk(&mut d, keys::DOWN), "Notes");
        chord(&mut d, &[keys::ENTER]);
        assert!(!d.menu_open());
        assert_eq!(d.take_events(), [(OWNER, Event::Launch { entry: 2 })]);
        assert!(d.take_log().iter().any(|l| l == "launch 'Notes'"));
        // Esc closes without doing anything.
        chord(&mut d, &[keys::LEFTMETA]);
        chord(&mut d, &[keys::DOWN]);
        chord(&mut d, &[keys::ESC]);
        assert!(!d.menu_open());
        assert!(d.take_events().is_empty());
        // Each session item from the keyboard alone (keypad Enter too).
        for (label, enter, want) in
            [("Console session", keys::ENTER, 202), ("Restart", keys::KPENTER, 201), ("Power off", keys::ENTER, 200)]
        {
            let mut d = Desktop::new(1280, 800);
            launcher(&mut d);
            chord(&mut d, &[keys::LEFTMETA]);
            while d.menu_highlighted().as_deref() != Some(label) {
                chord(&mut d, &[keys::DOWN]);
            }
            chord(&mut d, &[enter]);
            assert_eq!(d.exit_request().map(Handoff::exit_code), Some(want), "{label}");
        }
        // The pointer and the keyboard share one highlight.
        let mut d = Desktop::new(1280, 800);
        launcher(&mut d);
        chord(&mut d, &[keys::LEFTMETA]);
        let notes = d.menu_item_labeled("Notes").expect("item");
        point(&mut d, notes.x + 4, notes.y + 4);
        assert_eq!(d.menu_highlighted().as_deref(), Some("Notes"));
        assert_eq!(walk(&mut d, keys::DOWN), "Console session");
    }

    #[test]
    fn keyboard_shortcuts() {
        let mut d = Desktop::new(1280, 800);
        welcome(&mut d);
        d.handle(Input::Key { code: keys::LEFTMETA, pressed: true }, 0);
        assert!(!d.menu_open(), "not yet: Super may start a shortcut");
        d.handle(Input::Key { code: keys::LEFTMETA, pressed: false }, 0);
        assert!(d.menu_open(), "Super alone opens the menu");
        chord(&mut d, &[keys::LEFTMETA]);
        assert!(!d.menu_open(), "and closes it");
        chord(&mut d, &[keys::LEFTSHIFT, keys::LEFTMETA]);
        assert!(!d.menu_open(), "Shift+Super is not Super alone");
        chord(&mut d, &[keys::LEFTMETA]);
        assert!(d.menu_open());
        chord(&mut d, &[keys::ESC]);
        assert!(!d.menu_open(), "Esc closes it");
        notes(&mut d);
        assert!(d.window_titled("Notes").expect("open").focused);
        d.take_events();
        chord(&mut d, &[keys::LEFTALT, keys::TAB]);
        assert!(d.window_titled("Welcome").expect("open").focused, "Alt+Tab");
        let ev = d.take_events();
        assert!(ev.contains(&(OWNER, Event::Focus { id: 2, focused: false })));
        assert!(ev.contains(&(OWNER, Event::Focus { id: 1, focused: true })));
        chord(&mut d, &[keys::LEFTALT, keys::F4]);
        assert!(d.window_titled("Welcome").is_none(), "Alt+F4 closed it");
        assert!(d.take_events().contains(&(OWNER, Event::Closed { id: 1 })));
        assert!(d.window_titled("Notes").expect("open").focused);
        assert_eq!(d.exit_request(), None);
        chord(&mut d, &[keys::LEFTCTRL, keys::LEFTALT, keys::BACKSPACE]);
        assert_eq!(d.exit_request(), Some(Handoff::Console));
    }

    #[test]
    fn keys_go_to_the_focused_window() {
        let mut d = Desktop::new(1280, 800);
        chord(&mut d, &[30]);
        assert!(d.take_events().is_empty(), "no window, no key events");
        notes(&mut d);
        d.take_events();
        let (code, shift) = us_key('H').expect("key");
        assert!(shift);
        d.handle(Input::Key { code: keys::LEFTSHIFT, pressed: true }, 0);
        d.handle(Input::Key { code, pressed: true }, 0);
        d.handle(Input::Key { code, pressed: false }, 0);
        d.handle(Input::Key { code: keys::LEFTSHIFT, pressed: false }, 0);
        let s = mods::SHIFT;
        assert_eq!(
            d.take_events(),
            [
                (OWNER, Event::Key { id: 2, code, state: KeyState::Pressed, mods: s, ch: Some('H') }),
                (OWNER, Event::Key { id: 2, code, state: KeyState::Released, mods: s, ch: None }),
            ]
        );
        // Held: repeats after the delay.
        d.handle(Input::Key { code: 45, pressed: true }, 1000);
        d.tick(1000 + crate::input::REPEAT_DELAY_MS);
        d.handle(Input::Key { code: 45, pressed: false }, 2000);
        let states: Vec<KeyState> = d
            .take_events()
            .into_iter()
            .filter_map(|(_, e)| match e {
                Event::Key { state, ch, .. } => {
                    assert!(state == KeyState::Released || ch == Some('x'));
                    Some(state)
                }
                _ => None,
            })
            .collect();
        assert_eq!(states, [KeyState::Pressed, KeyState::Repeated, KeyState::Released]);
        assert!(d.take_log().iter().all(|l| !l.contains('H') || l.contains("'")), "typed text is never logged");
    }

    #[test]
    fn bar_buttons_minimize_and_restore() {
        let mut d = Desktop::new(1280, 800);
        welcome(&mut d);
        let (_, b) = d.task_buttons()[0].clone();
        click(&mut d, b);
        assert!(d.window_titled("Welcome").expect("open").minimized);
        click(&mut d, b);
        let w = d.window_titled("Welcome").expect("open");
        assert!(!w.minimized && w.focused);
        d.take_events();
        click(&mut d, w.close);
        assert!(d.window_titled("Welcome").is_none());
        assert!(d.task_buttons().is_empty());
        assert_eq!(d.take_events(), [(OWNER, Event::Closed { id: 1 })], "no focus event for a closed window");
    }

    #[test]
    fn client_requests() {
        let mut d = Desktop::new(1280, 800);
        let a = welcome(&mut d);
        let b = notes(&mut d);
        d.set_title(a, "Hello");
        assert!(d.window_titled("Hello").is_some());
        assert!(d.window_titled("Notes").expect("open").focused);
        d.activate(a);
        assert!(d.window_titled("Hello").expect("open").focused);
        d.take_events();
        d.destroy(a);
        assert!(d.window(a).is_none());
        assert!(d.window(b).expect("open").focused);
        assert_eq!(d.take_events(), [(OWNER, Event::Focus { id: 2, focused: true })], "no Closed: it asked");
        let c = d.create_window(OWNER, 9, "Pending", 10, 10);
        d.remove_client(OWNER);
        assert!(d.window(b).is_none() && d.content_mut(c).is_none());
        assert!(d.take_events().is_empty());
    }

    /// A resizable window is configured to fill its half and back; it takes
    /// each size with its owner's commit, at the right place.
    #[test]
    fn resizable_windows_fill_their_half() {
        let mut d = Desktop::new(1280, 800);
        let a = d.work_area();
        let id = notes(&mut d);
        d.set_resizable(id, 100, 50);
        let n = d.window(id).expect("open");
        d.take_events();
        d.take_log();
        chord(&mut d, &[keys::LEFTMETA, keys::LEFT]);
        // Moved now; the size waits for the owner.
        let s = d.window(id).expect("open");
        assert_eq!((s.frame.x, s.frame.y, s.frame.w), (0, 0, n.frame.w));
        let (hw, hh) = d.half_content(Half::Left);
        assert_eq!(hw as i32, a.w / 2 - 2 * d.metrics().border);
        assert_eq!(hh as i32, a.h - d.metrics().title_h - 2 * d.metrics().border);
        assert_eq!(d.take_events(), [(OWNER, Event::Configure { id: 2, serial: 1, width: hw, height: hh })]);
        d.resize(id, hw, hh);
        let s = d.window(id).expect("open");
        assert_eq!(s.frame, Rect::new(0, 0, a.w / 2, a.h), "fills the left half");
        assert_eq!(d.content_size(id), Some((hw, hh)));
        assert_eq!(d.take_log(), ["snapped 'Notes' left at 0,0", &format!("resized 'Notes' to {hw}x{hh} at 0,0")]);
        // Restored: configured back; it moves back with that commit.
        chord(&mut d, &[keys::LEFTMETA, keys::RIGHT]);
        assert_eq!(d.take_events(), [(OWNER, Event::Configure { id: 2, serial: 2, width: 336, height: 176 })]);
        assert_eq!(d.window(id).expect("open").frame, s.frame, "still filling the half");
        d.resize(id, 336, 176);
        let r = d.window(id).expect("open");
        assert_eq!((r.frame, r.snapped), (n.frame, None));
        // The right half: against the right edge once resized.
        chord(&mut d, &[keys::LEFTMETA, keys::RIGHT]);
        let (rw, rh) = d.half_content(Half::Right);
        d.resize(id, rw, rh);
        let r = d.window(id).expect("open");
        assert_eq!((r.frame.right(), r.frame.y, r.frame.w), (1280, 0, a.w - a.w / 2));
        // Dragged away from the snap: its own size back, where it was dropped.
        d.take_events();
        point(&mut d, r.title.x + 40, r.title.y + 5);
        d.handle(Input::Button { button: Button::Left, pressed: true }, 0);
        d.handle(Input::Motion { dx: -300, dy: 100 }, 0);
        d.handle(Input::Button { button: Button::Left, pressed: false }, 0);
        let ev = d.take_events();
        assert!(ev.contains(&(OWNER, Event::Configure { id: 2, serial: 4, width: 336, height: 176 })), "{ev:?}");
        let dropped = d.window(id).expect("open").frame;
        d.resize(id, 336, 176);
        let f = d.window(id).expect("open").frame;
        assert_eq!((f.x, f.y, f.w), (dropped.x, dropped.y, n.frame.w));
        // A minimum larger than the half wins; a window not resizable is
        // never configured.
        let big = open(&mut d, 3, "Big", 900, 300, 0xffff_ffff);
        d.set_resizable(big, 800, 300);
        d.take_events();
        chord(&mut d, &[keys::LEFTMETA, keys::LEFT]);
        assert!(matches!(d.take_events()[..], [(_, Event::Configure { width: 800, .. })]));
        let w = welcome(&mut d);
        d.take_events();
        chord(&mut d, &[keys::LEFTMETA, keys::LEFT]);
        assert!(d.take_events().iter().all(|(_, e)| !matches!(e, Event::Configure { .. })));
        assert_eq!(d.window(w).expect("open").snapped, Some(Half::Left));
    }

    /// The `Configure`s sent since the last call.
    fn configures(d: &mut Desktop) -> Vec<(u32, Event)> {
        d.take_events().into_iter().filter(|(_, e)| matches!(e, Event::Configure { .. })).collect()
    }

    /// A resizable window's maximize button, double click and Super+Up /
    /// Super+Down; a window that is not resizable has none.
    #[test]
    fn maximize_and_restore() {
        let mut d = Desktop::new(1280, 800);
        let id = notes(&mut d);
        d.set_resizable(id, 100, 50);
        let n = d.window(id).expect("open");
        assert!(n.maximize.w > 0 && n.maximize.right() == n.close.x);
        let (mw, mh) = d.max_content();
        configures(&mut d);
        d.take_log();
        click(&mut d, n.maximize);
        assert_eq!(configures(&mut d), [(OWNER, Event::Configure { id: 2, serial: 1, width: mw, height: mh })]);
        let w = d.window(id).expect("open");
        assert!(w.maximized);
        assert_eq!((w.frame.x, w.frame.y), (0, 0), "to the corner at once");
        d.resize(id, mw, mh);
        assert_eq!(d.window(id).expect("open").frame, d.work_area(), "fills the work area");
        assert_eq!(d.take_log(), ["maximized 'Notes'", &format!("resized 'Notes' to {mw}x{mh} at 0,0")]);
        // Maximized: no edges to drag.
        let f = d.window(id).expect("open").frame;
        assert_eq!(d.hit(f.right() - 1, f.y + 100), Hit::Title(id), "the border, not an edge");
        assert_eq!(d.hit(f.right() + 1, f.y + 100), Hit::Desktop);
        // The button again restores the frame from before.
        let w = d.window(id).expect("open");
        click(&mut d, w.maximize);
        assert_eq!(configures(&mut d), [(OWNER, Event::Configure { id: 2, serial: 2, width: 336, height: 176 })]);
        d.resize(id, 336, 176);
        let r = d.window(id).expect("open");
        assert_eq!((r.frame, r.maximized), (n.frame, false));
        // A double click on the title bar maximizes (two presses 400 ms
        // apart at most), Super+Down restores, Super+Up maximizes.
        let t = r.title;
        point(&mut d, t.x + 30, t.y + 3);
        for at in [5_000, 5_300] {
            d.handle(Input::Button { button: Button::Left, pressed: true }, at);
            d.handle(Input::Button { button: Button::Left, pressed: false }, at);
        }
        assert!(d.window(id).expect("open").maximized);
        d.resize(id, mw, mh);
        chord(&mut d, &[keys::LEFTMETA, keys::DOWN]);
        d.resize(id, 336, 176);
        assert_eq!(d.window(id).expect("open").frame, n.frame);
        chord(&mut d, &[keys::LEFTMETA, keys::UP]);
        d.resize(id, mw, mh);
        assert!(d.window(id).expect("open").maximized);
        // Snapped from maximized, Super+Down / the opposite half restore its
        // own frame.
        chord(&mut d, &[keys::LEFTMETA, keys::LEFT]);
        let (hw, hh) = d.half_content(Half::Left);
        d.resize(id, hw, hh);
        let s = d.window(id).expect("open");
        assert_eq!((s.snapped, s.maximized), (Some(Half::Left), false));
        chord(&mut d, &[keys::LEFTMETA, keys::RIGHT]);
        d.resize(id, 336, 176);
        assert_eq!(d.window(id).expect("open").frame, n.frame);
        // Slow presses are not a double click; Welcome is not resizable.
        let w = welcome(&mut d);
        let info = d.window(w).expect("open");
        assert_eq!(info.maximize.w, 0);
        configures(&mut d);
        point(&mut d, info.title.x + 10, info.title.y + 3);
        for at in [9_000, 9_100] {
            d.handle(Input::Button { button: Button::Left, pressed: true }, at);
            d.handle(Input::Button { button: Button::Left, pressed: false }, at);
        }
        chord(&mut d, &[keys::LEFTMETA, keys::UP]);
        assert!(configures(&mut d).iter().all(|(_, e)| !matches!(e, Event::Configure { .. })));
        assert!(!d.window(w).expect("open").maximized);
    }

    /// Dragging a resizable window's edges and corners: the cursor turns,
    /// one `Configure` at a time follows the pointer, the opposite edge
    /// stays, the minimum holds, and the goal is outlined until it arrives.
    #[test]
    fn edges_and_corners_resize() {
        let mut d = Desktop::new(1280, 800);
        let id = notes(&mut d);
        d.set_resizable(id, 100, 50);
        let n = d.window(id).expect("open");
        let f = n.frame;
        configures(&mut d);
        // The right edge, just outside the frame.
        point(&mut d, f.right() + 1, f.y + f.h / 2);
        assert_eq!(d.cursor(), Cursor::Horizontal);
        d.handle(Input::Button { button: Button::Left, pressed: true }, 0);
        d.handle(Input::Motion { dx: 40, dy: 0 }, 0);
        assert_eq!(configures(&mut d), [(OWNER, Event::Configure { id: 2, serial: 1, width: 376, height: 176 })]);
        // Until the owner commits, further moves ask for nothing more.
        d.handle(Input::Motion { dx: 60, dy: 0 }, 0);
        assert!(configures(&mut d).is_empty());
        let img = render_full(&d);
        let goal = Rect::new(f.x, f.y, f.w + 100, f.h);
        assert_eq!(px(&img, goal.right() - 1, goal.y + 40), theme::ACCENT, "the goal's outline");
        // The commit of the first size asks for the latest.
        d.resize(id, 376, 176);
        assert_eq!(configures(&mut d), [(OWNER, Event::Configure { id: 2, serial: 2, width: 436, height: 176 })]);
        d.handle(Input::Button { button: Button::Left, pressed: false }, 0);
        d.resize(id, 436, 176);
        let w = d.window(id).expect("open");
        assert_eq!(w.frame, goal);
        assert!(configures(&mut d).is_empty());
        assert!(d.take_log().iter().any(|l| l == &format!("sized 'Notes' by its frame to {}x{}", goal.w, goal.h)));
        // The top-left corner: the bottom-right one stays; the minimum holds.
        let f = w.frame;
        point(&mut d, f.x - 1, f.y - 1);
        assert_eq!(d.cursor(), Cursor::Falling);
        d.handle(Input::Button { button: Button::Left, pressed: true }, 0);
        d.handle(Input::Motion { dx: 1000, dy: 1000 }, 0);
        let b = d.metrics().border;
        let t = d.metrics().title_h;
        assert_eq!(configures(&mut d), [(OWNER, Event::Configure { id: 2, serial: 3, width: 100, height: 50 })]);
        d.handle(Input::Button { button: Button::Left, pressed: false }, 0);
        d.resize(id, 100, 50);
        let w = d.window(id).expect("open");
        assert_eq!((w.frame.right(), w.frame.bottom()), (f.right(), f.bottom()));
        assert_eq!((w.frame.w, w.frame.h), (100 + 2 * b, 50 + t + 2 * b));
        // The other corners and the bottom edge have their own cursors;
        // the content's own pixels and the title bar are not edges.
        let f = w.frame;
        point(&mut d, f.right(), f.y);
        assert_eq!(d.cursor(), Cursor::Rising);
        point(&mut d, f.x + f.w / 2, f.bottom());
        assert_eq!(d.cursor(), Cursor::Vertical);
        point(&mut d, f.x + f.w / 2, f.y + t / 2 + b);
        assert_eq!(d.cursor(), Cursor::Arrow);
        let c = d.window(id).expect("open").content;
        assert_eq!(d.hit(c.x + 2, c.y + 2), Hit::Content(id));
        // Welcome is not resizable: its border drags it, no arrow.
        let wl = welcome(&mut d);
        let f = d.window(wl).expect("open").frame;
        point(&mut d, f.x, f.y + f.h / 2);
        assert_eq!(d.cursor(), Cursor::Arrow);
        assert_eq!(d.hit(f.x, f.y + f.h / 2), Hit::Title(wl));
    }

    /// A maximized window dragged by its title bar gets its own size back,
    /// under the pointer.
    #[test]
    fn dragging_a_maximized_window_restores_it() {
        let mut d = Desktop::new(1280, 800);
        let id = notes(&mut d);
        d.set_resizable(id, 100, 50);
        let n = d.window(id).expect("open");
        chord(&mut d, &[keys::LEFTMETA, keys::UP]);
        let (mw, mh) = d.max_content();
        d.resize(id, mw, mh);
        configures(&mut d);
        let t = d.window(id).expect("open").title;
        point(&mut d, t.x + 640, t.y + 5);
        d.handle(Input::Button { button: Button::Left, pressed: true }, 0);
        d.handle(Input::Motion { dx: 10, dy: 200 }, 0);
        assert_eq!(configures(&mut d), [(OWNER, Event::Configure { id: 2, serial: 2, width: 336, height: 176 })]);
        d.resize(id, 336, 176);
        d.handle(Input::Button { button: Button::Left, pressed: false }, 0);
        let w = d.window(id).expect("open");
        let (px, py) = d.pointer();
        assert_eq!((w.frame.w, w.frame.h, w.maximized), (n.frame.w, n.frame.h, false));
        assert!(w.title.contains(px, py), "{:?} under ({px},{py})", w.title);
    }

    #[test]
    fn workspace_keys_and_clicks() {
        let mut d = Desktop::new(1280, 800);
        d.set_profile(sovereign_ai::decks::Profile::parse(
            "cpu: QEMU CPU\nthreads: 4\nmemory: 2048 MiB\ndisplay: simpledrm 1280x800 60 Hz",
        ));
        d.ai_event(ai::Event::Ready { provider: ProviderId::Local, model: "m".into(), usable: 1 << 4 });
        chord(&mut d, &[keys::LEFTCTRL, keys::SPACE]);
        d.take_log();
        chord(&mut d, &[keys::TAB]);
        assert_eq!(d.assistant().tab(), Tab::Deck(sovereign_ai::decks::DeckId::Gaming));
        chord(&mut d, &[keys::LEFTSHIFT, keys::TAB]);
        chord(&mut d, &[keys::LEFTSHIFT, keys::TAB]);
        assert_eq!(d.assistant().tab(), Tab::Accounts, "Shift+Tab goes back");
        assert_eq!(d.take_ai_requests(), [ai::Request::Accounts]);
        // A click on a tab shows it; a click on a card asks about it.
        let l = d.quick_layout();
        let (_, devops) = quickbox::tab_rects(d.metrics(), &l)[2];
        click(&mut d, devops);
        assert_eq!(d.assistant().tab(), Tab::Deck(sovereign_ai::decks::DeckId::DevOps));
        chord(&mut d, &[keys::DOWN]);
        chord(&mut d, &[keys::DOWN]);
        assert_eq!(d.assistant().selected(), Some(2));
        let l = d.quick_layout();
        let m = *d.metrics();
        click(&mut d, Rect::new(l.body.x, l.body.y + 4 * m.fh, 8, m.fh));
        assert_eq!(d.assistant().tab(), Tab::Chat);
        let req = d.take_ai_requests();
        assert!(
            matches!(req.as_slice(), [ai::Request::Ask(p)] if p.starts_with("List the running processes")),
            "{req:?}"
        );
        d.ai_event(ai::Event::Answer("ok".into()));
        // Enter on an empty field in a deck asks about the selected card.
        chord(&mut d, &[keys::TAB]);
        chord(&mut d, &[keys::ENTER]);
        assert!(
            matches!(d.take_ai_requests().as_slice(), [ai::Request::Ask(p)] if p.starts_with("Review this machine for gaming"))
        );
        let log = d.take_log();
        assert!(
            log.iter().any(|l| l == "quick box: deck DevOps card 2")
                && log.iter().any(|l| l == "quick box: deck Gaming card 1"),
            "{log:?}"
        );
        assert!(d.quick_open(), "Tab never closes the box");
    }

    #[test]
    fn quick_box_takes_the_keyboard_and_closes() {
        let mut d = Desktop::new(1280, 800);
        let id = notes(&mut d);
        d.take_events();
        d.take_log();
        chord(&mut d, &[keys::LEFTCTRL, keys::SPACE]);
        assert!(d.quick_open());
        assert_eq!(d.take_log(), ["quick box opened (Ctrl+Space)"]);
        assert_eq!(d.take_events(), [(OWNER, Event::Focus { id: 2, focused: false })], "Ctrl+Space never reaches it");
        assert!(d.window(id).expect("open").focused, "still the top window");
        // Typed text goes into the box, never to the window or the log.
        for c in "cpu?".chars() {
            let (code, shift) = us_key(c).expect("key");
            if shift {
                chord(&mut d, &[keys::LEFTSHIFT, code]);
            } else {
                chord(&mut d, &[code]);
            }
        }
        assert_eq!(d.quick_state(), Some(("cpu?", quickbox::OFFLINE_STATUS.to_string())));
        assert!(d.take_events().is_empty());
        chord(&mut d, &[keys::ENTER]);
        assert_eq!(d.quick_state(), Some(("", quickbox::OFFLINE_STATUS.to_string())));
        assert_eq!(d.take_log(), ["quick box: request of 4 characters; Sovereign AI is not running"]);
        assert!(d.take_ai_requests().is_empty(), "nothing queued while no service runs");
        // Online, a request is queued for it, and the answer grows the box.
        d.ai_event(ai::Event::Ready { provider: ProviderId::Local, model: "m".into(), usable: 1 << 4 });
        assert_eq!(d.take_log(), ["sovereign-ai ready (local, m)"]);
        let small = d.quick_layout().frame;
        for code in [46, 25, 22] {
            chord(&mut d, &[code]);
        }
        chord(&mut d, &[keys::ENTER]);
        assert_eq!(d.take_ai_requests(), [ai::Request::Ask("cpu".into())]);
        assert!(d.quick_layout().frame.h > small.h, "the question shows above the field");
        d.ai_event(ai::Event::Answer("A Ryzen.".into()));
        assert_eq!(d.take_log(), ["quick box: request of 3 characters", "quick box: answer of 8 characters"]);
        // The pointer belongs to no client; Esc closes and gives the
        // keyboard back (its release does not reach the window either).
        let n = d.window(id).expect("open");
        point(&mut d, n.content.x + 3, n.content.y + 3);
        assert!(d.take_events().is_empty());
        chord(&mut d, &[keys::ESC]);
        assert!(!d.quick_open());
        assert_eq!(
            d.take_events(),
            [(OWNER, Event::Focus { id: 2, focused: true }), (OWNER, Event::Motion { id: 2, x: 3, y: 3, buttons: 0 })]
        );
        // The AI key and the assistant key toggle it too; so does the
        // hotkey again, a click outside, and the Apps menu.
        chord(&mut d, &[keys::LEFTMETA, keys::LEFTSHIFT, keys::F23]);
        assert!(d.quick_open() && !d.menu_open(), "Super+Shift+F23 is not a Super tap");
        chord(&mut d, &[keys::ASSISTANT]);
        assert!(!d.quick_open());
        chord(&mut d, &[keys::ASSISTANT]);
        let inside = d.quick_layout().frame;
        click(&mut d, inside);
        assert!(d.quick_open(), "a click inside keeps it");
        click(&mut d, Rect::new(5, 5, 1, 1));
        assert!(!d.quick_open(), "a click outside closes it");
        assert!(d.window(id).expect("open").focused, "and does nothing else");
        chord(&mut d, &[keys::RIGHTCTRL, keys::SPACE]);
        chord(&mut d, &[keys::LEFTMETA]);
        assert!(d.menu_open() && !d.quick_open(), "the Apps menu replaces it");
        chord(&mut d, &[keys::LEFTCTRL, keys::SPACE]);
        assert!(d.quick_open() && !d.menu_open(), "and the other way round");
        let log = d.take_log().join("\n");
        assert!(!log.contains("cpu"), "typed text is never logged");
    }

    #[test]
    fn an_approval_opens_the_box_and_takes_enter_and_esc() {
        let mut d = Desktop::new(1280, 800);
        let id = notes(&mut d);
        d.set_ai_online(true);
        d.ai_event(ai::Event::Ready { provider: ProviderId::Local, model: "m".into(), usable: 1 << 4 });
        d.take_events();
        d.take_log();
        let approval = |id| ai::Event::Approval {
            id,
            tier: Tier::Confirm,
            worker: sovereign_choir::WorkerKind::Scribe,
            tool: "write_file".into(),
            summary: "create /tmp/x (2 bytes)".into(),
            diff: "--- /dev/null\n+++ b/tmp/x\n@@ -0,0 +1 @@\n+x\n".into(),
        };
        d.ai_event(approval(1));
        assert!(d.quick_open(), "an approval opens the box");
        assert_eq!(d.take_log(), ["quick box: approval #1 (tier 2, Scribe) waits", "quick box opened (approval)"]);
        assert_eq!(d.quick_state().map(|s| s.1), Some(quickbox::APPROVAL_STATUS.to_string()));
        // Typing does not decide; Enter approves (its release goes nowhere).
        chord(&mut d, &[30]);
        assert!(d.take_ai_requests().is_empty());
        chord(&mut d, &[keys::ENTER]);
        assert_eq!(d.take_ai_requests(), [ai::Request::Decide { id: 1, approve: true }]);
        assert!(d.quick_open(), "Enter keeps the box open");
        // Esc denies and does not close.
        d.ai_event(approval(2));
        chord(&mut d, &[keys::ESC]);
        assert_eq!(d.take_ai_requests(), [ai::Request::Decide { id: 2, approve: false }]);
        assert!(d.quick_open());
        assert!(d.take_events().iter().all(|(_, e)| !matches!(e, Event::Key { .. })), "no key reached {id}");
        // A rendered approval equals a full redraw after the damage.
        d.ai_event(approval(3));
        let mut screen = render_full(&d);
        chord(&mut d, &[keys::ENTER]);
        d.ai_event(ai::Event::Answer("Done.".into()));
        for r in d.take_damage() {
            d.render(&mut screen.canvas(), r);
        }
        assert!(screen == render_full(&d), "incremental redraw equals a full one");
        // Losing the service clears the approval.
        d.ai_event(approval(4));
        d.set_ai_online(false);
        assert!(d.assistant().approval().is_none());
        assert_eq!(d.quick_state().map(|s| s.1), Some(quickbox::OFFLINE_STATUS.to_string()));
    }

    #[test]
    fn quick_box_glass() {
        let mut d = Desktop::new(1280, 800);
        let id = welcome(&mut d);
        let before = render_full(&d);
        chord(&mut d, &[keys::LEFTCTRL, keys::SPACE]);
        let l = d.quick_layout();
        let img = render_full(&d);
        // Inside: tinted (darker than the wallpaper there), the heading in
        // the accent colour; outside: unchanged.
        let (x, y) = (l.frame.x + l.frame.w / 2, l.status.bottom() + 1);
        let lum = |c: Color| ((c >> 16) & 0xff) + ((c >> 8) & 0xff) + (c & 0xff);
        assert_ne!(px(&img, x, y), px(&before, x, y));
        assert_eq!(px(&img, l.frame.x - 1, y), px(&before, l.frame.x - 1, y));
        let accent = (l.header.y..l.header.bottom())
            .flat_map(|y| (l.header.x..l.header.x + 12 * 8).map(move |x| (x, y)))
            .filter(|&(x, y)| px(&img, x, y) == theme::ACCENT)
            .count();
        assert!(accent > 30, "heading drawn ({accent} pixels)");
        assert!(lum(px(&img, x, y)) < lum(px(&before, x, y)) + 60);
        // A window moving under the glass changes it: incremental frames
        // (damage only) still equal full redraws.
        let mut screen = render_full(&d);
        let w = d.window(id).expect("open");
        type Step = Box<dyn Fn(&mut Desktop)>;
        let steps: Vec<Step> = vec![
            Box::new(|d| chord(d, &[30])),
            Box::new(|d| chord(d, &[keys::BACKSPACE])),
            Box::new(|d| d.handle(Input::Motion { dx: 0, dy: 300 }, 0)),
            Box::new(move |d| {
                let img = d.content_mut(id).expect("content");
                img.row_mut(w.content.h as u32 - 1).fill(0xffff_0000);
                d.commit(id, Rect::new(0, w.content.h - 1, w.content.w, 1));
            }),
            Box::new(|d| d.activate(1)),
            Box::new(|d| chord(d, &[keys::ESC])),
        ];
        d.take_damage();
        for (i, step) in steps.iter().enumerate() {
            step(&mut d);
            for r in d.take_damage() {
                d.render(&mut screen.canvas(), r);
            }
            assert!(screen == render_full(&d), "frame after step {i} differs from a full redraw");
        }
    }

    /// Redrawing only the damage after each event gives the same screen as
    /// a full redraw: the compositor's frames equal the reference frames.
    #[test]
    fn pointer_events_go_to_the_window_under_it() {
        use sovereign_wire::PointerButton as B;
        let mut d = Desktop::new(1280, 800);
        let a = welcome(&mut d);
        let b = notes(&mut d);
        let (wa, wb) = (d.window(a).expect("a"), d.window(b).expect("b"));
        d.take_events();
        let motion = |id, x, y, buttons| (OWNER, Event::Motion { id, x, y, buttons });
        let button = |id, x, y, button, pressed| (OWNER, Event::Button { id, x, y, button, pressed });
        let leave = |id| (OWNER, Event::Leave { id });

        // Entering Welcome's content; a run of motion coalesces.
        point(&mut d, wa.content.x + 5, wa.content.y + 6);
        point(&mut d, wa.content.x + 7, wa.content.y + 8);
        assert_eq!(d.take_events(), [motion(1, 7, 8, 0)]);
        // Onto its title bar: Leave (the frame is the compositor's).
        point(&mut d, wa.title.x + 30, wa.title.y + 2);
        assert_eq!(d.take_events(), [leave(1)]);
        // Into Notes.
        point(&mut d, wb.content.x, wb.content.y + 1);
        assert_eq!(d.take_events(), [motion(2, 0, 1, 0)]);

        // A press holds the pointer for Notes: motion off it is clamped, no
        // Leave until the release.
        d.handle(Input::Button { button: Button::Left, pressed: true }, 0);
        assert_eq!(d.take_events(), [button(2, 0, 1, B::Left, true)]);
        point(&mut d, wb.content.x - 50, wb.content.y + 3);
        assert_eq!(d.take_events(), [motion(2, 0, 3, B::Left.bit())]);
        d.handle(Input::Button { button: Button::Left, pressed: false }, 0);
        // Released over Welcome (beside Notes): Notes is left, Welcome entered.
        let (x, y) = ((wb.content.x - 50 - wa.content.x) as u32, (wb.content.y + 3 - wa.content.y) as u32);
        assert!(wa.content.contains(wb.content.x - 50, wb.content.y + 3));
        assert_eq!(d.take_events(), [button(2, 0, 3, B::Left, false), leave(2), motion(1, x, y, 0)]);

        // A press outside every content holds it for nobody.
        point(&mut d, 2, 2);
        assert_eq!(d.take_events(), [leave(1)]);
        d.handle(Input::Button { button: Button::Middle, pressed: true }, 0);
        point(&mut d, wa.content.x + 1, wa.content.y + 1);
        assert!(d.take_events().is_empty());
        d.handle(Input::Button { button: Button::Middle, pressed: false }, 0);
        assert_eq!(d.take_events(), [motion(1, 1, 1, 0)], "released over Welcome: it is entered");

        // Right button in a background window raises it and reaches it; the
        // wheel scrolls it.
        assert!(!d.window(a).expect("a").focused);
        d.handle(Input::Button { button: Button::Right, pressed: true }, 0);
        d.handle(Input::Button { button: Button::Right, pressed: false }, 0);
        d.handle(Input::Wheel(-3), 0);
        assert!(d.window(a).expect("a").focused);
        assert_eq!(
            d.take_events(),
            [
                (OWNER, Event::Focus { id: 2, focused: false }),
                (OWNER, Event::Focus { id: 1, focused: true }),
                button(1, 1, 1, B::Right, true),
                button(1, 1, 1, B::Right, false),
                (OWNER, Event::Scroll { id: 1, x: 1, y: 1, delta: -3 }),
            ]
        );

        // The menu takes the pointer from clients.
        chord(&mut d, &[keys::LEFTMETA]);
        assert_eq!(d.take_events(), [leave(1)]);
        chord(&mut d, &[keys::LEFTMETA]);
        assert_eq!(d.take_events(), [motion(1, 1, 1, 0)]);

        // Dragging a title bar sends nothing to clients.
        let wa = d.window(a).expect("a");
        point(&mut d, wa.title.x + 30, wa.title.y + 2);
        d.take_events();
        d.handle(Input::Button { button: Button::Left, pressed: true }, 0);
        point(&mut d, wa.title.x + 60, wa.title.y + 30);
        d.handle(Input::Button { button: Button::Left, pressed: false }, 0);
        assert!(d.take_events().iter().all(|(_, e)| !matches!(e, Event::Motion { .. } | Event::Button { .. })));

        // A window closed under the pointer gets no Leave.
        let wa = d.window(a).expect("a");
        point(&mut d, wa.content.x + 2, wa.content.y + 2);
        d.take_events();
        d.destroy(a);
        assert!(d.take_events().iter().all(|(_, e)| !matches!(e, Event::Leave { id: 1 })));
    }

    #[test]
    fn tray_sits_left_of_the_clock() {
        let mut d = Desktop::new(1280, 800);
        let (t, k) = (d.tray_rect(), d.clock_rect());
        assert!(t.right() < k.x && t.y == k.y && d.bar().contains(t.x, t.y));
        d.take_damage();
        d.set_tray("CPU  12%  RAM 0.4/1.0G");
        assert_eq!(d.take_damage(), [t]);
        d.set_tray("CPU  12%  RAM 0.4/1.0G");
        assert!(d.take_damage().is_empty(), "unchanged: nothing to redraw");
        let img = render_full(&d);
        let ink = (t.y..t.bottom())
            .flat_map(|y| (t.x..t.right()).map(move |x| (x, y)))
            .filter(|&(x, y)| px(&img, x, y) == theme::TEXT_DIM)
            .count();
        assert!(ink > 50, "tray text drawn ({ink} pixels)");
    }

    #[test]
    fn incremental_frames_match_full_render() {
        let mut d = Desktop::new(1280, 800);
        let mut screen = Image::new(1280, 800, 0);
        type Step = Box<dyn Fn(&mut Desktop)>;
        let steps: Vec<Step> = vec![
            Box::new(|d| d.set_clock("12:34")),
            Box::new(|d| {
                welcome(d);
                launcher(d);
            }),
            Box::new(|d| {
                let w = d.window_titled("Welcome").expect("open");
                point(d, w.title.x + 30, w.title.y + 4);
                d.handle(Input::Button { button: Button::Left, pressed: true }, 0);
            }),
            Box::new(|d| d.handle(Input::Motion { dx: -70, dy: 33 }, 0)),
            Box::new(|d| d.handle(Input::Button { button: Button::Left, pressed: false }, 0)),
            Box::new(|d| click(d, d.apps_button())),
            Box::new(|d| point(d, 30, d.menu_item_labeled("Notes").expect("item").y + 3)),
            Box::new(|d| d.set_launcher(OWNER, vec![(2, "Notes".into())])),
            Box::new(|d| click(d, d.menu_item_labeled("Notes").expect("item"))),
            Box::new(|d| {
                notes(d);
            }),
            Box::new(|d| {
                let id = d.window_titled("Notes").expect("open").id;
                let img = d.content_mut(id).expect("content");
                img.row_mut(5)[10..20].fill(0xffff_0000);
                d.commit(id, Rect::new(10, 5, 10, 1));
            }),
            Box::new(|d| chord(d, &[keys::LEFTALT, keys::TAB])),
            Box::new(|d| click(d, d.task_buttons()[1].1)),
            Box::new(|d| d.set_clock("12:35")),
            Box::new(|d| d.remove_client(OWNER)),
        ];
        for (i, step) in steps.iter().enumerate() {
            step(&mut d);
            for r in d.take_damage() {
                d.render(&mut screen.canvas(), r);
            }
            assert!(screen == render_full(&d), "frame after step {i} differs from a full redraw");
        }
    }

    // ---- popups (wire v5) ----------------------------------------------

    /// What a client does for a popup: create, fill, commit.
    fn pop(d: &mut Desktop, cid: u32, parent: u32, at: (i32, i32), w: u32, h: u32, flags: u8) -> Option<u32> {
        let id = d.create_popup(OWNER, cid, parent, at, w, h, flags).expect("no protocol error")?;
        let img = d.content_mut(id).expect("content");
        for y in 0..h {
            img.row_mut(y).fill(0xff44_5566);
        }
        d.commit(id, Rect::new(0, 0, w as i32, h as i32));
        Some(id)
    }

    fn dismissed(events: &[(u32, Event)]) -> Vec<u32> {
        events.iter().filter_map(|(_, e)| if let Event::Dismissed { id } = e { Some(*id) } else { None }).collect()
    }

    #[test]
    fn a_popup_shows_where_asked_above_its_window() {
        let mut d = Desktop::new(1280, 800);
        let n = notes(&mut d);
        let c = d.window(n).expect("open").content;
        d.take_log();
        let id = d.create_popup(OWNER, 10, n, (20, 30), 120, 64, popup::GRAB).expect("ok").expect("opens");
        assert!(d.popup_area(id).is_none(), "hidden until its first commit");
        let img = d.content_mut(id).expect("content");
        for y in 0..64 {
            img.row_mut(y).fill(0xff44_5566);
        }
        d.commit(id, Rect::new(0, 0, 120, 64));
        let r = d.popup_area(id).expect("shown");
        assert_eq!(r, Rect::new(c.x + 20, c.y + 30, 120, 64));
        assert_eq!(d.take_log(), [format!("menu of 'Notes' at {},{} (120x64)", r.x, r.y)]);
        let img = render_full(&d);
        assert_eq!(px(&img, r.x + 1, r.y + 1), 0xff44_5566);
        // Over the window's edge too: it is drawn above it.
        let id2 = pop(&mut d, 11, id, (100, 40), 100, 40, 0).expect("opens");
        let r2 = d.popup_area(id2).expect("shown");
        assert_eq!((r2.x, r2.y), (r.x + 100, r.y + 40), "relative to its parent popup");
        assert_eq!(d.popups(), [(id, r), (id2, r2)]);
        assert!(render_full(&d) == render_full(&d));
    }

    #[test]
    fn popups_stay_in_the_work_area_and_move_with_their_window() {
        let mut d = Desktop::new(1280, 800);
        let n = notes(&mut d);
        let area = d.work_area();
        let id = pop(&mut d, 10, n, (5000, 5000), 200, 100, 0).expect("opens");
        let r = d.popup_area(id).expect("shown");
        assert_eq!((r.right(), r.bottom()), (area.right(), area.bottom()), "moved in only as far as it must");
        let s = pop(&mut d, 11, n, (-50, 10), 80, 20, popup::SCREEN).expect("opens");
        assert_eq!(d.popup_area(s).expect("shown"), Rect::new(area.x, 10.max(area.y), 80, 20));
        // Dragging the window by its title bar takes its popups along.
        let w = d.window(n).expect("open");
        let before = d.popup_area(id).expect("shown");
        point(&mut d, w.title.x + 10, w.title.y + 4);
        d.handle(Input::Button { button: Button::Left, pressed: true }, 0);
        let (px0, py0) = d.pointer();
        d.handle(Input::Motion { dx: -40, dy: -30 }, 0);
        d.handle(Input::Button { button: Button::Left, pressed: false }, 0);
        let (dx, dy) = (d.pointer().0 - px0, d.pointer().1 - py0);
        let after = d.popup_area(id).expect("still shown");
        let moved = d.window(n).expect("open").frame;
        assert_eq!((moved.x - w.frame.x, moved.y - w.frame.y), (dx, dy));
        assert_eq!((after.x - before.x, after.y - before.y), (dx, dy));
        let full = render_full(&d);
        assert_eq!(px(&full, after.x + 1, after.y + 1), 0xff44_5566);
    }

    #[test]
    fn a_menu_takes_the_keyboard_and_escape_dismisses_it() {
        let mut d = Desktop::new(1280, 800);
        let n = notes(&mut d);
        let id = pop(&mut d, 10, n, (10, 10), 100, 60, popup::GRAB).expect("opens");
        d.take_events();
        d.take_log();
        chord(&mut d, &[keys::DOWN]);
        let keys: Vec<u32> = d
            .take_events()
            .iter()
            .filter_map(|(_, e)| if let Event::Key { id, .. } = e { Some(*id) } else { None })
            .collect();
        assert_eq!(keys, [10, 10], "press and release to the menu");
        chord(&mut d, &[keys::ESC]);
        let ev = d.take_events();
        assert_eq!(dismissed(&ev), [10]);
        assert!(!ev.iter().any(|(_, e)| matches!(e, Event::Key { .. })), "Escape is the compositor's here");
        assert!(d.popup_area(id).is_none());
        assert_eq!(d.take_log(), ["dismissed a popup of 'Notes' (Escape)"]);
        // Without a menu, keys go to the window again.
        chord(&mut d, &[keys::ESC]);
        assert!(d.take_events().iter().any(|(_, e)| matches!(e, Event::Key { id: 2, .. })));
    }

    #[test]
    fn a_press_outside_a_menu_dismisses_it_and_goes_nowhere() {
        let mut d = Desktop::new(1280, 800);
        let n = notes(&mut d);
        let id = pop(&mut d, 10, n, (10, 10), 100, 60, popup::GRAB).expect("opens");
        let sub = pop(&mut d, 11, id, (90, 0), 80, 40, popup::GRAB).expect("opens");
        // Inside the menu: the press reaches it, at its own coordinates.
        let r = d.popup_area(id).expect("shown");
        d.take_events();
        point(&mut d, r.x + 5, r.y + 7);
        d.handle(Input::Button { button: Button::Left, pressed: true }, 0);
        d.handle(Input::Button { button: Button::Left, pressed: false }, 0);
        let ev = d.take_events();
        assert!(
            ev.contains(&(OWNER, Event::Button { id: 10, x: 5, y: 7, button: PointerButton::Left, pressed: true }))
        );
        assert!(d.popup_area(sub).is_some());
        // Outside: both close, the window under the pointer sees nothing.
        let c = d.window(n).expect("open").content;
        point(&mut d, c.right() - 3, c.bottom() - 3);
        d.take_events();
        d.handle(Input::Button { button: Button::Left, pressed: true }, 0);
        d.handle(Input::Button { button: Button::Left, pressed: false }, 0);
        let ev = d.take_events();
        assert_eq!(dismissed(&ev), [11, 10], "topmost first");
        assert!(!ev.iter().any(|(_, e)| matches!(e, Event::Button { .. })), "{ev:?}");
        assert!(d.popups().is_empty());
        // The next press is the window's.
        d.handle(Input::Button { button: Button::Left, pressed: true }, 0);
        assert!(d.take_events().iter().any(|(_, e)| matches!(e, Event::Button { id: 2, pressed: true, .. })));
    }

    #[test]
    fn a_tooltip_takes_no_input() {
        let mut d = Desktop::new(1280, 800);
        let n = notes(&mut d);
        let id = pop(&mut d, 10, n, (10, 10), 100, 20, popup::PASSIVE).expect("opens");
        let r = d.popup_area(id).expect("shown");
        let c = d.window(n).expect("open").content;
        d.take_events();
        point(&mut d, r.x + 4, r.y + 4);
        d.handle(Input::Button { button: Button::Left, pressed: true }, 0);
        let ev = d.take_events();
        let (x, y) = ((r.x + 4 - c.x) as u32, (r.y + 4 - c.y) as u32);
        assert!(
            ev.contains(&(OWNER, Event::Button { id: 2, x, y, button: PointerButton::Left, pressed: true })),
            "{ev:?}"
        );
        assert!(d.popup_area(id).is_some(), "a press does not dismiss a tooltip");
        d.handle(Input::Button { button: Button::Left, pressed: false }, 0);
        // Its window going away does.
        d.take_events();
        let w = d.window(n).expect("open");
        click(&mut d, w.close);
        assert!(d.popups().is_empty());
        assert!(dismissed(&d.take_events()).contains(&10));
    }

    #[test]
    fn menus_belong_to_the_window_with_the_keyboard() {
        let mut d = Desktop::new(1280, 800);
        let wel = welcome(&mut d);
        let n = notes(&mut d);
        assert_eq!(d.create_popup(OWNER, 10, wel, (0, 0), 50, 50, popup::GRAB), Ok(None));
        assert_eq!(
            d.take_log().last().map(String::as_str),
            Some("refused a menu of 'Welcome': it does not have the keyboard")
        );
        // A plain popup may open on a window behind.
        assert!(pop(&mut d, 11, wel, (0, 0), 50, 50, 0).is_some());
        let m = pop(&mut d, 12, n, (0, 0), 50, 50, popup::GRAB).expect("opens");
        d.take_events();
        d.activate(wel);
        assert!(d.popup_area(m).is_none());
        assert_eq!(dismissed(&d.take_events()), [12]);
        // The Apps menu closes menus too.
        let m = pop(&mut d, 13, wel, (0, 0), 50, 50, popup::GRAB).expect("opens");
        launcher(&mut d);
        d.take_events();
        d.set_menu(true);
        assert!(d.popup_area(m).is_none());
        assert_eq!(dismissed(&d.take_events()), [13]);
    }

    #[test]
    fn popup_trees_are_limited_and_parents_checked() {
        let mut d = Desktop::new(1280, 800);
        let n = notes(&mut d);
        let mut parent = n;
        for cid in 0..MAX_POPUP_DEPTH as u32 {
            parent = pop(&mut d, 20 + cid, parent, (1, 1), 20, 20, 0).expect("opens");
        }
        assert!(d.create_popup(OWNER, 99, parent, (1, 1), 20, 20, 0).is_err(), "one too deep");
        let hidden = d.create_popup(OWNER, 98, n, (1, 1), 20, 20, 0).expect("ok").expect("opens");
        assert!(d.create_popup(OWNER, 97, hidden, (1, 1), 20, 20, 0).is_err(), "on a popup not shown");
        let pending = d.create_window(OWNER, 30, "Later", 50, 50);
        assert!(d.create_popup(OWNER, 96, pending, (1, 1), 20, 20, 0).is_err(), "on a window not shown");
        assert_eq!(d.create_popup(OWNER, 95, 4242, (1, 1), 20, 20, 0), Ok(None), "its parent went away");
        // Destroying a popup takes what opened on it, and tells its owner
        // of those alone.
        d.take_events();
        let first = d.popups()[0].0;
        d.destroy(first);
        let gone = dismissed(&d.take_events());
        assert_eq!(gone.len(), MAX_POPUP_DEPTH - 1);
        assert!(!gone.contains(&20));
        assert_eq!(d.popups().len(), 0, "the hidden one is not shown");
        d.remove_client(OWNER);
        assert!(d.popups.is_empty());
    }

    #[test]
    fn placed_is_sent_to_clients_that_asked() {
        let mut d = Desktop::new(1280, 800);
        let n = notes(&mut d);
        d.take_events();
        let id = pop(&mut d, 10, n, (10, 10), 50, 50, 0).expect("opens");
        assert!(!d.take_events().iter().any(|(_, e)| matches!(e, Event::Placed { .. })), "not for an old client");
        d.report_places(OWNER, true);
        let c = d.window(n).expect("open").content;
        let r = d.popup_area(id).expect("shown");
        let ev = d.take_events();
        assert!(ev.contains(&(OWNER, Event::Placed { id: 2, x: c.x, y: c.y })));
        assert!(ev.contains(&(OWNER, Event::Placed { id: 10, x: r.x, y: r.y })));
        assert!(!d.take_events().iter().any(|(_, e)| matches!(e, Event::Placed { .. })), "only when it changes");
    }
}
