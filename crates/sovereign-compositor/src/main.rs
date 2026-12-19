// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! `sovereign-compositor`: the desktop session.
//!
//! 1. Opens `/dev/dri/card0` through the [`KmsDumb`] backend (probed mode)
//!    and grabs every keyboard and mouse under `/dev/input`.
//! 2. Listens at `sovereign_wire::SOCKET` and starts [`SHELL`], the first
//!    client (restarted with back-off if it dies, at most
//!    [`SHELL_RESTARTS`] times), and [`AI`], the assistant service behind
//!    the Quick Box (the same back-off). It connects to the assistant's
//!    private socket (`sovereign_ai::ipc::SOCKET`, which only accepts its
//!    parent) and talks to nothing there but the process it started; the
//!    Quick Box is offline while that link is down.
//! 3. Runs one epoll loop: input events, client requests and key-repeat /
//!    clock / tray timers update the [`Desktop`] (the tray samples
//!    `/proc/stat` and `/proc/meminfo` every [`TELEMETRY_MS`]); its damage
//!    is redrawn into the
//!    dumb buffer and flushed with `DIRTYFB`, at most one frame every
//!    [`FRAME_MS`]. Client sockets are non-blocking: a client that stops
//!    reading or breaks the protocol is disconnected, never waited for.
//! 4. Exits with the hand-off code the user chose (202 console session,
//!    201 restart, 200 power off), after closing every client and ending
//!    the shell and the assistant. If the desktop cannot run here (no display, no input), it
//!    exits 202 at once so init starts the console.
//!
//! Log lines go to stdout (the serial console keeps them while the screen
//! shows the desktop). Typed text is never logged.

#![forbid(unsafe_code)]

use std::collections::VecDeque;
use std::process::{Child, Command, ExitCode};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use sovereign_ai::decks;
use sovereign_ai::ipc;
use sovereign_compositor::backend::{DisplayBackend, draw_frame};
use sovereign_compositor::desktop::Desktop;
use sovereign_compositor::health::Kingdom;
use sovereign_compositor::input::Translator;
use sovereign_compositor::kms::KmsDumb;
use sovereign_compositor::server::Server;
use sovereign_compositor::{Telemetry, clock_text};
use sovereign_sdk::bus::{self, Bus};
use sovereign_sdk::caps;
use sovereign_sdk::drm;
use sovereign_sdk::evdev::{self, Device};
use sovereign_sdk::net::{self, NetDevice};
use sovereign_sdk::poll::Poller;
use sovereign_sdk::session::{EXIT_CONSOLE, Handoff};
use sovereign_sdk::shm::{Incoming, SharedImage};
use sovereign_sdk::sysinfo;
use sovereign_sdk::unix::{Listener, MAX_FDS, Stream};
use sovereign_wire::{Decoder, Event, Message, Request};

/// Shortest time between two presented frames: motion within it coalesces.
const FRAME_MS: u64 = 8;
/// How often the bar's CPU/RAM tray is sampled.
const TELEMETRY_MS: u64 = 1000;

/// The first client.
const SHELL: &str = "/bin/sovereign-shell";
/// How often the shell is restarted after dying, per session.
const SHELL_RESTARTS: u32 = 5;
/// The assistant service.
const AI: &str = "/bin/sovereign-ai";
/// How often [`AI`] is restarted after it ends unasked.
const AI_RESTARTS: u32 = 5;
/// Pause between attempts to connect to the assistant (ms).
const AI_RETRY_MS: u64 = 200;
/// Most clients connected at once.
const MAX_CLIENTS: usize = 8;
/// Most bytes queued for a client that is not reading.
const MAX_OUTBOX: usize = 1 << 20;
/// Most reads from one client per wake-up (others get their turn).
const READS_PER_WAKE: usize = 16;

/// epoll tokens: input devices are their index.
const LISTEN: u64 = 1 << 32;
const CLIENT: u64 = 2 << 32;
const AI_LINK: u64 = 3 << 32;
const KINGDOM_BUS: u64 = 4 << 32;
/// How long the index may take to answer the Health deck (ms).
const INDEX_WAIT_MS: u64 = 3000;

