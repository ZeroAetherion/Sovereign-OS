// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! `dominion-init`: PID 1 of Sovereign OS on the Aetherion kernel, installed
//! as `/sbin/init` (the path the kernel starts). It is the Dominions (rank 4
//! of the Nine-Choir Kingdom, `sovereign_choir::Choir::Dominions`): it
//! orchestrates the session and, under the four Archangels, the Angels.
//!
//! 1. Banner and root-volume checks (the kernel already mounted AetherionFS).
//! 2. Read the Angel manifests (`/etc/angels/*.angel`), start the Angels
//!    under their Archangels (`gabriel-net`, `uriel-index`) and keep them
//!    running; publish what is supervised in `/run/angels/status`
//!    (`angelctl status`).
//! 3. If the boot stick carries an encrypted `/data` (`SOVDATA`), ask for
//!    its passphrase on the console and unlock it (`dominion_init::data`;
//!    only a process the kernel starts may).
//! 4. Run one session on the console: the desktop (`sovereign-compositor`)
//!    when `/dev/dri/card0` exists, else the console shell.
//! 5. Reap it and act on its exit code (`sovereign_sdk::session`): 200/201
//!    sync and power off / restart, 202/203 switch session, anything else
//!    restarts it with back-off. A desktop that keeps failing gives way to
//!    the console.
//!
//! PID 1 must not die: no `unwrap`, every failure is logged and retried.

#![forbid(unsafe_code)]

