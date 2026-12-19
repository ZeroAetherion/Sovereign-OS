// Copyright (c) 2026 Bobby "Zero" Spicer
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
//! (`screen-<tag>-<name>-expected.ppm`). That includes the Quick Box's
//! frosted glass: it is integer arithmetic over the pixels below it, so the
//! model's glass and the compositor's are the same pixels. The assistant's
//! answers reach the model as the events `sovereign-ai` sends for
//! [`ai_mock`]'s script, once the compositor's log shows they arrived.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use sovereign_ai::config::Config;
use sovereign_ai::ipc::{Event as AiEvent, Request as AiRequest};
use sovereign_ai::provider::ProviderId;
use sovereign_ai::tools::Tier;
use sovereign_choir::WorkerKind;
use sovereign_compositor::desktop::{Desktop, Half, MenuItem};
use sovereign_compositor::input::{Button, Input, keys, us_key};
use sovereign_compositor::server::{Pixels, Server};
use sovereign_fs_ux::files::{self as fsux_files, Files};
use sovereign_fs_ux::fs::{Fs, MemFs};
use sovereign_gfx::{Image, Rect};
use sovereign_monitor::{Column as MonitorColumn, Monitor};
use sovereign_sdk::power::PowerAction;
use sovereign_sdk::session::Handoff;
use sovereign_shell::{App as ShellApp, Shell};
use sovereign_terminal::Terminal;
use sovereign_wire::{Area, Decoder, Event, Message, Request};

use sovereign_shell::open_url::Caller;
use sovereign_shell::run_windows::{Program, Runner, Step};

use super::{Expect, SH_READY, Smoke, text, web};

/// The `sovereign-wire` version the pinned browser speaks.
const BROWSER_WIRE: u16 = 4;
use crate::screen::write_ppm;
use crate::{Result, ai_mock, out_dir, web_serve};

/// A browser the shell started has ended (its process gone, not only its
/// window): the next keys are typed only then. The first run of the
/// stand-in CLI's step lost keys typed while such a browser was still
/// exiting (the drop was in QEMU's keyboard injection; it did not
/// reproduce in isolation).
fn shell_browser_ended() -> Expect {
    text("sovereign-shell: /bin/sovereign-browser (pid ")
}

/// The compositor's ready line.
pub const READY: &str = "sovereign-compositor: ready ";
const STEP: Duration = Duration::from_secs(20);

/// The compositor's hardware-profile line (the Workload Decks' input).
pub const PROFILE: &str = "sovereign-compositor: workspace profile: ";

/// The profile the compositor probed, from its log line.
pub fn parse_profile(log: &str) -> Option<sovereign_ai::decks::Profile> {
    let rest = log.lines().find_map(|l| l.split_once(PROFILE).map(|(_, r)| r.trim_end()))?;
    Some(sovereign_ai::decks::Profile::parse(rest))
}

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

/// A client program in the model: the shell, or one it started.
enum App {
    Shell(Box<Shell>),
    Terminal(Box<Terminal>),
    Monitor(Box<Monitor>),
    Files(Box<Files<MemFs>>),
    Browser(Replay),
}

/// Sovereign Browser in the model. xtask does not link the browser, so
/// this client sends what the real one sends to open its window (`Hello`,
/// `CreateWindow`, `Resizable`, `Attach`, commits, `SetTitle`) and shows
/// the frames the pinned binary rendered on the host for the same
/// screen ([`web::render`]): the screenshot must match them.
struct Replay {
    image: Option<Image>,
    title: String,
    out: Vec<Request>,
    open: bool,
    dirty: bool,
    waiting: bool,
    serial: u32,
    /// The size its surface has.
    attached: (u32, u32),
    /// The size the compositor last configured (`Configure`).
    configured: Option<(u32, u32)>,
}

impl Replay {
    fn new(first: &web::Shot) -> Self {
        let mut r = Self {
            image: None,
            title: web::TITLE.into(),
            // Sovereign Browser v0.5.0 speaks wire 4: the model's browser
            // checks that the compositor still serves it (no popups, no
            // `Placed`).
            out: vec![Request::Hello { version: BROWSER_WIRE, name: web::NAME.into() }],
            open: false,
            dirty: false,
            waiting: false,
            serial: 0,
            attached: (0, 0),
            configured: None,
        };
        r.show(first);
        r
    }

    /// The window now shows `shot`.
    fn show(&mut self, shot: &web::Shot) {
        self.image = Some(shot.image.clone());
        self.dirty = true;
        let size = (shot.image.width(), shot.image.height());
        if self.open && size != self.attached {
            // A frame at a configured size: the browser attaches a new surface.
            let (width, height) = size;
            self.out.push(Request::Attach { id: web::WINDOW, width, height, stride: width });
            self.attached = size;
        }
        let title = if shot.title.is_empty() { web::TITLE } else { shot.title.as_str() };
        if title != self.title {
            self.title = title.to_string();
            if self.open {
                self.out.push(Request::SetTitle { id: web::WINDOW, title: self.title.clone() });
            }
        }
    }

    fn take_requests(&mut self) -> Vec<Request> {
        let mut out = std::mem::take(&mut self.out);
        if let Some(img) = self.image.as_ref().filter(|_| self.open && self.dirty && !self.waiting) {
            self.serial = self.serial.wrapping_add(1);
            let damage = vec![Area::new(0, 0, img.width(), img.height())];
            out.push(Request::Commit { id: web::WINDOW, serial: self.serial, damage });
            (self.dirty, self.waiting) = (false, true);
        }
        out
    }

    fn image(&self, id: u32) -> Option<&Image> {
        (id == web::WINDOW).then_some(self.image.as_ref()).flatten()
    }

    /// The browser closes its window itself (its last tab closed).
    fn close(&mut self) {
        self.out.push(Request::Destroy { id: web::WINDOW });
        (self.image, self.open, self.dirty) = (None, false, false);
    }

    fn handle(&mut self, ev: Event) -> Result {
        match ev {
            Event::Welcome { .. } if !self.open => {
                let img = self.image.as_ref().ok_or("model browser: no frame")?;
                let (width, height) = (img.width(), img.height());
                self.out.extend([
                    Request::CreateWindow { id: web::WINDOW, title: web::TITLE.into(), width, height },
                    Request::Resizable { id: web::WINDOW, min_width: web::MIN_SIZE.0, min_height: web::MIN_SIZE.1 },
                    Request::Attach { id: web::WINDOW, width, height, stride: width },
                ]);
                if self.title != web::TITLE {
                    self.out.push(Request::SetTitle { id: web::WINDOW, title: self.title.clone() });
                }
                (self.open, self.dirty) = (true, true);
                self.attached = (width, height);
            }
            Event::Configure { id: web::WINDOW, width, height, .. } => self.configured = Some((width, height)),
            Event::Done { id: web::WINDOW, .. } => self.waiting = false,
            Event::Closed { id: web::WINDOW } => self.image = None,
            Event::Error { message } => return Err(format!("model browser refused: {message}")),
            _ => {}
        }
        Ok(())
    }
}

impl App {
    fn take_requests(&mut self) -> Vec<Request> {
        match self {
            App::Shell(a) => a.take_requests(),
            App::Terminal(a) => a.take_requests(),
            App::Monitor(a) => a.take_requests(),
            App::Files(a) => a.take_requests(),
            App::Browser(a) => a.take_requests(),
        }
    }

    fn image(&self, id: u32) -> Option<&Image> {
        match self {
            App::Shell(a) => a.image(id),
            App::Terminal(a) => a.image(id),
            App::Monitor(a) => a.image(id),
            App::Files(a) => a.image(id),
            App::Browser(a) => a.image(id),
        }
    }

    fn handle(&mut self, ev: Event) -> Result {
        match self {
            App::Shell(a) => a.handle(ev),
            App::Terminal(a) => a.handle(ev),
            App::Monitor(a) => a.handle(ev),
            App::Files(a) => a.handle(ev),
            App::Browser(a) => a.handle(ev),
        }
    }
}

/// One client of the model's compositor.
struct Client {
    id: u32,
    app: App,
    /// Its surfaces, as the client binary keeps them.
    surfaces: BTreeMap<u32, Rc<RefCell<Image>>>,
}

/// The desktop session as it should be: the compositor's desktop and
/// server with the shell as client 1, and the Terminal and Monitor
/// clients the shell starts (their window contents are live data: the
/// screen comparison leaves those areas out).
pub struct Model {
    /// The compositor's desktop.
    pub d: Desktop,
    server: Server<Mem>,
    clients: Vec<Client>,
    log: Vec<String>,
    ai_requests: Vec<AiRequest>,
    /// What the next browser the shell starts shows first.
    browser_first: Option<web::Shot>,
    /// The model's clock (ms): a second passes at every button press, so
    /// two presses are never a double click, as on the guest, where the
    /// test's clicks are seconds apart.
    now: u64,
    /// The shell's `app.session.run_windows` service, as the binary runs it.
    runner: Runner,
    /// The Windows programs it started (`virtue-compat run wine --file`).
    pub windows_runs: Vec<String>,
    run_token: u64,
}

impl Model {
    /// A fresh `width` x `height` session once the shell connected.
    pub fn new(width: u32, height: u32) -> Result<Self> {
        let mut m = Self {
            d: Desktop::new(width, height),
            server: Server::new(),
            clients: Vec::new(),
            log: Vec::new(),
            ai_requests: Vec::new(),
            browser_first: None,
            now: 0,
            runner: Runner::default(),
            windows_runs: Vec::new(),
            run_token: 0,
        };
        m.connect(App::Shell(Box::new(Shell::new())));
        // The shell keeps the file manager running from the start; it has
        // no window until the Apps menu's Files entry asks for it.
        m.connect(App::Files(Box::new(Files::new(sovereign_fs_ux::demo::memfs(), sovereign_fs_ux::demo::HOME))));
        m.pump()?;
        Ok(m)
    }

    fn connect(&mut self, app: App) {
        let id = self.server.connect();
        self.clients.push(Client { id, app, surfaces: BTreeMap::new() });
    }

    /// The desktop shell.
    pub fn shell(&self) -> &Shell {
        match self.clients.first().map(|c| &c.app) {
            Some(App::Shell(s)) => s,
            _ => unreachable!("client 1 is the shell"),
        }
    }

    fn shell_mut(&mut self) -> &mut Shell {
        match self.clients.first_mut().map(|c| &mut c.app) {
            Some(App::Shell(s)) => s,
            _ => unreachable!("client 1 is the shell"),
        }
    }

    /// The shell's run steps, as `sovereign-shell` carries them out (the
    /// program read from the model's file system).
    fn run_steps(&mut self, mut steps: Vec<Step>) -> Result {
        while !steps.is_empty() {
            for step in std::mem::take(&mut steps) {
                match step {
                    Step::Read { token, pid, path } => {
                        let read = self.files().fs().head(&path, 1 << 30).map_err(|e| e.to_string()).and_then(|b| {
                            use sha2::Digest;
                            let kind = virtue_compat::pe::parse(&b)?.describe();
                            let sha256 = sha2::Sha256::digest(&b).iter().map(|x| format!("{x:02x}")).collect();
                            let blake3 = *cherub_blake3::hash(&b).as_bytes();
                            Ok(Program { path: path.clone(), sha256, blake3, kind })
                        });
                        steps.extend(self.runner.program(token, pid, read));
                    }
                    Step::Ask(q) => {
                        if self.shell_mut().ask_run(&q) {
                            steps.extend(self.runner.asked(q.token));
                        } else {
                            steps.extend(self.runner.ask_failed(q.token));
                        }
                    }
                    Step::Start { token, path } => {
                        self.windows_runs.push(path);
                        steps.extend(Runner::started(token, true));
                    }
                    Step::Answer { .. } | Step::Log(_) => {}
                }
            }
        }
        Ok(())
    }

    /// The file manager.
    pub fn files(&self) -> &Files<MemFs> {
        self.clients
            .iter()
            .find_map(|c| match &c.app {
                App::Files(f) => Some(f.as_ref()),
                _ => None,
            })
            .expect("the file manager is client 2")
    }

    fn files_mut(&mut self) -> &mut Files<MemFs> {
        self.clients
            .iter_mut()
            .find_map(|c| match &mut c.app {
                App::Files(f) => Some(f.as_mut()),
                _ => None,
            })
            .expect("the file manager is client 2")
    }

    /// The file manager answers a bus request (an Open dialog for `token`).
    pub fn open_dialog(&mut self, token: u64, title: &str) -> Result {
        self.files_mut().dialog(token, false, title, None, None).map_err(|e| format!("model: dialog: {e}"))?;
        self.pump()
    }

    /// The newest monitor.
    pub fn monitor(&self) -> Option<&Monitor> {
        self.clients.iter().rev().find_map(|c| match &c.app {
            App::Monitor(m) => Some(&**m),
            _ => None,
        })
    }

    /// The grid of the newest terminal window: `(columns, rows)`.
    pub fn terminal_grid(&self) -> Option<(usize, usize)> {
        self.clients.iter().rev().find_map(|c| match &c.app {
            App::Terminal(t) if t.image(sovereign_terminal::WINDOW).is_some() => Some(t.screen().size()),
            _ => None,
        })
    }

    /// The newest terminal with a window.
    pub fn terminal(&self) -> Option<&Terminal> {
        self.clients.iter().rev().find_map(|c| match &c.app {
            App::Terminal(t) if t.image(sovereign_terminal::WINDOW).is_some() => Some(&**t),
            _ => None,
        })
    }

    /// The program in the newest terminal window prints `bytes`.
    pub fn terminal_output(&mut self, bytes: &[u8]) -> Result {
        let t = self.clients.iter_mut().rev().find_map(|c| match &mut c.app {
            App::Terminal(t) if t.image(sovereign_terminal::WINDOW).is_some() => Some(t),
            _ => None,
        });
        t.ok_or("model: no terminal window")?.feed(bytes);
        self.pump()
    }

    /// The program of the newest terminal window ends: it closes the window.
    pub fn end_terminal(&mut self) -> Result {
        let t = self.clients.iter_mut().rev().find_map(|c| match &mut c.app {
            App::Terminal(t) if t.image(sovereign_terminal::WINDOW).is_some() => Some(t),
            _ => None,
        });
        t.ok_or("model: no terminal window")?.close();
        self.pump()
    }

    /// The shell starts a browser for a program (`app.session.open_url`
    /// when no browser serves `app.browser.open`): it shows `shot` first.
    pub fn browser_for_program(&mut self, shot: &web::Shot) -> Result {
        self.connect(App::Browser(Replay::new(shot)));
        self.pump()
    }

    /// The next browser started shows `shot` first.
    pub fn browser_starts_with(&mut self, shot: web::Shot) {
        self.browser_first = Some(shot);
    }

    /// The newest browser window now shows `shot`.
    pub fn browser_show(&mut self, shot: &web::Shot) -> Result {
        let b = self.clients.iter_mut().rev().find_map(|c| match &mut c.app {
            App::Browser(b) if b.image.is_some() => Some(b),
            _ => None,
        });
        b.ok_or("model: no browser window")?.show(shot);
        self.pump()
    }

    fn browser_mut(&mut self) -> Result<&mut Replay> {
        let b = self.clients.iter_mut().rev().find_map(|c| match &mut c.app {
            App::Browser(b) if b.image.is_some() => Some(b),
            _ => None,
        });
        b.ok_or_else(|| "model: no browser window".into())
    }

    /// The size the compositor last configured the newest browser window
    /// to.
    pub fn browser_configured(&mut self) -> Result<Option<(u32, u32)>> {
        Ok(self.browser_mut()?.configured)
    }

    /// The newest browser closes its window (its last tab closed).
    pub fn browser_close(&mut self) -> Result {
        self.browser_mut()?.close();
        self.pump()
    }