macro_rules! log {
    ($($t:tt)*) => { println!("sovereign-compositor: {}", format_args!($($t)*)) };
}

/// Why the compositor stopped without a hand-off request.
enum Fatal {
    /// The desktop cannot run on this machine: use the console.
    Unsupported(String),
    /// It broke while running (init restarts it).
    Failed(String),
}

/// One grabbed input device.
struct Source {
    dev: Device,
    path: String,
    tr: Translator,
}

/// One client connection.
struct Conn {
    id: u32,
    stream: Stream,
    decoder: Decoder,
    /// Descriptors received and not yet claimed by an `Attach`.
    fds: VecDeque<Incoming>,
    outbox: Vec<u8>,
    watching_out: bool,
}

/// A program the compositor keeps running: the shell or the assistant.
struct Proc {
    path: &'static str,
    max_restarts: u32,
    /// How long it may take to exit by itself at the end.
    linger: Duration,
    child: Option<Child>,
    restarts: u32,
    restart_at: Option<u64>,
}

impl Proc {
    const fn new(path: &'static str, max_restarts: u32, linger: Duration) -> Self {
        Self { path, max_restarts, linger, child: None, restarts: 0, restart_at: None }
    }

    fn start(&mut self) {
        let (started, scoped) = caps::line::spawn(self.path, || Command::new(self.path).spawn());
        if let Err(e) = scoped {
            log!("warning: NT sync and W^X opt-in scope around {}: {e}", self.path);
        }
        match started {
            Ok(c) => {
                log!("started {} (pid {})", self.path, c.id());
                self.child = Some(c);
            }
            Err(e) => log!("cannot start {}: {e}", self.path),
        }
    }

    /// Its pid, while it runs.
    fn pid(&self) -> Option<u32> {
        self.child.as_ref().map(Child::id)
    }

    /// Notice it ending; restart it when due.
    fn check(&mut self, now: u64) {
        if let Some(c) = self.child.as_mut()
            && let Ok(Some(status)) = c.try_wait()
        {
            let pid = c.id();
            self.child = None;
            let path = self.path;
            if self.restarts < self.max_restarts {
                self.restarts += 1;
                let wait = 250u64 << self.restarts;
                log!("{path} (pid {pid}) ended: {status}; restarting in {wait} ms");
                self.restart_at = Some(now + wait);
            } else {
                log!("{path} (pid {pid}) ended: {status}; not restarting it again");
            }
        }
        if self.restart_at.is_some_and(|at| at <= now) {
            self.restart_at = None;
            self.start();
        }
    }
}