use std::fs;
use std::io::{self, BufRead as _, Write as _};
use std::os::unix::process::CommandExt as _;
use std::path::Path;
use std::process::{Command, ExitCode, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use dominion_init::data::{self as data_volume, Answer};
use dominion_init::{
    Angel, CHILD_ENV, Decision, GATED, INET_PROVIDERS, KERNEL_LOG_READERS, LOGS_WRITERS, NO_KEYBOARD_HINT_AFTER,
    PROGRAMS, Session, Supervisor, Why, child_scope, first_session,
};
use sovereign_choir::{Archangel, ArchangelSpec, Choir, MANIFEST_DIR, STATUS_PATH, status};
use sovereign_sdk::caps::{self, Kind};
use sovereign_sdk::data::{DataDevice, Status, Unlock};
use sovereign_sdk::power::{self, PowerAction};
use sovereign_sdk::{drm, process, sysinfo, tty};

const VERSION: &str = env!("CARGO_PKG_VERSION");

macro_rules! log {
    ($($arg:tt)*) => { println!("dominion-init: {}", format_args!($($arg)*)) };
}

fn main() -> ExitCode {
    banner();
    check_root();
    scope_records();
    scope_kernel();
    scope_ntsync();

    let display = Path::new(drm::CARD0).exists();
    let compositor = is_file(Session::Desktop.program().path);
    let mut sup = Supervisor::new(first_session(display, compositor));
    log!(
        "first session: {} ({}, {})",
        sup.session().name(),
        if display { "display device present" } else { "no display device" },
        if compositor { "compositor installed" } else { "no compositor" }
    );
    let mut runs = [0u32; 2];
    let mut hinted = false;
    let mut angels = load_angels();
    start_due(&mut angels);
    unlock_data();

    loop {
        let session = sup.session();
        let run = &mut runs[usize::from(session == Session::Console)];
        *run += 1;
        let Some((pid, started)) = start(session, *run) else {
            if session == Session::Desktop {
                log!("switching to the console session");
                sup.force(Session::Console);
            } else {
                thread::sleep(Duration::from_secs(1));
            }
            continue;
        };
        let exit = wait_for(pid, &mut angels);
        let lived = started.elapsed();
        let name = session.program().name;
        match sup.decide(exit, lived) {
            Decision::Power(action) => {
                shutdown(action);
                // Only reached if the kernel refused: keep a console alive.
                sup.force(Session::Console);
            }
            Decision::Switch(to, Why::Requested) => {
                log!("{name} (pid {pid}) ended: {exit}; switching to the {}", to.name());
            }
            Decision::Switch(to, Why::DesktopFailing) => {
                log!("{name} (pid {pid}) ended: {exit}; the desktop keeps failing, switching to the {}", to.name());
            }
            Decision::Restart(delay) => {
                log!("{name} (pid {pid}) ended: {exit}; restarting{}", delay_note(delay));
                if session == Session::Console && sup.quick_exits() >= NO_KEYBOARD_HINT_AFTER && !hinted {
                    hinted = true;
                    log!("the console keeps reading end-of-file: attach a USB keyboard");
                }
                thread::sleep(delay);
            }
        }
    }
}

/// `/dev/aetherion-data`, for [`data_volume::unlock_data`].
struct Dev(DataDevice);

impl data_volume::DataDev for Dev {
    fn status(&mut self) -> io::Result<Status> {
        self.0.status()
    }
    fn unlock(&mut self, passphrase: &[u8]) -> io::Result<Unlock> {
        self.0.unlock(passphrase)
    }
}

/// The console init runs on (fds 0-2).
struct Console;

impl data_volume::Console for Console {
    fn say(&mut self, line: &str) {
        log!("{line}");
    }

    fn ask(&mut self, prompt: &str, timeout: Duration) -> Answer {
        print!("{prompt}");
        let _ = io::stdout().flush();
        // Lines are still edited by the kernel; nothing typed is echoed.
        let quiet = tty::NoEcho::enter();
        let answer = match tty::wait_readable(timeout) {
            Ok(true) => {
                let mut line = Vec::new();
                match io::stdin().lock().read_until(b'\n', &mut line) {
                    Ok(0) => Answer::Eof,
                    Ok(_) => {
                        while line.last().is_some_and(|b| *b == b'\n' || *b == b'\r') {
                            line.pop();
                        }
                        if line.is_empty() { Answer::Skip } else { Answer::Line(line) }
                    }
                    Err(_) => Answer::Eof,
                }
            }
            Ok(false) => Answer::Timeout,
            Err(_) => Answer::Eof,
        };
        drop(quiet);
        // The newline typed was not echoed.
        println!();
        answer
    }

    fn sleep(&mut self, d: Duration) {
        thread::sleep(d);
    }
}

/// Unlock the boot stick's encrypted `/data`, if it has one (kind 14:
/// only a process the kernel starts may open `/dev/aetherion-data`).
fn unlock_data() {
    let outcome = match DataDevice::open() {
        Ok(Some(dev)) => data_volume::unlock_data(&mut Dev(dev), &mut Console),
        Ok(None) => data_volume::Outcome::None,
        Err(e) => data_volume::Outcome::Failed(format!("{}: {e}", sovereign_sdk::data::PATH)),
    };
    log!("{}", data_volume::describe(&outcome));
}

fn delay_note(d: Duration) -> String {
    if d.is_zero() { String::new() } else { format!(" in {} ms", d.as_millis()) }
}

fn is_file(path: &str) -> bool {
    fs::metadata(path).is_ok_and(|m| m.is_file())
}

fn banner() {
    let u = sysinfo::uname();
    log!("Sovereign OS {VERSION} (PID {}) on {} {} {} [{}]", process::id(), u.sysname, u.release, u.machine, u.version);
}

/// Verify the root the kernel mounted: the programs exist, the volume
/// takes writes, the kernel's synthetic trees answer.
fn check_root() {
    for p in PROGRAMS {
        match fs::metadata(p.path) {
            Ok(m) if m.is_file() => {}
            Ok(_) => log!("warning: {} is not a file", p.path),
            Err(e) => log!("warning: {} missing: {e}", p.path),
        }
    }
    let probe = "/tmp/.dominion-init-probe";
    let writable = fs::write(probe, b"ok").and_then(|()| fs::remove_file(probe));
    let mem = sysinfo::read_meminfo()
        .map(|m| format!("{} MiB RAM", m.total_kib / 1024))
        .unwrap_or_else(|| "RAM unknown".into());
    match writable {
        Ok(()) => {
            log!(
                "root: AetherionFS mounted by the kernel (NVMe, or the boot module in RAM), writable; /proc ok ({mem})"
            )
        }
        Err(e) => log!("warning: root volume not writable ({e}); {mem}"),
    }
}

/// Where Aetherion serves the boot stick's record files.
const RECORDS: &str = "/dev/aetherion-logs";

/// Give no child the boot stick's record files ([`logs_scope`] opens them
/// for one fork at a time) and say what the kernel serves.
fn scope_records() {
    let served = fs::read_dir(RECORDS).map(|d| d.filter_map(Result::ok).count());
    match caps::set_child_scope(Some(Kind::Logs), 0) {
        Ok(()) => match served {
            Ok(n) => log!(
                "boot-stick records: {RECORDS} serves {n} record files; only {} may write them",
                LOGS_WRITERS.join(", ")
            ),
            Err(_) => log!("boot-stick records: none served (no SOVLOGS partition on the boot disk)"),
        },
        Err(e) => log!("warning: cannot scope the boot-stick records ({RECORDS}) for children: {e}"),
    }
}

/// Give no child the kernel log (`/dev/kmsg`) or the `/dev/aetherion-inet`
/// provider role; [`child_scope`] opens each for its own Angels' forks.
fn scope_kernel() {
    let mut failed = Vec::new();
    for kind in [Kind::KernelLog, Kind::InetProvider] {
        if let Err(e) = caps::set_child_scope(Some(kind), 0) {
            failed.push(format!("{}: {e}", kind.name()));
        }
    }
    if failed.is_empty() {
        log!(
            "kernel log: /dev/kmsg readable only by {}; only {} may register as the /dev/aetherion-inet provider",
            KERNEL_LOG_READERS.join(", "),
            INET_PROVIDERS.join(", ")
        );
    } else {
        log!("warning: cannot scope the kernel log and the inet provider for children: {}", failed.join(", "));
    }
}

/// Give no child NT synchronization (`/dev/ntsync`) or the W^X opt-in
/// (kind 15) but the session, which carries them down to `virtue-compat`
/// for Wine ([`sovereign_sdk::caps::ntsync`], [`sovereign_sdk::caps::wx`]).
fn scope_ntsync() {
    let short = |line: &[&str]| line.iter().map(|p| p.trim_start_matches("/bin/")).collect::<Vec<_>>().join(", ");
    match caps::line::close() {
        Ok(()) => {
            log!(
                "NT sync: /dev/ntsync only along the session's line to virtue-compat ({}); no Angel holds it",
                short(&caps::ntsync::LINE)
            );
            log!(
                "W^X opt-in: kind 15 only along the session's line to virtue-compat run wine ({}); no Angel holds it",
                short(&caps::wx::LINE)
            );
        }
        Err(e) => log!("warning: cannot scope NT sync and the W^X opt-in for children: {e}"),
    }
}

/// Start the program at `path` as `argv0`; its pid, or why it did not
/// start. An Angel (`angel` = its name) reads nothing from the console, and
/// only an Angel [`child_scope`] names gets a [`GATED`] capability (the boot
/// stick's record files, the kernel log): init is single-threaded, so the
/// scope it opens covers this fork alone.
fn spawn(path: &str, argv0: &str, angel: Option<&str>) -> Result<u32, String> {
    let mut cmd = Command::new(path);
    cmd.arg0(argv0).env_clear().envs(CHILD_ENV.iter().copied()).current_dir("/");
    if angel.is_some() {
        cmd.stdin(Stdio::null());
    }
    let open: Vec<(Kind, u8)> =
        GATED.into_iter().map(|k| (k, child_scope(k, angel))).filter(|(_, r)| *r != 0).collect();
    for (kind, rights) in &open {
        if let Err(e) = caps::set_child_scope(Some(*kind), *rights) {
            log!("warning: cannot give {argv0} the {} capability: {e}", kind.name());
        }
    }
    // The child is reaped through `reap_any`, never through `Child`.
    let started = cmd.spawn().map(|child| child.id()).map_err(|e| format!("cannot start {path}: {e}"));
    for (kind, _) in &open {
        if let Err(e) = caps::set_child_scope(Some(*kind), 0) {
            log!("warning: cannot close the {} capability after {argv0}: {e}", kind.name());
        }
    }
    started
}

/// Start `session`'s program; its pid and start time.
fn start(session: Session, run: u32) -> Option<(u32, Instant)> {
    let p = session.program();
    let pid = match spawn(p.path, p.argv0, None) {
        Ok(pid) => pid,
        Err(e) => {
            log!("{e}");
            return None;
        }
    };
    log!("started {} (pid {pid}, run {run}): {}", p.name, session.name());
    Some((pid, Instant::now()))
}

/// The Angels the manifests declare, in hierarchy order; refused
/// manifests and missing programs are logged (a missing program is
/// recorded as absent, never started).
fn load_angels() -> Vec<Angel> {
    let (specs, refused) = sovereign_choir::load_dir(Path::new(MANIFEST_DIR));
    for e in &refused {
        log!("Michael: manifest refused: {e}");
    }
    let d = Choir::Dominions;
    log!(
        "{d} (rank {} of {}, {}): orchestrating the session and {} supervised programs under {} archangels",
        d.rank(),
        Choir::ALL.len(),
        d.sphere(),
        specs.len(),
        Archangel::ALL.len()
    );
    log!("archangels: {}", ArchangelSpec::summary(&ArchangelSpec::hierarchy(&specs)));
    let now = Instant::now();
    let angels: Vec<Angel> = specs
        .into_iter()
        .map(|spec| {
            let present = is_file(&spec.exec);
            if !present {
                log!("{}: angel {} not supervised: {} missing", spec.archangel, spec.name, spec.exec);
            }
            Angel::new(spec, present, now)
        })
        .collect();
    publish(&angels);
    angels
}

fn uptime_ms() -> Option<u64> {
    sysinfo::read_uptime().map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// Rewrite init's status record for `angelctl` (best effort: a volume that
/// takes no writes only loses the record).
fn publish(angels: &[Angel]) {
    let records: Vec<status::Record> = angels.iter().map(Angel::record).collect();
    let text = status::render(&records);
    let path = Path::new(STATUS_PATH);
    let tmp = path.with_extension("new");
    let written = path
        .parent()
        .map_or(Ok(()), fs::create_dir_all)
        .and_then(|()| fs::write(&tmp, &text))
        .and_then(|()| fs::rename(&tmp, path).or_else(|_| fs::write(path, &text)));
    if let Err(e) = written {
        log!("warning: cannot publish {STATUS_PATH}: {e}");
    }
}

/// Start every Angel that is due.
fn start_due(angels: &mut [Angel]) {
    let now = Instant::now();
    let mut changed = false;
    for a in angels.iter_mut().filter(|a| a.is_due(now)) {
        changed = true;
        let (name, archangel) = (a.spec().name.clone(), a.spec().archangel);
        match spawn(&a.spec().exec, a.spec().binary(), Some(&name)) {
            Ok(pid) => {
                a.started(pid, now, uptime_ms());
                log!("{archangel}: started angel {name} (pid {pid})");
            }
            Err(e) => {
                let delay = a.ended(now, e.clone());
                log!(
                    "{}: angel {name} ({archangel}) not started ({e}); retrying{}",
                    Archangel::Raphael,
                    delay_note(delay)
                );
            }
        }
    }
    if changed {
        publish(angels);
    }
}

/// Reap children until `pid` (the session) ends, restarting Angels that
/// end meanwhile.
fn wait_for(pid: u32, angels: &mut [Angel]) -> process::Exit {
    loop {
        start_due(angels);
        // Block only while no Angel waits for its restart time.
        let reaped = if angels.iter().any(|a| a.due().is_some()) {
            match process::try_reap_any() {
                Ok(process::Reap::Ended(p, exit)) => Ok(Some((p, exit))),
                Ok(process::Reap::Running) => {
                    thread::sleep(Duration::from_millis(100));
                    continue;
                }
                Ok(process::Reap::NoChildren) => Ok(None),
                Err(e) => Err(e),
            }
        } else {
            process::reap_any()
        };
        match reaped {
            Ok(Some((p, exit))) if p == pid => return exit,
            Ok(Some((p, exit))) => {
                if let Some(a) = angels.iter_mut().find(|a| a.pid() == Some(p)) {
                    let delay = a.ended(Instant::now(), exit.to_string());
                    log!(
                        "{}: angel {} ({}, pid {p}) ended: {exit}; restarting{}",
                        Archangel::Raphael,
                        a.spec().name,
                        a.spec().archangel,
                        delay_note(delay)
                    );
                    publish(angels);
                }
                // Anything else cannot happen on Aetherion: orphans are kernel-reaped.
            }
            Ok(None) => {
                log!("pid {pid} vanished without an exit status");
                return process::Exit::Code(-1);
            }
            Err(e) => {
                log!("wait failed: {e}");
                thread::sleep(Duration::from_millis(500));
            }
        }
    }
}

/// Sync and power off or restart (the session has already exited).
fn shutdown(action: PowerAction) {
    log!("shutdown requested: {action}");
    log!("syncing the volume, then {action}");
    let err = power::execute(action);
    log!("{action} failed: {err}; staying up");
}
