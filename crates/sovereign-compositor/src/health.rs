// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! The System Health deck's live view of the Sovereign Kingdom: the three
//! Spheres and nine Choirs, the four Archangels with the Angels init keeps
//! running for them (`/run/angels/status`, read about once a second while
//! the tab is shown), the file index's Scribe passes (`app.fs.status` from
//! `uriel-index-angel`) and the Worker Angels the assistant ran in this
//! session (Scout, Scribe, Sentinel, Watcher), as the compositor saw them
//! in its events.
//!
//! No I/O here: the binary reads the record and the index; this module
//! turns them into the deck's lines ([`lines`], always [`ROWS`] of them, so
//! the box does not jump) and one log line ([`summary`]) whose content
//! changes only when something but a clock moved.

use sovereign_choir::kingdom::{Choir, PRINCIPALITIES, Sphere};
use sovereign_choir::status::{Record, State};
use sovereign_choir::{Archangel, WorkerKind};

/// Lines the view takes above the deck's cards.
pub const ROWS: usize = 8;

/// What was read for the view.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Kingdom {
    /// Init's record, or why it could not be read (`None`: not read yet).
    pub angels: Option<Result<Vec<Record>, String>>,
    /// System uptime (ms) when the record was read.
    pub uptime_ms: u64,
    /// `uriel-index-angel`'s status line (`312 files, Scribe pass 9`), if
    /// it answered.
    pub index: Option<String>,
}

/// The assistant's Worker Angels in this session.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Workers {
    /// Tool runs by worker ([`WorkerKind::ALL`] order).
    pub runs: [u32; 4],
    /// The worker of an action waiting at Michael's gate.
    pub waiting: Option<WorkerKind>,
    /// A Watcher waits on a sign-in.
    pub signin: bool,
}

impl Workers {
    /// `w` ran a tool.
    pub fn ran(&mut self, w: WorkerKind) {
        if let Some(i) = WorkerKind::ALL.iter().position(|x| *x == w) {
            self.runs[i] = self.runs[i].saturating_add(1);
        }
    }

    fn count(&self, w: WorkerKind) -> u32 {
        WorkerKind::ALL.iter().position(|x| *x == w).map_or(0, |i| self.runs[i])
    }
}

/// `3m 05s`, `1h 02m`, `12s`.
pub fn duration(ms: u64) -> String {
    let s = ms / 1000;
    match s {
        0..60 => format!("{s}s"),
        60..3600 => format!("{}m {:02}s", s / 60, s % 60),
        _ => format!("{}h {:02}m", s / 3600, (s / 60) % 60),
    }
}

fn angel_text(r: &Record, now_ms: u64) -> String {
    match r.state {
        State::Running => {
            let pid = r.pid.map_or_else(String::new, |p| format!(", pid {p}"));
            let up = r.since_ms.map_or_else(String::new, |t| format!(", up {}", duration(now_ms.saturating_sub(t))));
            let starts = if r.starts == 1 { "1 start".to_string() } else { format!("{} starts", r.starts) };
            format!("{} running{pid}{up}, {starts}", r.name)
        }
        State::Waiting => {
            format!("{} waiting to restart (last: {})", r.name, r.last_exit.as_deref().unwrap_or("not started"))
        }
        State::Absent => format!("{} absent (no program)", r.name),
    }
}

fn sphere_line(s: Sphere, k: &Kingdom) -> String {
    let choirs: Vec<String> = s.choirs().iter().map(|c: &Choir| format!("{} {}", c.rank(), c.name())).collect();
    let note = match s {
        Sphere::First => "ring 0: Aetherion; the audit record".to_string(),
        Sphere::Second => "dominion-init is PID 1; Powers planned".to_string(),
        Sphere::Third => {
            let (running, all) = match &k.angels {
                Some(Ok(v)) => (v.iter().filter(|r| r.state == State::Running).count(), v.len()),
                _ => (0, 0),
            };
            format!("{} realms, {running} of {all} angels running", PRINCIPALITIES.len())
        }
    };
    format!("{:<14} {:<40} {note}", format!("{}:", s.name()), choirs.join("  "))
}

fn archangel_line(a: Archangel, k: &Kingdom, w: &Workers) -> String {
    let angels: Vec<String> = match &k.angels {
        Some(Ok(v)) => v.iter().filter(|r| r.archangel == a).map(|r| angel_text(r, k.uptime_ms)).collect(),
        _ => Vec::new(),
    };
    let text = match a {
        Archangel::Michael => match w.waiting {
            Some(worker) => format!("security: a {worker} waits at the Tier-2/3 gate"),
            None => "security: the Tier-2/3 gate, nothing waiting".into(),
        },
        Archangel::Raphael => {
            let restarts: u32 = match &k.angels {
                Some(Ok(v)) => v.iter().map(|r| r.starts.saturating_sub(1)).sum(),
                _ => 0,
            };
            match restarts {
                0 => "health: no angel restarted".into(),
                n => format!("health: {n} angel restart{}", if n == 1 { "" } else { "s" }),
            }
        }
        _ => match (&k.angels, angels.is_empty()) {
            (None, _) => "waiting for init's record".into(),
            (Some(Err(e)), _) => format!("no record: {e}"),
            (Some(Ok(_)), true) => "no angel".into(),
            (Some(Ok(_)), false) => angels.join("; "),
        },
    };
    let index = match (a, &k.index) {
        (Archangel::Uriel, Some(i)) => format!("; index: {i}"),
        _ => String::new(),
    };
    format!("{:<8} {text}{index}", a.name())
}

