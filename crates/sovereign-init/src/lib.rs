//! Policy of `sovereign-init`, kept free of system calls so it is host
//! tested: the service table, restart back-off and what an exit means.
//!
//! The Popcorn kernel mounts the root PopcornFS volume (NVMe namespace 1,
//! or else the `rootfs.img` Limine module copied into RAM, writable and
//! volatile) before it starts `/sbin/init`, and synthesizes `/proc`, `/sys` and
//! `/dev`; there is no `mount(2)`. So PID 1 verifies the root instead of
//! mounting it.

#![forbid(unsafe_code)]

use std::time::Duration;

use sovereign_sdk::power::PowerAction;
use sovereign_sdk::process::Exit;

/// A supervised program.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Service {
    /// Name used in log lines.
    pub name: &'static str,
    /// Absolute path on the root volume.
    pub path: &'static str,
    /// `argv[0]`.
    pub argv0: &'static str,
    /// Whether it may request a power transition through its exit code
    /// ([`PowerAction::from_exit_code`]). Only the console shell may.
    pub may_request_power: bool,
}

/// Phase 1 service table: the console shell.
pub const SERVICES: &[Service] =
    &[Service { name: "sovereign-sh", path: "/bin/sovereign-sh", argv0: "sh", may_request_power: true }];

/// Environment every service starts with.
pub const SERVICE_ENV: &[(&str, &str)] =
    &[("PATH", "/bin:/sbin"), ("HOME", "/root"), ("USER", "root"), ("SHELL", "/bin/sh"), ("TERM", "linux")];

/// Lifetime after which a service counts as healthy and its back-off resets.
pub const HEALTHY_AFTER: Duration = Duration::from_secs(5);
/// First restart delay after a quick exit.
pub const MIN_BACKOFF: Duration = Duration::from_millis(250);
/// Longest restart delay.
pub const MAX_BACKOFF: Duration = Duration::from_secs(8);

/// Restart back-off of one service.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Backoff {
    quick_exits: u32,
}

impl Backoff {
    /// Record an exit after `lived`; returns how long to wait before the
    /// restart. A healthy run restarts at once; consecutive quick exits
    /// double the delay from [`MIN_BACKOFF`] up to [`MAX_BACKOFF`].
    pub fn on_exit(&mut self, lived: Duration) -> Duration {
        if lived >= HEALTHY_AFTER {
            self.quick_exits = 0;
            return Duration::ZERO;
        }
        let delay = MIN_BACKOFF.saturating_mul(1u32 << self.quick_exits.min(10));
        self.quick_exits = self.quick_exits.saturating_add(1);
        delay.min(MAX_BACKOFF)
    }

    /// Consecutive quick exits so far.
    pub const fn quick_exits(&self) -> u32 {
        self.quick_exits
    }
}

/// What init does after a service ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    /// Shut the machine down this way.
    Power(PowerAction),
    /// Start the service again after the delay.
    Restart(Duration),
}

/// Decide what to do after `svc` ended with `exit` having run for `lived`.
pub fn decide(svc: &Service, exit: Exit, lived: Duration, backoff: &mut Backoff) -> Decision {
    if svc.may_request_power
        && let Exit::Code(c) = exit
        && let Some(action) = PowerAction::from_exit_code(c)
    {
        return Decision::Power(action);
    }
    Decision::Restart(backoff.on_exit(lived))
}

/// Quick exits after which init explains the most likely cause: no USB
/// keyboard, so the console reads end-of-file at once.
pub const NO_KEYBOARD_HINT_AFTER: u32 = 3;

#[cfg(test)]
mod tests {
    use super::*;

    const SH: Service = SERVICES[0];

    #[test]
    fn healthy_runs_restart_immediately() {
        let mut b = Backoff::default();
        assert_eq!(b.on_exit(Duration::from_secs(60)), Duration::ZERO);
        assert_eq!(b.quick_exits(), 0);
    }

    #[test]
    fn quick_exits_back_off_and_cap() {
        let mut b = Backoff::default();
        let quick = Duration::from_millis(10);
        let delays: Vec<_> = (0..8).map(|_| b.on_exit(quick)).collect();
        assert_eq!(delays[0], MIN_BACKOFF);
        assert_eq!(delays[1], MIN_BACKOFF * 2);
        assert_eq!(delays[2], MIN_BACKOFF * 4);
        assert!(delays.iter().all(|d| *d <= MAX_BACKOFF));
        assert_eq!(*delays.last().expect("8 delays"), MAX_BACKOFF);
        // A healthy run resets it.
        assert_eq!(b.on_exit(HEALTHY_AFTER), Duration::ZERO);
        assert_eq!(b.on_exit(quick), MIN_BACKOFF);
    }

    #[test]
    fn power_requests_only_from_allowed_services() {
        let mut b = Backoff::default();
        let long = Duration::from_secs(30);
        assert_eq!(decide(&SH, Exit::Code(200), long, &mut b), Decision::Power(PowerAction::PowerOff));
        assert_eq!(decide(&SH, Exit::Code(201), long, &mut b), Decision::Power(PowerAction::Reboot));
        assert_eq!(decide(&SH, Exit::Code(0), long, &mut b), Decision::Restart(Duration::ZERO));
        assert_eq!(decide(&SH, Exit::Signal(2), long, &mut b), Decision::Restart(Duration::ZERO));
        let daemon = Service { may_request_power: false, ..SH };
        assert_eq!(decide(&daemon, Exit::Code(200), long, &mut b), Decision::Restart(Duration::ZERO));
    }

    #[test]
    fn service_table_is_sane() {
        assert!(!SERVICES.is_empty());
        for s in SERVICES {
            assert!(s.path.starts_with('/'));
        }
        assert!(SERVICE_ENV.iter().any(|(k, _)| *k == "PATH"));
    }
}
