//! `drmtest`: display and input bring-up on Popcorn.
//!
//! 1. Opens `/dev/dri/card0`, finds the connected output, creates two dumb
//!    buffers with the colour bars and shows the first (mode setting).
//! 2. Page-flips to the second and waits for the completion event (epoll).
//! 3. Grabs the USB keyboard and mouse and moves an orange square with the
//!    mouse, sending only the two changed squares to the kernel (`DIRTYFB`).
//!    Buttons, wheel and keys are logged; Esc ends.
//!
//! Every step is logged on stderr (the serial console keeps it while the
//! screen shows the buffer), which the QEMU smoke test reads.

#![forbid(unsafe_code)]

use std::process::ExitCode;
use std::time::{Duration, Instant};

use sovereign_drmtest::{Pointer, draw_cursor, draw_pattern};
use sovereign_sdk::console;
use sovereign_sdk::drm::{self, Card, Format, Rect};
use sovereign_sdk::evdev::{self, Device};
use sovereign_sdk::poll::Poller;

const CARD: u64 = 0;
const KEYBOARD: u64 = 1;
const MOUSE: u64 = 2;
const FLIP_COOKIE: u64 = 0x5eed;

macro_rules! log {
    ($($t:tt)*) => { eprintln!("drmtest: {}", format_args!($($t)*)) };
}

