//! `sovereign-shell`: connects [`Shell`] to the compositor.
//!
//! The compositor starts it once it listens at `sovereign_wire::SOCKET`.
//! Each window gets a sealed memfd [`Surface`] at its `Attach`; before
//! every commit the damaged rows of the shell's image are copied into it.
//! The shell ends when the compositor closes the connection (exit 0) or
//! refuses it (exit 1).

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use sovereign_gfx::Image;
use sovereign_sdk::shm::Surface;
use sovereign_sdk::unix::Stream;
use sovereign_shell::Shell;
use sovereign_wire::{Area, Decoder, Event, Message, Request, SOCKET};

macro_rules! log {
    ($($t:tt)*) => { println!("sovereign-shell: {}", format_args!($($t)*)) };
}

/// How long to keep trying to connect.
const CONNECT_FOR: Duration = Duration::from_secs(5);

fn main() -> ExitCode {
    if std::env::args().nth(1).is_some_and(|a| a == "-h" || a == "--help") {
        println!("usage: sovereign-shell\n  the desktop shell (started by sovereign-compositor)");
        return ExitCode::SUCCESS;
    }
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            log!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

fn connect() -> Result<Stream, String> {
    let start = Instant::now();
    loop {
        match Stream::connect(SOCKET) {
            Ok(s) => return Ok(s),
            Err(e) if start.elapsed() > CONNECT_FOR => return Err(format!("connect to @{SOCKET}: {e}")),
            Err(_) => std::thread::sleep(Duration::from_millis(100)),
        }
    }
}

/// Send all of `bytes`, `surface` riding on the first one.
fn send_all(stream: &Stream, mut bytes: &[u8], mut surface: Option<&Surface>) -> Result<(), String> {
    while !bytes.is_empty() {
        let n = stream.send(bytes, surface).map_err(|e| format!("send: {e}"))?;
        if n == 0 {
            return Err("send: connection closed".into());
        }
        bytes = &bytes[n..];
        surface = None;
    }
    Ok(())
}

/// Copy `area` of `img` into `surface` (same size).
fn copy(img: &Image, surface: &mut Surface, area: Area) {
    let Some(a) = area.clip(surface.width().min(img.width()), surface.height().min(img.height())) else { return };
    let stride = surface.width() as usize;
    let px = surface.pixels();
    for y in a.y..a.y + a.h {
        let (x0, x1) = (a.x as usize, (a.x + a.w) as usize);
        let at = y as usize * stride;
        px[at + x0..at + x1].copy_from_slice(&img.row(y)[x0..x1]);
    }
}

/// Send the shell's requests, with surfaces.
fn flush(stream: &Stream, shell: &mut Shell, surfaces: &mut BTreeMap<u32, Surface>) -> Result<(), String> {
    for req in shell.take_requests() {
        let mut attach = None;
        match &req {
            Request::Attach { id, width, height, .. } => {
                let img = shell.image(*id).ok_or("attach for a window the shell lacks")?;
                let mut s = Surface::new(*width, *height).map_err(|e| format!("surface: {e}"))?;
                copy(img, &mut s, Area::new(0, 0, *width, *height));
                surfaces.insert(*id, s);
                attach = Some(*id);
            }
            Request::Commit { id, damage, .. } => {
                let (Some(img), Some(s)) = (shell.image(*id), surfaces.get_mut(id)) else { continue };
                let whole = [Area::new(0, 0, s.width(), s.height())];
                for a in if damage.is_empty() { &whole[..] } else { &damage[..] } {
                    copy(img, s, *a);
                }
            }
            _ => {}
        }
        let mut bytes = Vec::new();
        req.encode(&mut bytes);
        send_all(stream, &bytes, attach.and_then(|id| surfaces.get(&id)))?;
    }
    // Surfaces of windows the user closed.
    surfaces.retain(|id, _| shell.image(*id).is_some());
    Ok(())
}

fn run() -> Result<(), String> {
    let stream = connect()?;
    let mut shell = Shell::new();
    let mut surfaces = BTreeMap::new();
    let mut decoder = Decoder::new();
    let mut buf = vec![0u8; 16 << 10];
    flush(&stream, &mut shell, &mut surfaces)?;
    loop {
        let mut fds = Vec::new();
        let n = stream.recv(&mut buf, &mut fds).map_err(|e| format!("recv: {e}"))?;
        if n == 0 {
            log!("the compositor closed the connection");
            return Ok(());
        }
        // The compositor never sends descriptors: drop (close) any.
        drop(fds);
        decoder.push(&buf[..n]).map_err(|e| e.to_string())?;
        while let Some(ev) = decoder.next_message::<Event>().map_err(|e| e.to_string())? {
            shell.handle(ev)?;
        }
        for line in shell.take_log() {
            log!("{line}");
        }
        flush(&stream, &mut shell, &mut surfaces)?;
    }
}
