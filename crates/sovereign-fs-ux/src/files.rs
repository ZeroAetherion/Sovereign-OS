// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! The file manager and the Open/Save dialogs, as one deterministic client
//! state machine ([`Files`]): compositor events go in ([`Files::handle`]),
//! so do bus requests ([`Files::browse`], [`Files::dialog`]); window
//! requests ([`Files::take_requests`]), dialog answers
//! ([`Files::take_answers`]) and log lines come out. Files are reached
//! through an [`Fs`], so tests and the smoke test's reference frames run it
//! on a [`crate::fs::MemFs`].
//!
//! **The Files window** lists a directory (directories first). Keys:
//! Up/Down select, Enter opens a directory, Backspace goes up, F2 renames,
//! Delete deletes (after Enter confirms), Ctrl+N makes a folder, F5 takes a
//! snapshot of the directory and shows the snapshot panel, Ctrl+S shows or
//! hides it, Tab moves between the list and the panel; in the panel Enter
//! rolls the directory back to the selected snapshot and Delete drops it
//! (each after Enter confirms). Esc cancels a prompt, then closes the
//! panel. The toolbar buttons do the same with the pointer; a click
//! selects a row, a click on the selected row opens it.
//!
//! **A dialog** (`app.fs.open` / `app.fs.save`) is its own window: browse
//! the same way; Open: Enter on a file chooses it; Save: type the name,
//! Enter chooses `dir/name` (an existing file asks first). Esc or closing
//! the window cancels (`-ECANCELED`).

use sovereign_bridge::session::is_exe_name;
use sovereign_gfx::color::{Color, rgb};
use sovereign_gfx::{Canvas, Damage, Font, Image, Rect};
use sovereign_wire::{Area, Event, KeyState, PointerButton, Request, VERSION, mods};

use crate::fs::{DirEntry, Fs, SnapInfo, join, parent, valid_name};
use crate::intents::ECANCELED;

/// The name the file manager gives the compositor.
pub const NAME: &str = "sovereign-files";
/// The Files window's title.
pub const TITLE: &str = "Files";
/// The Files window's id.
pub const BROWSER: u32 = 1;
/// Most dialogs open at once (a further request gets `-EBUSY`).
pub const MAX_DIALOGS: usize = 4;
/// Content size in cells, when the screen has room.
pub const CELLS: (usize, usize) = (72, 24);
/// The smallest window, in cells: the button rows with the panel open
/// ("Hide snapshots"), a snapshot line, and with the panel open a list
/// and at least one snapshot row above the field and status rows.
pub const MIN_CELLS: (usize, usize) = (56, 18);
/// Rows of the list while the snapshot panel is open.
const PANEL_ROWS: usize = 7;
/// `EBUSY`.
const EBUSY: i64 = 16;

/// Background.
pub const BG: Color = rgb(0x16, 0x19, 0x21);
/// Text.
pub const FG: Color = rgb(0xd5, 0xd9, 0xe2);
/// Secondary text.
pub const DIM: Color = rgb(0x7a, 0x82, 0x93);
/// Headings, directories and the selection.
pub const ACCENT: Color = rgb(0x4f, 0x8c, 0xff);
/// The selected row.
pub const SELECTED: Color = rgb(0x26, 0x3a, 0x63);
/// Buttons and fields.
pub const BUTTON: Color = rgb(0x2a, 0x2f, 0x3a);
/// Errors and confirmations.
pub const WARN: Color = rgb(0xe0, 0x6c, 0x75);

/// Linux key codes used here.
mod keys {
    pub const ESC: u16 = 1;
    pub const BACKSPACE: u16 = 14;
    pub const TAB: u16 = 15;
    pub const ENTER: u16 = 28;
    pub const N: u16 = 49;
    pub const S: u16 = 31;
    pub const F2: u16 = 60;
    pub const F5: u16 = 63;
    pub const UP: u16 = 103;
    pub const PAGE_UP: u16 = 104;
    pub const DOWN: u16 = 108;
    pub const PAGE_DOWN: u16 = 109;
    pub const DELETE: u16 = 111;
}

/// What a window is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// The Files window.
    Browse,
    /// An Open dialog.
    Open,
    /// A Save dialog.
    Save,
}

/// What a click or key asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// Go to the parent directory.
    Up,
    /// Make a folder (asks its name).
    NewFolder,
    /// Rename the selection (asks the new name).
    Rename,
    /// Delete the selection (asks first).
    Delete,
    /// Show or hide the snapshot panel.
    Snapshots,
    /// Snapshot the directory.
    TakeSnapshot,
    /// Roll the directory back to the selected snapshot (asks first).
    Rollback,
    /// Drop the selected snapshot (asks first).
    DropSnapshot,
    /// Dialog: choose.
    Choose,
    /// Dialog: cancel.
    Cancel,
}

impl Action {
    const fn label(self) -> &'static str {
        match self {
            Action::Up => "Up",
            Action::NewFolder => "New folder",
            Action::Rename => "Rename",
            Action::Delete => "Delete",
            Action::Snapshots => "Snapshots",
            Action::TakeSnapshot => "Take snapshot",
            Action::Rollback => "Roll back",
            Action::DropSnapshot => "Drop",
            Action::Choose => "Choose",
            Action::Cancel => "Cancel",
        }
    }
}

/// A question the window is asking.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Prompt {
    /// Enter does `action`, Esc does not.
    Confirm { action: Action, text: String },
    /// A name to type for `action`.
    Input { action: Action, label: String, text: String },
}

#[derive(Clone, Copy, Debug)]
struct Metrics {
    font: &'static Font,
    fw: i32,
    fh: i32,
    pad: i32,
    cols: usize,
    rows: usize,
}

impl Metrics {
    fn cell(&self, x: usize, y: usize) -> (i32, i32) {
        (self.pad + x as i32 * self.fw, self.pad + y as i32 * self.fh)
    }
    fn row_rect(&self, y: usize) -> Rect {
        let (x, py) = self.cell(0, y);
        Rect::new(x, py, self.cols as i32 * self.fw, self.fh)
    }
    fn row_at(&self, py: u32) -> Option<usize> {
        let y = py as i32 - self.pad;
        (y >= 0).then(|| (y / self.fh) as usize).filter(|r| *r < self.rows)
    }
}

