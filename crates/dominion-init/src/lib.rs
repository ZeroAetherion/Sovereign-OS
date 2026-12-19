// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! Policy of `dominion-init` (`/sbin/init`, the Dominions of the Nine-Choir
//! Kingdom), kept free of system calls so it is host tested: the two
//! sessions, restart back-off, and what an exit means.
//!
//! The Aetherion kernel mounts the root AetherionFS volume (NVMe namespace 1,
//! or else the `rootfs.img` Limine module copied into RAM, writable and
//! volatile) before it starts `/sbin/init`, and synthesizes `/proc`, `/sys` and
//! `/dev`; there is no `mount(2)`. So PID 1 verifies the root instead of
//! mounting it.
//!
//! Init runs exactly one *session* on the console at a time: the desktop
//! (`sovereign-compositor`) or the console shell (`sovereign-sh`), so the
//! keyboard has one owner. While the compositor grabs it, the kernel keeps
//! typed text from the console terminal (PUI-7, fixed in Aetherion v3.1.2),
//! so a console session after the desktop starts with no stale input. The
//! session asks for what comes next with its
//! exit code ([`sovereign_sdk::session`]): 200 power off, 201 restart,
//! 202 console, 203 desktop; anything else restarts it with back-off.
//!
//! Beside the session, init keeps the *Angels* running: the programs the
//! `*.angel` manifests in `/etc/angels` declare ([`sovereign_choir`]),
//! grouped under their Archangel (`gabriel-net` under Gabriel,
//! `uriel-index` under Uriel). They start before the first session, are
//! restarted with back-off when they end (Raphael's crash recovery), are
//! never switched or stopped by a session, and init publishes what it
//! supervises for `angelctl` ([`Angel::record`]).
//!
//! The boot stick's record files (`/dev/aetherion-logs`, Aetherion v4.1,
//! capability kind 11) go to one program only: init sets its children's
//! `Logs` scope to nothing and opens it, READ | WRITE, just for the fork of
//! an Angel in [`LOGS_WRITERS`] ([`logs_scope`]). Aetherion v4.2's kernel
//! log (`/dev/kmsg`, kind 13) is gated the same way: only an Angel in
//! [`KERNEL_LOG_READERS`] reads it ([`kernel_log_scope`]). And only an
//! Angel in [`INET_PROVIDERS`] (Gabriel's net angel) may register as the
//! `/dev/aetherion-inet` network provider (kind 12,
//! [`inet_provider_scope`]): every child would otherwise inherit the right
//! ([`GATED`]).
//!
//! An encrypted `/data` on the boot stick (`SOVDATA`, kind 14) can be
//! unlocked only by a process the kernel starts: init asks for its
//! passphrase on the console before the first session ([`data`]).

#![forbid(unsafe_code)]

pub mod data;

use std::time::{Duration, Instant};

use sovereign_choir::AngelSpec;
use sovereign_choir::status::{Record, State};
use sovereign_sdk::power::PowerAction;
use sovereign_sdk::process::Exit;
use sovereign_sdk::session::Handoff;

/// The Angels that may overwrite the boot stick's record files in place
/// (`/dev/aetherion-logs`): Raphael's flight recorder, which only a
/// `--dev-probe` image carries. No other program init starts (the sessions,
/// every other Angel, and everything they start) holds a `Logs` capability.
pub const LOGS_WRITERS: [&str; 1] = ["raphael-flight"];

/// The Angels that may read the kernel's record log (`/dev/kmsg` and
/// `syslog(2)`, Aetherion v4.2, capability kind 13): Raphael's flight
/// recorder, which keeps the boot's kernel records with its own. Every
/// other program init starts holds no `KernelLog` capability, as Linux's
/// `dmesg_restrict` keeps the log from ordinary programs.
pub const KERNEL_LOG_READERS: [&str; 1] = ["raphael-flight"];

/// The Angels that may register as Aetherion's `AF_INET` provider
/// (`/dev/aetherion-inet`, Aetherion v4.2, capability kind 12, EXECUTE):
/// Gabriel's net angel, which carries every program's socket beyond
/// loopback under its deny list. The kernel takes one provider at a time;
/// any other program holding the right could take the seat first.
pub const INET_PROVIDERS: [&str; 1] = ["gabriel-net"];

