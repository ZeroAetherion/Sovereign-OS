//! `sovereign-compositor`: the desktop session.
//!
//! 1. Opens `/dev/dri/card0` through the [`KmsDumb`] backend (probed mode)
//!    and grabs every keyboard and mouse under `/dev/input`.
//! 2. Runs one epoll loop: input events and key-repeat / clock timers
//!    update the [`Desktop`]; its damage is redrawn into the dumb buffer and
//!    flushed with `DIRTYFB`, at most one frame every [`FRAME_MS`].
//! 3. Exits with the hand-off code the user chose (202 console session,
//!    201 restart, 200 power off). If the desktop cannot run here (no
//!    display, no input), it exits 202 at once so init starts the console.
//!
//! Log lines go to stdout (the serial console keeps them while the screen
//! shows the desktop). Typed text is never logged.

#![forbid(unsafe_code)]

use std::process::ExitCode;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use sovereign_compositor::backend::{DisplayBackend, draw_frame};
use sovereign_compositor::clock_text;
use sovereign_compositor::desktop::Desktop;
use sovereign_compositor::input::Translator;
use sovereign_compositor::kms::KmsDumb;
use sovereign_sdk::drm;
use sovereign_sdk::evdev::{self, Device};
use sovereign_sdk::poll::Poller;
use sovereign_sdk::session::{EXIT_CONSOLE, Handoff};

/// Shortest time between two presented frames: motion within it coalesces.
const FRAME_MS: u64 = 8;
/// PUI-9 workaround: Popcorn v3.1.1's console can keep drawing on the
/// screen after a client took it, while a log drain that began earlier is
/// still running. Repaint everything at these times (ms after start); a
/// drain that old has ended by the last one. Remove with the kernel fix.
const CONSOLE_GUARD_MS: [u64; 6] = [250, 500, 1000, 2000, 3500, 5000];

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

fn main() -> ExitCode {
    if std::env::args().nth(1).is_some_and(|a| a == "-h" || a == "--help") {
        println!(
            "usage: sovereign-compositor\n  the desktop session (started by sovereign-init; Ctrl+Alt+Backspace leaves it)"
        );
        return ExitCode::SUCCESS;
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

    let started = Instant::now();
    let ms = || u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    let (w, h) = backend.size();
    let mut desktop = Desktop::new(w, h);
    desktop.set_clock(&clock_text(unix_now().as_secs()));
    for line in desktop.take_log() {
        log!("{line}");
    }
    draw_frame(&mut desktop, &mut backend).map_err(Fatal::Failed)?;
    let (px, py) = desktop.pointer();
    log!("ready {w}x{h} on {}, font {}, pointer at {px},{py}", backend.describe(), desktop.metrics().font.name);
    let mut last_frame = ms();
    let mut guard = CONSOLE_GUARD_MS.iter().copied().peekable();

    loop {
        let now = ms();
        while guard.next_if(|&at| at <= now).is_some() {
            desktop.damage_screen();
        }
        let to_minute = 60_000 - u64::try_from(unix_now().as_millis() % 60_000).unwrap_or(0);
        let mut timeout = to_minute;
        if let Some(d) = desktop.deadline() {
            timeout = timeout.min(d.saturating_sub(now));
        }
        if let Some(&at) = guard.peek() {
            timeout = timeout.min(at.saturating_sub(now));
        }
        if desktop.has_damage() {
            timeout = timeout.min((last_frame + FRAME_MS).saturating_sub(now));
        }
        let ready =
            poller.wait(Some(Duration::from_millis(timeout))).map_err(|e| Fatal::Failed(format!("epoll: {e}")))?;
        let now = ms();
        for token in ready {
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
        for line in desktop.take_log() {
            log!("{line}");
        }
        if let Some(handoff) = desktop.exit_request() {
            return Ok(handoff);
        }
        if desktop.has_damage() && now >= last_frame + FRAME_MS {
            draw_frame(&mut desktop, &mut backend).map_err(Fatal::Failed)?;
            last_frame = now;
        }
    }
}
