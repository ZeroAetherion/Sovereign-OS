// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! `uriel-index-angel`: Uriel's file index Angel (`/etc/angels/uriel-index.angel`,
//! kept running by `dominion-init`).
//!
//! Scans the RAM root under [`Policy`] (never `/proc`, `/sys`, `/dev`,
//! `/boot`, the assistant's keys or state, or secrets-named files), then
//! serves `app.fs.search` and `app.fs.status` (`PUBLIC`) on
//! `/dev/aetherion-bus` and rescans every [`RESCAN`] (incremental: only new
//! or changed files are read; quiet: a rescan logs a line only when the
//! number of unreadable entries changed). Each scan is a numbered *Scribe*
//! pass (`Scribe pass N: indexed ...`). It keeps only what it needs of the
//! kernel's capabilities: the volume READ-only and the `app` namespace.
//!
//! `uriel-index-angel --query WORDS [ROOT]` scans once and prints the hits
//! (no bus): for testing on any host.

#![forbid(unsafe_code)]

use std::process::ExitCode;
use std::time::{Duration, Instant};

use sovereign_choir::WorkerKind;
use sovereign_fs_ux::index::{Index, ScanStats};
use sovereign_fs_ux::intents::{self, MAX_HITS, SEARCH, STATUS};
use sovereign_fs_ux::policy::Policy;
use sovereign_sdk::bus::{Bus, Event, bool_field, str_field, u64_field};
use sovereign_sdk::caps::{self, Kind};
use sovereign_sdk::poll::Poller;

/// Time between two scans.
const RESCAN: Duration = Duration::from_secs(20);
/// `EINVAL`.
const EINVAL: i64 = 22;

/// One `write` per line: the console is shared.
macro_rules! say {
    ($($t:tt)*) => {{
        use std::io::Write as _;
        let line = format!("uriel-index-angel: {}\n", format_args!($($t)*));
        let _ = std::io::stdout().lock().write_all(line.as_bytes());
    }};
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        Some("-h" | "--help") => {
            println!(
                "usage: uriel-index-angel            serve app.fs.search / app.fs.status (Uriel's index Angel)\n       \
                 uriel-index-angel --query WORDS [ROOT]   scan ROOT (default /) once and print the hits"
            );
            return ExitCode::SUCCESS;
        }
        Some("--query") => match args.get(1) {
            Some(q) => query(q, args.get(2).map_or("", String::as_str)),
            None => Err("--query needs WORDS".into()),
        },
        Some(other) => Err(format!("unknown argument {other:?}")),
        None => serve(),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            say!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

/// `Scribe pass N: indexed ...`.
fn stats_line(pass: u64, s: &ScanStats, len: usize, took: Duration) -> String {
    format!(
        "{} pass {pass}: indexed {len} files ({} text, {} words): {} read ({} bytes), {} excluded, {} limited, {} errors in {} ms",
        WorkerKind::Scribe,
        s.text,
        s.words,
        s.hashed,
        s.bytes,
        s.excluded,
        s.limited,
        s.errors,
        took.as_millis()
    )
}

fn query(q: &str, root: &str) -> Result<(), String> {
    let mut ix = Index::new(Policy::for_root(root));
    let t = Instant::now();
    let s = ix.scan();
    say!("{}", stats_line(1, &s, ix.len(), t.elapsed()));
    for h in ix.search(q, MAX_HITS as usize) {
        let hash = h.hash.map_or_else(|| "-".repeat(16), |x| x.to_hex()[..16].to_string());
        println!("{hash} {}:{} {}{}", h.path, h.line, h.snippet, if h.stale { " (stale)" } else { "" });
    }
    Ok(())
}

/// Keep the volume READ-only and the `app` namespace; drop the rest.
fn narrow() {
    if !caps::supported() {
        say!("kernel capability scopes unavailable");
        return;
    }
    for k in Kind::RESTRICTABLE {
        let keep = match k {
            Kind::Volume => caps::READ,
            Kind::AppNamespace => caps::WRITE,
            _ => 0,
        };
        match caps::restrict(k, keep) {
            Ok(()) => {}
            Err(e) if e.raw_os_error() == Some(2) => {} // not held
            Err(e) => say!("could not narrow the {} capability: {e}", k.name()),
        }
    }
    if let Err(e) = caps::set_child_scope(None, 0) {
        say!("could not empty the child scope: {e}");
    }
    let kept: Vec<String> = caps::list().unwrap_or_default().iter().map(ToString::to_string).collect();
    say!("kernel capabilities: {}", kept.join(", "));
}

fn serve() -> Result<(), String> {
    narrow();
    let mut ix = Index::new(Policy::for_root(""));
    let t = Instant::now();
    let s = ix.scan();
    let mut pass = 1;
    say!("{}", stats_line(pass, &s, ix.len(), t.elapsed()));
    let first_errors = s.errors;

    let mut bus = Bus::open().map_err(|e| format!("{}: {e}", sovereign_sdk::bus::PATH))?;
    for name in [SEARCH, STATUS] {
        let specs = intents::specs(name).ok_or("no specs")?;
        bus.register(name, intents::VERSION, true, specs).map_err(|e| format!("register {name}: {e}"))?;
    }
    say!("serving {SEARCH} and {STATUS}");
    let mut poller = Poller::new().map_err(|e| format!("epoll: {e}"))?;
    poller.add(&bus, 0).map_err(|e| format!("epoll: {e}"))?;
    let mut next = Instant::now() + RESCAN;
    let mut last_errors = first_errors;
    loop {
        let left = next.saturating_duration_since(Instant::now());
        poller.wait(Some(left)).map_err(|e| format!("epoll: {e}"))?;
        while let Some(ev) = bus.recv().map_err(|e| format!("bus: {e}"))? {
            let Event::Delivery { token, pid, name, fields } = ev else { continue };
            let (result, data) = match name.as_str() {
                SEARCH => {
                    let q = str_field(&fields, 0).unwrap_or("");
                    let limit = u64_field(&fields, 1).unwrap_or(10).clamp(1, MAX_HITS) as usize;
                    let hits = ix.search(q, limit);
                    let (data, n) = intents::format_hits(&hits);
                    say!("search from pid {pid}: {} words, {n} hits", q.split_whitespace().count());
                    (n as i64, data)
                }
                STATUS => {
                    let s = ix.stats();
                    let line = if bool_field(&fields, 0).unwrap_or(false) {
                        format!(
                            "{} files, {} text, {} words, {} excluded, {} limited, {} errors, Scribe pass {pass}",
                            ix.len(),
                            s.text,
                            s.words,
                            s.excluded,
                            s.limited,
                            s.errors
                        )
                    } else {
                        format!("{} files, Scribe pass {pass}", ix.len())
                    };
                    (ix.len() as i64, line.into_bytes())
                }
                _ => (-EINVAL, Vec::new()),
            };
            if let Err(e) = bus.answer(token, result, data) {
                say!("answer to pid {pid}: {e}");
            }
        }
        if Instant::now() >= next {
            let t = Instant::now();
            let s = ix.scan();
            pass += 1;
            // Quiet: changed files are re-indexed silently; only a change
            // in the number of unreadable entries is worth a console line.
            if s.errors != last_errors {
                say!("rescan: {}", stats_line(pass, &s, ix.len(), t.elapsed()));
                last_errors = s.errors;
            }
            next = Instant::now() + RESCAN;
        }
    }
}