struct View {
    id: u32,
    kind: Kind,
    title: String,
    token: u64,
    dir: String,
    entries: Vec<DirEntry>,
    sel: usize,
    scroll: usize,
    /// Save: the file name being typed.
    name: String,
    panel: bool,
    focus_snaps: bool,
    snaps: Vec<SnapInfo>,
    snap_sel: usize,
    prompt: Option<Prompt>,
    status: Option<(String, bool)>,
    m: Metrics,
    /// The fewest cells the layout takes (the compositor keeps the window
    /// at least this large).
    min: (usize, usize),
    image: Image,
    damage: Damage,
    waiting: bool,
    serial: u32,
}

impl View {
    /// The first row of the list and how many rows it has.
    fn list_rows(&self) -> (usize, usize) {
        let top = 3;
        let bottom = self.m.rows - 2; // the field/status row and the prompt row
        let n = bottom.saturating_sub(top);
        if self.panel { (top, PANEL_ROWS.min(n)) } else { (top, n) }
    }

    fn panel_top(&self) -> usize {
        let (top, n) = self.list_rows();
        top + n + 1
    }

    fn buttons(&self) -> Vec<(Action, Rect)> {
        let mut out = Vec::new();
        let m = self.m;
        let mut at = |acts: &[Action], row: usize, from: usize| {
            let mut x = from;
            for a in acts {
                let (px, py) = m.cell(x, row);
                let w = a.label().len() + 2;
                out.push((*a, Rect::new(px, py, w as i32 * m.fw, m.fh)));
                x += w + 1;
            }
        };
        match self.kind {
            Kind::Browse => {
                at(&[Action::Up, Action::NewFolder, Action::Rename, Action::Delete, Action::Snapshots], 1, 0);
                if self.panel {
                    at(&[Action::TakeSnapshot, Action::Rollback, Action::DropSnapshot], self.panel_top() + 1, 0);
                }
            }
            Kind::Open | Kind::Save => {
                at(&[Action::Up, Action::NewFolder], 1, 0);
                let label = if self.kind == Kind::Open { "Open" } else { "Save" };
                let row = m.rows - 2;
                let (cx, py) = m.cell(m.cols - 8 - 10, row);
                out.push((Action::Cancel, Rect::new(cx, py, 8 * m.fw, m.fh)));
                let (ox, _) = m.cell(m.cols - 8, row);
                out.push((Action::Choose, Rect::new(ox, py, (label.len() as i32 + 2) * m.fw, m.fh)));
            }
        }
        out
    }

    fn selected(&self) -> Option<&DirEntry> {
        self.entries.get(self.sel)
    }

    fn clamp(&mut self) {
        self.sel = self.sel.min(self.entries.len().saturating_sub(1));
        let (_, n) = self.list_rows();
        if self.sel < self.scroll {
            self.scroll = self.sel;
        } else if n > 0 && self.sel >= self.scroll + n {
            self.scroll = self.sel + 1 - n;
        }
        self.snap_sel = self.snap_sel.min(self.snaps.len().saturating_sub(1));
    }
}

/// The file manager.
pub struct Files<F: Fs> {
    fs: F,
    home: String,
    screen: Option<(u32, u32)>,
    views: Vec<View>,
    /// Requests that came before the compositor's welcome.
    queued: Vec<(u64, Kind, String, String, String)>,
    out: Vec<Request>,
    log: Vec<String>,
    answers: Vec<(u64, Result<String, i64>)>,
    /// Windows programs to run (`app.session.run_windows`), by path.
    runs: Vec<String>,
    next_id: u32,
}

impl<F: Fs> std::fmt::Debug for Files<F> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Files").field("windows", &self.views.len()).finish_non_exhaustive()
    }
}

fn size_text(n: u64) -> String {
    match n {
        0..=9999 => format!("{n} B"),
        10_000..=9_999_999 => format!("{} KiB", n.div_ceil(1024)),
        _ => format!("{} MiB", n.div_ceil(1 << 20)),
    }
}

fn hex8(d: &[u8; 32]) -> String {
    d[..8].iter().map(|b| format!("{b:02x}")).collect()
}

impl<F: Fs> Files<F> {
    /// A file manager on `fs` whose Files window starts at `home`.
    pub fn new(fs: F, home: &str) -> Self {
        Self {
            fs,
            home: home.into(),
            screen: None,
            views: Vec::new(),
            queued: Vec::new(),
            out: vec![Request::Hello { version: VERSION, name: NAME.into() }],
            log: Vec::new(),
            answers: Vec::new(),
            runs: Vec::new(),
            next_id: BROWSER + 1,
        }
    }

    /// The file system.
    pub fn fs(&self) -> &F {
        &self.fs
    }

    /// Requests to send, in order.
    pub fn take_requests(&mut self) -> Vec<Request> {
        let mut out = std::mem::take(&mut self.out);
        for v in &mut self.views {
            if !v.waiting && !v.damage.is_empty() {
                v.serial = v.serial.wrapping_add(1);
                let damage = v
                    .damage
                    .take()
                    .into_iter()
                    .map(|r| Area::new(r.x as u32, r.y as u32, r.w as u32, r.h as u32))
                    .collect();
                out.push(Request::Commit { id: v.id, serial: v.serial, damage });
                v.waiting = true;
            }
        }
        out
    }

    /// Answers for dialogs that ended: `(token, Ok(path))` or
    /// `(token, Err(-errno))`.
    pub fn take_answers(&mut self) -> Vec<(u64, Result<String, i64>)> {
        std::mem::take(&mut self.answers)
    }

    /// Windows programs the person opened (a double click or Enter on a
    /// `.exe` whose file starts with `MZ`), by path, for
    /// `app.session.run_windows`: the shell asks and starts them, Files
    /// never does.
    pub fn take_runs(&mut self) -> Vec<String> {
        std::mem::take(&mut self.runs)
    }

    /// Log lines.
    pub fn take_log(&mut self) -> Vec<String> {
        std::mem::take(&mut self.log)
    }

    /// Window `id`'s pixels.
    pub fn image(&self, id: u32) -> Option<&Image> {
        self.views.iter().find(|v| v.id == id).map(|v| &v.image)
    }

    /// The directory window `id` shows.
    pub fn dir_of(&self, id: u32) -> Option<&str> {
        self.views.iter().find(|v| v.id == id).map(|v| v.dir.as_str())
    }

    /// The open dialog windows' ids.
    pub fn dialogs(&self) -> Vec<u32> {
        self.views.iter().filter(|v| v.kind != Kind::Browse).map(|v| v.id).collect()
    }

    /// Where button `a` of window `id` is, in content pixels.
    pub fn button_rect(&self, id: u32, a: Action) -> Option<Rect> {
        self.views.iter().find(|v| v.id == id)?.buttons().into_iter().find(|(b, _)| *b == a).map(|(_, r)| r)
    }