impl Drop for Proc {
    /// Clients are closed first (declared later), so the shell sees the
    /// end of its connection and exits; anything that lingers is killed.
    fn drop(&mut self) {
        let Some(mut c) = self.child.take() else { return };
        let deadline = Instant::now() + self.linger;
        while Instant::now() < deadline {
            if let Ok(Some(_)) = c.try_wait() {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        if !self.linger.is_zero() {
            log!("{} (pid {}) did not exit; killing it", self.path, c.id());
        }
        let _ = c.kill();
        let _ = c.wait();
    }
}

/// Why [`AiLink::connect`] did not connect.
enum AiConnect {
    /// The assistant is not listening yet.
    NotYet,
    /// Something else.
    Failed(String),
}

/// The connection to the assistant service.
struct AiLink {
    stream: Stream,
    inbox: Vec<u8>,
    outbox: Vec<u8>,
    watching_out: bool,
}

impl AiLink {
    /// Connect to the assistant `pid` (and to nothing else at its socket).
    fn connect(pid: u32, poller: &Poller, profile: &str) -> Result<Self, AiConnect> {
        let stream = Stream::connect(ipc::SOCKET).map_err(|e| {
            use std::io::ErrorKind::{ConnectionRefused, NotFound};
            if matches!(e.kind(), ConnectionRefused | NotFound) {
                AiConnect::NotYet
            } else {
                AiConnect::Failed(e.to_string())
            }
        })?;
        if stream.peer_pid() != Some(pid) {
            return Err(AiConnect::Failed(format!("@{} is not served by {AI} (pid {pid})", ipc::SOCKET)));
        }
        let fail = |e: String| AiConnect::Failed(e);
        stream.set_nonblocking(true).map_err(|e| fail(e.to_string()))?;
        poller.add(&stream, AI_LINK).map_err(|e| fail(format!("epoll: {e}")))?;
        let mut outbox = ipc::Request::Hello { version: ipc::VERSION }.encode();
        outbox.extend(ipc::Request::Profile(profile.into()).encode());
        let mut link = Self { stream, inbox: Vec::new(), outbox, watching_out: false };
        link.flush(poller).map_err(fail)?;
        Ok(link)
    }

    /// Read and apply what the assistant sent. `Ok(false)`: it closed.
    fn read(&mut self, desktop: &mut Desktop) -> Result<bool, String> {
        let mut buf = [0u8; 16384];
        let mut open = true;
        for _ in 0..READS_PER_WAKE {
            let mut fds = Vec::new();
            match self.stream.recv(&mut buf, &mut fds) {
                Ok(0) => {
                    open = false;
                    break;
                }
                Ok(n) => self.inbox.extend_from_slice(&buf[..n]),
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(e) => return Err(format!("recv: {e}")),
            }
            if !fds.is_empty() {
                return Err("sent a descriptor".into());
            }
        }
        while let Some((op, payload, used)) = ipc::split(&self.inbox).map_err(|e| e.to_string())? {
            let event = ipc::Event::decode(op, payload).map_err(|e| e.to_string())?;
            self.inbox.drain(..used);
            desktop.ai_event(event);
        }
        Ok(open)
    }

    /// Send what is queued.
    fn flush(&mut self, poller: &Poller) -> Result<(), String> {
        while !self.outbox.is_empty() {
            match self.stream.send(&self.outbox, None) {
                Ok(n) => {
                    self.outbox.drain(..n);
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(e) => return Err(format!("send: {e}")),
            }
        }
        if self.outbox.len() > MAX_OUTBOX {
            return Err("not reading its requests".into());
        }
        let want = !self.outbox.is_empty();
        if want != self.watching_out {
            poller.watch_writable(&self.stream, AI_LINK, want).map_err(|e| format!("epoll: {e}"))?;
            self.watching_out = want;
        }
        Ok(())
    }
}

fn main() -> ExitCode {
    if std::env::args().nth(1).is_some_and(|a| a == "-h" || a == "--help") {
        println!(
            "usage: sovereign-compositor\n  the desktop session (started by dominion-init; Ctrl+Alt+Backspace leaves it)"
        );
        return ExitCode::SUCCESS;
    }
    // NT sync (`/dev/ntsync`) and the W^X opt-in (kind 15) go on to the
    // shell alone, on their way to `virtue-compat` (Wine); the assistant
    // holds neither.
    if let Err(e) = caps::line::close() {
        log!("warning: cannot scope NT sync and the W^X opt-in for children: {e}");
    }
    match run() {
        Ok(h) => {
            log!("exiting: {h} requested (exit code {})", h.exit_code());
            ExitCode::from(u8::try_from(h.exit_code()).unwrap_or(1))
        }
        Err(Fatal::Unsupported(e)) => {
            log!("cannot run the desktop here: {e}; asking for the console session");
            ExitCode::from(u8::try_from(EXIT_CONSOLE).unwrap_or(1))
        }
        Err(Fatal::Failed(e)) => {
            log!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

fn unix_now() -> Duration {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default()
}

/// The machine for the Workload Decks: what any process can read, plus
/// what the compositor holds (the display, the input devices, the NICs).
fn probe(backend: &KmsDumb, inputs: Vec<String>) -> decks::Profile {
    let mut p = decks::probe_host();
    p.display = Some(backend.display());
    p.inputs = inputs.into_iter().filter(|n| !n.is_empty()).take(8).collect();
    match NetDevice::open().and_then(|d| d.nics()) {
        Ok(nics) => {
            p.nics = nics
                .iter()
                .take(8)
                .map(|n| decks::Nic {
                    driver: n.driver.clone(),
                    mac: net::mac_string(&n.mac),
                    up: n.link_up,
                    mbps: n.speed_mbps,
                })
                .collect()
        }
        Err(e) => log!("network interfaces: {e}"),
    }
    p
}

/// Every keyboard and mouse under `/dev/input`, grabbed.
fn open_inputs() -> Vec<Source> {
    let mut out = Vec::new();
    for path in evdev::devices() {
        let dev = match Device::open_nonblocking(&path) {
            Ok(d) => d,
            Err(e) => {
                log!("{path}: {e}");
                continue;
            }
        };
        let kind = match dev.capabilities() {
            Ok(c) if c.is_keyboard() => "keyboard",
            Ok(c) if c.is_pointer() => "mouse",
            Ok(_) => continue,
            Err(e) => {
                log!("{path}: capabilities: {e}");
                continue;
            }
        };
        if let Err(e) = dev.grab(true) {
            log!("{path}: grab: {e}");
        }
        log!("{kind} {path} '{}'", dev.name().unwrap_or_default());
        out.push(Source { dev, path, tr: Translator::default() });
    }
    out
}

/// Read what client `conn` sent and apply it.
fn read_client(conn: &mut Conn, server: &mut Server<SharedImage>, desktop: &mut Desktop) -> Result<bool, String> {
    let mut buf = [0u8; 8192];
    for _ in 0..READS_PER_WAKE {
        let mut fds = Vec::new();
        let n = match conn.stream.recv(&mut buf, &mut fds) {
            Ok(0) => return Ok(false),
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
            Err(e) => return Err(format!("recv: {e}")),
        };
        conn.fds.extend(fds);
        if conn.fds.len() > MAX_FDS {
            return Err(format!("more than {MAX_FDS} descriptors outstanding"));
        }
        conn.decoder.push(&buf[..n]).map_err(|e| e.to_string())?;
        while let Some(req) = conn.decoder.next_message::<Request>().map_err(|e| e.to_string())? {
            let surface = match &req {
                Request::Attach { width, height, stride, .. } => {
                    let fd = conn.fds.pop_front().ok_or("Attach without a descriptor")?;
                    Some(SharedImage::open(fd, *width, *height, *stride).map_err(|e| format!("surface: {e}"))?)
                }
                _ => None,
            };
            let hello = matches!(req, Request::Hello { .. });
            server.handle(desktop, conn.id, req, surface)?;
            if hello {
                log!("client {} is '{}'", conn.id, server.name(conn.id).unwrap_or("?"));
            }
        }
    }
    Ok(true)
}

/// Send what is queued for `conn`, watching for writability while some
/// remains. `Err`: drop the client.
fn flush_client(conn: &mut Conn, poller: &Poller, token: u64) -> Result<(), String> {
    while !conn.outbox.is_empty() {
        match conn.stream.send(&conn.outbox, None) {
            Ok(n) => {
                conn.outbox.drain(..n);
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
            Err(e) => return Err(format!("send: {e}")),
        }
    }
    if conn.outbox.len() > MAX_OUTBOX {
        return Err("not reading its events".into());
    }
    let want = !conn.outbox.is_empty();
    if want != conn.watching_out {
        poller.watch_writable(&conn.stream, token, want).map_err(|e| format!("epoll: {e}"))?;
        conn.watching_out = want;
    }
    Ok(())
}

/// What the System Health deck shows, read while it is on screen: init's
/// record of its Angels, the uptime and `uriel-index-angel`'s status
/// (asked over the bus without waiting; the reply arrives in the loop).
struct KingdomWatch {
    kingdom: Kingdom,
    bus: Option<Bus>,
    /// Why the bus could not be opened (logged once).
    bus_error: Option<String>,
    /// The status call in flight: its tag and when it was sent.
    asked: Option<(u64, u64)>,
    tag: u64,
}

impl KingdomWatch {
    fn new() -> Self {
        Self { kingdom: Kingdom::default(), bus: None, bus_error: None, asked: None, tag: 0 }
    }

    /// Read the record and uptime, ask the index (at most one call in
    /// flight).
    fn sample(&mut self, poller: &Poller, now: u64) {
        self.kingdom.angels = Some(
            std::fs::read_to_string(sovereign_choir::STATUS_PATH)
                .map_err(|e| e.to_string())
                .and_then(|t| sovereign_choir::status::parse(&t)),
        );
        self.kingdom.uptime_ms = sysinfo::read_uptime().map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
        if self.bus.is_none() && self.bus_error.is_none() {
            match Bus::open() {
                Ok(b) => match poller.add(&b, KINGDOM_BUS) {
                    Ok(()) => self.bus = Some(b),
                    Err(e) => self.bus_error = Some(format!("epoll: {e}")),
                },
                Err(e) => self.bus_error = Some(e.to_string()),
            }
            if let Some(e) = &self.bus_error {
                log!("health view: {}: {e}; the index is not shown", bus::PATH);
            }
        }
        let Some(b) = &self.bus else { return };
        if let Some((_, at)) = self.asked {
            if now.saturating_sub(at) < INDEX_WAIT_MS {
                return;
            }
            self.kingdom.index = None;
        }
        self.tag = self.tag.wrapping_add(1).max(1);
        let call = bus::Command::Call { tag: self.tag, name: "app.fs.status".into(), fields: Vec::new() };
        match b.send(&call) {
            Ok(()) => self.asked = Some((self.tag, now)),
            // ENOENT: the index is not serving (yet).
            Err(_) => {
                self.asked = None;
                self.kingdom.index = None;
            }
        }
    }

    /// The bus is readable: take the index's answer.
    fn read(&mut self) {
        let Some(b) = self.bus.as_mut() else { return };
        while let Ok(Some(ev)) = b.recv() {
            if let bus::Event::Reply { tag, result, data } = ev
                && self.asked.is_some_and(|(t, _)| t == tag)
            {
                self.asked = None;
                self.kingdom.index =
                    (result >= 0).then(|| String::from_utf8_lossy(&data).chars().take(80).collect::<String>());
            }
        }
    }
}

fn run() -> Result<Handoff, Fatal> {
    let mut backend = KmsDumb::open(drm::CARD0).map_err(Fatal::Unsupported)?;
    let mut inputs: Vec<Option<Source>> = open_inputs().into_iter().map(Some).collect();
    if inputs.is_empty() {
        return Err(Fatal::Unsupported("no keyboard or mouse under /dev/input".into()));
    }
    let mut poller = Poller::new().map_err(|e| Fatal::Unsupported(format!("epoll: {e}")))?;
    for (i, s) in inputs.iter().flatten().enumerate() {
        poller.add(&s.dev, i as u64).map_err(|e| Fatal::Unsupported(format!("epoll {}: {e}", s.path)))?;
    }
    let listener = Listener::bind(sovereign_wire::SOCKET)
        .map_err(|e| Fatal::Failed(format!("listen at @{}: {e}", sovereign_wire::SOCKET)))?;
    poller.add(&listener, LISTEN).map_err(|e| Fatal::Failed(format!("epoll: {e}")))?;

    let started = Instant::now();
    let ms = || u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    let (w, h) = backend.size();
    let mut desktop = Desktop::new(w, h);
    let names: Vec<String> = inputs.iter().flatten().map(|s| s.dev.name().unwrap_or_default()).collect();
    let probed = probe(&backend, names);
    let profile = probed.to_text();
    // One line, for the smoke test's reference model.
    log!("workspace profile: {}", profile.replace('\n', " | "));
    desktop.set_profile(probed);
    desktop.set_clock(&clock_text(unix_now().as_secs()));
    let mut telemetry = Telemetry::default();
    let mut sample = |desktop: &mut Desktop| {
        telemetry.sample(sysinfo::read_cpu_stat().as_ref(), sysinfo::read_meminfo());
        desktop.set_tray(&telemetry.text());
    };
    sample(&mut desktop);
    let mut next_sample = TELEMETRY_MS;
    draw_frame(&mut desktop, &mut backend).map_err(Fatal::Failed)?;
    let (px, py) = desktop.pointer();
    log!("ready {w}x{h} on {}, font {}, pointer at {px},{py}", backend.describe(), desktop.metrics().font.name);
    // Declared before the connections, so dropped after them.
    let mut shell = Proc::new(SHELL, SHELL_RESTARTS, Duration::from_secs(1));
    shell.start();
    let mut ai = Proc::new(AI, AI_RESTARTS, Duration::ZERO);
    ai.start();
    let mut ai_link: Option<AiLink> = None;
    let mut ai_retry_at = 0u64;
    let mut server: Server<SharedImage> = Server::new();
    let mut conns: Vec<Option<Conn>> = Vec::new();
    let mut last_frame = ms();
    let mut watch = KingdomWatch::new();
    let mut health_shown = false;

    loop {
        let now = ms();
        let to_minute = 60_000 - u64::try_from(unix_now().as_millis() % 60_000).unwrap_or(0);
        let mut timeout = to_minute.min(500);
        if let Some(d) = desktop.deadline() {
            timeout = timeout.min(d.saturating_sub(now));
        }
        timeout = timeout.min(next_sample.saturating_sub(now));
        if desktop.has_damage() {
            timeout = timeout.min((last_frame + FRAME_MS).saturating_sub(now));
        }
        let ready =
            poller.wait(Some(Duration::from_millis(timeout))).map_err(|e| Fatal::Failed(format!("epoll: {e}")))?;
        let now = ms();
        for token in ready {
            if token == LISTEN {
                while let Ok(Some(stream)) = listener.accept() {
                    let pid = stream.peer_pid().map_or_else(|| "?".into(), |p| p.to_string());
                    if conns.iter().flatten().count() >= MAX_CLIENTS {
                        log!("refusing a client (pid {pid}): {MAX_CLIENTS} connected");
                        continue;
                    }
                    let slot = conns.iter().position(Option::is_none).unwrap_or(conns.len());
                    if poller.add(&stream, CLIENT + slot as u64).is_err() {
                        continue;
                    }
                    let id = server.connect();
                    log!("client {id} connected (pid {pid})");
                    let conn = Conn {
                        id,
                        stream,
                        decoder: Decoder::new(),
                        fds: VecDeque::new(),
                        outbox: Vec::new(),
                        watching_out: false,
                    };
                    if slot == conns.len() {
                        conns.push(Some(conn));
                    } else {
                        conns[slot] = Some(conn);
                    }
                }
                continue;
            }
            if token == KINGDOM_BUS {
                watch.read();
                desktop.set_kingdom(watch.kingdom.clone());
                continue;
            }
            if token == AI_LINK {
                let Some(link) = ai_link.as_mut() else { continue };
                let gone = match link.read(&mut desktop) {
                    Ok(true) => link.flush(&poller).err(),
                    Ok(false) => Some("closed the connection".to_string()),
                    Err(e) => Some(e),
                };
                if let Some(why) = gone
                    && let Some(link) = ai_link.take()
                {
                    log!("{AI}: {why}; the Quick Box is offline");
                    let _ = poller.remove(&link.stream);
                    desktop.set_ai_online(false);
                    ai_retry_at = now + AI_RETRY_MS;
                }
                continue;
            }
            if (CLIENT..AI_LINK).contains(&token) {
                let slot = (token - CLIENT) as usize;
                let Some(conn) = conns.get_mut(slot).and_then(Option::as_mut) else { continue };
                server.set_now(ms());
                let gone = match read_client(conn, &mut server, &mut desktop) {
                    Ok(true) => flush_client(conn, &poller, token).err(),
                    Ok(false) => Some("closed the connection".to_string()),
                    Err(e) => {
                        let mut bytes = Vec::new();
                        Event::Error { message: e.clone() }.encode(&mut bytes);
                        let _ = conn.stream.send(&bytes, None);
                        Some(format!("protocol error: {e}"))
                    }
                };
                if let Some(why) = gone
                    && let Some(conn) = conns[slot].take()
                {
                    log!("client {} ({}) {why}; disconnected", conn.id, server.name(conn.id).unwrap_or("?"));
                    let _ = poller.remove(&conn.stream);
                    server.disconnect(&mut desktop, conn.id);
                }
                continue;
            }
            let Some(slot) = inputs.get_mut(token as usize) else { continue };
            let Some(src) = slot.as_mut() else { continue };
            match src.dev.read_available() {
                Ok(events) => {
                    for ev in &events {
                        if let Some(input) = src.tr.feed(ev) {
                            desktop.handle(input, now);
                        }
                    }
                }
                Err(e) => {
                    log!("{}: {e}; ignoring the device from now on", src.path);
                    let _ = poller.remove(&src.dev);
                    *slot = None;
                }
            }
        }
        desktop.tick(now);
        desktop.set_clock(&clock_text(unix_now().as_secs()));
        let shown = desktop.health_shown();
        if now >= next_sample || (shown && !health_shown) {
            if now >= next_sample {
                sample(&mut desktop);
                next_sample = now + TELEMETRY_MS;
            }
            if shown {
                watch.sample(&poller, now);
                desktop.set_kingdom(watch.kingdom.clone());
            }
        }
        health_shown = shown;
        server.route(&mut desktop);
        for id in server.pending() {
            let events = server.take_events(id);
            let Some(slot) = conns.iter().position(|c| c.as_ref().is_some_and(|c| c.id == id)) else { continue };
            let Some(conn) = conns[slot].as_mut() else { continue };
            for ev in &events {
                ev.encode(&mut conn.outbox);
            }
            if let Err(why) = flush_client(conn, &poller, CLIENT + slot as u64)
                && let Some(conn) = conns[slot].take()
            {
                log!("client {} ({}) {why}; disconnected", conn.id, server.name(conn.id).unwrap_or("?"));
                let _ = poller.remove(&conn.stream);
                server.disconnect(&mut desktop, conn.id);
            }
        }
        shell.check(now);
        ai.check(now);
        if ai_link.is_none()
            && now >= ai_retry_at
            && let Some(pid) = ai.pid()
        {
            ai_retry_at = now + AI_RETRY_MS;
            match AiLink::connect(pid, &poller, &profile) {
                Ok(link) => {
                    log!("connected to {AI} (pid {pid})");
                    ai_link = Some(link);
                }
                // Not listening yet: try again shortly.
                Err(AiConnect::NotYet) => {}
                Err(AiConnect::Failed(e)) => log!("{AI}: {e}"),
            }
        }
        let requests = desktop.take_ai_requests();
        if let Some(link) = ai_link.as_mut()
            && !requests.is_empty()
        {
            for r in &requests {
                link.outbox.extend_from_slice(&r.encode());
            }
            if let Err(why) = link.flush(&poller)
                && let Some(link) = ai_link.take()
            {
                log!("{AI}: {why}; the Quick Box is offline");
                let _ = poller.remove(&link.stream);
                desktop.set_ai_online(false);
            }
        }
        for line in desktop.take_log() {
            log!("{line}");
        }
        if let Some(handoff) = desktop.exit_request() {
            drop(conns);
            drop(ai_link);
            drop(ai);
            drop(shell);
            return Ok(handoff);
        }
        if desktop.has_damage() && now >= last_frame + FRAME_MS {
            draw_frame(&mut desktop, &mut backend).map_err(Fatal::Failed)?;
            last_frame = now;
        }
    }
}
