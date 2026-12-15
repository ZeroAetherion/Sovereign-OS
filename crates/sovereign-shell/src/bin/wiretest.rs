// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! `wiretest`: checks, on the running kernel, what the compositor relies
//! on to take window contents from clients safely:
//!
//! 1. a sealed memfd [`Surface`] crosses an `AF_UNIX` socket with
//!    `SCM_RIGHTS` and reads back through [`SharedImage`] (a read-only
//!    mapping, copied out), including later writes by its maker;
//! 2. a surface claimed larger than its memfd is refused;
//! 3. a stride that runs past the memfd is refused;
//! 4. a descriptor that is not a memfd (a regular file) is refused;
//! 5. protocol messages survive the socket intact, and garbage is refused.
//!
//! Run from the console shell; prints `wiretest: all N checks passed` or
//! the first failure (exit 1).

#![forbid(unsafe_code)]

use std::process::ExitCode;

use sovereign_sdk::shm::{Incoming, SharedImage, Surface};
use sovereign_sdk::unix::Stream;
use sovereign_wire::{Area, Decoder, Message, Request, VERSION};

type Check = Result<(), String>;
/// A named check.
type Named = (&'static str, fn() -> Check);

const W: u32 = 64;
const H: u32 = 32;

fn pattern(x: u32, y: u32) -> u32 {
    0xff00_0000 | (y << 8) | x
}

/// Send `s` over a fresh socketpair; the descriptor that arrives.
fn pass(s: &Surface) -> Result<Incoming, String> {
    let (a, b) = Stream::pair().map_err(|e| format!("socketpair: {e}"))?;
    a.send(b"surface", Some(s)).map_err(|e| format!("send: {e}"))?;
    let mut buf = [0u8; 16];
    let mut fds = Vec::new();
    let n = b.recv(&mut buf, &mut fds).map_err(|e| format!("recv: {e}"))?;
    if n != 7 || fds.len() != 1 {
        return Err(format!("received {n} bytes and {} descriptors", fds.len()));
    }
    fds.pop().ok_or_else(|| "no descriptor".into())
}

fn surface() -> Result<Surface, String> {
    let mut s = Surface::new(W, H).map_err(|e| format!("sealed surface: {e}"))?;
    for (i, p) in s.pixels().iter_mut().enumerate() {
        *p = pattern(i as u32 % W, i as u32 / W);
    }
    Ok(s)
}

fn round_trip() -> Check {
    let mut s = surface()?;
    let img = SharedImage::open(pass(&s)?, W, H, W).map_err(|e| format!("open: {e}"))?;
    let mut row = vec![0u32; W as usize];
    for y in [0, H / 2, H - 1] {
        if !img.read_row(0, y, &mut row) || row.iter().enumerate().any(|(x, &p)| p != pattern(x as u32, y)) {
            return Err(format!("row {y} differs"));
        }
    }
    s.pixels()[(W + 3) as usize] = 0x1234_5678;
    let mut one = [0u32; 1];
    if !img.read_row(3, 1, &mut one) || one[0] != 0x1234_5678 {
        return Err("a later write by the maker is not seen".into());
    }
    if img.read_row(W - 1, 0, &mut [0; 2]) || img.read_row(0, H, &mut one) {
        return Err("a read outside the surface was allowed".into());
    }
    Ok(())
}

fn too_tall() -> Check {
    match SharedImage::open(pass(&surface()?)?, W, H + 1, W) {
        Ok(_) => Err("accepted".into()),
        Err(_) => Ok(()),
    }
}

fn stride_too_long() -> Check {
    match SharedImage::open(pass(&surface()?)?, W, H, W + 1) {
        Ok(_) => Err("accepted".into()),
        Err(_) => Ok(()),
    }
}

fn not_a_memfd() -> Check {
    let file = std::fs::File::open("/etc/os-release").map_err(|e| format!("/etc/os-release: {e}"))?;
    let (a, b) = Stream::pair().map_err(|e| format!("socketpair: {e}"))?;
    a.send_file(b"file", &file).map_err(|e| format!("send: {e}"))?;
    let mut buf = [0u8; 8];
    let mut fds = Vec::new();
    b.recv(&mut buf, &mut fds).map_err(|e| format!("recv: {e}"))?;
    let fd = fds.pop().ok_or("no descriptor arrived")?;
    match SharedImage::open(fd, 1, 1, 1) {
        Ok(_) => Err("a regular file was accepted as a surface".into()),
        Err(_) => Ok(()),
    }
}

fn protocol() -> Check {
    let (a, b) = Stream::pair().map_err(|e| format!("socketpair: {e}"))?;
    let reqs = [
        Request::Hello { version: VERSION, name: "wiretest".into() },
        Request::Commit { id: 1, serial: 9, damage: vec![Area::new(1, 2, 3, 4)] },
    ];
    let mut bytes = Vec::new();
    for r in &reqs {
        r.encode(&mut bytes);
    }
    bytes.extend_from_slice(&[0x77, 0x00, 0x00, 0x00]);
    a.send(&bytes, None).map_err(|e| format!("send: {e}"))?;
    let mut buf = vec![0u8; bytes.len()];
    let mut fds = Vec::new();
    let mut got = 0;
    while got < bytes.len() {
        let n = b.recv(&mut buf[got..], &mut fds).map_err(|e| format!("recv: {e}"))?;
        if n == 0 {
            return Err("connection closed early".into());
        }
        got += n;
    }
    let mut d = Decoder::new();
    d.push(&buf).map_err(|e| e.to_string())?;
    for want in &reqs {
        let m = d.next_message::<Request>().map_err(|e| e.to_string())?;
        if m.as_ref() != Some(want) {
            return Err(format!("decoded {m:?}"));
        }
    }
    match d.next_message::<Request>() {
        Err(_) => Ok(()),
        Ok(m) => Err(format!("an unknown opcode decoded as {m:?}")),
    }
}

fn main() -> ExitCode {
    let checks: [Named; 5] = [
        ("sealed surface passes over SCM_RIGHTS and reads back by copy", round_trip),
        ("surface larger than its memfd refused", too_tall),
        ("stride past the memfd refused", stride_too_long),
        ("non-memfd descriptor refused", not_a_memfd),
        ("messages survive the socket, garbage refused", protocol),
    ];
    for (name, check) in checks {
        if let Err(e) = check() {
            println!("wiretest: FAILED: {name}: {e}");
            return ExitCode::FAILURE;
        }
        println!("wiretest: ok: {name}");
    }
    println!("wiretest: all {} checks passed", checks.len());
    ExitCode::SUCCESS
}