/// The capability kinds init closes in its child scope at start and opens
/// only around the fork of a program allowed them ([`child_scope`]): the
/// boot stick's record files, the `/dev/aetherion-inet` provider role, the
/// kernel log, NT synchronization (`/dev/ntsync`) and the W^X opt-in
/// (Aetherion v4.3.0's kind 15), which only the line to `virtue-compat`
/// carries ([`ntsync_scope`], [`wx_scope`]).
pub const GATED: [sovereign_sdk::caps::Kind; 5] = [
    sovereign_sdk::caps::Kind::Logs,
    sovereign_sdk::caps::Kind::InetProvider,
    sovereign_sdk::caps::Kind::KernelLog,
    sovereign_sdk::caps::Kind::Ntsync,
    sovereign_sdk::caps::Kind::WxCompat,
];

/// What a child of init may hold of a [`GATED`] kind (its child scope at
/// the fork): `angel` is the Angel's name, `None` a session.
pub fn child_scope(kind: sovereign_sdk::caps::Kind, angel: Option<&str>) -> u8 {
    use sovereign_sdk::caps::Kind;
    match kind {
        Kind::Logs => logs_scope(angel),
        Kind::KernelLog => kernel_log_scope(angel),
        Kind::InetProvider => inet_provider_scope(angel),
        Kind::Ntsync => ntsync_scope(angel),
        Kind::WxCompat => wx_scope(angel),
        _ => 0,
    }
}

/// The `Ntsync` rights a child of init may hold: READ | WRITE for a
/// session (both are on [`sovereign_sdk::caps::ntsync::LINE`], the line
/// that carries `/dev/ntsync` down to `virtue-compat` for Wine), nothing for
/// an Angel.
pub fn ntsync_scope(angel: Option<&str>) -> u8 {
    use sovereign_sdk::caps::{READ, WRITE};
    match angel {
        None => READ | WRITE,
        Some(_) => 0,
    }
}

/// The `WxCompat` rights (kind 15, `prctl(PR_AETHERION_WX)`) a child of
/// init may hold: EXECUTE for a session (on
/// [`sovereign_sdk::caps::wx::LINE`], which carries it down to
/// `virtue-compat run wine`), nothing for an Angel. The kernel never puts
/// kind 15 in a default child scope; init names it for the session's fork
/// alone.
pub fn wx_scope(angel: Option<&str>) -> u8 {
    match angel {
        None => sovereign_sdk::caps::EXECUTE,
        Some(_) => 0,
    }
}

/// The `InetProvider` rights a child of init may hold: EXECUTE (register)
/// for an Angel named in [`INET_PROVIDERS`], nothing for any other program.
pub fn inet_provider_scope(angel: Option<&str>) -> u8 {
    match angel {
        Some(name) if INET_PROVIDERS.contains(&name) => sovereign_sdk::caps::EXECUTE,
        _ => 0,
    }
}

/// The `KernelLog` rights a child of init may hold: READ for an Angel named
/// in [`KERNEL_LOG_READERS`], nothing for any other program.
pub fn kernel_log_scope(angel: Option<&str>) -> u8 {
    match angel {
        Some(name) if KERNEL_LOG_READERS.contains(&name) => sovereign_sdk::caps::READ,
        _ => 0,
    }
}

/// The `Logs` rights a child of init may hold (its child scope for kind
/// 11 at the fork): READ | WRITE for an Angel named in [`LOGS_WRITERS`],
/// nothing for any other Angel (`Some(name)`) or a session (`None`).
pub fn logs_scope(angel: Option<&str>) -> u8 {
    use sovereign_sdk::caps::{READ, WRITE};
    match angel {
        Some(name) if LOGS_WRITERS.contains(&name) => READ | WRITE,
        _ => 0,
    }
}

/// A program init runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Program {
    /// Name used in log lines.
    pub name: &'static str,
    /// Absolute path on the root volume.
    pub path: &'static str,
    /// `argv[0]`.
    pub argv0: &'static str,
}

