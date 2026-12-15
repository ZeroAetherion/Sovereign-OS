// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! `/bin/angelctl`: the Nine-Choir Sovereign Kingdom on a running system.
//!
//! ```text
//! angelctl choir           the Kingdom: 3 Spheres, 9 Choirs, Ring 0 (Aetherion) and Ring 3 (Sovereign OS)
//! angelctl list            the four Archangels, their domains and the Angels the manifests declare
//! angelctl status          what init supervises: state, pid, starts, time up, last exit
//! angelctl inspect NAME    one Angel (gabriel-net or gabriel-net-angel), Archangel (gabriel) or Choir (powers)
//! ```
//!
//! It reads the manifests (`/etc/angels/*.angel`) and init's record
//! (`/run/angels/status`) and, for a running Angel, its `/proc` entry. It
//! changes nothing. Exit code 0 on success, 1 on a failure, 2 on bad
//! arguments.

#![forbid(unsafe_code)]

use std::path::Path;
use std::process::ExitCode;
use std::time::Duration;

use sovereign_choir::status::{self, Record};
use sovereign_choir::{
    AngelSpec, Archangel, ArchangelSpec, Choir, MANIFEST_DIR, PRINCIPALITIES, STATUS_PATH, Sphere, WorkerKind,
};
use sovereign_sdk::sysinfo;

const USAGE: &str = "usage: angelctl choir | list | status | inspect NAME";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let result = match args[..] {
        ["choir"] => choir(),
        ["list"] => list(),
        ["status"] => show_status(),
        ["inspect", name] => inspect(name),
        ["-h" | "--help"] => {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("angelctl: {e}");
            ExitCode::FAILURE
        }
    }
}

/// The manifests, with a warning line per refused one.
fn manifests() -> Vec<AngelSpec> {
    let (good, bad) = sovereign_choir::load_dir(Path::new(MANIFEST_DIR));
    for e in bad {
        eprintln!("angelctl: manifest refused: {e}");
    }
    good
}

fn records() -> Result<Vec<Record>, String> {
    let text = std::fs::read_to_string(STATUS_PATH)
        .map_err(|e| format!("init has published no status ({STATUS_PATH}: {e})"))?;
    status::parse(&text).map_err(|e| format!("{STATUS_PATH}: {e}"))
}