    /// What of window `id` shows data the reference frames cannot know
    /// while the snapshot panel is open: its rows (the kernel's ids,
    /// generations and digests) and the status line (which names ids).
    pub fn live_rects(&self, id: u32) -> Vec<Rect> {
        let Some(v) = self.views.iter().find(|v| v.id == id && v.panel) else { return Vec::new() };
        let top = v.panel_top() + 3;
        let rows = v.m.rows.saturating_sub(top + 2);
        let (x, y) = v.m.cell(0, top);
        let w = v.m.cols as i32 * v.m.fw;
        vec![Rect::new(x, y, w, rows as i32 * v.m.fh), v.m.row_rect(v.m.rows - 1)]
    }

    /// Where list row `i` (of the visible rows) of window `id` is.
    pub fn row_rect(&self, id: u32, i: usize) -> Option<Rect> {
        let v = self.views.iter().find(|v| v.id == id)?;
        let (top, n) = v.list_rows();
        (i < n).then(|| v.m.row_rect(top + i))
    }

    /// Show the Files window at `path` (or where it is), or bring it up.
    pub fn browse(&mut self, path: Option<&str>) {
        let Some(screen) = self.screen else {
            self.queued.push((0, Kind::Browse, String::new(), path.unwrap_or("").into(), String::new()));
            return;
        };
        if let Some(i) = self.views.iter().position(|v| v.kind == Kind::Browse) {
            if let Some(p) = path.filter(|p| self.fs.is_dir(p)) {
                self.go(i, p.to_string());
            }
            self.out.push(Request::Activate { id: BROWSER });
            return;
        }
        let dir = path.filter(|p| self.fs.is_dir(p)).map_or_else(|| self.home.clone(), str::to_string);
        self.open_view(BROWSER, Kind::Browse, TITLE.into(), 0, dir, String::new(), screen);
    }

