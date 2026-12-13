//! `sovereign-init`: PID 1 of Sovereign OS on the Popcorn kernel.
//!
//! 1. Banner and root-volume checks (the kernel already mounted PopcornFS).
//! 2. Start every service in [`SERVICES`] on the console.
//! 3. Reap children; restart services with back-off; on a power request
//!    from the shell, stop the services, sync and power off / restart.
//!
//! PID 1 must not die: no `unwrap`, every failure is logged and retried.

#![forbid(unsafe_code)]

use std::fs;
use std::os::unix::process::CommandExt as _;
use std::process::{Command, ExitCode};
use std::thread;
use std::time::{Duration, Instant};

use sovereign_init::{Backoff, Decision, NO_KEYBOARD_HINT_AFTER, SERVICE_ENV, SERVICES, Service, decide};
use sovereign_sdk::power::{self, PowerAction};
use sovereign_sdk::process::Reap;
use sovereign_sdk::{process, sysinfo};

const VERSION: &str = env!("CARGO_PKG_VERSION");

macro_rules! log {
    ($($arg:tt)*) => { println!("sovereign-init: {}", format_args!($($arg)*)) };
}

/// One supervised service's state.
struct Slot {
    svc: &'static Service,
    pid: Option<u32>,
    started: Instant,
    runs: u32,
    backoff: Backoff,
    hinted: bool,
}

fn main() -> ExitCode {
    banner();
    check_root();

    let mut slots: Vec<Slot> = SERVICES
        .iter()
        .map(|svc| Slot {
            svc,
            pid: None,
            started: Instant::now(),
            runs: 0,
            backoff: Backoff::default(),
            hinted: false,
        })
        .collect();
    for slot in &mut slots {
        start(slot);
    }

    loop {
        // Anything that failed to start is retried here.
        if slots.iter().all(|s| s.pid.is_none()) {
            thread::sleep(Duration::from_secs(1));
            for slot in slots.iter_mut() {
                start(slot);
            }
            continue;
        }
        let (pid, exit) = match process::reap_any() {
            Ok(Some(r)) => r,
            Ok(None) => {
                // No children, though we think some run: resynchronise.
                for s in &mut slots {
                    s.pid = None;
                }
                continue;
            }
            Err(e) => {
                log!("wait failed: {e}");
                thread::sleep(Duration::from_millis(500));
                continue;
            }
        };
        let Some(idx) = slots.iter().position(|s| s.pid == Some(pid)) else {
            continue; // not a service (cannot happen on Popcorn: orphans are kernel-reaped)
        };
        let lived = slots[idx].started.elapsed();
        slots[idx].pid = None;
        let svc = slots[idx].svc;
        match decide(svc, exit, lived, &mut slots[idx].backoff) {
            Decision::Power(action) => {
                shutdown(&mut slots, action);
                // Only reached if the kernel refused: keep the console alive.
                start(&mut slots[idx]);
            }
            Decision::Restart(delay) => {
                log!("{} (pid {pid}) ended: {exit}; restarting{}", svc.name, delay_note(delay));
                let slot = &mut slots[idx];
                if slot.backoff.quick_exits() >= NO_KEYBOARD_HINT_AFTER && !slot.hinted {
                    slot.hinted = true;
                    log!("the console keeps reading end-of-file: attach a USB keyboard to a root port (not a hub)");
                }
                thread::sleep(delay);
                start(slot);
            }
        }
    }
}

fn delay_note(d: Duration) -> String {
    if d.is_zero() { String::new() } else { format!(" in {} ms", d.as_millis()) }
}

fn banner() {
    let u = sysinfo::uname();
    log!("Sovereign OS {VERSION} (PID {}) on {} {} {} [{}]", process::id(), u.sysname, u.release, u.machine, u.version);
}

/// Verify the root the kernel mounted: the services exist, the volume
/// takes writes, the kernel's synthetic trees answer.
fn check_root() {
    for s in SERVICES {
        match fs::metadata(s.path) {
            Ok(m) if m.is_file() => {}
            Ok(_) => log!("warning: {} is not a file", s.path),
            Err(e) => log!("warning: {} missing: {e}", s.path),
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

fn start(slot: &mut Slot) {
    slot.runs += 1;
    let mut cmd = Command::new(slot.svc.path);
    cmd.arg0(slot.svc.argv0).env_clear().envs(SERVICE_ENV.iter().copied()).current_dir("/");
    match cmd.spawn() {
        Ok(child) => {
            slot.pid = Some(child.id());
            slot.started = Instant::now();
            // The child is reaped through `reap_any`, never through `Child`.
            drop(child);
            log!("started {} (pid {}, run {})", slot.svc.name, slot.pid.unwrap_or(0), slot.runs);
        }
        Err(e) => {
            slot.pid = None;
            log!("cannot start {} ({}): {e}", slot.svc.name, slot.svc.path);
        }
    }
}

/// Stop every service, sync, and power off or restart.
fn shutdown(slots: &mut [Slot], action: PowerAction) {
    log!("shutdown requested: {action}");
    for s in slots.iter_mut() {
        if let Some(pid) = s.pid.take()
            && let Err(e) = process::terminate(pid)
        {
            log!("could not stop {} (pid {pid}): {e}", s.svc.name);
        }
    }
    // Collect what we stopped, without waiting forever.
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        match process::try_reap_any() {
            Ok(Reap::Ended(..)) => {}
            Ok(Reap::Running) => thread::sleep(Duration::from_millis(50)),
            Ok(Reap::NoChildren) | Err(_) => break,
        }
    }
    log!("syncing the volume, then {action}");
    let err = power::execute(action);
    log!("{action} failed: {err}; staying up");
}