    /// Exchange messages until every side is idle.
    fn pump(&mut self) -> Result {
        for _ in 0..1000 {
            let mut busy = false;
            for c in &mut self.clients {
                let reqs = c.app.take_requests();
                busy |= !reqs.is_empty();
                for req in reqs {
                    // The client binary's side (sovereign_client::Connection).
                    let surface = match &req {
                        Request::Attach { id, .. } => {
                            let img = c.app.image(*id).ok_or("attach without an image")?.clone();
                            let rc = Rc::new(RefCell::new(img));
                            c.surfaces.insert(*id, rc.clone());
                            Some(Mem(rc))
                        }
                        Request::Commit { id, damage, .. } => {
                            if let (Some(img), Some(surf)) = (c.app.image(*id), c.surfaces.get(id)) {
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
                    self.server.handle(&mut self.d, c.id, req, surface).map_err(|e| format!("model: {e}"))?;
                }
            }
            self.server.route(&mut self.d);
            let mut spawned = Vec::new();
            for c in &mut self.clients {
                let events = self.server.take_events(c.id);
                busy |= !events.is_empty();
                for ev in events {
                    let ev: Event = wire(&ev)?;
                    c.app.handle(ev).map_err(|e| format!("model client {}: {e}", c.id))?;
                }
                if let App::Shell(sh) = &mut c.app {
                    spawned.extend(sh.take_spawns());
                }
                let app = &c.app;
                c.surfaces.retain(|id, _| app.image(*id).is_some());
            }
            for app in spawned {
                busy = true;
                match app {
                    ShellApp::Terminal => self.connect(App::Terminal(Box::new(Terminal::new()))),
                    ShellApp::Monitor => self.connect(App::Monitor(Box::new(Monitor::new()))),
                    // The shell asks the running file manager (app.fs.browse).
                    ShellApp::Files => self.files_mut().browse(None),
                    ShellApp::Browser => {
                        let first = self.browser_first.take().ok_or("model: a browser with no reference frame")?;
                        self.connect(App::Browser(Replay::new(&first)));
                    }
                    other => return Err(format!("model: the shell started {other:?}")),
                }
            }
            // Files hands Windows programs to the shell over the bus.
            let caller =
                Caller { pid: 2, exe: Some(sovereign_bridge::session::RUN_WINDOWS_CALLER.into()), parent: None };
            for path in self.files_mut().take_runs() {
                busy = true;
                self.run_token += 1;
                let steps = self.runner.delivery(self.run_token, &caller, Some(&path));
                self.run_steps(steps)?;
            }
            for (token, run) in self.shell_mut().take_answers() {
                busy = true;
                let steps = self.runner.answered(token, run);
                self.run_steps(steps)?;
            }
            self.log.extend(self.d.take_log());
            self.ai_requests.extend(self.d.take_ai_requests());
            if !busy {
                return Ok(());
            }
        }
        Err("model: the clients and the compositor never settle".into())
    }

    /// Apply one input event.
    pub fn input(&mut self, i: Input) -> Result {
        if matches!(i, Input::Button { pressed: true, .. }) {
            self.now += 1000;
            self.server.set_now(self.now);
        }
        self.d.handle(i, self.now);
        self.pump()
    }

    /// An event from the assistant service.
    pub fn ai(&mut self, e: AiEvent) -> Result {
        self.d.ai_event(e);
        self.pump()
    }

    /// What the Quick Box sent the assistant service so far.
    pub fn take_ai_requests(&mut self) -> Vec<AiRequest> {
        std::mem::take(&mut self.ai_requests)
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

    /// What a screenshot may differ in: the clock, the CPU/RAM tray, and
    /// the contents of Terminal and Monitor windows (live output and
    /// `/proc` data).
    pub fn live_areas(&self) -> Vec<Rect> {
        let mut out = vec![self.d.clock_rect(), self.d.tray_rect()];
        for title in [sovereign_terminal::TITLE, sovereign_monitor::TITLE] {
            out.extend(self.d.windows_titled(title).into_iter().filter(|w| !w.minimized).map(|w| w.content));
        }
        // The snapshot panel shows the kernel's generations and digests.
        if let Some(w) = self.d.window_titled(fsux_files::TITLE).filter(|w| !w.minimized) {
            out.extend(
                self.files().live_rects(fsux_files::BROWSER).into_iter().map(|r| r.offset(w.content.x, w.content.y)),
            );
        }
        out
    }
}

/// One desktop session: the model kept in step with the guest.
struct Session {
    m: Model,
    /// Where its log starts.
    from: usize,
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
        // The decks are tailored to what the guest probed: the model shows
        // the same machine.
        let profile = parse_profile(&s.log.since(from)).ok_or("no compositor `workspace profile` line")?;
        m.d.set_profile(profile);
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
        Ok(Self { m, from })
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
        self.expect_screen_with(s, name, &[])
    }

    /// As [`Session::expect_screen`], with the live areas in `shown`
    /// compared too (a terminal whose output the model knows).
    fn expect_screen_with(&self, s: &mut Smoke, name: &str, shown: &[Rect]) -> Result {
        let want = self.frame();
        let live: Vec<Rect> = self.m.live_areas().into_iter().filter(|r| !shown.contains(r)).collect();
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
            match shot.compare(&want, &live) {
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

    fn right_button(&mut self, s: &mut Smoke, pressed: bool) -> Result {
        s.qmp()?.mouse_button("right", pressed)?;
        self.input(Input::Button { button: Button::Right, pressed })
    }

    /// Press and release the right button at (`x`, `y`).
    fn right_click_at(&mut self, s: &mut Smoke, x: i32, y: i32) -> Result {
        self.move_to(s, x, y)?;
        self.right_button(s, true)?;
        self.right_button(s, false)
    }

    /// Press and release the left button where the pointer is.
    fn click_here(&mut self, s: &mut Smoke) -> Result {
        self.button(s, true)?;
        self.button(s, false)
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
/// Returns the files `stty size` wrote in the snapped and the maximized
/// terminal with the line each must hold (`ROWS COLS`), for the console
/// to check.
pub fn first_session(s: &mut Smoke) -> Result<Vec<(&'static str, String)>> {
    let mut ds = Session::start(s, 0)?;
    ds.expect_screen(s, "desktop")?;
    ai_steps(s, &mut ds)?;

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
    popup_steps(s, &mut ds)?;

    let from = s.log.len();
    ds.chord(s, &["alt", "tab"], &[keys::LEFTALT, keys::TAB])?;
    s.wait_for(from, &[line_of("focus 'Welcome'")], STEP, "Alt+Tab")?;
    ds.expect_screen(s, "alt-tab")?;

    let from = s.log.len();
    let close = ds.d().window_titled("Notes").ok_or("Notes is gone")?.close;
    ds.click_on(s, close)?;
    s.wait_for(from, &[line_of("closed 'Notes'")], STEP, "close button")?;
    ds.expect_screen(s, "closed")?;

    let tty_sizes = apps_steps(s, &mut ds)?;
    files_steps(s, &mut ds)?;
    browser_steps(s, &mut ds)?;
    xdg_open_steps(s, &mut ds)?;
    browser_click_steps(s, &mut ds)?;

    // Leave for the console. The compositor grabs the keyboard, so nothing
    // typed on the desktop reached the console terminal (PUI-7, fixed in
    // Aetherion v3.1.2): no echo on the console, no line for the shell to run.
    let from = s.log.len();
    println!("xtask: smoke  Ctrl+Alt+Backspace");
    ds.chord(s, &["ctrl", "alt", "backspace"], &[keys::LEFTCTRL, keys::LEFTALT, keys::BACKSPACE])?;
    s.wait_for(
        from,
        &[
            text("sovereign-shell: the compositor closed the connection"),
            text("sovereign-monitor: the compositor closed the connection"),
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
    Ok(tty_sizes)
}

/// Notes' context menu, a `sovereign-wire` v5 positioned popup: a right
/// click opens it where the pointer is (above Notes, compared pixel for
/// pixel), Escape dismisses it, and a click on Copy copies the note.
fn popup_steps(s: &mut Smoke, ds: &mut Session) -> Result {
    let c = ds.d().window_titled("Notes").ok_or("Notes is gone")?.content;
    let (x, y) = (c.x + c.w / 3, c.y + c.h / 3);
    let opened = |ds: &Session| -> Result<Expect> {
        let id = ds.m.shell().menu_id().ok_or("the model's Notes opened no menu")?;
        let r = ds.d().popup_area(id).ok_or("the model shows no menu")?;
        Ok(line_of(&format!("menu of 'Notes' at {},{} ({}x{})", r.x, r.y, r.w, r.h)))
    };
    println!("xtask: smoke  Notes: right click opens its menu (wire v5 popup)");
    let from = s.log.len();
    ds.right_click_at(s, x, y)?;
    let menu = opened(ds)?;
    s.wait_for(from, &[text("sovereign-shell: Notes: context menu"), menu], STEP, "Notes' menu")?;
    ds.expect_screen(s, "notes-menu")?;
    let from = s.log.len();
    ds.chord(s, &["esc"], &[keys::ESC])?;
    if ds.m.shell().menu_id().is_some() {
        return Err("Escape left the model's menu open".into());
    }
    s.wait_for(from, &[line_of("dismissed a popup of 'Notes' (Escape)")], STEP, "Escape on the menu")?;
    ds.expect_screen(s, "notes-menu-dismissed")?;
    let from = s.log.len();
    ds.right_click_at(s, x, y)?;
    let menu = opened(ds)?;
    s.wait_for(from, &[menu], STEP, "Notes' menu again")?;
    let id = ds.m.shell().menu_id().ok_or("no menu")?;
    let area = ds.d().popup_area(id).ok_or("no menu area")?;
    let copy = ds.m.shell().menu_item_rect(0).ok_or("no Copy entry")?;
    let from = s.log.len();
    ds.click_on(s, Rect::new(area.x + copy.x, area.y + copy.y, copy.w, copy.h))?;
    let n = TYPED.len();
    s.wait_for(
        from,
        &[
            text("sovereign-shell: Notes: menu 'Copy'"),
            text(&format!("sovereign-shell: Notes: copied {n} bytes")),
            line_of(&format!("clipboard: {n} bytes from 'Notes'")),
        ],
        STEP,
        "Copy from Notes' menu",
    )?;
    if ds.d().clipboard() != TYPED {
        return Err("the model's clipboard does not hold the note".into());
    }
    ds.expect_screen(s, "notes-menu-copied")?;
    println!("xtask: smoke  Notes' menu: shown, dismissed with Escape, Copy copied {n} bytes");
    Ok(())
}

/// A double click on the demo Windows program in Files: the shell asks
/// (W-S4), Enter approves, `virtue-compat run wine --file` reads its PE
/// header and says Wine is not on this image; a second click runs it
/// again without asking (approved this boot).
fn windows_run_steps(s: &mut Smoke, ds: &mut Session) -> Result {
    use sovereign_fs_ux::demo::{EXE, HOME};
    use sovereign_fs_ux::files::BROWSER;
    use sovereign_shell::ASK_TITLE;
    let row =
        ds.m.files()
            .fs()
            .list(HOME)
            .map_err(|e| e.to_string())?
            .iter()
            .position(|e| e.name == EXE)
            .ok_or("the model's home has no demo program")?;
    let w = ds.d().window_titled("Files").ok_or("Files is gone")?;
    let r = ds.m.files().row_rect(BROWSER, row).ok_or("no row for the demo program")?;
    let at = Rect::new(w.content.x + r.x, w.content.y + r.y, r.w, r.h);
    let path = format!("{HOME}/{EXE}");
    let sha = {
        use sha2::Digest;
        sha2::Sha256::digest(sovereign_fs_ux::demo::hello_exe()).iter().map(|x| format!("{x:02x}")).collect::<String>()
    };
    println!("xtask: smoke  Files: a double click on {EXE}");
    let from = s.log.len();
    ds.click_on(s, at)?;
    ds.click_on(s, at)?;
    let ask = ds.d().window_titled(ASK_TITLE).ok_or("the model's shell did not ask")?;
    s.wait_for(
        from,
        &[
            text(&format!("sovereign-files: run {EXE} (a Windows program)")),
            text("sovereign-shell: app.session.run_windows for sovereign-files (pid "),
            text(&format!("): {path} (sha256 {sha})")),
            line_of(&format!("opened '{ASK_TITLE}' at {},{}", ask.frame.x, ask.frame.y)),
            // Answered as the question opens: no bus call waits for a click.
            text("sovereign-files: app.session.run_windows: the shell asks the person first"),
        ],
        STEP,
        "the shell's question",
    )?;
    ds.expect_screen(s, "files-run-ask")?;
    let from = s.log.len();
    ds.chord(s, &["ret"], &[keys::ENTER])?;
    if ds.m.windows_runs != [path.clone()] {
        return Err(format!("the model ran {:?}", ds.m.windows_runs));
    }
    s.wait_for(
        from,
        &[
            text(&format!("sovereign-shell: app.session.run_windows: approved {path}")),
            text("sovereign-shell: started /bin/virtue-compat (pid "),
            text(&format!("virtue-compat: {EXE}: Windows x86-64 console program (PE32+)")),
            text("virtue-compat: Wine is not on this image: /usr/lib/sovereign-wine/bin/wine is missing"),
            text("/bin/virtue-compat (pid "),
            text("ended: exit code 127"),
        ],
        STEP,
        "approved: virtue-compat run wine --file",
    )?;
    ds.expect_screen(s, "files-run-approved")?;
    // Approved this boot: one click (the row is selected) runs it again.
    let from = s.log.len();
    ds.click_on(s, at)?;
    if ds.m.windows_runs.len() != 2 || ds.d().window_titled(ASK_TITLE).is_some() {
        return Err("the model asked again or did not run the program".into());
    }
    s.wait_for(
        from,
        &[
            text(&format!("sovereign-shell: app.session.run_windows: {path} already approved this boot")),
            text("sovereign-files: app.session.run_windows: started"),
            text("virtue-compat: Wine is not on this image"),
        ],
        STEP,
        "the second run, without a question",
    )?;
    println!("xtask: smoke  Files -> sovereign-shell -> virtue-compat run wine: asked once, approved, ran twice");
    Ok(())
}

/// Open an app from the Apps menu.
fn from_menu(s: &mut Smoke, ds: &mut Session, label: &str) -> Result {
    let from = s.log.len();
    let apps = ds.d().apps_button();
    ds.click_on(s, apps)?;
    s.wait_for(from, &[line_of("menu opened")], STEP, "Apps button")?;
    let item = ds.d().menu_item_labeled(label).ok_or_else(|| format!("no {label} menu item"))?;
    ds.click_on(s, item)
}

/// Open an app from the Apps menu with the keyboard alone: Super, Down
/// until the model highlights `label`, Enter.
fn from_menu_keys(s: &mut Smoke, ds: &mut Session, label: &str) -> Result {
    let from = s.log.len();
    ds.chord(s, &["meta_l"], &[keys::LEFTMETA])?;
    s.wait_for(from, &[line_of("menu opened")], STEP, "Super opens the Apps menu")?;
    for _ in 0..32 {
        if ds.d().menu_highlighted().as_deref() == Some(label) {
            ds.expect_screen(s, "menu-keyboard")?;
            return ds.chord(s, &["ret"], &[keys::ENTER]);
        }
        ds.chord(s, &["down"], &[keys::DOWN])?;
    }
    Err(format!("Down never highlighted {label} in the Apps menu"))
}

/// The clipboard (`sovereign-wire` v4), in the focused terminal: Ctrl+L
/// clears the screen, so `echo clip-me-ok` prints on the second row; a
/// drag over it and Ctrl+Shift+C copy it (the compositor takes it from the
/// window with the keyboard), and `echo pasted-` + Ctrl+Shift+V types it
/// back (answered within a second of the key press) into
/// `/tmp/clip.txt`, which the console checks.
fn clipboard_steps(s: &mut Smoke, ds: &mut Session) -> Result {
    println!("xtask: smoke  clipboard: select 'clip-me-ok', Ctrl+Shift+C, echo pasted-<Ctrl+Shift+V> > /tmp/clip.txt");
    ds.chord(s, &["ctrl", "l"], &[keys::LEFTCTRL, 38])?;
    ds.type_text(s, "echo clip-me-ok\n")?;
    // Give the shell a moment to print it (nothing is logged).
    std::thread::sleep(Duration::from_millis(1500));
    let content = ds.d().window_titled("Terminal").ok_or("no Terminal")?.content;
    let cell = |ds: &Session, col| -> Result<(i32, i32)> {
        let t = ds.m.terminal().ok_or("no terminal in the model")?;
        let (x, y, w, h) = t.cell_rect(col, 1).ok_or("no such cell")?;
        Ok((content.x + x + w / 2, content.y + y + h / 2))
    };
    let from = s.log.len();
    let (x, y) = cell(ds, 0)?;
    ds.move_to(s, x, y)?;
    ds.button(s, true)?;
    let (x, y) = cell(ds, 9)?;
    ds.move_to(s, x, y)?;
    ds.button(s, false)?;
    ds.chord(s, &["ctrl", "shift", "c"], &[keys::LEFTCTRL, keys::LEFTSHIFT, 46])?;
    s.wait_for(
        from,
        &[text("sovereign-terminal: copied 10 bytes"), line_of("clipboard: 10 bytes from 'Terminal'")],
        STEP,
        "a terminal selection copied",
    )?;
    let from = s.log.len();
    ds.type_text(s, "echo pasted-")?;
    ds.chord(s, &["ctrl", "shift", "v"], &[keys::LEFTCTRL, keys::LEFTSHIFT, 47])?;
    s.wait_for(from, &[line_of("paste: 10 bytes to 'Terminal'")], STEP, "the clipboard pasted")?;
    ds.type_text(s, " > /tmp/clip.txt\n")
}

/// NT sync down the desktop's line (compositor, shell, terminal, the
/// terminal's shell): the tree's shell started natively is refused
/// `/dev/ntsync`, the same shell under `virtue-compat run` opens it; each
/// writes what it found to a file the console checks
/// ([`NTSYNC_FILES`]).
fn ntsync_steps(s: &mut Smoke, ds: &mut Session) -> Result {
    println!("xtask: smoke  NT sync in a desktop terminal: refused natively, open under virtue-compat run");
    let probe = |file: &str| {
        format!("-c 'if : < /dev/ntsync; then echo ntsync-open > {file}; else echo ntsync-refused > {file}; fi'")
    };
    let [native, compat] = NTSYNC_FILES;
    ds.type_text(s, &format!("{}/bash {}\n", crate::compat::BIN, probe(native.0)))?;
    ds.type_text(s, &format!("virtue-compat run bash {}\n", probe(compat.0)))
}

/// The files [`ntsync_steps`] writes, with what each must hold.
pub const NTSYNC_FILES: [(&str, &str); 2] =
    [("/tmp/ntsync-native.txt", "ntsync-refused"), ("/tmp/ntsync-compat.txt", "ntsync-open")];

/// The pid in `sovereign-terminal: started /bin/sovereign-sh (pid N)`.
fn terminal_shell_pid(log: &str) -> Option<u32> {
    let rest = log.rsplit_once("sovereign-terminal: started /bin/sovereign-sh (pid ")?.1;
    rest.split(')').next()?.parse().ok()
}

/// Pointer events reach clients (Welcome's buttons light up, press and
/// open the Terminal; the Monitor sorts on a click), a terminal runs
/// `sovereign-sh` on a pty and closes when it exits, and closing a
/// terminal window ends the program's whole session (Aetherion sends no
/// `SIGHUP`, PUI-6), grandchildren included. A snapped terminal fills its
/// half (`sovereign-wire` v3 `Configure`) and its pty takes the new size.
/// Super+Up maximizes it and Super+Down restores it, the pty following
/// each time; shrunk by its corner to its smallest and maximized again, it
/// shows every row it had (none lost to the scrollback). Returns the files `stty size` wrote in the snapped and the
/// maximized terminal, each with the line it must hold (`ROWS COLS`).
fn apps_steps(s: &mut Smoke, ds: &mut Session) -> Result<Vec<(&'static str, String)>> {
    let w = ds.d().window_titled("Welcome").ok_or("Welcome is not open")?;
    let b = ds.m.shell().button_rect(ShellApp::Terminal).ok_or("no Terminal button")?;
    let b = b.offset(w.content.x, w.content.y);
    ds.move_to(s, b.x + b.w / 2, b.y + b.h / 2)?;
    ds.expect_screen(s, "button-hover")?;
    ds.button(s, true)?;
    ds.expect_screen(s, "button-pressed")?;
    let from = s.log.len();
    ds.button(s, false)?;
    let t = ds.d().window_titled("Terminal").ok_or("Terminal did not open in the model")?.frame;
    s.wait_for(
        from,
        &[
            text("sovereign-shell: button 'Terminal'"),
            text("sovereign-shell: started /bin/sovereign-terminal (pid "),
            text("sovereign-terminal: started /bin/sovereign-sh (pid "),
            line_of(&format!("opened 'Terminal' at {},{}", t.x, t.y)),
        ],
        STEP,
        "Terminal from the Welcome button",
    )?;
    ds.expect_screen(s, "terminal")?;
    // Typed into the terminal and edited with the arrow keys (the shell's
    // line editor): "echo terminal-k", Left, "o", End, the rest; Up and
    // Enter run it again. Then `exit 3` closes the window. (The file is
    // checked from the console later, which proves the edit.)
    let from = s.log.len();
    println!("xtask: smoke  terminal: echo terminal-k <Left> o <End> > /tmp/term.txt; <Up>; exit 3");
    ds.type_text(s, "echo terminal-k")?;
    ds.chord(s, &["left"], &[keys::LEFT])?;
    ds.type_text(s, "o")?;
    ds.chord(s, &["end"], &[keys::END])?;
    ds.type_text(s, " > /tmp/term.txt\n")?;
    ds.chord(s, &["up"], &[keys::UP])?;
    ds.type_text(s, "\n")?;
    clipboard_steps(s, ds)?;
    ntsync_steps(s, ds)?;
    ds.type_text(s, "exit 3\n")?;
    s.wait_for(
        from,
        &[text("ended: exit code 3; closing the window"), line_of("closed 'Terminal'")],
        STEP,
        "the terminal's shell exits",
    )?;
    ds.m.end_terminal()?;
    ds.expect_screen(s, "terminal-exited")?;

    // The Monitor from the Apps menu; a click on its MEM heading reaches it.
    let from = s.log.len();
    from_menu(s, ds, "Monitor")?;
    let mw = ds.d().window_titled("Monitor").ok_or("Monitor did not open in the model")?;
    s.wait_for(
        from,
        &[
            line_of("launch 'Monitor'"),
            text("sovereign-shell: started /bin/sovereign-monitor (pid "),
            line_of(&format!("opened 'Monitor' at {},{}", mw.frame.x, mw.frame.y)),
        ],
        STEP,
        "Monitor from the Apps menu",
    )?;
    ds.expect_screen(s, "monitor")?;
    let h = ds.m.monitor().and_then(|m| m.heading_rect(MonitorColumn::Mem)).ok_or("no MEM heading")?;
    let h = h.offset(mw.content.x, mw.content.y);
    let from = s.log.len();
    ds.click_on(s, h)?;
    s.wait_for(from, &[text("sovereign-monitor: sorted by MEM")], STEP, "click on the Monitor's MEM heading")?;

    // A second terminal runs a program with a child of its own; closing the
    // window ends both (no SIGHUP from the kernel: the terminal does it).
    let from = s.log.len();
    from_menu(s, ds, "Terminal")?;
    let t = ds.d().window_titled("Terminal").ok_or("Terminal did not open in the model")?;
    if !t.focused {
        return Err("the new terminal does not have the keyboard".into());
    }
    s.wait_for(
        from,
        &[
            line_of("launch 'Terminal'"),
            text("sovereign-terminal: started /bin/sovereign-sh (pid "),
            line_of(&format!("opened 'Terminal' at {},{}", t.frame.x, t.frame.y)),
        ],
        STEP,
        "Terminal from the Apps menu",
    )?;
    let pid = terminal_shell_pid(&s.log.since(from)).ok_or("unreadable terminal start line")?;
    // A cascaded window opens wholly above the bar, close button included.
    let first = t.frame;
    let area = ds.d().work_area();
    if t.frame.intersect(&area) != t.frame {
        return Err(format!("the second terminal {:?} is not inside the work area {area:?}", t.frame));
    }

    // Super+Left snaps it to the left half (no Apps menu: Super was not
    // alone). It is resizable: it fills the half, its grid grows to fit, and
    // the pty gets the new size.
    let from = s.log.len();
    ds.chord(s, &["meta_l", "left"], &[keys::LEFTMETA, keys::LEFT])?;
    let t = ds.d().window_titled("Terminal").ok_or("Terminal is gone")?;
    if t.snapped != Some(Half::Left) || ds.d().menu_open() {
        return Err("Super+Left did not snap the terminal in the model".into());
    }
    let half = Rect::new(area.x, area.y, area.w / 2, area.h);
    if t.frame != half {
        return Err(format!("the snapped terminal {:?} does not fill the left half {half:?} in the model", t.frame));
    }
    let (cols, rows) = ds.m.terminal_grid().ok_or("no terminal grid in the model")?;
    s.wait_for(
        from,
        &[
            line_of(&format!("snapped 'Terminal' left at {},{}", area.x, area.y)),
            line_of(&format!("resized 'Terminal' to {}x{} at {},{}", t.content.w, t.content.h, t.frame.x, t.frame.y)),
            text(&format!("sovereign-terminal: resized to {cols}x{rows} cells")),
        ],
        STEP,
        "Super+Left",
    )?;
    println!(
        "xtask: smoke  snapped terminal fills the left half: {}x{} pixels, {cols}x{rows} cells",
        t.frame.w, t.frame.h
    );
    ds.expect_screen(s, "terminal-snapped")?;
    println!("xtask: smoke  terminal: stty size > /tmp/snap.txt");
    ds.type_text(s, "stty size > /tmp/snap.txt\n")?;
    // Nothing of it shows in the log: give the guest time to run it before
    // the grid changes again.
    std::thread::sleep(Duration::from_millis(1500));
    let mut sizes = vec![("/tmp/snap.txt", format!("{rows} {cols}"))];

    // Super+Up maximizes the snapped terminal: the grid and the pty follow
    // again (what a full-screen program reads on SIGWINCH once Aetherion
    // delivers it, PUI-28).
    let from = s.log.len();
    ds.chord(s, &["meta_l", "up"], &[keys::LEFTMETA, keys::UP])?;
    let t = ds.d().window_titled("Terminal").ok_or("Terminal is gone")?;
    if !t.maximized || t.frame != area {
        return Err(format!("Super+Up did not maximize the terminal in the model: {:?} in {area:?}", t.frame));
    }
    let (mcols, mrows) = ds.m.terminal_grid().ok_or("no terminal grid in the model")?;
    if (mcols, mrows) == (cols, rows) {
        return Err("the maximized terminal kept the snapped grid in the model".into());
    }
    s.wait_for(
        from,
        &[
            line_of("maximized 'Terminal'"),
            line_of(&format!("resized 'Terminal' to {}x{} at {},{}", t.content.w, t.content.h, area.x, area.y)),
            text(&format!("sovereign-terminal: resized to {mcols}x{mrows} cells")),
        ],
        STEP,
        "Super+Up",
    )?;
    ds.expect_screen(s, "terminal-maximized")?;
    println!("xtask: smoke  terminal: maximized to {mcols}x{mrows} cells; stty size > /tmp/max.txt");
    ds.type_text(s, "stty size > /tmp/max.txt\n")?;
    std::thread::sleep(Duration::from_millis(1500));
    sizes.push(("/tmp/max.txt", format!("{mrows} {mcols}")));

    // Super+Down restores it to its frame from before the snap.
    let from = s.log.len();
    ds.chord(s, &["meta_l", "down"], &[keys::LEFTMETA, keys::DOWN])?;
    let r = ds.d().window_titled("Terminal").ok_or("Terminal is gone")?;
    if r.maximized || r.snapped.is_some() || (r.frame.w, r.frame.h) != (first.w, first.h) {
        return Err(format!("Super+Down restored the terminal to {:?}, not {first:?}, in the model", r.frame));
    }
    let (rcols, rrows) = ds.m.terminal_grid().ok_or("no terminal grid in the model")?;
    s.wait_for(
        from,
        &[
            line_of("restored 'Terminal' from maximized"),
            line_of(&format!("resized 'Terminal' to {}x{} at {},{}", r.content.w, r.content.h, r.frame.x, r.frame.y)),
            text(&format!("sovereign-terminal: resized to {rcols}x{rrows} cells")),
        ],
        STEP,
        "Super+Down",
    )?;
    ds.expect_screen(s, "terminal-restored")?;
    let restored =
        text_rows(&s.log.since(from), (rcols, rrows)).ok_or("no row counts in the terminal's resize line")?;

    // Four more commands, then a drag on the bottom-right corner down to
    // the terminal's smallest size: the rows above the cursor go into the
    // scrollback. Maximized again, every row shows again and none stays in
    // the scrollback (on the 9800X3D such a drag left only the prompt).
    println!("xtask: smoke  terminal: restored to {rcols}x{rrows} cells, {} rows of text; echo kept-1..4", restored.0);
    for i in 1..=4 {
        ds.type_text(s, &format!("echo kept-{i}\n"))?;
    }
    std::thread::sleep(Duration::from_millis(1500));
    let rows_of_text = restored.0 + 8;
    let from = s.log.len();
    let corner = (r.frame.right() - 1, r.frame.bottom() - 1);
    ds.move_to(s, corner.0, corner.1)?;
    ds.button(s, true)?;
    ds.move_to(s, r.frame.x + 8, r.frame.y + 8)?;
    ds.button(s, false)?;
    let n = ds.d().window_titled("Terminal").ok_or("Terminal is gone")?;
    let (ncols, nrows) = ds.m.terminal_grid().ok_or("no terminal grid in the model")?;
    s.wait_for(
        from,
        &[
            line_of(&format!("sized 'Terminal' by its frame to {}x{}", n.frame.w, n.frame.h)),
            text(&format!("sovereign-terminal: resized to {ncols}x{nrows} cells")),
        ],
        STEP,
        "a drag on the terminal's corner",
    )?;
    let small = text_rows(&s.log.since(from), (ncols, nrows)).ok_or("no row counts in the terminal's resize line")?;
    if small.1 == 0 {
        return Err(format!("shrunk to {ncols}x{nrows} cells, the terminal kept nothing in its scrollback"));
    }
    ds.expect_screen(s, "terminal-shrunk")?;
    let from = s.log.len();
    ds.chord(s, &["meta_l", "up"], &[keys::LEFTMETA, keys::UP])?;
    let t = ds.d().window_titled("Terminal").ok_or("Terminal is gone")?;
    if !t.maximized || t.frame != area {
        return Err(format!("Super+Up did not maximize the shrunk terminal in the model: {:?}", t.frame));
    }
    s.wait_for(
        from,
        &[line_of("maximized 'Terminal'"), text(&format!("sovereign-terminal: resized to {mcols}x{mrows} cells"))],
        STEP,
        "Super+Up on the shrunk terminal",
    )?;
    let big = text_rows(&s.log.since(from), (mcols, mrows)).ok_or("no row counts in the terminal's resize line")?;
    if big != (rows_of_text, 0) {
        return Err(format!(
            "maximized after the shrink, the terminal shows {} rows of text and keeps {} in its scrollback; \
             {rows_of_text} rows were written and all fit: the resize lost rows",
            big.0, big.1
        ));
    }
    ds.expect_screen(s, "terminal-maximized-again")?;
    println!(
        "xtask: smoke  terminal: shrunk to {ncols}x{nrows} cells ({} rows in the scrollback), maximized: all {rows_of_text} rows back",
        small.1
    );

    println!("xtask: smoke  terminal: /bin/sh -c 'sleep 600'");
    ds.type_text(s, "/bin/sh -c 'sleep 600'\n")?;
    // It starts two processes: give the guest time to run them before the
    // window closes.
    std::thread::sleep(Duration::from_millis(4000));

    // Its close button: the terminal ends the program's whole session.
    let from = s.log.len();
    ds.click_on(s, t.close)?;
    let ended = format!("sovereign-terminal: window closed: ended session {pid} (");
    s.wait_for(from, &[text(&ended), line_of("closed 'Terminal'")], STEP, "close the terminal")?;
    let log = s.log.since(from);
    let rest = log.split_once(ended.as_str()).map(|(_, r)| r).unwrap_or_default();
    let signals: usize = rest.split(' ').next().and_then(|n| n.parse().ok()).unwrap_or(0);
    if signals < 2 {
        return Err(format!("closing the terminal signalled {signals} process(es); its shell and `sh -c` are two"));
    }
    println!("xtask: smoke  terminal closed: session {pid} ended ({signals} signals, no SIGHUP needed)");
    ds.expect_screen(s, "terminal-closed")?;
    Ok(sizes)
}

/// The rows of text a terminal showed and kept in its scrollback when it
/// last took the grid `cols` x `rows`, from its log line (`resized to CxR
/// cells (S rows of text shown, K in the scrollback)`).
fn text_rows(log: &str, (cols, rows): (usize, usize)) -> Option<(usize, usize)> {
    let head = format!("sovereign-terminal: resized to {cols}x{rows} cells (");
    let rest = log.rsplit_once(head.as_str())?.1;
    let (shown, rest) = rest.split_once(" rows of text shown, ")?;
    let (kept, _) = rest.split_once(" in the scrollback)")?;
    Some((shown.parse().ok()?, kept.parse().ok()?))
}

/// Sovereign Browser from the Apps menu: its start page, then the test
/// page typed into the address bar and fetched over plain HTTP through
/// `gabriel-net-angel` on the virtio NIC (`web-serve`). Both screens must
/// show the frames the pinned binary renders on the host; then its close
/// button ends it.
fn browser_steps(s: &mut Smoke, ds: &mut Session) -> Result {
    let screen = ds.d().size();
    let screen = (screen.0 as u32, screen.1 as u32);
    let start = web::render(screen, &["sovereign:start".into()])?;
    let typed = web::plain_address();
    let test = web::render(screen, &["sovereign:start".into(), typed.clone()])?;
    println!(
        "xtask: smoke  browser references from the pinned binary: start {}, {typed} {} ({:?})",
        &start.sha256[..16],
        &test.sha256[..16],
        test.title
    );
    ds.m.browser_starts_with(start);
    let from = s.log.len();
    from_menu(s, ds, "Browser")?;
    let w = ds.d().window_titled(web::TITLE).ok_or("the browser did not open in the model")?;
    if !w.focused {
        return Err("the browser window does not have the keyboard".into());
    }
    s.wait_for(
        from,
        &[
            line_of("launch 'Browser'"),
            text("sovereign-shell: started /bin/sovereign-browser (pid "),
            text(&format!(
                "sovereign-browser: connected: {}x{}, window {}x{}, engine servo",
                screen.0, screen.1, w.content.w, w.content.h
            )),
            line_of(&format!("opened '{}' at {},{}", web::TITLE, w.frame.x, w.frame.y)),
            text("sovereign-browser: shown sovereign:start ("),
        ],
        Duration::from_secs(90),
        "Sovereign Browser from the Apps menu",
    )?;
    // The pointer rests on the title bar (the compositor's), off the page.
    ds.move_to(s, w.title.x + w.title.w / 2, w.title.y + w.title.h / 2)?;
    ds.expect_screen(s, "browser-start")?;

    browser_load(s, ds, &typed, &test)?;
    let title = browser_m4_steps(s, ds, screen, &typed)?;
    let close = ds.d().window_titled(&title).ok_or("the browser window is gone from the model")?.close;
    let from = s.log.len();
    ds.click_on(s, close)?;
    s.wait_for(
        from,
        &[text("sovereign-browser: window closed"), line_of(&format!("closed '{title}'"))],
        STEP,
        "close the browser",
    )?;
    ds.expect_screen(s, "browser-closed")?;
    Ok(())
}

/// The test page typed into the address bar and fetched over plain HTTP
/// through the net angel; returns the window's title.
fn browser_load(s: &mut Smoke, ds: &mut Session, typed: &str, test: &web::Shot) -> Result<String> {
    // Ctrl+L, the address, Enter: Servo fetches it through the net angel. Ctrl+L
    // puts the caret after the shown address (it selects nothing), so
    // Backspace clears it first.
    let from = s.log.len();
    let shown = "sovereign:start";
    println!("xtask: smoke  browser: Ctrl+L, {} x Backspace, {typed} Enter", shown.len());
    // KEY_L = 38 (Linux input codes).
    ds.chord(s, &["ctrl", "l"], &[keys::LEFTCTRL, 38])?;
    for _ in 0..shown.len() {
        ds.chord(s, &["backspace"], &[keys::BACKSPACE])?;
    }
    ds.type_text(s, &format!("{typed}\n"))?;
    let url = format!("http://{typed}");
    s.wait_for(
        from,
        &[
            text(&format!("sovereign-browser: load {url}")),
            // The browser's own filter: the page's ad pixel never leaves.
            text("sovereign-browser: blocked ads.doubleclick.net: ad/tracker blocklist (doubleclick.net)"),
            // The loopback rule: a web page cannot load from this machine.
            text("sovereign-browser: blocked 127.0.0.1: loopback: a web page cannot load from this machine"),
            text(&format!("sovereign-browser: shown {url} (")),
        ],
        Duration::from_secs(60),
        "the test page over the network",
    )?;
    ds.m.browser_show(test)?;
    ds.expect_screen(s, "browser-test")?;
    Ok(if test.title.is_empty() { web::TITLE.to_string() } else { test.title.clone() })
}

/// A program opens an address the way `claude auth login` will: a
/// terminal runs the virtue-compat tree's `xdg-open`, which asks the shell
/// (`app.session.open_url`, answered only for that program); no browser
/// serves `app.browser.open` now, so the shell starts
/// `sovereign-browser --open URL`, whose window must show the frame the
/// pinned binary renders on the host for that address. Then the browser
/// and the terminal close.
fn xdg_open_steps(s: &mut Smoke, ds: &mut Session) -> Result {
    let screen = ds.d().size();
    let url = format!("http://{}", web::plain_address());
    let opened = web::render((screen.0 as u32, screen.1 as u32), std::slice::from_ref(&url))?;
    let from = s.log.len();
    from_menu(s, ds, "Terminal")?;
    let t = ds.d().window_titled("Terminal").ok_or("Terminal did not open in the model")?;
    s.wait_for(
        from,
        &[
            line_of("launch 'Terminal'"),
            text("sovereign-terminal: started /bin/sovereign-sh (pid "),
            line_of(&format!("opened 'Terminal' at {},{}", t.frame.x, t.frame.y)),
        ],
        STEP,
        "Terminal from the Apps menu",
    )?;
    let xdg = sovereign_bridge::session::OPEN_URL_CALLER;
    println!("xtask: smoke  terminal: {xdg} {url}");
    let from = s.log.len();
    ds.type_text(s, &format!("{xdg} {url}\n"))?;
    let intent = sovereign_bridge::session::OPEN_URL;
    s.wait_for(
        from,
        &[
            text(&format!("sovereign-shell: {intent} for sovereign-sh (pid ")),
            text(") via xdg-open (pid "),
            text(&format!("; starting Sovereign Browser with {url}")),
            text("sovereign-shell: started /bin/sovereign-browser (pid "),
            text(&format!("sovereign-browser: shown {url} (")),
        ],
        Duration::from_secs(90),
        "xdg-open through the shell to a new browser",
    )?;
    ds.m.browser_for_program(&opened)?;
    let title = if opened.title.is_empty() { web::TITLE.to_string() } else { opened.title.clone() };
    let w = ds.d().window_titled(&title).ok_or("the browser did not open in the model")?;
    // A window opens under the browser's name and takes the page's title later.
    s.wait_for(
        from,
        &[line_of(&format!("opened '{}' at {},{}", web::TITLE, w.frame.x, w.frame.y))],
        STEP,
        "its window",
    )?;
    ds.move_to(s, w.title.x + w.title.w / 2, w.title.y + w.title.h / 2)?;
    ds.expect_screen(s, "xdg-open-browser")?;
    let w = side_by_side_steps(s, ds, &title, &url)?;
    let from = s.log.len();
    ds.click_on(s, w.close)?;
    s.wait_for(
        from,
        &[text("sovereign-browser: window closed"), shell_browser_ended(), line_of(&format!("closed '{title}'"))],
        STEP,
        "close the browser",
    )?;
    tui_steps(s, ds)?;
    osc8_steps(s, ds, &url, &opened)?;
    cli_mock_steps(s, ds)?;
    let from = s.log.len();
    ds.type_text(s, "exit 0\n")?;
    s.wait_for(
        from,
        &[text("ended: exit code 0; closing the window"), line_of("closed 'Terminal'")],
        STEP,
        "the terminal's shell exits",
    )?;
    ds.m.end_terminal()?;
    ds.expect_screen(s, "xdg-open-closed")?;
    println!("xtask: smoke  xdg-open: the shell started Sovereign Browser with the address (app.session.open_url)");
    Ok(())
}

/// A program's `OSC 8` hyperlink, clicked in the terminal: the
/// terminal runs `xdg-open` with its address, the shell starts Sovereign
/// Browser with it (`app.session.open_url`), compared with a host render;
/// then the browser closes.
/// The Claude-Code-style session (`tui`, workstream D) in the focused
/// terminal: fetched from `web-serve` with `nettest`, printed by
/// coreutils' `cat`, which then waits on the keyboard (`-`), so the screen
/// holds the session's last frame; the window's pixels must be the model's
/// terminal fed the same bytes. Ctrl+D ends `cat`.
fn tui_steps(s: &mut Smoke, ds: &mut Session) -> Result {
    let bin = crate::compat::BIN;
    let file = "/tmp/tui.vt";
    let stream = crate::tui::stream();
    println!("xtask: smoke  terminal: a Claude-Code-style session ({} bytes) printed and compared", stream.len());
    let from = s.log.len();
    ds.type_text(
        s,
        &format!(
            "nettest http {} {} {} --out {file} && {bin}/cat {file} -\n",
            crate::web_serve::ADDR,
            crate::web_serve::PORT,
            crate::tui::PATH
        ),
    )?;
    // The session's last write is an OSC 52 marker (the compositor logs it).
    s.wait_for(
        from,
        &[text(&format!("clipboard: {} bytes from '", crate::tui::MARKER.len()))],
        Duration::from_secs(60),
        "the session printed (its clipboard marker)",
    )?;
    ds.m.terminal_output(&stream)?;
    let t = ds.d().window_titled(sovereign_terminal::TITLE).ok_or("Terminal is gone (its title?)")?;
    ds.expect_screen_with(s, "tui-session", &[t.content])?;
    // Ctrl+D: `cat` reads the end of its input and the shell's prompt is back.
    ds.chord(s, &["ctrl", "d"], &[keys::LEFTCTRL, 32])?;
    println!("xtask: smoke  terminal: the session's last frame matches the model's terminal pixel for pixel");
    Ok(())
}

fn osc8_steps(s: &mut Smoke, ds: &mut Session, url: &str, opened: &web::Shot) -> Result {
    // coreutils' printf (on every image) clears the screen and prints the
    // link at the top left, then writes a marker to the clipboard (OSC 52):
    // the compositor logs that, so the click waits until the link is on the
    // screen (the long line takes the guest a while to type).
    let printf = "/usr/lib/virtue-compat/bin/printf";
    let label = "open-the-link";
    let marker = "osc8-ready";
    println!("xtask: smoke  terminal: {printf} an OSC 8 link to {url}; a click on it");
    let from = s.log.len();
    ds.type_text(
        s,
        &format!(
            "{printf} '\\033[2J\\033[H\\033]8;;{url}\\007{label}\\033]8;;\\007\\n\\033]52;c;{}\\007'\n",
            crate::compat::base64(marker.as_bytes())
        ),
    )?;
    s.wait_for(
        from,
        &[line_of(&format!("clipboard: {} bytes from 'Terminal'", marker.len()))],
        Duration::from_secs(30),
        "the link printed (its clipboard marker)",
    )?;
    let t = ds.d().window_titled("Terminal").ok_or("Terminal is gone")?;
    let (x, y, w, h) = ds.m.terminal().and_then(|t| t.cell_rect(label.len() / 2, 0)).ok_or("no terminal grid")?;
    ds.move_to(s, t.content.x + x + w / 2, t.content.y + y + h / 2)?;
    let from = s.log.len();
    ds.click_here(s)?;
    let intent = sovereign_bridge::session::OPEN_URL;
    s.wait_for(
        from,
        &[
            text(&format!("sovereign-terminal: click on a link: opening {url}")),
            text(&format!("sovereign-terminal: started {} (pid ", sovereign_bridge::session::OPEN_URL_CALLER)),
            text(&format!("sovereign-shell: {intent} for sovereign-termi (pid ")),
            text(&format!("; starting Sovereign Browser with {url}")),
            text(&format!("sovereign-browser: shown {url} (")),
        ],
        Duration::from_secs(90),
        "a click on an OSC 8 link to a new browser",
    )?;
    ds.m.browser_for_program(opened)?;
    let title = if opened.title.is_empty() { web::TITLE.to_string() } else { opened.title.clone() };
    let w = ds.d().window_titled(&title).ok_or("the browser did not open in the model")?;
    s.wait_for(
        from,
        &[line_of(&format!("opened '{}' at {},{}", web::TITLE, w.frame.x, w.frame.y))],
        STEP,
        "its window",
    )?;
    ds.move_to(s, w.title.x + w.title.w / 2, w.title.y + w.title.h / 2)?;
    ds.expect_screen(s, "osc8-browser")?;
    let from = s.log.len();
    ds.click_on(s, w.close)?;
    s.wait_for(
        from,
        &[text("sovereign-browser: window closed"), shell_browser_ended(), line_of(&format!("closed '{title}'"))],
        STEP,
        "close the browser",
    )?;
    println!("xtask: smoke  OSC 8: a clicked link opened Sovereign Browser through xdg-open and the shell");
    Ok(())
}

/// The stand-in CLI's sign-in (workstream H; `crates/compat-cli-mock`,
/// TEST-ONLY), as `claude auth login` does it: fetched from `web-serve`
/// into `/tmp`, run in the terminal with the smoke test's fixed port,
/// `state` and verifier. It listens on the kernel's loopback and runs
/// `xdg-open`; the shell starts Sovereign Browser on the consent page
/// (compared with a host render); a click on Authorize sends the browser
/// to `http://localhost:P/callback`, which the net angel relays to the
/// kernel's loopback; the client checks the `state`, exchanges the code
/// with `tls-serve` (an `AF_INET` socket through the net angel as the
/// provider, TLS 1.3 against the TEST-ONLY CA in `SSL_CERT_FILE`), saves
/// the credentials and draws its banner (no clipboard marker: the browser
/// has the keyboard then, and wire v4 sets the clipboard only for the
/// focused window). The browser, on the page the client answered, closes;
/// the console later checks the token in the credentials file.
fn cli_mock_steps(s: &mut Smoke, ds: &mut Session) -> Result {
    use crate::oauth_serve::{Choice, SMOKE_PORT, SMOKE_STATE, SMOKE_VERIFIER};
    let d = ds.d().size();
    let screen = (d.0 as u32, d.1 as u32);
    let login = compat_cli_mock::Login::new(SMOKE_PORT, SMOKE_STATE.into(), SMOKE_VERIFIER.into())?;
    let consent_url = login.authorize_url(compat_cli_mock::AUTHORIZE);
    let consent = web::render(screen, std::slice::from_ref(&consent_url))?;
    let (px, py) = Choice::Authorize.point();
    let clicked = web::render(screen, &[consent_url.clone(), format!("@click={px},{py}")])?;
    let (cx, cy) = clicked.clicked("clicked the page at ").ok_or("the host run logged no click on Authorize")?;
    let program = format!("/tmp/{}", crate::user::CLI_MOCK);
    let ca_dir = "/tmp/cli-mock-ca";
    println!("xtask: smoke  terminal: the stand-in CLI signs in through the browser and the kernel's loopback");
    let from = s.log.len();
    // Two short lines (the first all lower case): `--smoke` is the fixed
    // port, state and verifier.
    ds.type_text(
        s,
        &format!(
            "nettest http {} {} {} --out {program} && {}/chmod 755 {program} && nettest test-ca {ca_dir} {}\n",
            web_serve::ADDR,
            web_serve::PORT,
            web_serve::CLI_MOCK_PATH,
            crate::compat::BIN,
            crate::tls_serve::ADDR,
        ),
    )?;
    ds.type_text(s, &format!("SSL_CERT_FILE={ca_dir}/ca.pem {program} login --smoke\n"))?;
    let authorize = format!("http://{}{}", web_serve::ADDR, crate::oauth_serve::AUTHORIZE_PATH);
    let intent = sovereign_bridge::session::OPEN_URL;
    s.wait_for(
        from,
        &[
            text(&format!("sovereign-shell: {intent} for {} (pid ", crate::user::CLI_MOCK)),
            text(&format!("; starting Sovereign Browser with {authorize}?...")),
            text(&format!("sovereign-browser: shown {authorize}?... (")),
        ],
        Duration::from_secs(120),
        "the stand-in CLI's xdg-open to a new browser on the consent page",
    )?;
    ds.m.browser_for_program(&consent)?;
    let title = consent.window_title();
    let w = ds.d().window_titled(&title).ok_or("the consent page's window is not in the model")?;
    s.wait_for(
        from,
        &[line_of(&format!("opened '{}' at {},{}", web::TITLE, w.frame.x, w.frame.y))],
        STEP,
        "its window",
    )?;
    ds.move_to(s, w.title.x + w.title.w / 2, w.title.y + w.title.h / 2)?;
    ds.expect_screen(s, "cli-mock-consent")?;
    let from = s.log.len();
    ds.move_to(s, w.content.x + cx, w.content.y + cy)?;
    ds.click_here(s)?;
    s.wait_for(
        from,
        &[
            text(&format!("sovereign-browser: shown http://localhost:{SMOKE_PORT}/callback?... (")),
            text("gabriel-net-angel: relayed sovereign-browser (pid "),
            text(&format!(") to the kernel's loopback 127.0.0.1:{SMOKE_PORT}")),
        ],
        Duration::from_secs(90),
        "Authorize: the redirect relayed to the CLI on loopback, which answered the browser",
    )?;
    // The page the client answered is the guest's alone (the host's
    // stand-in has no CLI listening): the browser closes without a compare.
    let from = s.log.len();
    ds.click_on(s, w.close)?;
    s.wait_for(
        from,
        &[
            text("sovereign-browser: window closed"),
            shell_browser_ended(),
            text(&format!("closed '{}", compat_cli_mock::SIGNED_IN)),
        ],
        STEP,
        "close the browser",
    )?;
    println!(
        "xtask: smoke  stand-in CLI: xdg-open, consent page, redirect over the kernel's loopback, token over AF_INET + TLS 1.3"
    );
    Ok(())
}

/// Browser and terminal side by side: Super+Right snaps the browser to
/// the right half (it repaints at the half's size, compared with a host
/// render at that size), a click on its title bar gives the terminal the
/// keyboard and Super+Left snaps it to the left half; the two fill the
/// work area without overlapping. Returns the browser's window.
fn side_by_side_steps(
    s: &mut Smoke,
    ds: &mut Session,
    title: &str,
    url: &str,
) -> Result<sovereign_compositor::desktop::WindowInfo> {
    let d = ds.d().size();
    let screen = (d.0 as u32, d.1 as u32);
    let area = ds.d().work_area();
    let from = s.log.len();
    ds.chord(s, &["meta_l", "right"], &[keys::LEFTMETA, keys::RIGHT])?;
    let (bw, bh) = ds.m.browser_configured()?.ok_or("the model did not configure the browser")?;
    s.wait_for(
        from,
        &[text(&format!("snapped '{title}' right at ")), text(&format!("sovereign-browser: resized to {bw}x{bh}"))],
        STEP,
        "Super+Right on the browser",
    )?;
    let half = web::render(screen, &[url.to_string(), format!("@size={bw}x{bh}")])?;
    ds.m.browser_show(&half)?;
    let b = ds.d().window_titled(title).ok_or("the browser window is gone from the model")?;
    if b.snapped != Some(Half::Right) || (b.content.w as u32, b.content.h as u32) != (bw, bh) {
        return Err(format!("the model's browser is not snapped right at {bw}x{bh}: {b:?}"));
    }
    s.wait_for(
        from,
        &[line_of(&format!("resized '{title}' to {bw}x{bh} at {},{}", b.frame.x, b.frame.y))],
        STEP,
        "the browser at the right half's size",
    )?;

    // A click on the left end of the terminal's title bar (the browser
    // covers only the right half) gives it the keyboard.
    let t = ds.d().window_titled("Terminal").ok_or("Terminal is gone")?;
    let at = (t.title.x + 8, t.title.y + t.title.h / 2);
    if at.0 >= b.frame.x {
        return Err(format!("the terminal's title bar {:?} lies under the snapped browser {:?}", t.title, b.frame));
    }
    let from = s.log.len();
    ds.move_to(s, at.0, at.1)?;
    ds.click_here(s)?;
    if !ds.d().window_titled("Terminal").is_some_and(|t| t.focused) {
        return Err("a click on its title bar did not focus the terminal in the model".into());
    }
    s.wait_for(from, &[line_of("focus 'Terminal'")], STEP, "a click on the terminal's title bar")?;
    let from = s.log.len();
    ds.chord(s, &["meta_l", "left"], &[keys::LEFTMETA, keys::LEFT])?;
    let t = ds.d().window_titled("Terminal").ok_or("Terminal is gone")?;
    let (cols, rows) = ds.m.terminal_grid().ok_or("no terminal grid in the model")?;
    s.wait_for(
        from,
        &[
            line_of(&format!("snapped 'Terminal' left at {},{}", area.x, area.y)),
            line_of(&format!("resized 'Terminal' to {}x{} at {},{}", t.content.w, t.content.h, area.x, area.y)),
            text(&format!("sovereign-terminal: resized to {cols}x{rows} cells")),
        ],
        STEP,
        "Super+Left on the terminal",
    )?;
    let b = ds.d().window_titled(title).ok_or("the browser window is gone from the model")?;
    let tiled = t.snapped == Some(Half::Left)
        && t.frame.x == area.x
        && t.frame.right() <= b.frame.x
        && b.frame.right() == area.right()
        && (t.frame.y, t.frame.h, b.frame.y, b.frame.h) == (area.y, area.h, area.y, area.h);
    if !tiled {
        return Err(format!(
            "the model's terminal {:?} and browser {:?} do not tile the work area {area:?}",
            t.frame, b.frame
        ));
    }
    // The pointer on the browser's title bar (the compositor's), off the page.
    ds.move_to(s, b.title.x + b.title.w / 2, b.title.y + b.title.h / 2)?;
    ds.expect_screen(s, "side-by-side")?;
    println!(
        "xtask: smoke  side by side: terminal {}x{} ({cols}x{rows} cells) left, browser {bw}x{bh} right, as on the host",
        t.frame.w, t.frame.h
    );
    Ok(b)
}

/// Linux key codes the click test presses.
mod bkeys {
    pub const L: u16 = 38;
    pub const W: u16 = 17;
}

/// Sovereign Browser's clicks, new windows, tabs and window sizes, each
/// screen compared with a host render of the same steps (`web-serve`'s
/// click page; the pointer goes where the host run's log says it
/// clicked):
///
/// 1. a `target="_blank"` link opens tab 2 after its opener;
/// 2. the tab's × closes it;
/// 3. a `window.open` popup (as a sign-in page opens) opens tab 2 with
///    `window.opener` kept: it posts back and the opener's title changes;
/// 4. Ctrl+W closes it;
/// 5. an ordinary link navigates;
/// 6. the compositor's maximize button maximizes the window and the
///    browser repaints at the new size; restore; a drag on the right edge
///    narrows it;
/// 7. Ctrl+W on the last tab closes the window.
fn browser_click_steps(s: &mut Smoke, ds: &mut Session) -> Result {
    use web_serve::ClickTarget;
    let d = ds.d().size();
    let screen = (d.0 as u32, d.1 as u32);
    let mut steps = vec!["sovereign:start".to_string()];
    let start = web::render(screen, &steps)?;
    let mut render = |step: String| -> Result<web::Shot> {
        steps.push(step);
        web::render(screen, &steps)
    };
    let at = |t: ClickTarget| format!("@click={},{}", t.point().0, t.point().1);
    let typed = web::click_address();
    let url = |path: &str| format!("http://{}{path}", web_serve::ADDR);
    ds.m.browser_starts_with(start);
    let from = s.log.len();
    from_menu(s, ds, "Browser")?;
    s.wait_for(
        from,
        &[line_of("launch 'Browser'"), text("sovereign-browser: shown sovereign:start (")],
        Duration::from_secs(90),
        "Sovereign Browser from the Apps menu again",
    )?;

    // The click page.
    let page = render(typed.clone())?;
    let from = s.log.len();
    ds.chord(s, &["ctrl", "l"], &[keys::LEFTCTRL, bkeys::L])?;
    for _ in 0.."sovereign:start".len() {
        ds.chord(s, &["backspace"], &[keys::BACKSPACE])?;
    }
    ds.type_text(s, &format!("{typed}\n"))?;
    s.wait_for(
        from,
        &[text(&format!("sovereign-browser: shown {} (", url(web_serve::CLICK_PATH)))],
        Duration::from_secs(60),
        "the click page",
    )?;
    ds.m.browser_show(&page)?;
    let title = page.window_title();
    let w = ds.d().window_titled(&title).ok_or("the click page's window is not in the model")?;
    ds.move_to(s, w.title.x + w.title.w / 2, w.title.y + w.title.h / 2)?;
    ds.expect_screen(s, "click-page")?;
    let content = w.content;
    let on_page = |shot: &web::Shot, what: &str| -> Result<(i32, i32)> {
        let (x, y) = shot.clicked(what).ok_or_else(|| format!("the host run logged no {what:?}"))?;
        Ok((content.x + x, content.y + y))
    };

    // 1. target="_blank": tab 2, after its opener.
    let blank = render(at(ClickTarget::Blank))?;
    let (x, y) = on_page(&blank, "clicked the page at ")?;
    let from = s.log.len();
    ds.move_to(s, x, y)?;
    ds.click_here(s)?;
    s.wait_for(
        from,
        &[
            text("sovereign-browser: tab 2 opened by tab 1"),
            text(&format!("sovereign-browser: shown {} (", url("/blank.html"))),
        ],
        Duration::from_secs(60),
        "a target=_blank link opens a tab",
    )?;
    ds.m.browser_show(&blank)?;
    ds.expect_screen(s, "click-blank")?;

    // 2. Its ×.
    let closed = render("@close=2".into())?;
    let (x, y) = on_page(&closed, "clicked the close button of tab 2")?;
    let from = s.log.len();
    ds.move_to(s, x, y)?;
    ds.click_here(s)?;
    s.wait_for(from, &[text("sovereign-browser: tab 2 closed")], STEP, "the tab's close button")?;
    ds.m.browser_show(&closed)?;
    ds.expect_screen(s, "click-tab-closed")?;

    // 3. window.open: a tab with window.opener.
    let popup = render(at(ClickTarget::Popup))?;
    if popup.title != "Popup: window.opener kept - Sovereign Browser" {
        return Err(format!("the host run's popup: {:?}", popup.title));
    }
    let (x, y) = on_page(&popup, "clicked the page at ")?;
    let from = s.log.len();
    ds.move_to(s, x, y)?;
    ds.click_here(s)?;
    s.wait_for(
        from,
        &[
            text("sovereign-browser: tab 2 opened by tab 1"),
            text(&format!("sovereign-browser: shown {} (", url("/popup.html"))),
        ],
        Duration::from_secs(60),
        "a window.open popup opens a tab",
    )?;
    if s.log.since(from).contains("blocked a popup") {
        return Err("the browser blocked a popup the person clicked for".into());
    }
    ds.m.browser_show(&popup)?;
    ds.expect_screen(s, "click-popup")?;

    // 4. Ctrl+W closes it; tab 1 shows the popup's message.
    let back = render("@ctrl=w".into())?;
    if back.title != "Click test: the popup reported back - Sovereign Browser" {
        return Err(format!("the host run's opener after the popup: {:?}", back.title));
    }
    let from = s.log.len();
    ds.chord(s, &["ctrl", "w"], &[keys::LEFTCTRL, bkeys::W])?;
    s.wait_for(from, &[text("sovereign-browser: tab 2 closed")], STEP, "Ctrl+W")?;
    ds.m.browser_show(&back)?;
    ds.expect_screen(s, "click-opener")?;

    // 5. An ordinary link.
    let link = render(at(ClickTarget::Link))?;
    let (x, y) = on_page(&link, "clicked the page at ")?;
    let from = s.log.len();
    ds.move_to(s, x, y)?;
    ds.click_here(s)?;
    s.wait_for(
        from,
        &[text(&format!("sovereign-browser: shown {} (", url("/clicked.html")))],
        Duration::from_secs(60),
        "an ordinary link",
    )?;
    // In the same tab: the page was not left believing Ctrl is down after
    // Ctrl+W (that made every click a Ctrl+click on the 9800X3D).
    if s.log.since(from).contains("opened by tab")
        || link.log.iter().filter(|l| l.contains("opened by tab")).count() != 2
    {
        return Err("the ordinary link opened a tab (a Ctrl+click after a shortcut)".into());
    }
    ds.m.browser_show(&link)?;
    ds.expect_screen(s, "click-link")?;
    println!(
        "xtask: smoke  browser clicks: an ordinary link, a target=_blank link and a window.open popup (window.opener kept) opened as on the host, a tab closed by its button and by Ctrl+W"
    );

    // 6. Maximize, restore, a drag on the right edge.
    let title = link.window_title();
    let w = ds.d().window_titled(&title).ok_or("the browser window is gone from the model")?;
    let (normal_w, normal_h) = (w.content.w as u32, w.content.h as u32);
    let from = s.log.len();
    ds.click_on(s, w.maximize)?;
    let (mw, mh) = ds.m.browser_configured()?.ok_or("the model did not configure the browser")?;
    s.wait_for(
        from,
        &[line_of(&format!("maximized '{title}'")), text(&format!("sovereign-browser: resized to {mw}x{mh}"))],
        STEP,
        "the maximize button",
    )?;
    let max = render(format!("@size={mw}x{mh}"))?;
    ds.m.browser_show(&max)?;
    // Off the page (on the compositor's title bar): no hover anywhere.
    let w = ds.d().window_titled(&title).ok_or("the browser window is gone from the model")?;
    if !w.maximized {
        return Err("the model's browser is not maximized".into());
    }
    ds.move_to(s, w.title.x + w.title.w / 2, w.title.y + w.title.h / 2)?;
    ds.expect_screen(s, "browser-maximized")?;

    let from = s.log.len();
    ds.click_on(s, w.maximize)?;
    if ds.m.browser_configured()? != Some((normal_w, normal_h)) {
        return Err(format!(
            "the model restored the browser to {:?}, not {normal_w}x{normal_h}",
            ds.m.browser_configured()?
        ));
    }
    s.wait_for(
        from,
        &[
            line_of(&format!("restored '{title}' from maximized")),
            text(&format!("sovereign-browser: resized to {normal_w}x{normal_h}")),
        ],
        STEP,
        "the restore button",
    )?;
    let restored = render(format!("@size={normal_w}x{normal_h}"))?;
    ds.m.browser_show(&restored)?;
    let w = ds.d().window_titled(&title).ok_or("the browser window is gone from the model")?;
    ds.move_to(s, w.title.x + w.title.w / 2, w.title.y + w.title.h / 2)?;
    ds.expect_screen(s, "browser-restored")?;

    let edge = (w.frame.right() - 1, w.frame.y + w.frame.h / 2);
    let from = s.log.len();
    ds.move_to(s, edge.0, edge.1)?;
    ds.button(s, true)?;
    ds.move_to(s, edge.0 - 160, edge.1)?;
    ds.button(s, false)?;
    // The window keeps its frame (a goal outline shows the new one) until
    // the browser commits the size the compositor asked for.
    let (nw, nh) = ds.m.browser_configured()?.ok_or("the model did not configure the browser")?;
    if (nw, nh) != (normal_w - 160, normal_h) {
        return Err(format!("the model's drag sized the browser to {nw}x{nh}"));
    }
    s.wait_for(
        from,
        &[
            line_of(&format!("sized '{title}' by its frame to {}x", w.frame.w - 160)),
            text(&format!("sovereign-browser: resized to {nw}x{nh}")),
        ],
        STEP,
        "a drag on the right edge",
    )?;
    let narrow = render(format!("@size={nw}x{nh}"))?;
    ds.m.browser_show(&narrow)?;
    let w = ds.d().window_titled(&title).ok_or("the browser window is gone from the model")?;
    if (w.content.w as u32, w.content.h as u32) != (nw, nh) {
        return Err(format!("the model's browser window is {}x{} after its commit", w.content.w, w.content.h));
    }
    ds.expect_screen(s, "browser-narrowed")?;
    println!(
        "xtask: smoke  browser window: maximized to {mw}x{mh}, restored to {normal_w}x{normal_h}, narrowed by its edge to {nw}x{nh}, each repainted as on the host"
    );

    // 7. Ctrl+W on the last tab closes the window.
    let from = s.log.len();
    ds.chord(s, &["ctrl", "w"], &[keys::LEFTCTRL, bkeys::W])?;
    s.wait_for(
        from,
        &[
            text("sovereign-browser: closing the window: the last tab was closed"),
            line_of(&format!("closed '{title}'")),
        ],
        STEP,
        "Ctrl+W on the last tab",
    )?;
    ds.m.browser_close()?;
    ds.expect_screen(s, "browser-click-closed")?;
    Ok(())
}

/// The address typed to stand for a command-line program's sign-in
/// redirect (`claude auth login` listens on loopback for it).
const SIGNIN_REDIRECT: &str = "127.0.0.1:8085/?state=smoke&code=x";

/// Phase 4 milestone 4 in the browser, after the test page loaded:
///
/// 1. The assistant's bridge: in the Quick Box, a question makes
///    `sovereign-ai` read the page (`browser_read` over
///    `app.ai.browser.read`, Tier 1, a Scout; the page comes back marked
///    untrusted) and ask to open it again in a new tab (`browser_open`,
///    Tier 2, a Watcher, at Michael's gate); Enter approves and the
///    browser opens tab 2. The approval and the answer are compared with
///    the model, the browser with a host render of the same steps.
/// 2. The System Health deck: Shift+Tab twice; the compositor logs the
///    live Kingdom (init's record, the index's Scribe pass, the workers).
/// 3. Ctrl+Shift+2 splits the window into two panes.
/// 4. A loopback sign-in redirect typed into an ordinary tab (not one
///    Sovereign AI opened for its own sign-in) is not captured: it loads as
///    a top-level navigation, as `claude`'s redirect will, and fails with
///    the kernel's answer: the net angel relays it to the kernel's
///    loopback, where nothing listens on that port; its query never logged.
///
/// Returns the window title.
fn browser_m4_steps(s: &mut Smoke, ds: &mut Session, screen: (u32, u32), typed: &str) -> Result<String> {
    let url = ai_mock::BROWSER_URL;
    let script = |more: &[&str]| -> Vec<String> {
        let mut v = vec!["sovereign:start".to_string(), typed.to_string(), format!("+{url}")];
        v.extend(more.iter().map(|m| m.to_string()));
        v
    };
    let tabs = web::render(screen, &script(&[]))?;
    let split = web::render(screen, &script(&["@panes=2"]))?;
    let loopback = web::render(screen, &script(&["@panes=2", SIGNIN_REDIRECT]))?;

    // 1. The assistant reads the page and, approved, opens it again.
    let from = s.log.len();
    ds.chord(s, &["ctrl", "spc"], &[keys::LEFTCTRL, keys::SPACE])?;
    s.wait_for(from, &[line_of("quick box opened (Ctrl+Space)")], STEP, "Ctrl+Space over the browser")?;
    println!("xtask: smoke  Quick Box: {:?}", ai_mock::BROWSER_QUESTION);
    ds.type_text(s, ai_mock::BROWSER_QUESTION)?;
    let from = s.log.len();
    quick_enter(s, ds, &AiRequest::Ask(ai_mock::BROWSER_QUESTION.into()))?;
    s.wait_for(
        from,
        &[
            text("sovereign-browser: tab 1 read by Sovereign AI ("),
            line_of("quick box: tool ran (tier 1, Scout)"),
            line_of("quick box: approval #2 (tier 2, Watcher) waits"),
        ],
        Duration::from_secs(60),
        "browser_read (Tier 1) and browser_open waiting at Michael's gate",
    )?;
    let tools = sovereign_ai::tools::Tools::new(&out_dir(), &out_dir());
    let plan = |name: &str, input: serde_json::Value| {
        tools.plan(&sovereign_ai::provider::ToolCall { id: "x".into(), name: name.into(), input, invalid: None })
    };
    let read = plan("browser_read", serde_json::json!({"tab": 0, "offset": 0}))?;
    let open = plan("browser_open", serde_json::json!({"url": url, "new_tab": true}))?;
    for e in [
        AiEvent::Tool { tier: read.tier, worker: read.worker, summary: read.summary.clone() },
        AiEvent::Text(ai_mock::BROWSER_INTRO.into()),
        AiEvent::Approval {
            id: 2,
            tier: open.tier,
            worker: open.worker,
            tool: "browser_open".into(),
            summary: open.summary.clone(),
            diff: open.diff.clone(),
        },
    ] {
        ds.m.ai(e)?;
    }
    ds.expect_screen(s, "ai-browser-approval")?;
    let from = s.log.len();
    println!("xtask: smoke  Quick Box: Enter approves #2 ({})", open.summary);
    quick_enter(s, ds, &AiRequest::Decide { id: 2, approve: true })?;
    s.wait_for(
        from,
        &[
            line_of("quick box: approval #2 approved"),
            text(&format!("sovereign-browser: Sovereign AI opens {url} in a new tab")),
            text("sovereign-browser: tab 2 opened"),
            text(&format!("sovereign-browser: shown {url} (")),
            line_of("quick box: tool ran (tier 2, Watcher)"),
            line_of(&format!("quick box: answer of {} characters", ai_mock::BROWSER_ANSWER.chars().count())),
        ],
        Duration::from_secs(90),
        "the approved open and the answer",
    )?;
    for e in [
        AiEvent::Tool { tier: open.tier, worker: open.worker, summary: format!("{} (approved)", open.summary) },
        AiEvent::Text(ai_mock::BROWSER_ANSWER.into()),
        AiEvent::Answer(ai_mock::BROWSER_ANSWER.into()),
    ] {
        ds.m.ai(e)?;
    }
    ds.m.browser_show(&tabs)?;
    ds.expect_screen(s, "ai-browser-answer")?;

    // 2. The System Health deck: the live Kingdom.
    let from = s.log.len();
    for _ in 0..2 {
        ds.chord(s, &["shift", "tab"], &[keys::LEFTSHIFT, keys::TAB])?;
    }
    s.wait_for(
        from,
        &[
            line_of("quick box: tab Accounts"),
            line_of("quick box: tab Health"),
            line_of(
                "health view: 3 spheres, 9 choirs, 4 archangels; angels: gabriel-net running, uriel-index running; \
                 index: answering; workers: Scout 2, Scribe 1, Sentinel 0, Watcher 1",
            ),
        ],
        STEP,
        "the System Health deck",
    )?;
    let sent = ds.m.take_ai_requests();
    if sent != [AiRequest::Accounts] {
        return Err(format!("the model's Accounts tab sent {sent:?}"));
    }
    println!("xtask: smoke  System Health deck: the Kingdom live from /run/angels/status and the index");
    let from = s.log.len();
    ds.chord(s, &["esc"], &[keys::ESC])?;
    s.wait_for(from, &[line_of("quick box closed")], STEP, "Esc")?;
    ds.expect_screen(s, "browser-tabs")?;
    for t in [ai_mock::BROWSER_QUESTION, ai_mock::BROWSER_INTRO, ai_mock::BROWSER_ANSWER] {
        if s.log.since(from).contains(t) {
            return Err(format!("{t:?} (Quick Box text) reached the log"));
        }
    }

    // 3. Two panes.
    let from = s.log.len();
    ds.chord(s, &["ctrl", "shift", "2"], &[keys::LEFTCTRL, keys::LEFTSHIFT, 3])?;
    s.wait_for(from, &[text("sovereign-browser: panes 2")], STEP, "Ctrl+Shift+2")?;
    ds.m.browser_show(&split)?;
    ds.expect_screen(s, "browser-split")?;

    // 4. A loopback redirect in an ordinary tab loads (top level) and
    // fails with the net angel's reason; nothing is captured.
    let from = s.log.len();
    ds.chord(s, &["ctrl", "l"], &[keys::LEFTCTRL, 38])?;
    for _ in 0..url.len() {
        ds.chord(s, &["backspace"], &[keys::BACKSPACE])?;
    }
    ds.type_text(s, &format!("{SIGNIN_REDIRECT}\n"))?;
    s.wait_for(
        from,
        &[
            text("sovereign-browser: load http://127.0.0.1:8085/?..."),
            text("sovereign-browser: shown http://127.0.0.1:8085/?... ("),
        ],
        Duration::from_secs(60),
        "a typed loopback redirect",
    )?;
    let seen = s.log.since(from);
    if seen.contains("state=smoke") || seen.contains("code=x") {
        return Err("the loopback redirect's query reached the log".into());
    }
    if seen.contains("captured a sign-in redirect") {
        return Err("a redirect in a tab Sovereign AI did not open was captured".into());
    }
    ds.m.browser_show(&loopback)?;
    ds.expect_screen(s, "browser-loopback")?;
    println!(
        "xtask: smoke  browser: the assistant read the page and opened a tab (approved), two panes, a loopback redirect loaded top level, relayed to the kernel's loopback and refused there: all matched host renders"
    );
    Ok(if loopback.title.is_empty() { web::TITLE.to_string() } else { loopback.title.clone() })
}

/// What `/find` looks for: in two of the demo home's files.
const FIND_QUERY: &str = "marmalade";

/// Key codes the file manager uses.
mod fkeys {
    pub const F5: u16 = 63;
    pub const DOWN: u16 = 108;
    pub const DELETE: u16 = 111;
}

/// The answer `/find QUERY` must give on the guest: the demo home indexed
/// here (the same files, so the same lines and hashes).
fn find_expected(query: &str) -> Result<String> {
    use sovereign_fs_ux::{demo, index::Index, intents, policy::Policy};
    let dir = out_dir().join("find-demo");
    let _ = std::fs::remove_dir_all(&dir);
    for (rel, text) in demo::all_files() {
        let p = dir.join(demo::HOME.trim_start_matches('/')).join(rel);
        std::fs::create_dir_all(p.parent().ok_or("no parent")?).map_err(|e| e.to_string())?;
        std::fs::write(&p, text).map_err(|e| format!("{}: {e}", p.display()))?;
    }
    let root = dir.to_string_lossy().into_owned();
    let mut ix = Index::new(Policy::for_root(&root));
    ix.scan();
    let (data, _) = intents::format_hits(&ix.search(query, sovereign_ai::engine::FIND_HITS as usize));
    let hits: Vec<_> = intents::parse_hits(&data)
        .into_iter()
        .map(|mut h| {
            h.path = h.path.trim_start_matches(&root).to_string();
            h
        })
        .collect();
    let _ = std::fs::remove_dir_all(&dir);
    if hits.len() != 2 {
        return Err(format!("/find {query}: {} demo hits, expected 2", hits.len()));
    }
    Ok(intents::find_answer(query, &hits, |_| true))
}

/// The file manager: Files from the Apps menu lists the demo home as the
/// reference does; F5 snapshots it (an AetherionFS directory snapshot); a
/// deleted file comes back with a rollback from the snapshot panel; a
/// terminal's `fstest open` asks for a file over `app.fs.open`, the dialog
/// chooses one and `fstest` gets the path (checked from the console).
fn files_steps(s: &mut Smoke, ds: &mut Session) -> Result {
    use sovereign_fs_ux::files::{Action as FilesAction, BROWSER};
    let from = s.log.len();
    // Files is launched from the keyboard alone (Super, Down, Enter).
    from_menu_keys(s, ds, "Files")?;
    let fw = ds.d().window_titled("Files").ok_or("Files did not open in the model")?;
    s.wait_for(
        from,
        &[
            line_of("launch 'Files'"),
            text("sovereign-files: files window at /home/user"),
            line_of(&format!("opened 'Files' at {},{}", fw.frame.x, fw.frame.y)),
        ],
        STEP,
        "Files from the Apps menu",
    )?;
    ds.expect_screen(s, "files")?;

    let from = s.log.len();
    println!("xtask: smoke  Files: F5 snapshots /home/user");
    ds.chord(s, &["f5"], &[fkeys::F5])?;
    s.wait_for(from, &[text("sovereign-files: snapshot #"), text(" of /home/user")], STEP, "F5 (snapshot)")?;
    ds.expect_screen(s, "files-snapshot")?;

    // Tab to the list, down to notes.txt (after the two folders), Delete,
    // Enter confirms.
    let from = s.log.len();
    ds.chord(s, &["tab"], &[keys::TAB])?;
    ds.chord(s, &["down"], &[fkeys::DOWN])?;
    ds.chord(s, &["down"], &[fkeys::DOWN])?;
    ds.chord(s, &["delete"], &[fkeys::DELETE])?;
    ds.expect_screen(s, "files-confirm")?;
    ds.chord(s, &["ret"], &[keys::ENTER])?;
    s.wait_for(from, &[text("sovereign-files: deleted notes.txt")], STEP, "delete notes.txt")?;
    ds.expect_screen(s, "files-deleted")?;

    // Tab to the snapshot panel; Enter, Enter rolls /home/user back.
    let from = s.log.len();
    ds.chord(s, &["tab"], &[keys::TAB])?;
    ds.chord(s, &["ret"], &[keys::ENTER])?;
    ds.chord(s, &["ret"], &[keys::ENTER])?;
    s.wait_for(from, &[text("sovereign-files: rolled /home/user back to snapshot #")], STEP, "rollback")?;
    if !ds.m.files().fs().exists("/home/user/notes.txt") {
        return Err("the model's rollback did not bring notes.txt back".into());
    }
    ds.expect_screen(s, "files-rolled-back")?;
    println!("xtask: smoke  Files: snapshot, delete, rollback: notes.txt is back");
    windows_run_steps(s, ds)?;
    files_resize_steps(s, ds)?;

    // An Open dialog for a terminal's program.
    let from = s.log.len();
    from_menu(s, ds, "Terminal")?;
    let t = ds.d().window_titled("Terminal").ok_or("Terminal did not open in the model")?;
    s.wait_for(
        from,
        &[line_of(&format!("opened 'Terminal' at {},{}", t.frame.x, t.frame.y))],
        STEP,
        "Terminal for fstest",
    )?;
    println!("xtask: smoke  terminal: fstest open > /tmp/open.txt");
    let from = s.log.len();
    ds.type_text(s, "fstest open > /tmp/open.txt\n")?;
    ds.m.open_dialog(1, "Open (fstest)")?;
    let dw = ds.d().window_titled("Open (fstest)").ok_or("the dialog did not open in the model")?;
    s.wait_for(
        from,
        &[
            text("sovereign-files: open dialog for pid "),
            line_of(&format!("opened 'Open (fstest)' at {},{}", dw.frame.x, dw.frame.y)),
        ],
        STEP,
        "the Open dialog",
    )?;
    ds.expect_screen(s, "files-open-dialog")?;
    // The dialog is resizable too: maximized, its Cancel and Open buttons
    // move to the new right edge.
    let from = s.log.len();
    ds.chord(s, &["meta_l", "up"], &[keys::LEFTMETA, keys::UP])?;
    let dw = ds.d().window_titled("Open (fstest)").ok_or("the dialog is gone from the model")?;
    if !dw.maximized {
        return Err("Super+Up did not maximize the Open dialog in the model".into());
    }
    s.wait_for(
        from,
        &[
            line_of("maximized 'Open (fstest)'"),
            text(&format!("sovereign-files: window #2 resized to {}x{} (", dw.content.w, dw.content.h)),
            line_of(&format!(
                "resized 'Open (fstest)' to {}x{} at {},{}",
                dw.content.w, dw.content.h, dw.frame.x, dw.frame.y
            )),
        ],
        STEP,
        "Super+Up on the Open dialog",
    )?;
    ds.expect_screen(s, "files-open-dialog-maximized")?;
    let from = s.log.len();
    ds.chord(s, &["down"], &[fkeys::DOWN])?;
    ds.chord(s, &["down"], &[fkeys::DOWN])?;
    ds.chord(s, &["ret"], &[keys::ENTER])?;
    s.wait_for(from, &[text("sovereign-files: dialog #2 chose /home/user/notes.txt")], STEP, "the dialog's choice")?;
    let from = s.log.len();
    ds.type_text(s, "exit\n")?;
    s.wait_for(from, &[text("ended: exit code 0; closing the window"), line_of("closed 'Terminal'")], STEP, "exit")?;
    ds.m.end_terminal()?;

    // Close the Files window.
    let close = ds.d().window_titled("Files").ok_or("Files is gone")?.close;
    let from = s.log.len();
    ds.click_on(s, close)?;
    s.wait_for(from, &[line_of("closed 'Files'")], STEP, "close Files")?;
    if ds.m.files().button_rect(BROWSER, FilesAction::Up).is_some() {
        return Err("the model's Files window is still there".into());
    }
    ds.expect_screen(s, "files-closed")?;
    println!("xtask: smoke  Files: an Open dialog over app.fs.open chose /home/user/notes.txt");
    Ok(())
}

/// The Files window is resizable (`sovereign-wire` v3 `Configure`, its
/// snapshot panel open): Super+Up maximizes it (more list and snapshot
/// rows), Super+Down restores it, and a drag on its bottom-right corner
/// makes it smaller; each screen compared with the model's.
fn files_resize_steps(s: &mut Smoke, ds: &mut Session) -> Result {
    let area = ds.d().work_area();
    let w0 = ds.d().window_titled("Files").ok_or("Files is gone")?;
    let resized = |w: &sovereign_compositor::desktop::WindowInfo| {
        [
            text(&format!("sovereign-files: window #1 resized to {}x{} (", w.content.w, w.content.h)),
            line_of(&format!("resized 'Files' to {}x{} at {},{}", w.content.w, w.content.h, w.frame.x, w.frame.y)),
        ]
    };
    let from = s.log.len();
    ds.chord(s, &["meta_l", "up"], &[keys::LEFTMETA, keys::UP])?;
    let w = ds.d().window_titled("Files").ok_or("Files is gone")?;
    if !w.maximized || w.frame != area {
        return Err(format!("Super+Up did not maximize Files in the model: {:?} in {area:?}", w.frame));
    }
    let [a, b] = resized(&w);
    s.wait_for(from, &[line_of("maximized 'Files'"), a, b], STEP, "Super+Up on Files")?;
    ds.expect_screen(s, "files-maximized")?;

    let from = s.log.len();
    ds.chord(s, &["meta_l", "down"], &[keys::LEFTMETA, keys::DOWN])?;
    let w = ds.d().window_titled("Files").ok_or("Files is gone")?;
    if w.maximized || w.frame != w0.frame {
        return Err(format!("Super+Down restored Files to {:?}, not {:?}, in the model", w.frame, w0.frame));
    }
    let [a, b] = resized(&w);
    s.wait_for(from, &[line_of("restored 'Files' from maximized"), a, b], STEP, "Super+Down on Files")?;
    ds.expect_screen(s, "files-restored")?;

    // A drag on the bottom-right corner (on the border) sizes both ways.
    let (dx, dy) = (-96, -64);
    let corner = (w.frame.right() - 1, w.frame.bottom() - 1);
    let from = s.log.len();
    ds.move_to(s, corner.0, corner.1)?;
    ds.button(s, true)?;
    ds.move_to(s, corner.0 + dx, corner.1 + dy)?;
    ds.button(s, false)?;
    let n = ds.d().window_titled("Files").ok_or("Files is gone")?;
    if (n.frame.x, n.frame.y, n.frame.w, n.frame.h) != (w.frame.x, w.frame.y, w.frame.w + dx, w.frame.h + dy) {
        return Err(format!("the corner drag sized Files to {:?} from {:?} in the model", n.frame, w.frame));
    }
    let [a, b] = resized(&n);
    s.wait_for(
        from,
        &[line_of(&format!("sized 'Files' by its frame to {}x{}", n.frame.w, n.frame.h)), a, b],
        STEP,
        "a drag on Files' corner",
    )?;
    ds.expect_screen(s, "files-sized")?;
    println!(
        "xtask: smoke  Files: maximized to {}x{}, restored, sized by its corner to {}x{}, each as the model draws it",
        area.w, area.h, n.content.w, n.content.h
    );
    Ok(())
}

/// The assistant answered `Hello`: `Ready` for the provider its keys file
/// (none in the smoke test) chooses, with no key.
fn ai_ready(s: &mut Smoke, ds: &mut Session) -> Result {
    let model = Config::default().get(ProviderId::Claude).model.clone();
    s.wait_for(
        ds.from,
        &[
            line_of("started /bin/sovereign-ai (pid "),
            line_of("connected to /bin/sovereign-ai (pid "),
            line_of(&format!("sovereign-ai ready (claude, {model})")),
        ],
        Duration::from_secs(30),
        "the assistant service",
    )?;
    ds.m.ai(AiEvent::Ready { provider: ProviderId::Claude, model, usable: 0 })
}

/// Enter in the Quick Box; the model must send `want`.
fn quick_enter(s: &mut Smoke, ds: &mut Session, want: &AiRequest) -> Result {
    ds.chord(s, &["ret"], &[keys::ENTER])?;
    let sent = ds.m.take_ai_requests();
    if sent.len() != 1 || sent[0] != *want {
        return Err(format!("the model's Quick Box sent {sent:?}, expected {want:?}"));
    }
    Ok(())
}

/// The Quick Box and the assistant end to end: Ctrl+Space; `/local`
/// points `sovereign-ai` at [`ai_mock`] (through `gabriel-net-angel` on the
/// virtio NIC); the question makes it run a Tier-1 inspection and ask for a
/// Tier-2 file write, whose summary and diff the compositor shows; Enter
/// approves it and the answer appears; Esc closes the box. Nothing typed
/// reaches the log. The console later reads the file and the audit log.
fn ai_steps(s: &mut Smoke, ds: &mut Session) -> Result {
    ai_ready(s, ds)?;
    let caps = s.log.text();
    let caps = caps.lines().find(|l| l.contains("sovereign-ai: kernel capabilit")).unwrap_or("").trim().to_string();
    println!("xtask: smoke  {caps}");
    s.wait_for(0, &[text("gabriel-net-angel: DHCP lease 10.0.2.15/24")], Duration::from_secs(60), "the DHCP lease")?;

    let typed_from = s.log.len();
    ds.chord(s, &["ctrl", "spc"], &[keys::LEFTCTRL, keys::SPACE])?;
    s.wait_for(typed_from, &[line_of("quick box opened (Ctrl+Space)")], STEP, "Ctrl+Space")?;
    ds.expect_screen(s, "ai-nokey")?;

    let local = ai_mock::local_command();
    let url = format!("http://{}:{}/v1", ai_mock::ADDR, ai_mock::PORT);
    println!("xtask: smoke  Quick Box: {local}");
    ds.type_text(s, &local)?;
    let from = s.log.len();
    quick_enter(s, ds, &AiRequest::SetLocal { url: url.clone(), model: ai_mock::MODEL.into() })?;
    s.wait_for(
        from,
        &[line_of("quick box: command /local"), line_of(&format!("sovereign-ai ready (local, {})", ai_mock::MODEL))],
        STEP,
        "/local",
    )?;
    ds.m.ai(AiEvent::Ready {
        provider: ProviderId::Local,
        model: ai_mock::MODEL.into(),
        usable: 1 << ProviderId::Local.code(),
    })?;

    println!("xtask: smoke  Quick Box: {:?}", ai_mock::QUESTION);
    ds.type_text(s, ai_mock::QUESTION)?;
    ds.expect_screen(s, "ai-typed")?;
    let from = s.log.len();
    quick_enter(s, ds, &AiRequest::Ask(ai_mock::QUESTION.into()))?;
    let summary = format!("create {} ({} bytes)", ai_mock::NOTE_PATH, ai_mock::NOTE.len());
    s.wait_for(
        from,
        &[
            line_of(&format!("quick box: request of {} characters", ai_mock::QUESTION.chars().count())),
            line_of("quick box: tool ran (tier 1, Scout)"),
            line_of("quick box: approval #1 (tier 2, Scribe) waits"),
        ],
        Duration::from_secs(60),
        "the assistant's Tier-1 inspection and Tier-2 request",
    )?;
    for e in [
        AiEvent::Tool { tier: Tier::Inspect, worker: WorkerKind::Scout, summary: "system_info".into() },
        AiEvent::Text(ai_mock::INTRO.into()),
        AiEvent::Approval {
            id: 1,
            tier: Tier::Confirm,
            worker: WorkerKind::Scribe,
            tool: "write_file".into(),
            summary: summary.clone(),
            diff: sovereign_ai::diff::unified(ai_mock::NOTE_PATH, None, Some(ai_mock::NOTE)),
        },
    ] {
        ds.m.ai(e)?;
    }
    ds.expect_screen(s, "ai-approval")?;

    let from = s.log.len();
    println!("xtask: smoke  Quick Box: Enter approves #1 ({summary})");
    quick_enter(s, ds, &AiRequest::Decide { id: 1, approve: true })?;
    s.wait_for(
        from,
        &[
            line_of("quick box: approval #1 approved"),
            line_of("quick box: tool ran (tier 2, Scribe)"),
            line_of(&format!("quick box: answer of {} characters", ai_mock::ANSWER.chars().count())),
        ],
        Duration::from_secs(60),
        "the approved action and the answer",
    )?;
    for e in [
        AiEvent::Tool { tier: Tier::Confirm, worker: WorkerKind::Scribe, summary: format!("{summary} (approved)") },
        AiEvent::Text(ai_mock::ANSWER.into()),
        AiEvent::Answer(ai_mock::ANSWER.into()),
    ] {
        ds.m.ai(e)?;
    }
    ds.expect_screen(s, "ai-answer")?;

    // /find: the file index (uriel-index-angel, Uriel's index Angel) over the bus;
    // every hit's hash is checked again before the answer shows.
    s.wait_for(0, &[text("uriel-index-angel: serving app.fs.search")], Duration::from_secs(60), "the file index")?;
    let want = find_expected(FIND_QUERY)?;
    println!("xtask: smoke  Quick Box: /find {FIND_QUERY}");
    ds.type_text(s, &format!("/find {FIND_QUERY}"))?;
    let from = s.log.len();
    quick_enter(s, ds, &AiRequest::Find(FIND_QUERY.into()))?;
    s.wait_for(
        from,
        &[
            line_of("quick box: /find of 1 words"),
            line_of(&format!("quick box: answer of {} characters", want.chars().count())),
        ],
        STEP,
        "/find",
    )?;
    ds.m.ai(AiEvent::Answer(want))?;
    ds.expect_screen(s, "ai-find")?;
    workspace_steps(s, ds, &url)?;

    let from = s.log.len();
    ds.chord(s, &["esc"], &[keys::ESC])?;
    s.wait_for(from, &[line_of("quick box closed")], STEP, "Esc")?;
    ds.expect_screen(s, "ai-closed")?;
    let log = s.log.since(typed_from);
    for typed in [ai_mock::QUESTION, ai_mock::INTRO, ai_mock::ANSWER, ai_mock::NOTE.trim()] {
        if log.contains(typed) {
            return Err(format!("{typed:?} (Quick Box text) reached the log"));
        }
    }
    println!(
        "xtask: smoke  Quick Box: sovereign-ai on the mock model ran a Tier-1 inspection and, approved, a Tier-2 write; the glass, diff and answer matched the model"
    );
    Ok(())
}

/// The Quick Box as the Sovereign AI workspace: Tab shows the Gaming deck
/// (cards tailored to the profile the compositor probed and logged);
/// Shift+Tab twice the Accounts tab, filled by `sovereign-ai` (no key,
/// the LAN model in use); Tab returns to the conversation. Every screen is
/// compared with the model's.
fn workspace_steps(s: &mut Smoke, ds: &mut Session, local_url: &str) -> Result {
    let from = s.log.len();
    ds.chord(s, &["tab"], &[keys::TAB])?;
    s.wait_for(from, &[line_of("quick box: tab Gaming")], STEP, "Tab to the Gaming deck")?;
    ds.expect_screen(s, "ai-deck-gaming")?;
    let n = ds.d().assistant().cards().len();
    let from = s.log.len();
    for _ in 0..2 {
        ds.chord(s, &["shift", "tab"], &[keys::LEFTSHIFT, keys::TAB])?;
    }
    s.wait_for(
        from,
        &[line_of("quick box: tab Chat"), line_of("quick box: tab Accounts")],
        STEP,
        "Shift+Tab to Accounts",
    )?;
    let sent = ds.m.take_ai_requests();
    if sent != [AiRequest::Accounts] {
        return Err(format!("the model's Accounts tab sent {sent:?}"));
    }
    let mut config = Config::default();
    config.set_local(local_url, ai_mock::MODEL)?;
    config.current = ProviderId::Local;
    ds.m.ai(AiEvent::Accounts(config.accounts()))?;
    ds.expect_screen(s, "ai-accounts")?;
    let from = s.log.len();
    ds.chord(s, &["tab"], &[keys::TAB])?;
    s.wait_for(from, &[line_of("quick box: tab Chat")], STEP, "Tab back to the conversation")?;
    println!("xtask: smoke  workspace: Gaming deck ({n} cards for the probed machine) and Accounts matched the model");
    Ok(())
}

/// What the smoke test asks the Quick Box in the second session.
const QUICK_TYPED: &str = "What CPU is this?";

/// A fresh desktop starts a fresh assistant (no key, the conversation of
/// the first session gone with it): Ctrl+Space opens the box, which says
/// no key is set; a question is refused for that reason; Esc closes it.
fn quick_box_steps(s: &mut Smoke, ds: &mut Session) -> Result {
    ai_ready(s, ds)?;
    let from = s.log.len();
    ds.chord(s, &["ctrl", "spc"], &[keys::LEFTCTRL, keys::SPACE])?;
    if !ds.d().quick_open() {
        return Err("Ctrl+Space did not open the Quick Box in the model".into());
    }
    s.wait_for(from, &[line_of("quick box opened (Ctrl+Space)")], STEP, "Ctrl+Space")?;
    ds.expect_screen(s, "quickbox")?;
    let typed_from = s.log.len();
    ds.type_text(s, QUICK_TYPED)?;
    if ds.d().quick_state().map(|q| q.0) != Some(QUICK_TYPED) {
        return Err("the model's Quick Box did not take the typed text".into());
    }
    ds.expect_screen(s, "quickbox-typed")?;
    let from = s.log.len();
    quick_enter(s, ds, &AiRequest::Ask(QUICK_TYPED.into()))?;
    let n = QUICK_TYPED.chars().count();
    s.wait_for(
        from,
        &[line_of(&format!("quick box: request of {n} characters")), line_of("quick box: the request failed")],
        STEP,
        "Enter in the Quick Box",
    )?;
    let why = format!("no API key for {}: type one into the Quick Box first", ProviderId::Claude);
    ds.m.ai(AiEvent::Failed(why))?;
    ds.expect_screen(s, "quickbox-nokey")?;
    let from = s.log.len();
    ds.chord(s, &["esc"], &[keys::ESC])?;
    s.wait_for(from, &[line_of("quick box closed")], STEP, "Esc")?;
    ds.expect_screen(s, "quickbox-closed")?;
    if s.log.since(typed_from).contains(QUICK_TYPED) {
        return Err("text typed into the Quick Box reached the log".into());
    }
    println!("xtask: smoke  Quick Box: Ctrl+Space, a {n}-character request refused for want of a key, Esc");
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
    quick_box_steps(s, &mut ds)?;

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
            text("dominion-init: shutdown requested: power off"),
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

    fn shot(w: u32, h: u32, title: &str, colour: u32) -> web::Shot {
        web::Shot { image: Image::new(w, h, colour), sha256: String::new(), title: title.into(), log: Vec::new() }
    }

    /// The browser stand-in follows the compositor's sizes: maximize,
    /// restore and an edge drag configure it, a frame of that size
    /// attaches a new surface, and it closes its window itself.
    #[test]
    fn model_browser_sizes_and_closes() {
        let mut m = Model::new(1280, 800).expect("model");
        m.browser_for_program(&shot(1024, 640, "Page - Sovereign Browser", 0xff20_4060)).expect("browser");
        let title = "Page - Sovereign Browser";
        let w = m.d.window_titled(title).expect("browser window");
        assert!(w.maximize.w > 0, "the browser is resizable");
        let normal = (w.content.w as u32, w.content.h as u32);
        assert_eq!(normal, (1024, 640));
        click(&mut m, w.maximize);
        let (mw, mh) = m.browser_configured().expect("browser").expect("configured");
        assert!(mw > 1024 && mh > 640, "{mw}x{mh}");
        m.browser_show(&shot(mw, mh, title, 0xff40_6080)).expect("show");
        let w = m.d.window_titled(title).expect("browser window");
        assert!(w.maximized);
        assert_eq!((w.content.w as u32, w.content.h as u32), (mw, mh));
        click(&mut m, w.maximize);
        assert_eq!(m.browser_configured().expect("browser"), Some(normal));
        m.browser_show(&shot(normal.0, normal.1, title, 0xff20_4060)).expect("show");
        let w = m.d.window_titled(title).expect("browser window");
        assert!(!w.maximized);
        // A drag of the right edge, 160 pixels to the left.
        let (px, py) = m.d.pointer();
        let (ex, ey) = (w.frame.right() - 1, w.frame.y + w.frame.h / 2);
        m.input(Input::Motion { dx: ex - px, dy: ey - py }).expect("move");
        m.input(Input::Button { button: Button::Left, pressed: true }).expect("press");
        m.input(Input::Motion { dx: -160, dy: 0 }).expect("drag");
        m.input(Input::Button { button: Button::Left, pressed: false }).expect("release");
        let size = m.browser_configured().expect("browser").expect("configured");
        assert_eq!(size, (normal.0 - 160, normal.1));
        assert_eq!(m.d.window_titled(title).expect("window").content.w as u32, normal.0, "until the commit");
        m.browser_show(&shot(size.0, size.1, title, 0xff20_4060)).expect("show");
        assert_eq!(m.d.window_titled(title).expect("window").content.w as u32, size.0);
        assert!(m.take_log().iter().any(|l| l.starts_with(&format!("sized '{title}' by its frame to "))));
        m.browser_close().expect("close");
        assert!(m.d.window_titled(title).is_none());
        assert!(m.take_log().iter().any(|l| l == &format!("closed '{title}'")));
    }

    /// Files from the Apps menu opens the file manager's window (the shell
    /// asks the resident client); F5, Delete and a rollback work on its
    /// MemFs; an Open dialog chooses a file; `/find`'s expected answer
    /// holds both demo files.
    #[test]
    fn model_files() {
        let mut m = Model::new(1280, 800).expect("model");
        let r = m.d.apps_button();
        click(&mut m, r);
        let r = m.d.menu_item_labeled("Files").expect("Files entry");
        click(&mut m, r);
        let w = m.d.window_titled("Files").expect("Files opened through the shell");
        assert!(w.focused);
        let key = |m: &mut Model, code: u16| {
            m.input(Input::Key { code, pressed: true }).expect("key");
            m.input(Input::Key { code, pressed: false }).expect("key");
        };
        key(&mut m, fkeys::F5);
        assert_eq!(m.live_areas().len(), 4, "clock, tray, snapshot rows, status");
        for code in [keys::TAB, fkeys::DOWN, fkeys::DOWN, fkeys::DELETE, keys::ENTER] {
            key(&mut m, code);
        }
        assert!(!m.files().fs().exists("/home/user/notes.txt"));
        for code in [keys::TAB, keys::ENTER, keys::ENTER] {
            key(&mut m, code);
        }
        assert!(m.files().fs().exists("/home/user/notes.txt"), "rolled back");
        // Resizable: Super+Up fills the work area at the client's commit,
        // Super+Down gives the frame back, a corner drag shrinks it.
        let chord = |m: &mut Model, code: u16| {
            m.input(Input::Key { code: keys::LEFTMETA, pressed: true }).expect("key");
            key(m, code);
            m.input(Input::Key { code: keys::LEFTMETA, pressed: false }).expect("key");
        };
        chord(&mut m, keys::UP);
        let max = m.d.window_titled("Files").expect("Files");
        assert!(max.maximized && max.frame == m.d.work_area(), "{max:?}");
        let img = m.files().image(fsux_files::BROWSER).expect("image");
        assert_eq!((img.width() as i32, img.height() as i32), (max.content.w, max.content.h));
        assert_eq!(m.live_areas().len(), 4, "the panel's live rows follow the new size");
        chord(&mut m, keys::DOWN);
        assert_eq!(m.d.window_titled("Files").expect("Files").frame, w.frame, "restored");
        let corner = (w.frame.right() - 1, w.frame.bottom() - 1);
        let (px, py) = m.d.pointer();
        m.input(Input::Motion { dx: corner.0 - px, dy: corner.1 - py }).expect("move");
        m.input(Input::Button { button: Button::Left, pressed: true }).expect("press");
        m.input(Input::Motion { dx: -96, dy: -64 }).expect("move");
        m.input(Input::Button { button: Button::Left, pressed: false }).expect("release");
        let small = m.d.window_titled("Files").expect("Files");
        assert_eq!((small.frame.w, small.frame.h), (w.frame.w - 96, w.frame.h - 64));
        let img = m.files().image(fsux_files::BROWSER).expect("image");
        assert_eq!((img.width() as i32, img.height() as i32), (small.content.w, small.content.h));
        m.open_dialog(9, "Open (fstest)").expect("dialog");
        assert!(m.d.window_titled("Open (fstest)").expect("dialog").focused);
        chord(&mut m, keys::UP);
        assert!(m.d.window_titled("Open (fstest)").expect("dialog").maximized);
        for code in [fkeys::DOWN, fkeys::DOWN, keys::ENTER] {
            key(&mut m, code);
        }
        assert!(m.d.window_titled("Open (fstest)").is_none(), "the dialog closed");
        let log = m.take_log().join("\n");
        assert!(log.contains("launch 'Files'") && log.contains("closed 'Open (fstest)'"), "{log}");
        let want = find_expected(FIND_QUERY).expect("find");
        assert!(want.starts_with("2 files match \"marmalade\":\n/home/user/Documents/recipes.md:3 ["), "{want}");
        assert!(want.contains("\n/home/user/notes.txt:1 [") && want.matches(" verified]").count() == 2, "{want}");
    }

    /// The smoke test's first session on the model: the shell's windows
    /// appear, take keys and close, and the compositor's incremental frames
    /// (what the real one presents) always equal a full redraw.
    #[test]
    fn model_session() {
        let mut m = Model::new(1280, 800).expect("model");
        let mut screen = Memory::new(1280, 800);
        let log = m.take_log();
        assert_eq!(log[0], "opened 'Welcome' at 447,167");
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
        assert_eq!(m.shell().notes_text(), Some("Hi!"));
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
        assert_eq!(m.shell().notes_text(), None, "the shell heard the close");
        check(&mut m, &mut screen, "closed");
        assert!(m.take_log().iter().all(|l| !l.contains("Hi")), "typed text is never logged");

        // Welcome's Terminal button: pointer events reach the shell, which
        // starts a terminal client; its content is a live area.
        let w = m.d.window_titled("Welcome").expect("Welcome");
        let b = m.shell().button_rect(ShellApp::Terminal).expect("button").offset(w.content.x, w.content.y);
        let idle = m.frame();
        let (px, py) = m.d.pointer();
        m.input(Input::Motion { dx: b.x + 2 - px, dy: b.y + 2 - py }).expect("move");
        assert_ne!(m.frame().pixel((b.x + 1) as u32, (b.y + 4) as u32), idle.pixel((b.x + 1) as u32, (b.y + 4) as u32));
        check(&mut m, &mut screen, "hover");
        click(&mut m, b);
        let t = m.d.window_titled("Terminal").expect("the shell started a terminal");
        assert!(t.focused);
        assert!(m.live_areas().contains(&t.content));
        check(&mut m, &mut screen, "terminal");
        m.end_terminal().expect("program ends");
        assert!(m.d.window_titled("Terminal").is_none());
        // The Monitor from the menu; its MEM heading sorts.
        let apps = m.d.apps_button();
        click(&mut m, apps);
        let item = m.d.menu_item_labeled("Monitor").expect("menu entry");
        click(&mut m, item);
        let mw = m.d.window_titled("Monitor").expect("monitor");
        let h = m.monitor().and_then(|x| x.heading_rect(MonitorColumn::Mem)).expect("heading");
        click(&mut m, h.offset(mw.content.x, mw.content.y));
        assert_eq!(m.monitor().map(Monitor::sort), Some(MonitorColumn::Mem));
        assert_eq!(m.live_areas().len(), 3, "clock, tray, Monitor content");
        check(&mut m, &mut screen, "monitor");
        // A terminal snapped to the left half fills it: the model's terminal
        // answers the Configure with a surface of that size.
        let apps = m.d.apps_button();
        click(&mut m, apps);
        let item = m.d.menu_item_labeled("Terminal").expect("menu entry");
        click(&mut m, item);
        let before = m.terminal_grid().expect("terminal");
        for (code, pressed) in
            [(keys::LEFTMETA, true), (keys::LEFT, true), (keys::LEFT, false), (keys::LEFTMETA, false)]
        {
            m.input(Input::Key { code, pressed }).expect("key");
        }
        let a = m.d.work_area();
        let t = m.d.window_titled("Terminal").expect("terminal");
        assert_eq!(t.frame, Rect::new(0, 0, a.w / 2, a.h));
        let after = m.terminal_grid().expect("terminal");
        assert!(after.1 > before.1, "more rows: {before:?} -> {after:?}");
        check(&mut m, &mut screen, "snapped");
        // Super+Up maximizes it (more columns too), Super+Down gives back
        // its frame from before the snap and its first grid.
        let super_key = |m: &mut Model, code: u16| {
            for (code, pressed) in [(keys::LEFTMETA, true), (code, true), (code, false), (keys::LEFTMETA, false)] {
                m.input(Input::Key { code, pressed }).expect("key");
            }
        };
        super_key(&mut m, keys::UP);
        assert_eq!(m.d.window_titled("Terminal").expect("terminal").frame, a);
        let max = m.terminal_grid().expect("terminal");
        assert!(max.0 > after.0 && max.1 >= after.1, "maximized: {after:?} -> {max:?}");
        check(&mut m, &mut screen, "maximized");
        super_key(&mut m, keys::DOWN);
        let r = m.d.window_titled("Terminal").expect("terminal");
        assert!(!r.maximized && r.snapped.is_none());
        assert_eq!(m.terminal_grid(), Some(before), "restored to its first grid");
        super_key(&mut m, keys::LEFT);
        assert_eq!(m.terminal_grid(), Some(after));
        // The Quick Box over it all.
        m.input(Input::Key { code: keys::LEFTCTRL, pressed: true }).expect("key");
        m.input(Input::Key { code: keys::SPACE, pressed: true }).expect("key");
        m.input(Input::Key { code: keys::SPACE, pressed: false }).expect("key");
        m.input(Input::Key { code: keys::LEFTCTRL, pressed: false }).expect("key");
        assert!(m.d.quick_open());
        check(&mut m, &mut screen, "quick box");
    }

    #[test]
    fn ready_line() {
        let log = "x\r\nsovereign-compositor: ready 1280x800 on simpledrm (GOP), 1280x800@60 on connector 96 crtc 32, font Spleen 8x16, pointer at 640,400\r\n";
        assert_eq!(parse_ready(log), Some((1280, 800)));
        assert_eq!(parse_ready("nothing"), None);
    }

    #[test]
    fn profile_line() {
        let log = "x\r\nsovereign-compositor: workspace profile: cpu: QEMU Virtual CPU | threads: 4 | memory: 3900 MiB | display: simpledrm 1280x800 60 Hz | nic: virtio-net 52:54:00:12:34:56 up | root: AetherionFS in RAM | kernel: 6.6.0-aetherion\r\n";
        let p = parse_profile(log).expect("profile");
        assert_eq!(
            (p.cpu.as_str(), p.threads, p.mem_mib, p.kernel.as_str()),
            ("QEMU Virtual CPU", 4, 3900, "6.6.0-aetherion")
        );
        assert_eq!(p.nic_line(), "virtio-net link up");
        assert!(parse_profile("nothing").is_none());
    }
}
