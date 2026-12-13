//! `sovereign-init`: PID 1 of Sovereign OS on the Popcorn kernel.
//!
//! 1. Banner and root-volume checks (the kernel already mounted PopcornFS).
//! 2. Run one session on the console: the desktop (`sovereign-compositor`)
//!    when `/dev/dri/card0` exists, else the console shell.
//! 3. Reap it and act on its exit code (`sovereign_sdk::session`): 200/201
//!    sync and power off / restart, 202/203 switch session, anything else
//!    restarts it with back-off. A desktop that keeps failing gives way to
//!    the console.
//!
//! PID 1 must not die: no `unwrap`, every failure is logged and retried.

#![forbid(unsafe_code)]

use std::fs;
use std::os::unix::process::CommandExt as _;
use std::path::Path;
use std::process::{Command, ExitCode};
use std::thread;
use std::time::{Duration, Instant};

use sovereign_init::{
    Decision, NO_KEYBOARD_HINT_AFTER, PROGRAMS, SERVICE_ENV, Session, Supervisor, Why, first_session,
};
use sovereign_sdk::power::{self, PowerAction};
use sovereign_sdk::{console, drm, process, sysinfo};

const VERSION: &str = env!("CARGO_PKG_VERSION");

macro_rules! log {
    ($($arg:tt)*) => { println!("sovereign-init: {}", format_args!($($arg)*)) };
}

fn main() -> ExitCode {
    banner();
    check_root();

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
    let mut after_desktop = false;

    loop {
        let session = sup.session();
        if session == Session::Console && after_desktop {
            // Keys typed on the desktop also reached the console terminal
            // (PUI-7): the shell must not run them.
            if let Err(e) = console::discard_input() {
                log!("could not discard pending console input: {e}");
            }
        }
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
        after_desktop = session == Session::Desktop;
        let exit = wait_for(pid);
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
                    log!("the console keeps reading end-of-file: attach a USB keyboard to a root port (not a hub)");
                }
                thread::sleep(delay);
            }
        }
    }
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
    let probe = "/tmp/.sovereign-init-probe";
    let writable = fs::write(probe, b"ok").and_then(|()| fs::remove_file(probe));
    let mem = sysinfo::read_meminfo()
        .map(|m| format!("{} MiB RAM", m.total_kib / 1024))
        .unwrap_or_else(|| "RAM unknown".into());
    match writable {
        Ok(()) => {
            log!("root: PopcornFS mounted by the kernel (NVMe, or the boot module in RAM), writable; /proc ok ({mem})")
        }
        Err(e) => log!("warning: root volume not writable ({e}); {mem}"),
    }
}

/// Start `session`'s program; its pid and start time.
fn start(session: Session, run: u32) -> Option<(u32, Instant)> {
    let p = session.program();
    let mut cmd = Command::new(p.path);
    cmd.arg0(p.argv0).env_clear().envs(SERVICE_ENV.iter().copied()).current_dir("/");
    match cmd.spawn() {
        Ok(child) => {
            let pid = child.id();
            // The child is reaped through `reap_any`, never through `Child`.
            drop(child);
            log!("started {} (pid {pid}, run {run}): {}", p.name, session.name());
            Some((pid, Instant::now()))
        }
        Err(e) => {
            log!("cannot start {} ({}): {e}", p.name, p.path);
            None
        }
    }
}

/// Reap children until `pid` ends.
fn wait_for(pid: u32) -> process::Exit {
    loop {
        match process::reap_any() {
            Ok(Some((p, exit))) if p == pid => return exit,
            // Not the session (cannot happen on Popcorn: orphans are kernel-reaped).
            Ok(Some(_)) => {}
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