/// The desktop compositor.
pub const COMPOSITOR: Program =
    Program { name: "sovereign-compositor", path: "/bin/sovereign-compositor", argv0: "sovereign-compositor" };
/// The console shell.
pub const SHELL: Program = Program { name: "sovereign-sh", path: "/bin/sovereign-sh", argv0: "sh" };

/// What runs on the console.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Session {
    /// The graphical desktop.
    Desktop,
    /// The text console shell.
    Console,
}

impl Session {
    /// The program that implements it.
    pub const fn program(self) -> &'static Program {
        match self {
            Session::Desktop => &COMPOSITOR,
            Session::Console => &SHELL,
        }
    }

    /// Name for log lines.
    pub const fn name(self) -> &'static str {
        match self {
            Session::Desktop => "desktop session",
            Session::Console => "console session",
        }
    }
}

/// The session to start at boot: the desktop when there is a display
/// device and a compositor to drive it, else the console. (The compositor
/// itself exits 202 if the display or input turns out unusable.)
pub const fn first_session(display: bool, compositor: bool) -> Session {
    if display && compositor { Session::Desktop } else { Session::Console }
}

/// The session programs (checked at boot; the Angels come from manifests).
pub const PROGRAMS: &[Program] = &[COMPOSITOR, SHELL];

/// One Angel under supervision: its manifest, its process if running, and
/// when to start it again.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Angel {
    spec: AngelSpec,
    present: bool,
    pid: Option<u32>,
    started: Option<Instant>,
    since_ms: Option<u64>,
    due: Option<Instant>,
    backoff: Backoff,
    starts: u32,
    last_exit: Option<String>,
}

impl Angel {
    /// `spec`, due to start at `now` if its program is `present` (an absent
    /// one is recorded but never started).
    pub fn new(spec: AngelSpec, present: bool, now: Instant) -> Self {
        Self {
            spec,
            present,
            pid: None,
            started: None,
            since_ms: None,
            due: present.then_some(now),
            backoff: Backoff::default(),
            starts: 0,
            last_exit: None,
        }
    }

    /// Its manifest.
    pub const fn spec(&self) -> &AngelSpec {
        &self.spec
    }

    /// Its process, while it runs.
    pub const fn pid(&self) -> Option<u32> {
        self.pid
    }

    /// When it is to be started again (`None` while it runs or is absent).
    pub const fn due(&self) -> Option<Instant> {
        self.due
    }

    /// Whether it is to be started at `now`.
    pub fn is_due(&self, now: Instant) -> bool {
        self.due.is_some_and(|d| d <= now)
    }

    /// It was started as `pid` at `now`, `uptime_ms` into the boot.
    pub fn started(&mut self, pid: u32, now: Instant, uptime_ms: Option<u64>) {
        self.pid = Some(pid);
        self.started = Some(now);
        self.since_ms = uptime_ms;
        self.due = None;
        self.starts = self.starts.saturating_add(1);
    }

    /// It ended with `exit` (or could not start: `exit` says why) at `now`:
    /// the restart delay, by the session back-off rules.
    pub fn ended(&mut self, now: Instant, exit: String) -> Duration {
        let lived = self.started.map_or(Duration::ZERO, |s| now.saturating_duration_since(s));
        let delay = self.backoff.on_exit(lived);
        self.pid = None;
        self.started = None;
        self.due = Some(now + delay);
        self.last_exit = Some(exit);
        delay
    }

    /// Its line in init's status record.
    pub fn record(&self) -> Record {
        let state = match (self.present, self.pid) {
            (false, _) => State::Absent,
            (true, Some(_)) => State::Running,
            (true, None) => State::Waiting,
        };
        Record {
            name: self.spec.name.clone(),
            archangel: self.spec.archangel,
            state,
            pid: self.pid,
            starts: self.starts,
            since_ms: self.since_ms,
            last_exit: self.last_exit.clone(),
        }
    }
}

/// Environment every session and Angel starts with.
pub const CHILD_ENV: &[(&str, &str)] =
    &[("PATH", "/bin:/sbin"), ("HOME", "/root"), ("USER", "root"), ("SHELL", "/bin/sh"), ("TERM", "linux")];

