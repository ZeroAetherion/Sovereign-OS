// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! `sovereign-monitor`: the system monitor window.
//!
//! Connects to the compositor, opens its window and reads `/proc` every
//! [`PERIOD`]: `stat`, `meminfo`, `loadavg`, `uptime` and every
//! `<pid>/stat`. Ends when the window closes or the compositor goes.

#![forbid(unsafe_code)]

use std::process::ExitCode;
use std::time::{Duration, Instant};

use sovereign_client::Connection;
use sovereign_monitor::{Monitor, NAME, Sample};
use sovereign_sdk::poll::Poller;
use sovereign_sdk::sysinfo;

macro_rules! log {
    ($($t:tt)*) => { println!("sovereign-monitor: {}", format_args!($($t)*)) };
}

/// Time between two readings.
const PERIOD: Duration = Duration::from_secs(1);

fn main() -> ExitCode {
    if std::env::args().nth(1).is_some_and(|a| a == "-h" || a == "--help") {
        println!("usage: {NAME}\n  CPU, memory and processes in a window (started from the Apps menu)");
        return ExitCode::SUCCESS;
    }
    match run() {
        Ok(why) => {
            log!("{why}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            log!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

fn read() -> Sample {
    Sample {
        cpu: sysinfo::read_cpu_stat(),
        mem: sysinfo::read_meminfo(),
        load: sysinfo::read_loadavg(),
        uptime: sysinfo::read_uptime(),
        procs: sysinfo::processes(),
    }
}

fn flush(conn: &mut Connection, mon: &mut Monitor) -> Result<(), String> {
    let reqs = mon.take_requests();
    conn.send(reqs, |id| mon.image(id))
}

fn run() -> Result<&'static str, String> {
    let mut conn = Connection::connect(Duration::from_secs(5))?;
    let mut mon = Monitor::new();
    let mut poller = Poller::new().map_err(|e| format!("epoll: {e}"))?;
    conn.watch(&poller, 0)?;
    flush(&mut conn, &mut mon)?;
    let mut next = Instant::now();
    loop {
        let now = Instant::now();
        if now >= next {
            mon.sample(read());
            next = now + PERIOD;
        }
        flush(&mut conn, &mut mon)?;
        let ready =
            poller.wait(Some(next.saturating_duration_since(Instant::now()))).map_err(|e| format!("epoll: {e}"))?;
        if ready.is_empty() {
            continue;
        }
        let Some(events) = conn.recv()? else { return Ok("the compositor closed the connection") };
        for ev in events {
            mon.handle(ev)?;
        }
        for line in mon.take_log() {
            log!("{line}");
        }
        if mon.closed() {
            return Ok("window closed");
        }
    }
}