fn workers_line(w: &Workers) -> String {
    let counts: Vec<String> = WorkerKind::ALL.iter().map(|k| format!("{k} {}", w.count(*k))).collect();
    let mut now = Vec::new();
    if w.signin {
        now.push("a Watcher waits on a sign-in".to_string());
    }
    if let Some(k) = w.waiting {
        now.push(format!("a {k} at Michael's gate"));
    }
    let now = if now.is_empty() { String::new() } else { format!("; now: {}", now.join(", ")) };
    format!("{:<8} {}{now}", "Workers", counts.join("  "))
}

/// The view's [`ROWS`] lines.
pub fn lines(k: &Kingdom, w: &Workers) -> Vec<String> {
    let mut out: Vec<String> = Sphere::ALL.iter().map(|s| sphere_line(*s, k)).collect();
    out.extend(Archangel::ALL.iter().map(|a| archangel_line(*a, k, w)));
    out.push(workers_line(w));
    debug_assert_eq!(out.len(), ROWS);
    out
}

/// One log line: the Kingdom's shape, every Angel's state, the index and
/// the workers (no pids or times, so it changes only when they do).
pub fn summary(k: &Kingdom, w: &Workers) -> String {
    let angels = match &k.angels {
        None => "not read yet".to_string(),
        Some(Err(e)) => format!("unreadable ({e})"),
        Some(Ok(v)) if v.is_empty() => "none".into(),
        Some(Ok(v)) => v.iter().map(|r| format!("{} {}", r.name, r.state)).collect::<Vec<_>>().join(", "),
    };
    let index = match &k.index {
        // The pass number moves every 20 s: only whether it answers.
        Some(_) => "answering",
        // Not answered yet, or the last question timed out or was refused:
        // the next tick asks again.
        None => "asking...",
    };
    let workers: Vec<String> = WorkerKind::ALL.iter().map(|x| format!("{x} {}", w.count(*x))).collect();
    format!(
        "health view: {} spheres, {} choirs, {} archangels; angels: {angels}; index: {index}; workers: {}",
        Sphere::ALL.len(),
        Choir::ALL.len(),
        Archangel::ALL.len(),
        workers.join(", ")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(name: &str, a: Archangel, state: State, starts: u32) -> Record {
        Record {
            name: name.into(),
            archangel: a,
            state,
            pid: (state == State::Running).then_some(12),
            starts,
            since_ms: Some(1_000),
            last_exit: (starts > 1).then(|| "exit status 1".into()),
        }
    }

    #[test]
    fn the_view() {
        let mut w = Workers::default();
        let empty = lines(&Kingdom::default(), &w);
        assert_eq!(empty.len(), ROWS);
        assert_eq!(empty[4], "Gabriel  waiting for init's record");
        let k = Kingdom {
            angels: Some(Ok(vec![
                record("gabriel-net", Archangel::Gabriel, State::Running, 1),
                record("uriel-index", Archangel::Uriel, State::Running, 2),
            ])),
            uptime_ms: 186_000,
            index: Some("312 files, Scribe pass 9".into()),
        };
        w.ran(WorkerKind::Scout);
        w.ran(WorkerKind::Scout);
        w.ran(WorkerKind::Scribe);
        w.waiting = Some(WorkerKind::Watcher);
        let l = lines(&k, &w);
        assert_eq!(l[0], "First Sphere:  1 Seraphim  2 Cherubim  3 Ophanim        ring 0: Aetherion; the audit record");
        assert!(l[2].starts_with("Third Sphere:  7 Principalities  8 Archangels  9 Angels"), "{}", l[2]);
        assert!(l[2].ends_with("4 realms, 2 of 2 angels running"), "{}", l[2]);
        assert_eq!(l[3], "Michael  security: a Watcher waits at the Tier-2/3 gate");
        assert_eq!(l[4], "Gabriel  gabriel-net running, pid 12, up 3m 05s, 1 start");
        assert_eq!(l[5], "Raphael  health: 1 angel restart");
        assert_eq!(l[6], "Uriel    uriel-index running, pid 12, up 3m 05s, 2 starts; index: 312 files, Scribe pass 9");
        assert_eq!(l[7], "Workers  Scout 2  Scribe 1  Sentinel 0  Watcher 0; now: a Watcher at Michael's gate");
        assert!(l.iter().all(|x| x.chars().count() <= 96), "{l:#?}");
        assert_eq!(
            summary(&k, &w),
            "health view: 3 spheres, 9 choirs, 4 archangels; angels: gabriel-net running, uriel-index running; index: answering; workers: Scout 2, Scribe 1, Sentinel 0, Watcher 0"
        );
        let mut later = k.clone();
        later.uptime_ms += 60_000;
        later.index = Some("313 files, Scribe pass 12".into());
        assert_eq!(summary(&later, &w), summary(&k, &w), "clocks and passes do not change the summary");
        let down = Kingdom {
            angels: Some(Ok(vec![record("gabriel-net", Archangel::Gabriel, State::Waiting, 3)])),
            ..Kingdom::default()
        };
        assert_eq!(lines(&down, &w)[4], "Gabriel  gabriel-net waiting to restart (last: exit status 1)");
        assert_eq!(lines(&down, &w)[6], "Uriel    no angel");
        assert_eq!((duration(12_400), duration(3_725_000)), ("12s".to_string(), "1h 02m".to_string()));
    }
}