/// Lifetime after which a session counts as healthy and its back-off resets.
pub const HEALTHY_AFTER: Duration = Duration::from_secs(5);
/// First restart delay after a quick exit.
pub const MIN_BACKOFF: Duration = Duration::from_millis(250);
/// Longest restart delay.
pub const MAX_BACKOFF: Duration = Duration::from_secs(8);
/// Quick desktop failures in a row after which init falls back to the
/// console.
pub const DESKTOP_FALLBACK_AFTER: u32 = 3;
/// Quick console exits after which init explains the most likely cause:
/// no USB keyboard, so the console reads end-of-file at once.
pub const NO_KEYBOARD_HINT_AFTER: u32 = 3;

/// Restart back-off of one session.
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

/// Why init changes session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    /// The session asked for it (202 / 203).
    Requested,
    /// The desktop failed [`DESKTOP_FALLBACK_AFTER`] times in a row.
    DesktopFailing,
}

/// What init does after the session ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    /// Shut the machine down this way.
    Power(PowerAction),
    /// Start the same session again after the delay.
    Restart(Duration),
    /// Start the other session now.
    Switch(Session, Why),
}

/// The running session and its back-off.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Supervisor {
    session: Session,
    backoff: Backoff,
}

impl Supervisor {
    /// Start with `session`.
    pub const fn new(session: Session) -> Self {
        Self { session, backoff: Backoff { quick_exits: 0 } }
    }

    /// The session to run.
    pub const fn session(&self) -> Session {
        self.session
    }

    /// Quick exits of the current session in a row.
    pub const fn quick_exits(&self) -> u32 {
        self.backoff.quick_exits()
    }

    fn switch(&mut self, to: Session, why: Why) -> Decision {
        self.session = to;
        self.backoff = Backoff::default();
        Decision::Switch(to, why)
    }

    /// Switch to `to` without an exit (the desktop could not even start).
    pub fn force(&mut self, to: Session) {
        self.session = to;
        self.backoff = Backoff::default();
    }