    /// Open a dialog for a bus delivery `token`: `Err(-EBUSY)` when
    /// [`MAX_DIALOGS`] are open.
    pub fn dialog(
        &mut self,
        token: u64,
        save: bool,
        title: &str,
        dir: Option<&str>,
        name: Option<&str>,
    ) -> Result<(), i64> {
        let kind = if save { Kind::Save } else { Kind::Open };
        let open = self.views.iter().filter(|v| v.kind != Kind::Browse).count() + self.queued.len();
        if open >= MAX_DIALOGS {
            return Err(-EBUSY);
        }
        let title = if title.trim().is_empty() {
            if save { "Save".to_string() } else { "Open".to_string() }
        } else {
            title.chars().take(60).collect()
        };
        let dir = dir.filter(|d| self.fs.is_dir(d)).map_or_else(|| self.home.clone(), str::to_string);
        let name: String = name.filter(|n| valid_name(n)).unwrap_or("").into();
        match self.screen {
            None => self.queued.push((token, kind, title, dir, name)),
            Some(screen) => {
                let id = self.next_id;
                self.next_id += 1;
                self.open_view(id, kind, title, token, dir, name, screen);
            }
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn open_view(
        &mut self,
        id: u32,
        kind: Kind,
        title: String,
        token: u64,
        dir: String,
        name: String,
        screen: (u32, u32),
    ) {
        let font = Font::for_screen(screen.1);
        let (fw, fh) = (font.width as i32, font.height as i32);
        let pad = fw;
        let cols = CELLS.0.min(((screen.0 as i32 - 8 * fw) / fw).max(48) as usize);
        let rows = CELLS.1.min(((screen.1 as i32 - 8 * fh) / fh).max(16) as usize);
        let m = Metrics { font, fw, fh, pad, cols, rows };
        let size = |c: usize, r: usize| ((c as i32 * fw + 2 * pad) as u32, (r as i32 * fh + 2 * pad) as u32);
        let (w, h) = size(cols, rows);
        let min = (MIN_CELLS.0.min(cols), MIN_CELLS.1.min(rows));
        let mut v = View {
            id,
            kind,
            title: title.clone(),
            token,
            dir: String::new(),
            entries: Vec::new(),
            sel: 0,
            scroll: 0,
            name,
            panel: false,
            focus_snaps: false,
            snaps: Vec::new(),
            snap_sel: 0,
            prompt: None,
            status: None,
            m,
            min,
            image: Image::new(w, h, BG),
            damage: Damage::new(w, h),
            waiting: false,
            serial: 0,
        };
        self.out.push(Request::CreateWindow { id, title, width: w, height: h });
        let (min_width, min_height) = size(min.0, min.1);
        self.out.push(Request::Resizable { id, min_width, min_height });
        self.out.push(Request::Attach { id, width: w, height: h, stride: w });
        self.log.push(match kind {
            Kind::Browse => format!("files window at {dir}"),
            Kind::Open => format!("open dialog #{id} at {dir}"),
            Kind::Save => format!("save dialog #{id} at {dir}"),
        });
        v.dir = dir.clone();
        self.views.push(v);
        let i = self.views.len() - 1;
        self.go(i, dir);
    }

    /// Show `dir` in view `i`.
    fn go(&mut self, i: usize, dir: String) {
        let listed = self.fs.list(&dir);
        let v = &mut self.views[i];
        match listed {
            Ok(entries) => {
                v.dir = dir;
                v.entries = entries;
                v.sel = 0;
                v.scroll = 0;
                v.status = None;
            }
            Err(e) => v.status = Some((format!("{dir}: {e}"), true)),
        }
        self.refresh_snaps(i);
        self.redraw(i);
    }

    /// List the directory of view `i` again (after a change), keeping the
    /// selection on `keep` when it is still there.
    fn relist(&mut self, i: usize, keep: Option<&str>) {
        let dir = self.views[i].dir.clone();
        if let Ok(entries) = self.fs.list(&dir) {
            let v = &mut self.views[i];
            let at = keep.and_then(|k| entries.iter().position(|e| e.name == k));
            v.entries = entries;
            if let Some(at) = at {
                v.sel = at;
            }
            v.clamp();
        }
        self.refresh_snaps(i);
    }

    fn refresh_snaps(&mut self, i: usize) {
        if self.views[i].panel {
            let dir = self.views[i].dir.clone();
            let snaps = self.fs.snapshots(&dir);
            let v = &mut self.views[i];
            match snaps {
                Ok(s) => v.snaps = s,
                Err(e) => {
                    v.snaps.clear();
                    v.status = Some((format!("snapshots: {e}"), true));
                }
            }
            v.clamp();
        }
    }

    /// List every window's directory again (the binary calls this when it
    /// regains the focus or periodically).
    pub fn refresh(&mut self) {
        for i in 0..self.views.len() {
            self.relist(i, None);
            self.redraw(i);
        }
    }

    /// Apply one compositor event. `Err`: stop (refused).
    pub fn handle(&mut self, ev: Event) -> Result<(), String> {
        match ev {
            Event::Welcome { version, width, height } => {
                if version != VERSION {
                    return Err(format!("compositor speaks protocol {version}, files {VERSION}"));
                }
                self.screen = Some((width, height));
                self.log.push(format!("connected: {width}x{height}"));
                for (token, kind, title, dir, name) in std::mem::take(&mut self.queued) {
                    match kind {
                        Kind::Browse => self.browse(Some(&dir).filter(|d| !d.is_empty()).map(String::as_str)),
                        _ => {
                            let _ = self.dialog(token, kind == Kind::Save, &title, Some(&dir), Some(&name));
                        }
                    }
                }
            }
            Event::Done { id, .. } => {
                if let Some(v) = self.views.iter_mut().find(|v| v.id == id) {
                    v.waiting = false;
                }
            }
            Event::Closed { id } => self.close(id, false),
            Event::Configure { id, width, height, .. } => {
                if let Some(i) = self.views.iter().position(|v| v.id == id) {
                    self.configure(i, width, height);
                }
            }
            Event::Key { id, code, state, mods, ch } if state != KeyState::Released => {
                if let Some(i) = self.views.iter().position(|v| v.id == id) {
                    self.key(i, code, mods, ch);
                }
            }
            Event::Button { id, x, y, button: PointerButton::Left, pressed: true } => {
                if let Some(i) = self.views.iter().position(|v| v.id == id) {
                    self.click(i, x, y);
                }
            }
            Event::Scroll { id, delta, .. } => {
                if let Some(i) = self.views.iter().position(|v| v.id == id) {
                    let v = &mut self.views[i];
                    let (_, n) = v.list_rows();
                    let max = v.entries.len().saturating_sub(n);
                    let step = 3 * delta.unsigned_abs() as usize;
                    v.scroll = if delta > 0 { v.scroll.saturating_sub(step) } else { (v.scroll + step).min(max) };
                    self.redraw(i);
                }
            }
            Event::Error { message } => return Err(format!("the compositor refused files: {message}")),
            _ => {}
        }
        Ok(())
    }

    /// The compositor resized window `i` (maximized, snapped, its frame
    /// dragged): as many cells as fit (never fewer than the layout takes;
    /// what does not fit is clipped), the rest padding, then a surface of
    /// exactly that size. Its commit waits for the one in flight.
    fn configure(&mut self, i: usize, width: u32, height: u32) {
        let v = &mut self.views[i];
        let cells = |px: u32, cell: i32, least: usize| ((px as i32 - 2 * v.m.pad) / cell).max(least as i32) as usize;
        v.m.cols = cells(width, v.m.fw, v.min.0);
        v.m.rows = cells(height, v.m.fh, v.min.1);
        v.image = Image::new(width, height, BG);
        v.damage = Damage::new(width, height);
        self.out.push(Request::Attach { id: v.id, width, height, stride: width });
        self.log.push(format!("window #{} resized to {width}x{height} ({}x{} cells)", v.id, v.m.cols, v.m.rows));
        self.redraw(i);
    }

    /// Close window `id`: a dialog answers `-ECANCELED` unless `chosen`.
    fn close(&mut self, id: u32, chosen: bool) {
        let Some(i) = self.views.iter().position(|v| v.id == id) else { return };
        let v = self.views.remove(i);
        if v.kind != Kind::Browse && !chosen {
            self.answers.push((v.token, Err(-ECANCELED)));
            self.log.push(format!("dialog #{id} cancelled"));
        }
        if chosen || v.kind == Kind::Browse {
            self.out.push(Request::Destroy { id });
        }
    }

    fn finish(&mut self, i: usize, path: String) {
        let (id, token) = (self.views[i].id, self.views[i].token);
        self.log.push(format!("dialog #{id} chose {path}"));
        self.answers.push((token, Ok(path)));
        self.close(id, true);
    }

    fn key(&mut self, i: usize, code: u16, m: u8, ch: Option<char>) {
        let ctrl = m & mods::CTRL != 0;
        // A prompt takes the keyboard.
        if let Some(p) = self.views[i].prompt.clone() {
            match (p, code) {
                (_, keys::ESC) => self.views[i].prompt = None,
                (Prompt::Confirm { action, .. }, keys::ENTER) => {
                    self.views[i].prompt = None;
                    self.confirmed(i, action, String::new());
                }
                (Prompt::Input { action, text, .. }, keys::ENTER) => {
                    self.views[i].prompt = None;
                    self.confirmed(i, action, text);
                }
                (Prompt::Input { action, label, mut text }, keys::BACKSPACE) => {
                    text.pop();
                    self.views[i].prompt = Some(Prompt::Input { action, label, text });
                }
                (Prompt::Input { action, label, mut text }, _) => {
                    if let Some(c) = ch.filter(|c| !c.is_control() && !ctrl)
                        && text.len() < 200
                    {
                        text.push(c);
                    }
                    self.views[i].prompt = Some(Prompt::Input { action, label, text });
                }
                _ => {}
            }
            self.redraw(i);
            return;
        }
        let kind = self.views[i].kind;
        let snaps = self.views[i].panel && self.views[i].focus_snaps;
        match code {
            keys::ESC => {
                if kind != Kind::Browse {
                    let id = self.views[i].id;
                    self.close(id, false);
                    self.out.push(Request::Destroy { id });
                    return;
                }
                if self.views[i].panel {
                    self.views[i].panel = false;
                    self.views[i].focus_snaps = false;
                }
            }
            keys::UP | keys::DOWN | keys::PAGE_UP | keys::PAGE_DOWN => {
                let v = &mut self.views[i];
                let page = v.list_rows().1.max(1);
                let step = if matches!(code, keys::PAGE_UP | keys::PAGE_DOWN) { page } else { 1 };
                let (sel, len) = if snaps { (&mut v.snap_sel, v.snaps.len()) } else { (&mut v.sel, v.entries.len()) };
                *sel = if matches!(code, keys::UP | keys::PAGE_UP) {
                    sel.saturating_sub(step)
                } else {
                    (*sel + step).min(len.saturating_sub(1))
                };
                v.clamp();
            }
            keys::TAB if self.views[i].panel => self.views[i].focus_snaps = !self.views[i].focus_snaps,
            keys::ENTER if snaps => return self.act(i, Action::Rollback),
            keys::DELETE if snaps => return self.act(i, Action::DropSnapshot),
            keys::ENTER => return self.enter(i),
            keys::BACKSPACE if kind == Kind::Save && !self.views[i].name.is_empty() => {
                self.views[i].name.pop();
            }
            keys::BACKSPACE => return self.act(i, Action::Up),
            keys::F2 if kind == Kind::Browse => return self.act(i, Action::Rename),
            keys::DELETE if kind == Kind::Browse => return self.act(i, Action::Delete),
            keys::F5 if kind == Kind::Browse => return self.act(i, Action::TakeSnapshot),
            keys::S if ctrl && kind == Kind::Browse => return self.act(i, Action::Snapshots),
            keys::N if ctrl => return self.act(i, Action::NewFolder),
            _ => {
                if kind == Kind::Save
                    && let Some(c) = ch.filter(|c| !c.is_control() && !ctrl)
                    && self.views[i].name.len() < 200
                {
                    self.views[i].name.push(c);
                }
            }
        }
        self.redraw(i);
    }

    /// Enter on the list: open a directory, or (dialogs) choose.
    fn enter(&mut self, i: usize) {
        let v = &self.views[i];
        if let Some(e) = v.selected().filter(|e| e.dir)
            && (v.kind != Kind::Save || v.name.is_empty())
        {
            let to = join(&v.dir, &e.name);
            return self.go(i, to);
        }
        if v.kind != Kind::Browse {
            return self.act(i, Action::Choose);
        }
        if let Some(e) = v.selected().filter(|e| !e.dir && is_exe_name(&e.name)) {
            let path = join(&v.dir, &e.name);
            let mz = self.fs.head(&path, 2).is_ok_and(|h| h == b"MZ");
            if mz {
                self.log.push(format!("run {} (a Windows program)", e.name));
                self.runs.push(path);
            } else {
                self.log.push(format!("{} is not a Windows program (no MZ header)", e.name));
            }
        }
        self.redraw(i);
    }

    fn click(&mut self, i: usize, x: u32, y: u32) {
        let v = &self.views[i];
        if v.prompt.is_some() {
            return;
        }
        if let Some((a, _)) = v.buttons().into_iter().find(|(_, r)| r.contains(x as i32, y as i32)) {
            return self.act(i, a);
        }
        let Some(row) = v.m.row_at(y) else { return };
        let (top, n) = v.list_rows();
        if (top..top + n).contains(&row) {
            let at = v.scroll + row - top;
            if at < v.entries.len() {
                let again = at == v.sel && !v.focus_snaps;
                let v = &mut self.views[i];
                v.sel = at;
                v.focus_snaps = false;
                if again {
                    return self.enter(i);
                }
            }
        } else if v.panel {
            let first = v.panel_top() + 3;
            if row >= first && row - first < v.snaps.len() {
                let v = &mut self.views[i];
                v.snap_sel = row - first;
                v.focus_snaps = true;
            }
        }
        self.redraw(i);
    }

    /// Start `a` in view `i` (asking first where needed).
    fn act(&mut self, i: usize, a: Action) {
        let v = &mut self.views[i];
        let sel = v.selected().cloned();
        match a {
            Action::Up => {
                let up = parent(&v.dir);
                if up != v.dir {
                    return self.go(i, up);
                }
            }
            Action::NewFolder => {
                v.prompt = Some(Prompt::Input { action: a, label: "New folder:".into(), text: String::new() })
            }
            Action::Rename => match sel {
                Some(e) => v.prompt = Some(Prompt::Input { action: a, label: "Rename to:".into(), text: e.name }),
                None => v.status = Some(("nothing selected".into(), true)),
            },
            Action::Delete => match sel {
                Some(e) => {
                    let what = if e.dir { "folder" } else { "file" };
                    v.prompt = Some(Prompt::Confirm {
                        action: a,
                        text: format!("Delete {what} {}? Enter deletes, Esc keeps it.", e.name),
                    });
                }
                None => v.status = Some(("nothing selected".into(), true)),
            },
            Action::Snapshots => {
                v.panel = !v.panel;
                v.focus_snaps = v.panel;
                self.refresh_snaps(i);
            }
            Action::TakeSnapshot => {
                let dir = v.dir.clone();
                v.panel = true;
                v.focus_snaps = true;
                match self.fs.snapshot(&dir) {
                    Ok(s) => {
                        self.log.push(format!("snapshot #{} of {dir}", s.id));
                        self.views[i].status = Some((format!("snapshot #{} of {dir} taken", s.id), false));
                    }
                    Err(e) => self.views[i].status = Some((format!("snapshot failed: {e}"), true)),
                }
                self.refresh_snaps(i);
                let v = &mut self.views[i];
                v.snap_sel = v.snaps.len().saturating_sub(1);
            }
            Action::Rollback | Action::DropSnapshot => match v.snaps.get(v.snap_sel) {
                Some(s) => {
                    let text = if a == Action::Rollback {
                        format!("Roll {} back to snapshot #{}? Later changes there are lost. Enter/Esc", v.dir, s.id)
                    } else {
                        format!("Drop snapshot #{}? Enter drops it, Esc keeps it.", s.id)
                    };
                    v.prompt = Some(Prompt::Confirm { action: a, text });
                }
                None => v.status = Some(("no snapshot selected".into(), true)),
            },
            Action::Choose => {
                let path = match v.kind {
                    Kind::Open => match sel {
                        Some(e) if !e.dir => Some(join(&v.dir, &e.name)),
                        _ => {
                            v.status = Some(("choose a file".into(), true));
                            None
                        }
                    },
                    Kind::Save if valid_name(&v.name) => Some(join(&v.dir, &v.name)),
                    Kind::Save => {
                        v.status = Some(("type a file name".into(), true));
                        None
                    }
                    Kind::Browse => None,
                };
                if let Some(p) = path {
                    if v.kind == Kind::Save && self.fs.exists(&p) {
                        let v = &mut self.views[i];
                        v.prompt = Some(Prompt::Confirm {
                            action: Action::Choose,
                            text: format!("Replace {}? Enter replaces, Esc does not.", v.name),
                        });
                    } else {
                        return self.finish(i, p);
                    }
                }
            }
            Action::Cancel => {
                let id = v.id;
                self.close(id, false);
                self.out.push(Request::Destroy { id });
                return;
            }
        }
        self.redraw(i);
    }

    /// The user confirmed `a` (with `text` typed, for an input).
    fn confirmed(&mut self, i: usize, a: Action, text: String) {
        let dir = self.views[i].dir.clone();
        let sel = self.views[i].selected().cloned();
        let result: Result<String, String> = match a {
            Action::NewFolder => {
                let name = text.trim().to_string();
                if !valid_name(&name) {
                    Err(format!("{name:?} is not a valid name"))
                } else {
                    self.fs
                        .mkdir(&join(&dir, &name))
                        .map(|()| {
                            self.relist(i, Some(&name));
                            format!("made folder {name}")
                        })
                        .map_err(|e| format!("new folder: {e}"))
                }
            }
            Action::Rename => {
                let (Some(e), name) = (sel, text.trim().to_string()) else { return };
                if !valid_name(&name) {
                    Err(format!("{name:?} is not a valid name"))
                } else if name == e.name {
                    Ok(String::new())
                } else {
                    self.fs
                        .rename(&join(&dir, &e.name), &join(&dir, &name))
                        .map(|()| {
                            self.relist(i, Some(&name));
                            format!("renamed {} to {name}", e.name)
                        })
                        .map_err(|err| format!("rename: {err}"))
                }
            }
            Action::Delete => {
                let Some(e) = sel else { return };
                self.fs
                    .remove(&join(&dir, &e.name))
                    .map(|()| {
                        self.relist(i, None);
                        format!("deleted {}", e.name)
                    })
                    .map_err(|err| format!("delete: {err}"))
            }
            Action::Rollback | Action::DropSnapshot => {
                let Some(s) = self.views[i].snaps.get(self.views[i].snap_sel).copied() else { return };
                let r = if a == Action::Rollback {
                    self.fs.rollback(&dir, s.id).map(|()| format!("rolled {dir} back to snapshot #{}", s.id))
                } else {
                    self.fs.drop_snapshot(&dir, s.id).map(|()| format!("dropped snapshot #{}", s.id))
                };
                let r = r.map_err(|e| {
                    if e.raw_os_error() == Some(16) {
                        "rollback refused (EBUSY): a shared file mapping is open; close it and retry".to_string()
                    } else {
                        format!("{}: {e}", a.label().to_lowercase())
                    }
                });
                self.relist(i, None);
                r
            }
            Action::Choose => {
                let v = &self.views[i];
                let p = join(&v.dir, &v.name);
                return self.finish(i, p);
            }
            _ => return,
        };
        let v = &mut self.views[i];
        match result {
            Ok(msg) if msg.is_empty() => {}
            Ok(msg) => {
                self.log.push(msg.clone());
                v.status = Some((msg, false));
            }
            Err(msg) => {
                self.log.push(msg.clone());
                v.status = Some((msg, true));
            }
        }
        self.redraw(i);
    }

    /// Repaint view `i` whole (it is small).
    fn redraw(&mut self, i: usize) {
        let Some(v) = self.views.get_mut(i) else { return };
        v.clamp();
        let m = v.m;
        let buttons = v.buttons();
        let (top, n) = v.list_rows();
        let panel_top = v.panel_top();
        let chosen: String = v.selected().filter(|e| !e.dir).map_or(String::new(), |e| e.name.clone());
        let mut c = v.image.canvas();
        let all = Rect::new(0, 0, c.width(), c.height());
        c.fill(all, BG);
        let text = |c: &mut Canvas<'_>, x: usize, y: usize, s: &str, ink: Color| {
            let (px, py) = m.cell(x, y);
            let s: String = s.chars().take(m.cols.saturating_sub(x)).collect();
            c.text(m.font, px, py, &s, ink);
        };
        // Path bar.
        let head = match v.kind {
            Kind::Browse => v.dir.clone(),
            _ => format!("{}: {}", v.title, v.dir),
        };
        text(&mut c, 0, 0, &head, ACCENT);
        // Buttons.
        for (a, r) in &buttons {
            let label = match (a, v.kind) {
                (Action::Choose, Kind::Open) => "Open",
                (Action::Choose, _) => "Save",
                (Action::Snapshots, _) if v.panel => "Hide snapshots",
                _ => a.label(),
            };
            let r = if *a == Action::Snapshots && v.panel {
                Rect::new(r.x, r.y, (label.len() as i32 + 2) * m.fw, r.h)
            } else {
                *r
            };
            c.fill(r, BUTTON);
            c.text(m.font, r.x + m.fw, r.y, label, FG);
        }
        // The list.
        if v.entries.is_empty() {
            text(&mut c, 2, top, "(empty)", DIM);
        }
        for (row, e) in v.entries.iter().enumerate().skip(v.scroll).take(n) {
            let y = top + row - v.scroll;
            if row == v.sel {
                c.fill(m.row_rect(y), if v.focus_snaps { BUTTON } else { SELECTED });
            }
            let (icon, ink) = if e.dir { ("/", ACCENT) } else { (" ", FG) };
            let size = if e.dir { String::new() } else { size_text(e.size) };
            let room = m.cols.saturating_sub(size.len() + 4);
            let name: String = e.name.chars().take(room).collect();
            text(&mut c, 1, y, &format!("{name}{icon}"), ink);
            text(&mut c, m.cols - size.len() - 1, y, &size, DIM);
        }
        if v.entries.len() > n {
            let more = format!("{}-{} of {}", v.scroll + 1, (v.scroll + n).min(v.entries.len()), v.entries.len());
            text(&mut c, m.cols - more.len() - 1, 2, &more, DIM);
        }
        // The snapshot panel.
        if v.panel {
            text(&mut c, 0, panel_top, &format!("Snapshots of {}", v.dir), ACCENT);
            if v.snaps.is_empty() {
                text(&mut c, 2, panel_top + 3, "none yet: Take snapshot (F5)", DIM);
            }
            let room = m.rows.saturating_sub(panel_top + 3 + 2);
            for (k, s) in v.snaps.iter().enumerate().take(room) {
                let y = panel_top + 3 + k;
                if k == v.snap_sel {
                    c.fill(m.row_rect(y), if v.focus_snaps { SELECTED } else { BUTTON });
                }
                text(
                    &mut c,
                    1,
                    y,
                    &format!("#{:<4} generation {:<8} blake3 {}", s.id, s.generation, hex8(&s.digest)),
                    FG,
                );
            }
        }
        // Field (Save) / choice (Open) row, then the prompt or status row.
        let field_row = m.rows - 2;
        match v.kind {
            Kind::Save => {
                text(&mut c, 0, field_row, "Name:", DIM);
                let (px, py) = m.cell(6, field_row);
                let w = (m.cols.saturating_sub(6 + 20)) as i32 * m.fw;
                c.fill(Rect::new(px, py, w, m.fh), BUTTON);
                text(&mut c, 7, field_row, &format!("{}_", v.name), FG);
            }
            Kind::Open => {
                text(&mut c, 0, field_row, &format!("File: {chosen}"), DIM);
            }
            Kind::Browse => {}
        }
        let last = m.rows - 1;
        match &v.prompt {
            Some(Prompt::Confirm { text: t, .. }) => text(&mut c, 0, last, t, WARN),
            Some(Prompt::Input { label, text: t, .. }) => {
                text(&mut c, 0, last, &format!("{label} {t}_  (Enter, Esc)"), ACCENT)
            }
            None => {
                if let Some((s, err)) = &v.status {
                    text(&mut c, 0, last, s, if *err { WARN } else { DIM });
                }
            }
        }
        v.damage.add_screen();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs::MemFs;

    fn key(f: &mut Files<MemFs>, id: u32, code: u16, ch: Option<char>) {
        f.handle(Event::Key { id, code, state: KeyState::Pressed, mods: 0, ch }).expect("key");
    }

    fn typed(f: &mut Files<MemFs>, id: u32, s: &str) {
        for c in s.chars() {
            key(f, id, 0, Some(c));
        }
    }

    fn fixture() -> MemFs {
        let mut fs = MemFs::new();
        fs.file("/home/user/notes.txt", 120);
        fs.file("/home/user/todo.txt", 64);
        fs.file("/home/user/docs/manual.md", 4096);
        fs
    }

    fn connected() -> Files<MemFs> {
        let mut f = Files::new(fixture(), "/home/user");
        assert_eq!(f.take_requests(), [Request::Hello { version: VERSION, name: NAME.into() }]);
        f.handle(Event::Welcome { version: VERSION, width: 1280, height: 800 }).expect("welcome");
        f
    }

    #[test]
    fn browse_rename_delete_new_folder() {
        let mut f = connected();
        assert!(f.take_requests().is_empty(), "no window until asked");
        f.browse(None);
        let r = f.take_requests();
        assert!(matches!(&r[0], Request::CreateWindow { id: BROWSER, title, .. } if title == TITLE), "{r:?}");
        assert!(matches!(r[1], Request::Resizable { id: BROWSER, .. }), "{r:?}");
        assert!(matches!(r[3], Request::Commit { id: BROWSER, serial: 1, .. }));
        assert_eq!(f.dir_of(BROWSER), Some("/home/user"));
        // docs/ is first; Enter goes in, Backspace comes back.
        key(&mut f, BROWSER, keys::ENTER, None);
        assert_eq!(f.dir_of(BROWSER), Some("/home/user/docs"));
        key(&mut f, BROWSER, keys::BACKSPACE, None);
        assert_eq!(f.dir_of(BROWSER), Some("/home/user"));
        // Rename notes.txt (second row) to n2.txt.
        key(&mut f, BROWSER, keys::DOWN, None);
        key(&mut f, BROWSER, keys::F2, None);
        for _ in 0.."notes.txt".len() {
            key(&mut f, BROWSER, keys::BACKSPACE, None);
        }
        typed(&mut f, BROWSER, "n2.txt");
        key(&mut f, BROWSER, keys::ENTER, None);
        assert!(f.fs().exists("/home/user/n2.txt") && !f.fs().exists("/home/user/notes.txt"));
        // Delete asks; Esc keeps, Enter deletes.
        key(&mut f, BROWSER, keys::DELETE, None);
        key(&mut f, BROWSER, keys::ESC, None);
        assert!(f.fs().exists("/home/user/n2.txt"));
        key(&mut f, BROWSER, keys::DELETE, None);
        key(&mut f, BROWSER, keys::ENTER, None);
        assert!(!f.fs().exists("/home/user/n2.txt"));
        // Ctrl+N makes a folder; a bad name is refused.
        f.handle(Event::Key { id: BROWSER, code: keys::N, state: KeyState::Pressed, mods: mods::CTRL, ch: Some('n') })
            .expect("ctrl+n");
        typed(&mut f, BROWSER, "a/b");
        key(&mut f, BROWSER, keys::ENTER, None);
        assert!(!f.fs().exists("/home/user/a"));
        f.handle(Event::Key { id: BROWSER, code: keys::N, state: KeyState::Pressed, mods: mods::CTRL, ch: Some('n') })
            .expect("ctrl+n");
        typed(&mut f, BROWSER, "projects");
        key(&mut f, BROWSER, keys::ENTER, None);
        assert!(f.fs().is_dir("/home/user/projects"));
        let log = f.take_log();
        assert!(log.iter().any(|l| l == "renamed notes.txt to n2.txt"), "{log:?}");
        assert!(log.iter().any(|l| l == "deleted n2.txt") && log.iter().any(|l| l == "made folder projects"));
        // A second browse request brings the window up instead.
        f.browse(Some("/home/user/docs"));
        assert!(f.take_requests().iter().any(|r| matches!(r, Request::Activate { id: BROWSER })));
        assert_eq!(f.dir_of(BROWSER), Some("/home/user/docs"));
    }

    #[test]
    fn snapshot_panel_rollback() {
        let mut f = connected();
        f.browse(None);
        key(&mut f, BROWSER, keys::F5, None);
        assert_eq!(f.fs().snapshots("/home/user").expect("snaps").len(), 1);
        // Change the directory, then roll back from the panel.
        key(&mut f, BROWSER, keys::TAB, None); // to the list
        key(&mut f, BROWSER, keys::DOWN, None); // notes.txt
        key(&mut f, BROWSER, keys::DELETE, None);
        key(&mut f, BROWSER, keys::ENTER, None);
        assert!(!f.fs().exists("/home/user/notes.txt"));
        key(&mut f, BROWSER, keys::TAB, None); // to the panel
        key(&mut f, BROWSER, keys::ENTER, None); // roll back?
        key(&mut f, BROWSER, keys::ENTER, None); // yes
        assert!(f.fs().exists("/home/user/notes.txt"), "rolled back");
        let log = f.take_log();
        assert!(log.iter().any(|l| l == "rolled /home/user back to snapshot #1"), "{log:?}");
        // Drop it with the button.
        let r = f.button_rect(BROWSER, Action::DropSnapshot).expect("drop button");
        f.handle(Event::Button {
            id: BROWSER,
            x: r.x as u32 + 1,
            y: r.y as u32 + 1,
            button: PointerButton::Left,
            pressed: true,
        })
        .expect("click");
        key(&mut f, BROWSER, keys::ENTER, None);
        assert!(f.fs().snapshots("/home/user").expect("snaps").is_empty());
    }

    #[test]
    fn open_and_save_dialogs() {
        let mut f = Files::new(fixture(), "/home/user");
        // A request before the welcome waits for it.
        f.dialog(7, false, "Pick a file", None, None).expect("dialog");
        f.handle(Event::Welcome { version: VERSION, width: 1280, height: 800 }).expect("welcome");
        let d = f.dialogs()[0];
        key(&mut f, d, keys::DOWN, None); // notes.txt
        key(&mut f, d, keys::ENTER, None);
        assert_eq!(f.take_answers(), [(7, Ok("/home/user/notes.txt".to_string()))]);
        assert!(f.dialogs().is_empty());
        // Save: type a name; an existing one asks first.
        f.dialog(8, true, "", Some("/home/user"), Some("todo.txt")).expect("dialog");
        let d = f.dialogs()[0];
        key(&mut f, d, keys::ENTER, None);
        assert!(f.take_answers().is_empty(), "asks before replacing");
        key(&mut f, d, keys::ENTER, None);
        assert_eq!(f.take_answers(), [(8, Ok("/home/user/todo.txt".to_string()))]);
        f.dialog(9, true, "Save as", None, None).expect("dialog");
        let d = f.dialogs()[0];
        typed(&mut f, d, "new.txt");
        key(&mut f, d, keys::ENTER, None);
        assert_eq!(f.take_answers(), [(9, Ok("/home/user/new.txt".to_string()))]);
        // Esc and closing cancel; more than four are refused.
        f.dialog(10, false, "", None, None).expect("dialog");
        let d = f.dialogs()[0];
        key(&mut f, d, keys::ESC, None);
        f.dialog(11, false, "", None, None).expect("dialog");
        let d = f.dialogs()[0];
        f.handle(Event::Closed { id: d }).expect("closed");
        assert_eq!(f.take_answers(), [(10, Err(-ECANCELED)), (11, Err(-ECANCELED))]);
        for t in 0..4 {
            f.dialog(20 + t, false, "", None, None).expect("dialog");
        }
        assert_eq!(f.dialog(30, false, "", None, None), Err(-EBUSY));
        // Rows are drawn.
        let img = f.image(f.dialogs()[0]).expect("image");
        assert!(img.pixels().contains(&ACCENT));
    }

    #[test]
    fn windows_are_resizable() {
        let mut f = connected();
        f.take_requests();
        f.browse(None);
        let r = f.take_requests();
        let Request::CreateWindow { id: BROWSER, width: w, height: h, .. } = r[0] else { panic!("{r:?}") };
        // 72x24 cells and a cell of padding on each side.
        let (fw, fh) = (w / (CELLS.0 as u32 + 2), (h - 2 * (w / (CELLS.0 as u32 + 2))) / CELLS.1 as u32);
        let min = ((MIN_CELLS.0 as u32 + 2) * fw, MIN_CELLS.1 as u32 * fh + 2 * fw);
        assert_eq!(r[1], Request::Resizable { id: BROWSER, min_width: min.0, min_height: min.1 });
        assert_eq!(r[2], Request::Attach { id: BROWSER, width: w, height: h, stride: w });
        assert!(matches!(r[3], Request::Commit { id: BROWSER, serial: 1, .. }), "{r:?}");
        let rows = |f: &Files<MemFs>| (0..).take_while(|i| f.row_rect(BROWSER, *i).is_some()).count();
        let before = rows(&f);
        let up = f.button_rect(BROWSER, Action::Up).expect("up");
        // Maximized while a commit is in flight: the surface goes out at
        // once, its commit after Done.
        f.take_log();
        f.handle(Event::Configure { id: BROWSER, serial: 1, width: 1270, height: 740 }).expect("configure");
        let cols = (1270 - 2 * fw) / fw;
        let lines = (740 - 2 * fw) / fh;
        assert_eq!(f.take_log(), [format!("window #1 resized to 1270x740 ({cols}x{lines} cells)")]);
        assert_eq!(f.take_requests(), [Request::Attach { id: BROWSER, width: 1270, height: 740, stride: 1270 }]);
        f.handle(Event::Done { id: BROWSER, serial: 1 }).expect("done");
        assert!(matches!(f.take_requests()[..], [Request::Commit { id: BROWSER, serial: 2, .. }]));
        assert_eq!(f.image(BROWSER).map(|i| (i.width(), i.height())), Some((1270, 740)));
        assert_eq!(rows(&f), before + (lines as usize - CELLS.1), "more list rows");
        assert_eq!(f.button_rect(BROWSER, Action::Up), Some(up), "the buttons stay put");
        // Smaller than the layout takes: an image of exactly that size, the
        // layout at its least (clipped), the snapshot panel still fits.
        f.handle(Event::Configure { id: BROWSER, serial: 2, width: 200, height: 100 }).expect("configure");
        assert_eq!(f.image(BROWSER).map(|i| (i.width(), i.height())), Some((200, 100)));
        key(&mut f, BROWSER, keys::F5, None);
        let v = &f.views[0];
        assert_eq!((v.m.cols, v.m.rows), MIN_CELLS);
        assert!(v.panel && v.panel_top() + 3 < v.m.rows - 2, "a snapshot row fits");
        // A dialog follows its new right edge.
        f.dialog(5, false, "", None, None).expect("dialog");
        let d = f.dialogs()[0];
        f.take_requests();
        let choose = f.button_rect(d, Action::Choose).expect("choose");
        f.handle(Event::Configure { id: d, serial: 1, width: 1000, height: 600 }).expect("configure");
        let moved = f.button_rect(d, Action::Choose).expect("choose");
        assert!(moved.x > choose.x && moved.y > choose.y, "{choose:?} -> {moved:?}");
        f.handle(Event::Button {
            id: d,
            x: moved.x as u32 + 1,
            y: moved.y as u32 + 1,
            button: PointerButton::Left,
            pressed: true,
        })
        .expect("click");
        // Nothing chosen yet (the selection is a folder): still open.
        assert!(f.take_answers().is_empty());
        f.take_requests();
        // Another window's configure changes nothing.
        f.handle(Event::Configure { id: 99, serial: 1, width: 300, height: 300 }).expect("other");
        assert!(f.take_requests().iter().all(|r| !matches!(r, Request::Attach { .. })));
    }
}