fn uptime_ms() -> Option<u64> {
    sysinfo::read_uptime().map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// `2h 3m`, `4m 5s`, `6s`.
fn human(d: Duration) -> String {
    let s = d.as_secs();
    match (s / 3600, s / 60 % 60, s % 60) {
        (0, 0, sec) => format!("{sec}s"),
        (0, m, sec) => format!("{m}m {sec}s"),
        (h, m, _) => format!("{h}h {m}m"),
    }
}

fn up(r: &Record, now: Option<u64>) -> String {
    match (r.state, r.since_ms, now) {
        (status::State::Running, Some(since), Some(now)) => human(Duration::from_millis(now.saturating_sub(since))),
        _ => "-".into(),
    }
}

/// `3 Ophanim (Thrones)`.
fn choir_title(c: Choir) -> String {
    let also = c.also_called().map_or_else(String::new, |a| format!(" ({a})"));
    format!("{} {}{also}", c.rank(), c.name())
}

/// The members a Choir has beyond its fixed text: the realms, the Angels
/// and Powers the manifests declare, the workers, what is planned.
fn choir_details(c: Choir, specs: &[AngelSpec]) -> Vec<(&'static str, String)> {
    let mut out = Vec::new();
    if c == Choir::Principalities {
        let realms: Vec<String> = PRINCIPALITIES
            .iter()
            .map(|p| match p.program {
                Some(prog) => format!("{} ({prog}, planned)", p.name),
                None => p.name.to_string(),
            })
            .collect();
        out.push(("realms", realms.join(", ")));
    }
    if c.supervised() {
        let mine: Vec<String> =
            specs.iter().filter(|s| s.choir == c).map(|s| format!("{} ({})", s.name, s.archangel)).collect();
        out.push(("angels", if mine.is_empty() { "none declared".into() } else { mine.join(", ") }));
    }
    if c == Choir::Angels {
        out.push(("workers", WorkerKind::ALL.map(WorkerKind::name).join(", ")));
    }
    let planned: Vec<&str> =
        c.planned().iter().copied().filter(|p| PRINCIPALITIES.iter().all(|r| r.program != Some(*p))).collect();
    if !planned.is_empty() {
        out.push(("planned", planned.join(", ")));
    }
    out
}

fn choir() -> Result<(), String> {
    let specs = manifests();
    println!(
        "The Sovereign Kingdom: ring 0 = Aetherion ({}, ranks 1-6), ring 3 = Sovereign OS",
        sovereign_choir::KERNEL
    );
    for sphere in Sphere::ALL {
        println!("{sphere}");
        for c in sphere.choirs() {
            println!("  {:<20} {}", choir_title(c), c.role());
            println!("  {:<20}   ring 0   {}", "", c.ring0());
            println!("  {:<20}   ring 3   {}", "", c.ring3());
            for (what, text) in choir_details(c, &specs) {
                println!("  {:<20}   {what:<8} {text}", "");
            }
        }
    }
    println!("{} choirs in {} spheres", Choir::ALL.len(), Sphere::ALL.len());
    Ok(())
}

fn list() -> Result<(), String> {
    let specs = manifests();
    println!("{} archangels, {} angels ({MANIFEST_DIR})", Archangel::ALL.len(), specs.len());
    for h in ArchangelSpec::hierarchy(&specs) {
        println!("{:<9} {}", h.archangel.name(), h.archangel.domain());
        if h.angels.is_empty() {
            println!("{:<9}   (no angels)", "");
        }
        for a in &h.angels {
            let choir = if a.choir == Choir::Angels { String::new() } else { format!("[{}] ", a.choir) };
            println!("{:<9}   {:<14} {:<24} {choir}{}", "", a.name, a.exec, a.description);
        }
    }
    let workers: Vec<String> = WorkerKind::ALL.iter().map(|w| format!("{w} {}", w.role())).collect();
    println!("workers: {}", workers.join("; "));
    Ok(())
}

fn show_status() -> Result<(), String> {
    let records = records()?;
    let now = uptime_ms();
    println!("{:<14} {:<10} {:<8} {:<6} {:<6} UP", "ANGEL", "ARCHANGEL", "STATE", "PID", "STARTS");
    for r in &records {
        println!(
            "{:<14} {:<10} {:<8} {:<6} {:<6} {}",
            r.name,
            r.archangel.name(),
            r.state.name(),
            r.pid.map_or_else(|| "-".into(), |p| p.to_string()),
            r.starts,
            up(r, now)
        );
        if let Some(e) = &r.last_exit {
            println!("{:<14} last exit: {e}", "");
        }
    }
    println!("{} angels supervised by init", records.iter().filter(|r| r.state != status::State::Absent).count());
    Ok(())
}

/// `S, 1 thread, 1234 KiB resident` from `/proc/PID/stat`.
fn process_line(pid: u32) -> String {
    match std::fs::read_to_string(format!("/proc/{pid}/stat")).ok().as_deref().and_then(sysinfo::parse_stat) {
        Some(st) => format!(
            "{} ({}), {} thread{}, {} KiB resident",
            st.state,
            st.comm,
            st.threads,
            if st.threads == 1 { "" } else { "s" },
            st.rss_pages * 4
        ),
        None => "not in /proc".into(),
    }
}

fn inspect(name: &str) -> Result<(), String> {
    let specs = manifests();
    let records = records();
    let now = uptime_ms();
    let record = |n: &str| records.as_ref().ok().and_then(|rs| rs.iter().find(|r| r.name == n));
    if let Some(c) = Choir::from_id(name) {
        println!("choir        {} ({})", choir_title(c), c.sphere());
        println!("role         {}", c.role());
        println!("ring 0       {}", c.ring0());
        println!("ring 3       {}", c.ring3());
        for (what, text) in choir_details(c, &specs) {
            println!("{what:<12} {text}");
        }
        return Ok(());
    }
    if let Some(a) = Archangel::from_id(name) {
        println!("archangel    {}", a.name());
        println!("domain       {}", a.domain());
        let mine: Vec<&AngelSpec> = specs.iter().filter(|s| s.archangel == a).collect();
        if mine.is_empty() {
            println!("angels       none");
        }
        for s in mine {
            let state = record(&s.name).map_or_else(
                || "not supervised".to_string(),
                |r| match r.pid {
                    Some(pid) => format!("{}, pid {pid}", r.state),
                    None => r.state.to_string(),
                },
            );
            println!("angel        {} ({state})", s.name);
        }
        return Ok(());
    }
    let spec = specs
        .iter()
        .find(|s| s.name == name || s.binary() == name)
        .ok_or_else(|| format!("no angel, archangel or choir named {name:?} (try `angelctl choir`)"))?;
    println!("angel        {}", spec.name);
    println!("choir        {} (rank {}, {})", spec.choir, spec.choir.rank(), spec.choir.sphere());
    println!("archangel    {} ({})", spec.archangel.name(), spec.archangel.domain());
    println!("exec         {}", spec.exec);
    if !spec.description.is_empty() {
        println!("description  {}", spec.description);
    }
    match (&records, record(&spec.name)) {
        (Err(e), _) => println!("state        unknown: {e}"),
        (Ok(_), None) => println!("state        not supervised by init"),
        (Ok(_), Some(r)) => {
            let pid = r.pid.map_or_else(String::new, |p| format!("pid {p}, "));
            let starts = format!("{} start{}", r.starts, if r.starts == 1 { "" } else { "s" });
            let up = up(r, now);
            let up = if up == "-" { String::new() } else { format!(", up {up}") };
            println!("state        {} ({pid}{starts}{up})", r.state);
            println!("last exit    {}", r.last_exit.as_deref().unwrap_or("-"));
            if let Some(pid) = r.pid {
                println!("process      {}", process_line(pid));
            }
        }
    }
    Ok(())
}