    /// Decide what follows the session ending with `exit` after `lived`.
    pub fn decide(&mut self, exit: Exit, lived: Duration) -> Decision {
        let request = match exit {
            Exit::Code(c) => Handoff::from_exit_code(c),
            Exit::Signal(_) => None,
        };
        match (request, self.session) {
            (Some(Handoff::Power(a)), _) => Decision::Power(a),
            (Some(Handoff::Console), Session::Desktop) => self.switch(Session::Console, Why::Requested),
            (Some(Handoff::Desktop), Session::Console) => self.switch(Session::Desktop, Why::Requested),
            _ => {
                let delay = self.backoff.on_exit(lived);
                if self.session == Session::Desktop && self.backoff.quick_exits() >= DESKTOP_FALLBACK_AFTER {
                    self.switch(Session::Console, Why::DesktopFailing)
                } else {
                    Decision::Restart(delay)
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use sovereign_choir::{Archangel, Choir};

    use super::*;

    const LONG: Duration = Duration::from_secs(30);
    const QUICK: Duration = Duration::from_millis(10);

    #[test]
    fn only_the_flight_recorder_gets_the_record_files() {
        use sovereign_sdk::caps::{READ, WRITE};
        assert_eq!(logs_scope(Some("raphael-flight")), READ | WRITE);
        for other in [Some("gabriel-net"), Some("uriel-index"), Some("raphael-flight-angel"), Some(""), None] {
            assert_eq!(logs_scope(other), 0, "{other:?}");
        }
    }

    #[test]
    fn ntsync_only_down_the_line_to_virtue_compat() {
        use sovereign_sdk::caps::{Kind, READ, WRITE, ntsync};
        // Both sessions are on the line, so they can pass it on; no Angel is.
        for s in [Session::Desktop, Session::Console] {
            assert!(ntsync::LINE.contains(&s.program().path), "{s:?}");
        }
        assert_eq!(child_scope(Kind::Ntsync, None), READ | WRITE);
        for angel in ["gabriel-net", "uriel-index", "raphael-flight", ""] {
            assert_eq!(child_scope(Kind::Ntsync, Some(angel)), 0, "{angel}");
        }
    }

    #[test]
    fn wx_opt_in_only_down_the_line_to_virtue_compat() {
        use sovereign_sdk::caps::{EXECUTE, Kind, wx};
        for s in [Session::Desktop, Session::Console] {
            assert!(wx::LINE.contains(&s.program().path), "{s:?}");
        }
        assert_eq!(child_scope(Kind::WxCompat, None), EXECUTE);
        for angel in ["gabriel-net", "uriel-index", "raphael-flight", ""] {
            assert_eq!(child_scope(Kind::WxCompat, Some(angel)), 0, "{angel}");
        }
    }

    #[test]
    fn gated_kinds_open_only_for_their_angels() {
        use sovereign_sdk::caps::{EXECUTE, Kind, READ, WRITE};
        assert_eq!(GATED.map(Kind::code), [11, 12, 13, 3, 15]);
        assert_eq!(child_scope(Kind::KernelLog, Some("raphael-flight")), READ);
        assert_eq!(child_scope(Kind::Logs, Some("raphael-flight")), READ | WRITE);
        assert_eq!(child_scope(Kind::InetProvider, Some("gabriel-net")), EXECUTE);
        for who in [Some("raphael-flight"), Some("gabriel-net-angel"), Some("uriel-index"), Some(""), None] {
            assert_eq!(child_scope(Kind::InetProvider, who), 0, "{who:?}");
        }
        for kind in [Kind::Logs, Kind::KernelLog] {
            assert_eq!(child_scope(kind, Some("gabriel-net")), 0, "{kind:?}");
        }
        for other in [Some("gabriel-net"), Some("uriel-index"), Some("raphael-flight-angel"), Some(""), None] {
            assert_eq!(child_scope(Kind::KernelLog, other), 0, "{other:?}");
            assert_eq!(kernel_log_scope(other), 0, "{other:?}");
        }
    }

    #[test]
    fn healthy_runs_restart_immediately() {
        let mut b = Backoff::default();
        assert_eq!(b.on_exit(Duration::from_secs(60)), Duration::ZERO);
        assert_eq!(b.quick_exits(), 0);
    }

    #[test]
    fn quick_exits_back_off_and_cap() {
        let mut b = Backoff::default();
        let delays: Vec<_> = (0..8).map(|_| b.on_exit(QUICK)).collect();
        assert_eq!(delays[0], MIN_BACKOFF);
        assert_eq!(delays[1], MIN_BACKOFF * 2);
        assert_eq!(delays[2], MIN_BACKOFF * 4);
        assert!(delays.iter().all(|d| *d <= MAX_BACKOFF));
        assert_eq!(*delays.last().expect("8 delays"), MAX_BACKOFF);
        // A healthy run resets it.
        assert_eq!(b.on_exit(HEALTHY_AFTER), Duration::ZERO);
        assert_eq!(b.on_exit(QUICK), MIN_BACKOFF);
    }

    #[test]
    fn handoff_codes_200_to_203() {
        for session in [Session::Desktop, Session::Console] {
            let mut s = Supervisor::new(session);
            assert_eq!(s.decide(Exit::Code(200), LONG), Decision::Power(PowerAction::PowerOff));
            assert_eq!(s.decide(Exit::Code(201), LONG), Decision::Power(PowerAction::Reboot));
            assert_eq!(s.session(), session, "power requests do not switch");
        }
        let mut s = Supervisor::new(Session::Desktop);
        assert_eq!(s.decide(Exit::Code(202), LONG), Decision::Switch(Session::Console, Why::Requested));
        assert_eq!(s.session(), Session::Console);
        assert_eq!(s.decide(Exit::Code(203), QUICK), Decision::Switch(Session::Desktop, Why::Requested));
        assert_eq!(s.session(), Session::Desktop);
        // Asking for the session already running just restarts it.
        assert_eq!(s.decide(Exit::Code(203), LONG), Decision::Restart(Duration::ZERO));
        let mut c = Supervisor::new(Session::Console);
        assert_eq!(c.decide(Exit::Code(202), LONG), Decision::Restart(Duration::ZERO));
    }

    #[test]
    fn console_restarts_forever() {
        let mut s = Supervisor::new(Session::Console);
        assert_eq!(s.decide(Exit::Code(0), LONG), Decision::Restart(Duration::ZERO));
        assert_eq!(s.decide(Exit::Signal(2), LONG), Decision::Restart(Duration::ZERO));
        for _ in 0..10 {
            assert!(matches!(s.decide(Exit::Code(0), QUICK), Decision::Restart(_)));
        }
        assert_eq!(s.session(), Session::Console);
        assert!(s.quick_exits() >= NO_KEYBOARD_HINT_AFTER);
    }

    #[test]
    fn failing_desktop_falls_back_to_the_console() {
        let mut s = Supervisor::new(Session::Desktop);
        assert_eq!(s.decide(Exit::Signal(6), LONG), Decision::Restart(Duration::ZERO), "a crash after a while");
        assert_eq!(s.decide(Exit::Code(1), QUICK), Decision::Restart(MIN_BACKOFF));
        assert_eq!(s.decide(Exit::Signal(11), QUICK), Decision::Restart(MIN_BACKOFF * 2));
        assert_eq!(s.decide(Exit::Code(1), QUICK), Decision::Switch(Session::Console, Why::DesktopFailing));
        assert_eq!(s.quick_exits(), 0, "fresh back-off for the console");
        // `desktop` from the shell tries again.
        assert_eq!(s.decide(Exit::Code(203), LONG), Decision::Switch(Session::Desktop, Why::Requested));
    }

    fn net() -> AngelSpec {
        AngelSpec {
            name: "gabriel-net".into(),
            choir: Choir::Angels,
            archangel: Archangel::Gabriel,
            exec: "/bin/gabriel-net-angel".into(),
            description: String::new(),
        }
    }

    #[test]
    fn angels_restart_with_back_off() {
        let t0 = Instant::now();
        let mut a = Angel::new(net(), true, t0);
        assert!(a.is_due(t0));
        assert_eq!(a.record().state, State::Waiting);
        a.started(42, t0, Some(900));
        assert_eq!(a.pid(), Some(42));
        assert_eq!(
            a.record(),
            Record {
                name: "gabriel-net".into(),
                archangel: Archangel::Gabriel,
                state: State::Running,
                pid: Some(42),
                starts: 1,
                since_ms: Some(900),
                last_exit: None,
            }
        );
        assert!(!a.is_due(t0 + LONG));
        assert_eq!(a.ended(t0 + QUICK, "exit status 1".into()), MIN_BACKOFF);
        assert_eq!(a.pid(), None);
        assert_eq!(a.record().state, State::Waiting);
        assert_eq!(a.record().last_exit.as_deref(), Some("exit status 1"));
        assert!(!a.is_due(t0 + QUICK));
        assert!(a.is_due(t0 + QUICK + MIN_BACKOFF));
        // Failing to start counts as a quick exit.
        assert_eq!(a.ended(t0 + LONG, "not started".into()), MIN_BACKOFF * 2);
        a.started(43, t0 + LONG, None);
        assert_eq!(a.record().starts, 2);
        assert_eq!(a.ended(t0 + LONG * 2, "signal 9".into()), Duration::ZERO, "a healthy run restarts at once");
    }

    #[test]
    fn absent_angels_are_recorded_never_started() {
        let t0 = Instant::now();
        let a = Angel::new(net(), false, t0);
        assert!(!a.is_due(t0 + LONG));
        assert_eq!(a.due(), None);
        assert_eq!(a.record().state, State::Absent);
    }

    #[test]
    fn first_session_needs_display_and_compositor() {
        assert_eq!(first_session(true, true), Session::Desktop);
        assert_eq!(first_session(false, true), Session::Console);
        assert_eq!(first_session(true, false), Session::Console);
        for p in PROGRAMS {
            assert!(p.path.starts_with('/'));
        }
        assert!(CHILD_ENV.iter().any(|(k, _)| *k == "PATH"));
        assert_eq!(Session::Desktop.program().path, "/bin/sovereign-compositor");
        assert_eq!(Session::Console.program().argv0, "sh");
    }
}