fn main() -> ExitCode {
    if std::env::args().nth(1).is_some_and(|a| a == "-h" || a == "--help") {
        println!("usage: drmtest\n  colour bars on the display; the mouse moves a square; Esc ends");
        return ExitCode::SUCCESS;
    }
    let r = run();
    // The terminal collected the keys typed meanwhile (PUI-7): drop them.
    let _ = console::discard_input();
    match r {
        Ok(()) => {
            log!("done");
            ExitCode::SUCCESS
        }
        Err(e) => {
            log!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), String> {
    let card = Card::open(drm::CARD0).map_err(|e| format!("{}: {e}", drm::CARD0))?;
    let (driver, desc) = card.driver().map_err(|e| format!("version: {e}"))?;
    card.set_master().map_err(|e| format!("DRM master: {e}"))?;
    let out = card.find_output().map_err(|e| format!("output: {e}"))?;
    let (w, h) = (out.mode.width, out.mode.height);
    log!(
        "{driver} ({desc}): output {}x{}@{} on connector {} crtc {}, {}x{} mm",
        w,
        h,
        out.mode.refresh,
        out.connector,
        out.crtc,
        out.size_mm.0,
        out.size_mm.1
    );

    let full = Rect::new(0, 0, w, h);
    let mut bufs = Vec::new();
    let mut fbs = Vec::new();
    for _ in 0..2 {
        let mut b = card.create_dumb(w, h).map_err(|e| format!("dumb buffer: {e}"))?;
        let stride = b.stride();
        draw_pattern(b.pixels_mut(), stride, w, full);
        fbs.push(card.add_framebuffer(&b, Format::Xrgb8888).map_err(|e| format!("ADDFB2: {e}"))?);
        bufs.push(b);
    }
    card.show(&out, &fbs[0]).map_err(|e| format!("SETCRTC: {e}"))?;
    log!("showing fb {} (XRGB8888, stride {} px)", fbs[0].id(), bufs[0].stride());

    let mut poller = Poller::new().map_err(|e| format!("epoll: {e}"))?;
    poller.add(&card, CARD).map_err(|e| format!("epoll card: {e}"))?;
    let started = Instant::now();
    card.page_flip(&out, &fbs[1], FLIP_COOKIE).map_err(|e| format!("PAGE_FLIP: {e}"))?;
    let mut flipped = None;
    while flipped.is_none() && started.elapsed() < Duration::from_secs(2) {
        poller.wait(Some(Duration::from_millis(100))).map_err(|e| format!("epoll: {e}"))?;
        for ev in card.read_events().map_err(|e| format!("read events: {e}"))? {
            if let drm::Event::FlipComplete { cookie: FLIP_COOKIE, sequence } = ev {
                flipped = Some(sequence);
            }
        }
    }
    let sequence = flipped.ok_or("page flip: no completion event within 2 s")?;
    log!("page flip to fb {} completed (vblank {sequence}, {} ms)", fbs[1].id(), started.elapsed().as_millis());
    let (fb, buf) = (&fbs[1], &mut bufs[1]);

    let mut kbd = open_input(evdev::KEYBOARD, "keyboard", |c| c.is_keyboard())?;
    let mut mouse = open_input(evdev::MOUSE, "mouse", |c| c.is_pointer())?;
    poller.add(&kbd, KEYBOARD).map_err(|e| format!("epoll keyboard: {e}"))?;
    poller.add(&mouse, MOUSE).map_err(|e| format!("epoll mouse: {e}"))?;

    let stride = buf.stride();
    let mut ptr = Pointer::centred(w, h);
    draw_cursor(buf.pixels_mut(), stride, ptr.square());
    card.dirty(fb, &[ptr.square()]).map_err(|e| format!("DIRTYFB: {e}"))?;
    log!("ready {w}x{h}, pointer at {},{} (move the mouse; Esc ends)", ptr.x, ptr.y);

    let (mut dx, mut dy) = (0i64, 0i64);
    loop {
        for token in poller.wait(None).map_err(|e| format!("epoll: {e}"))? {
            match token {
                KEYBOARD => {
                    for ev in kbd.read_available().map_err(|e| format!("keyboard: {e}"))? {
                        if ev.is_key_press() {
                            if ev.code == evdev::KEY_ESC {
                                log!("Esc pressed");
                                return Ok(());
                            }
                            log!("key {} pressed", ev.code);
                        }
                    }
                }
                MOUSE => {
                    for ev in mouse.read_available().map_err(|e| format!("mouse: {e}"))? {
                        match (ev.kind, ev.code) {
                            (evdev::EV_REL, evdev::REL_X) => dx += i64::from(ev.value),
                            (evdev::EV_REL, evdev::REL_Y) => dy += i64::from(ev.value),
                            (evdev::EV_REL, evdev::REL_WHEEL) => log!("wheel {:+}", ev.value),
                            (evdev::EV_KEY, code @ (evdev::BTN_LEFT | evdev::BTN_RIGHT | evdev::BTN_MIDDLE)) => {
                                let name = match code {
                                    evdev::BTN_LEFT => "left",
                                    evdev::BTN_RIGHT => "right",
                                    _ => "middle",
                                };
                                log!("button {name} {}", if ev.value != 0 { "down" } else { "up" });
                            }
                            (evdev::EV_SYN, evdev::SYN_REPORT) if dx != 0 || dy != 0 => {
                                let next = ptr.moved(dx, dy);
                                (dx, dy) = (0, 0);
                                let (old, new) = (ptr.square(), next.square());
                                draw_pattern(buf.pixels_mut(), stride, w, old);
                                draw_cursor(buf.pixels_mut(), stride, new);
                                card.dirty(fb, &[old, new]).map_err(|e| format!("DIRTYFB: {e}"))?;
                                ptr = next;
                                log!("pointer at {},{}", ptr.x, ptr.y);
                            }
                            _ => {}
                        }
                    }
                }
                _ => {
                    let _ = card.read_events();
                }
            }
        }
    }
}

fn open_input(path: &str, what: &str, ok: impl Fn(&evdev::Capabilities) -> bool) -> Result<Device, String> {
    let dev = Device::open_nonblocking(path).map_err(|e| format!("{what} {path}: {e}"))?;
    let caps = dev.capabilities().map_err(|e| format!("{what} capabilities: {e}"))?;
    if !ok(&caps) {
        return Err(format!("{path} is not a {what}"));
    }
    dev.grab(true).map_err(|e| format!("{what} grab: {e}"))?;
    log!("{what} {path} '{}' grabbed", dev.name().unwrap_or_default());
    Ok(dev)
}
