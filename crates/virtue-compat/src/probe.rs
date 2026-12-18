// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! `compat-probe`: the kernel conformance probe (workstream H of
//! `docs/phase5-m1-plan.md`). One check per kernel item Sovereign OS
//! tracks upstream, each answered `ok`, `gap` (the kernel lacks it today:
//! named by its PUI and issue, with what was observed) or `fail` (the
//! check itself could not run).
//!
//! [`CHECKS`] is the table: each row names the Aetherion release its fix is
//! filed for. The QEMU smoke test runs the probe and expects `ok` for every
//! row whose release is at or below the pinned kernel and `gap` for the
//! rest, so a pin bump that fixes an item flips its row (or fails until the
//! table says so); `fail` is never accepted. A gap is never worked around:
//! the probe only asks the kernel.

use std::fmt;
use std::fs;
use std::io::{self, Read, Write};
use std::net::{TcpListener, TcpStream, UdpSocket};
use std::os::fd::AsFd;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::os::unix::net::UnixDatagram;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime};

use sovereign_sdk::probe::{self, LockType, Restart, Signal};

/// One tracked kernel item.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Check {
    /// The check's name (`compat-probe --check NAME`).
    pub name: &'static str,
    /// The upstream item (`PUI-N` in `docs/aetherion-upstream-issues.md`).
    pub pui: u16,
    /// Its issue on `ZeroAetherion/Aetherion` (0: drafted, not filed).
    pub issue: u16,
    /// The Aetherion release the fix is filed for; `None` when none is
    /// named yet. The smoke test expects `ok` from this release on.
    pub fixed_in: Option<&'static str>,
    /// What the check asks, in a few words.
    pub what: &'static str,
}

const fn check(name: &'static str, pui: u16, issue: u16, fixed_in: Option<&'static str>, what: &'static str) -> Check {
    Check { name, pui, issue, fixed_in, what }
}

const V420: Option<&str> = Some("v4.2.0");
const V421: Option<&str> = Some("v4.2.1");
const V422: Option<&str> = Some("v4.2.2");

/// Every check, in the order they run. `console-keys` needs a person (or
/// the smoke test) at the console keyboard and runs only with `--keys`.
pub const CHECKS: &[Check] = &[
    // PUI-37: Bun's page-0 check (the musl `claude` refused to start); fixed in v4.2.0.
    check("mincore", 37, 28, V420, "mincore: resident bit of a touched page, ENOMEM for page 0"),
    check("madvise-unmapped", 37, 28, V420, "madvise(MADV_NORMAL) of page 0 answers ENOMEM"),
    check("msync-unmapped", 37, 28, V420, "msync(MS_ASYNC) of page 0 answers ENOMEM"),
    check("mmap-min-addr", 37, 28, V420, "/proc/sys/vm/mmap_min_addr is readable"),
    // PUI-27: AF_INET, loopback in the kernel; fixed in v4.2.0.
    check("tcp-loopback", 27, 29, V420, "TCP on 127.0.0.1: ephemeral bind, connect, accept, echo, epoll readiness"),
    check("udp-loopback", 27, 29, V420, "a UDP datagram over 127.0.0.1"),
    // PUI-28: asynchronous signals to user handlers; fixed in v4.2.0.
    check("signal-handler", 28, 31, V420, "kill(getpid(), SIGUSR1) runs the handler"),
    check("sigchld", 28, 31, V420, "SIGCHLD when a child exits"),
    check("sigwinch", 28, 31, V420, "SIGWINCH after TIOCSWINSZ on the program's pty"),
    check("sa-restart", 28, 31, V420, "a read interrupted under SA_RESTART resumes"),
    check("rt-sigsuspend", 28, 31, V420, "rt_sigsuspend returns EINTR after the handler"),
    // PUI-29: the calls the Linux AI CLIs make; fixed in v4.2.0.
    check("utimensat", 29, 33, V420, "futimens sets a file's mtime"),
    check("close-range", 29, 33, V420, "close_range closes the descriptor"),
    check("epoll-pwait2", 29, 33, V420, "epoll_pwait2 with a zero timeout"),
    check("membarrier", 29, 33, V420, "membarrier(MEMBARRIER_CMD_QUERY)"),
    check("sendmmsg", 29, 33, V420, "sendmmsg and recvmmsg on an AF_UNIX datagram pair"),
    // PUI-31: PR_SET_MDWE; fixed in v4.2.0.
    check("mdwe", 31, 35, V420, "PR_GET_MDWE, then PR_SET_MDWE read back"),
    // PUI-34: symbolic links fixed in v4.2.0, hard links (`link`/`linkat`,
    // `FEATURE_HARDLINK`) in v4.2.2.
    check("symlink", 34, 30, V420, "a symbolic link made, read back and lstat'ed"),
    check("hardlink", 34, 30, V422, "a hard link (st_nlink 2)"),
    // PUI-35: Landlock ABI 3 over directory scopes; fixed in v4.2.0.
    check("landlock", 35, 32, V420, "landlock_create_ruleset gives the ABI version"),
    // PUI-39: `prctl(PR_SET_NO_NEW_PRIVS)`, which every Landlock user sets
    // before `landlock_restrict_self`, answered EINVAL in v4.2.0; fixed in
    // v4.2.1 (ZeroAetherion/Aetherion#39).
    check(
        "landlock-scope",
        39,
        39,
        V421,
        "no_new_privs, then confined beneath one directory: writes there, EACCES outside",
    ),
    // PUI-40: `waitid` was ENOSYS (found 2026-12-17 on v4.2.1): brush polls
    // every job with it, so it ran no external command. Fixed in v4.2.2
    // (ZeroAetherion/Aetherion#40).
    check("waitid", 40, 40, V422, "waitid(P_PID) polls a running child (WSTOPPED|WNOHANG), then reaps it (WEXITED)"),
    // PUI-38: record locks (SQLite WAL, Servo's localStorage); filed for
    // v4.1.1, which was never cut: fixed in v4.2.0.
    check("getlk-unlocked", 38, 38, V420, "F_GETLK on an unlocked byte writes back F_UNLCK"),
    check("lock-conflict", 38, 38, V420, "a child sees the parent's lock (F_GETLK) and is refused it (F_SETLK)"),
    // PUI-32: pwritev2 (every musl pwrite tries it first); fixed in v4.2.0.
    check("pwritev2", 32, 36, V420, "pwritev2 with no flags"),
    // PUI-23: the kernel log for Ring 3; fixed in v4.2.0 (kind-13 gated).
    check("kmsg", 23, 24, V420, "/dev/kmsg exists"),
    // PUI-24: USB devices in /sys, from the live xHCI enumeration; fixed in
    // v4.2.1 (ZeroAetherion/Aetherion#25).
    check("sys-bus-usb", 24, 25, V421, "/sys/bus/usb/devices lists the USB devices"),
    // PUI-36: cursor keys on the console terminal; fixed in v4.2.0.
    check("console-keys", 36, 34, V420, "the Up arrow types ESC [ A on the console"),
];

/// Items no program can decide alone, printed as notes.
pub const NOTES: &[&str] = &[
    "note PUI-33 #37  MemTotal counts the physical span (compare with the installed RAM)",
    "note PUI-27 #29  leaving loopback through gabriel-net-angel as the provider is Sovereign's side, after the kernel's",
];

/// The check named `name`.
pub fn find(name: &str) -> Option<&'static Check> {
    CHECKS.iter().find(|c| c.name == name)
}

/// A check's answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    /// The kernel answers as Linux does.
    Ok,
    /// The kernel lacks it (the tracked item is open).
    Gap,
    /// The check could not run.
    Fail,
}

impl Status {
    /// The word printed.
    pub const fn word(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Gap => "gap",
            Self::Fail => "fail",
        }
    }

    fn parse(s: &str) -> Option<Self> {
        match s {
            "ok" => Some(Self::Ok),
            "gap" => Some(Self::Gap),
            "fail" => Some(Self::Fail),
            _ => None,
        }
    }
}

impl fmt::Display for Status {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.word())
    }
}

/// A status and what was observed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Outcome {
    /// The answer.
    pub status: Status,
    /// What was seen (one line).
    pub detail: String,
}

impl Outcome {
    fn ok(detail: impl Into<String>) -> Self {
        Self { status: Status::Ok, detail: detail.into() }
    }

    fn gap(detail: impl Into<String>) -> Self {
        Self { status: Status::Gap, detail: detail.into() }
    }

    fn fail(detail: impl Into<String>) -> Self {
        Self { status: Status::Fail, detail: detail.into() }
    }

    /// What a check's process prints: `STATUS DETAIL`.
    pub fn wire(&self) -> String {
        format!("{} {}", self.status, one_line(&self.detail))
    }

    /// Read back what [`Outcome::wire`] printed.
    pub fn from_wire(text: &str) -> Option<Self> {
        let l = text.lines().find(|l| !l.trim().is_empty())?.trim();
        let (word, detail) = l.split_once(' ').unwrap_or((l, ""));
        Some(Self { status: Status::parse(word)?, detail: detail.to_string() })
    }
}

fn one_line(s: &str) -> String {
    s.split(['\n', '\r']).filter(|l| !l.is_empty()).collect::<Vec<_>>().join(" / ")
}

/// `PUI-N #I`, or `PUI-N unfiled` for an item not filed yet.
pub fn item(check: &Check) -> String {
    if check.issue == 0 { format!("PUI-{} unfiled", check.pui) } else { format!("PUI-{} #{}", check.pui, check.issue) }
}

/// The report line of `check`: `STATUS NAME PUI-N #I  DETAIL`.
pub fn report_line(check: &Check, o: &Outcome) -> String {
    let item = item(check);
    format!("{:<4} {:<16} {:<12} {}", o.status.word(), check.name, item, one_line(&o.detail)).trim_end().to_string()
}

/// A report line read back: status and check name.
pub fn parse_report_line(line: &str) -> Option<(Status, &str)> {
    let mut words = line.split_whitespace();
    let status = Status::parse(words.next()?)?;
    let name = words.next()?;
    find(name)?;
    Some((status, name))
}

/// The summary line.
pub fn summary(outcomes: &[Outcome]) -> String {
    let count = |s| outcomes.iter().filter(|o| o.status == s).count();
    let gaps = count(Status::Gap);
    format!(
        "compat-probe: {} checks: {} ok, {gaps} {}, {} failed",
        outcomes.len(),
        count(Status::Ok),
        if gaps == 1 { "gap" } else { "gaps" },
        count(Status::Fail)
    )
}

/// `vX.Y.Z` as numbers.
fn version(v: &str) -> Option<(u32, u32, u32)> {
    let mut it = v.strip_prefix('v')?.split('.').map(|p| p.parse::<u32>().ok());
    let v = (it.next()??, it.next()??, it.next()??);
    it.next().is_none().then_some(v)
}

/// What the smoke test expects of `check` on the kernel release `pin`:
/// `ok` once the release its fix is filed for is pinned, else `gap`.
pub fn expected(check: &Check, pin: &str) -> Status {
    match (check.fixed_in.and_then(version), version(pin)) {
        (Some(fix), Some(pin)) if pin >= fix => Status::Ok,
        _ => Status::Gap,
    }
}

/// Where the checks make their scratch files.
fn scratch(name: &str) -> io::Result<PathBuf> {
    let dir = std::env::temp_dir().join(format!("compat-probe-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir)?;
    Ok(dir)
}

fn errno(e: &io::Error) -> String {
    match e.raw_os_error() {
        Some(n) => errno_name(n),
        None => e.to_string(),
    }
}

fn errno_name(n: i32) -> String {
    let name = match n {
        1 => "EPERM",
        2 => "ENOENT",
        4 => "EINTR",
        9 => "EBADF",
        11 => "EAGAIN",
        12 => "ENOMEM",
        13 => "EACCES",
        14 => "EFAULT",
        22 => "EINVAL",
        38 => "ENOSYS",
        95 => "EOPNOTSUPP",
        97 => "EAFNOSUPPORT",
        111 => "ECONNREFUSED",
        _ => return format!("errno {n}"),
    };
    name.to_string()
}

/// `ENOMEM` is Linux's answer; anything else is the gap.
fn enomem(call: &str, r: io::Result<()>) -> Result<(), String> {
    match r {
        Err(e) if e.raw_os_error() == Some(12) => Ok(()),
        Err(e) => Err(format!("{call} answered {}, not ENOMEM", errno(&e))),
        Ok(()) => Err(format!("{call} answered 0, not ENOMEM")),
    }
}

/// What a check needs beside itself.
#[derive(Debug)]
pub struct Context {
    /// This program, for the checks that start a helper copy of it.
    pub exe: PathBuf,
}

/// Run check `name` in this process. A kernel that kills the process (an
/// unhandled signal) is seen by the caller, which runs each check in a
/// child of its own ([`run_isolated`]).
pub fn run(name: &str, cx: &Context) -> Outcome {
    let r = match name {
        "mincore" => mincore(),
        "madvise-unmapped" => enomem("madvise(page 0)", probe::madvise_page_zero()).map(|()| "ENOMEM".into()),
        "msync-unmapped" => enomem("msync(page 0)", probe::msync_page_zero()).map(|()| "ENOMEM".into()),
        "mmap-min-addr" => fs::read_to_string("/proc/sys/vm/mmap_min_addr")
            .map(|s| format!("reads {}", s.trim()))
            .map_err(|e| format!("/proc/sys/vm/mmap_min_addr: {}", errno(&e))),
        "tcp-loopback" => tcp_loopback(),
        "udp-loopback" => udp_loopback(),
        "signal-handler" => signal_handler(),
        "sigchld" => sigchld(cx),
        "waitid" => waitid(cx),
        "sigwinch" => sigwinch(cx),
        "sa-restart" => sa_restart(),
        "rt-sigsuspend" => rt_sigsuspend(),
        "utimensat" => utimensat(),
        "close-range" => close_range(),
        "epoll-pwait2" => match probe::epoll_pwait2_now() {
            Ok(0) => Ok("no events, as asked".into()),
            Ok(n) => Err(format!("{n} events from an empty epoll")),
            Err(e) => Err(format!("epoll_pwait2: {}", errno(&e))),
        },
        "membarrier" => probe::membarrier_query()
            .map(|m| format!("commands {m:#x}"))
            .map_err(|e| format!("membarrier: {}", errno(&e))),
        "sendmmsg" => sendmmsg(),
        "mdwe" => mdwe(),
        "symlink" => symlink(),
        "hardlink" => hardlink(),
        "landlock" => probe::landlock_abi()
            .map(|v| format!("ABI {v}"))
            .map_err(|e| format!("landlock_create_ruleset: {}", errno(&e))),
        "landlock-scope" => landlock_scope(),
        "getlk-unlocked" => getlk_unlocked(),
        "lock-conflict" => lock_conflict(cx),
        "pwritev2" => pwritev2(),
        "kmsg" => kmsg(),
        "sys-bus-usb" => fs::read_dir("/sys/bus/usb/devices")
            .map(|d| format!("{} devices", d.count()))
            .map_err(|e| format!("/sys/bus/usb/devices: {}", errno(&e))),
        "console-keys" => return Outcome::fail("console-keys runs only with --keys, at the console"),
        _ => return Outcome::fail(format!("no check named {name}")),
    };
    match r {
        Ok(d) => Outcome::ok(d),
        Err(d) => Outcome::gap(d),
    }
}

type Answer = Result<String, String>;

/// A failure to set a check up (not the kernel's answer under test).
fn setup<T>(what: &str, r: io::Result<T>) -> Result<T, String> {
    r.map_err(|e| format!("setup: {what}: {e}"))
}

fn mincore() -> Answer {
    let touched = probe::mincore_touched().map_err(|e| format!("mincore: {}", errno(&e)))?;
    if touched & 1 == 0 {
        return Err(format!("a touched page reads {touched:#x} (not resident)"));
    }
    enomem("mincore(page 0)", probe::mincore_page_zero())?;
    Ok("touched page resident, page 0 ENOMEM".into())
}

fn tcp_loopback() -> Answer {
    let l = TcpListener::bind("127.0.0.1:0").map_err(|e| format!("bind 127.0.0.1:0: {}", errno(&e)))?;
    let port = l.local_addr().map_err(|e| format!("getsockname: {}", errno(&e)))?.port();
    if port == 0 {
        return Err("getsockname reports port 0".into());
    }
    let mut c = TcpStream::connect(("127.0.0.1", port)).map_err(|e| format!("connect: {}", errno(&e)))?;
    let (mut s, _) = l.accept().map_err(|e| format!("accept: {}", errno(&e)))?;
    c.write_all(b"ping").map_err(|e| format!("send: {}", errno(&e)))?;
    if !probe::readable_within(s.as_fd(), Duration::from_secs(2)).map_err(|e| format!("epoll: {}", errno(&e)))? {
        return Err("the accepted socket never became readable in epoll".into());
    }
    let mut got = [0u8; 4];
    s.read_exact(&mut got).map_err(|e| format!("recv: {}", errno(&e)))?;
    s.write_all(&got).map_err(|e| format!("send back: {}", errno(&e)))?;
    c.read_exact(&mut got).map_err(|e| format!("recv back: {}", errno(&e)))?;
    if &got != b"ping" {
        return Err(format!("echo came back as {got:?}"));
    }
    Ok(format!("port {port}: echo and epoll readiness"))
}

fn udp_loopback() -> Answer {
    let a = UdpSocket::bind("127.0.0.1:0").map_err(|e| format!("bind 127.0.0.1:0: {}", errno(&e)))?;
    let to = a.local_addr().map_err(|e| format!("getsockname: {}", errno(&e)))?;
    a.send_to(b"datagram", to).map_err(|e| format!("sendto: {}", errno(&e)))?;
    if !probe::readable_within(a.as_fd(), Duration::from_secs(2)).map_err(|e| format!("epoll: {}", errno(&e)))? {
        return Err("the datagram never arrived".into());
    }
    let mut buf = [0u8; 16];
    let (n, _) = a.recv_from(&mut buf).map_err(|e| format!("recvfrom: {}", errno(&e)))?;
    if &buf[..n] != b"datagram" {
        return Err(format!("received {:?}", &buf[..n]));
    }
    Ok(format!("port {}", to.port()))
}

/// Wait up to `limit` for `sig` to have arrived.
fn arrived(sig: Signal, limit: Duration) -> bool {
    let deadline = Instant::now() + limit;
    while !sig.caught() {
        if Instant::now() > deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    true
}

fn signal_handler() -> Answer {
    setup("signal()", Signal::Usr1.catch())?;
    Signal::Usr1.raise().map_err(|e| format!("kill: {}", errno(&e)))?;
    if arrived(Signal::Usr1, Duration::from_secs(1)) {
        Ok("handler ran".into())
    } else {
        Err("the process lived but the handler never ran".into())
    }
}

fn sigchld(cx: &Context) -> Answer {
    setup("signal()", Signal::Child.catch())?;
    let st = setup("start a child", Command::new(&cx.exe).args(["--helper", "exit"]).stdin(Stdio::null()).status())?;
    if !st.success() {
        return Err(format!("setup: the child ended {st}"));
    }
    if arrived(Signal::Child, Duration::from_secs(1)) {
        Ok("SIGCHLD after the child exited".into())
    } else {
        Err("no SIGCHLD after a child exited".into())
    }
}

fn waitid(cx: &Context) -> Answer {
    let child = setup("start a child", Command::new(&cx.exe).args(["--helper", "exit7"]).stdin(Stdio::null()).spawn())?;
    let pid = child.id();
    // brush's poll after every command; nothing has stopped.
    match probe::waitid_stopped_now(pid) {
        Ok(None) => {}
        Ok(Some(p)) => return Err(format!("WSTOPPED|WNOHANG reported pid {p} stopped")),
        Err(e) => return Err(format!("waitid(P_PID, WSTOPPED|WNOHANG): {}", errno(&e))),
    }
    match probe::waitid_exited(pid) {
        Ok((1, 7)) => Ok("polled (nothing stopped), then reaped: CLD_EXITED, status 7".into()),
        Ok((code, status)) => Err(format!("waitid(P_PID, WEXITED): si_code {code}, si_status {status}")),
        Err(e) => Err(format!("waitid(P_PID, WEXITED): {}", errno(&e))),
    }
}

/// The helper that waits for `SIGWINCH` on its pty.
pub fn winch_helper() {
    let caught = Signal::WindowChange.catch().is_ok();
    println!("ready");
    let got = caught && arrived(Signal::WindowChange, Duration::from_secs(3));
    println!("winch {}", if got { "yes" } else { "no" });
}

fn sigwinch(cx: &Context) -> Answer {
    use sovereign_sdk::pty::{self, WinSize};
    let exe = cx.exe.to_string_lossy();
    let size = WinSize { cols: 80, rows: 24, width: 0, height: 0 };
    let (term, mut child) = setup("start a helper on a pty", pty::spawn(&exe, &["--helper", "winch"], &[], size))?;
    let mut out = String::new();
    let mut read_until = |want: &str, limit: Duration| {
        let deadline = Instant::now() + limit;
        let mut buf = [0u8; 256];
        while !out.contains(want) && Instant::now() < deadline {
            match term.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => out.push_str(&String::from_utf8_lossy(&buf[..n])),
                Err(_) => std::thread::sleep(Duration::from_millis(10)),
            }
        }
        out.contains(want)
    };
    let ready = read_until("ready", Duration::from_secs(5));
    let r = if !ready {
        Err("setup: the helper never started".to_string())
    } else {
        setup("TIOCSWINSZ", term.resize(WinSize { cols: 100, rows: 30, width: 0, height: 0 }))?;
        if read_until("winch yes", Duration::from_secs(5)) {
            Ok("SIGWINCH after TIOCSWINSZ".to_string())
        } else if out.contains("winch no") {
            Err("TIOCSWINSZ sent no SIGWINCH".to_string())
        } else {
            Err("the helper ended without an answer (killed by the signal?)".to_string())
        }
    };
    let _ = child.terminate(Duration::from_millis(500));
    r
}

fn sa_restart() -> Answer {
    setup("signal()", Signal::Alarm.catch())?;
    match probe::read_restarted(Signal::Alarm) {
        Ok(Restart::Resumed) => Ok("read resumed after the handler".into()),
        Ok(Restart::Interrupted) => Err("read answered EINTR under SA_RESTART".into()),
        Ok(Restart::NoSignal) => Err("the handler never ran".into()),
        Err(e) => Err(format!("tkill or read: {}", errno(&e))),
    }
}

fn rt_sigsuspend() -> Answer {
    setup("signal()", Signal::Usr2.catch())?;
    match Signal::Usr2.suspend() {
        Ok(true) => Ok("EINTR after the handler".into()),
        Ok(false) => Err("rt_sigsuspend returned without the handler".into()),
        Err(e) => Err(format!("rt_sigsuspend: {}", errno(&e))),
    }
}

fn utimensat() -> Answer {
    let dir = setup("scratch directory", scratch("utimensat"))?;
    let path = dir.join("file");
    let f = setup("create a file", fs::File::create(&path))?;
    let when = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000_000);
    let r = f.set_modified(when).map_err(|e| format!("utimensat: {}", errno(&e))).and_then(|()| {
        let got = fs::metadata(&path).and_then(|m| m.modified()).map_err(|e| format!("stat: {e}"))?;
        if got == when { Ok("mtime set".to_string()) } else { Err(format!("mtime reads {got:?}, not {when:?}")) }
    });
    let _ = fs::remove_dir_all(&dir);
    r
}

fn close_range() -> Answer {
    let f = setup("open /dev/null", fs::File::open("/dev/null"))?;
    match probe::close_range_one(f.into()) {
        Ok(true) => Ok("descriptor closed".into()),
        Ok(false) => Err("close_range answered 0 but the descriptor is open".into()),
        Err(e) => Err(format!("close_range: {}", errno(&e))),
    }
}

fn sendmmsg() -> Answer {
    let (a, b) = setup("socketpair", UnixDatagram::pair())?;
    let sent = probe::sendmmsg(a.as_fd(), &[b"one", b"three"]).map_err(|e| format!("sendmmsg: {}", errno(&e)))?;
    if sent != 2 {
        return Err(format!("sendmmsg sent {sent} of 2"));
    }
    let _ = probe::readable_within(b.as_fd(), Duration::from_secs(1));
    let mut bufs = vec![vec![0u8; 16], vec![0u8; 16]];
    let lens = probe::recvmmsg(b.as_fd(), &mut bufs).map_err(|e| format!("recvmmsg: {}", errno(&e)))?;
    if lens != [3, 5] || &bufs[1][..5] != b"three" {
        return Err(format!("recvmmsg gave lengths {lens:?}"));
    }
    Ok("2 datagrams each way".into())
}

fn mdwe() -> Answer {
    let before = probe::mdwe().map_err(|e| format!("PR_GET_MDWE: {}", errno(&e)))?;
    let want = probe::MDWE_REFUSE_EXEC_GAIN | probe::MDWE_NO_INHERIT;
    probe::set_mdwe(want).map_err(|e| format!("PR_SET_MDWE: {}", errno(&e)))?;
    let after = probe::mdwe().map_err(|e| format!("PR_GET_MDWE after set: {}", errno(&e)))?;
    if after == want { Ok(format!("flags {before} -> {after}")) } else { Err(format!("set {want}, read back {after}")) }
}

fn symlink() -> Answer {
    let dir = setup("scratch directory", scratch("symlink"))?;
    setup("write the target", fs::write(dir.join("target"), b"linked"))?;
    let link = dir.join("link");
    let r = std::os::unix::fs::symlink("target", &link).map_err(|e| format!("symlink: {}", errno(&e))).and_then(|()| {
        let to = fs::read_link(&link).map_err(|e| format!("readlink: {}", errno(&e)))?;
        let lstat = fs::symlink_metadata(&link).map_err(|e| format!("lstat: {}", errno(&e)))?;
        let through = fs::read(&link).map_err(|e| format!("open through the link: {}", errno(&e)))?;
        if to != Path::new("target") || !lstat.file_type().is_symlink() || through != b"linked" {
            return Err(format!("readlink {to:?}, lstat symlink {}", lstat.file_type().is_symlink()));
        }
        Ok("made, read back, followed".into())
    });
    let _ = fs::remove_dir_all(&dir);
    r
}

fn hardlink() -> Answer {
    let dir = setup("scratch directory", scratch("hardlink"))?;
    let a = dir.join("a");
    setup("write a file", fs::write(&a, b"same"))?;
    let r = fs::hard_link(&a, dir.join("b")).map_err(|e| format!("link: {}", errno(&e))).and_then(|()| {
        let n = fs::metadata(&a).map_err(|e| format!("stat: {e}"))?.nlink();
        if n == 2 { Ok("st_nlink 2".into()) } else { Err(format!("st_nlink {n}")) }
    });
    let _ = fs::remove_dir_all(&dir);
    r
}

fn landlock_scope() -> Answer {
    let dir = setup("scratch directory", scratch("landlock"))?;
    let handle = setup("open the directory", fs::File::open(&dir))?;
    // Linux refuses `landlock_restrict_self` without `no_new_privs`, so every
    // Landlock user sets it first: a refusal here is the gap, named as such.
    probe::set_no_new_privs().map_err(|e| format!("prctl(PR_SET_NO_NEW_PRIVS): {}", errno(&e)))?;
    probe::landlock_beneath(handle.as_fd(), probe::LANDLOCK_READ_WRITE)
        .map_err(|e| format!("landlock: {}", errno(&e)))?;
    fs::write(dir.join("inside"), b"ok").map_err(|e| format!("a write beneath the scope: {}", errno(&e)))?;
    match fs::read("/etc/hosts") {
        Err(e) if e.raw_os_error() == Some(13) => Ok("writes beneath, EACCES for /etc/hosts".into()),
        Err(e) => Err(format!("/etc/hosts outside the scope answered {}, not EACCES", errno(&e))),
        Ok(_) => Err("/etc/hosts outside the scope was readable".into()),
    }
}

fn lock_file(name: &str) -> Result<(PathBuf, fs::File), String> {
    let dir = setup("scratch directory", scratch(name))?;
    let path = dir.join("db");
    let f =
        setup("create a file", fs::OpenOptions::new().create(true).truncate(true).read(true).write(true).open(&path))?;
    Ok((path, f))
}

fn lock_name(t: LockType) -> String {
    match t {
        LockType::Read => "F_RDLCK".into(),
        LockType::Write => "F_WRLCK".into(),
        LockType::Unlocked => "F_UNLCK".into(),
        LockType::Other(n) => format!("l_type {n}"),
    }
}

fn getlk_unlocked() -> Answer {
    let (path, f) = lock_file("getlk")?;
    let r = probe::get_lock(f.as_fd(), LockType::Write, 0, 1).map_err(|e| format!("F_GETLK: {}", errno(&e)));
    let _ = fs::remove_dir_all(path.parent().unwrap_or(&path));
    match r? {
        (LockType::Unlocked, _) => Ok("F_UNLCK written back".into()),
        (t, _) => Err(format!("F_GETLK left {} (expected F_UNLCK)", lock_name(t))),
    }
}

/// The helper that asks about the parent's lock: prints
/// `getlk TYPE PID setlk RESULT`.
pub fn lock_helper(path: &Path) {
    let line = match fs::OpenOptions::new().read(true).write(true).open(path) {
        Err(e) => format!("open {}", errno(&e)),
        Ok(f) => {
            let get = match probe::get_lock(f.as_fd(), LockType::Write, 0, 1) {
                Ok((t, pid)) => format!("{} {pid}", lock_name(t)),
                Err(e) => format!("{} -", errno(&e)),
            };
            let set = match probe::set_lock(f.as_fd(), LockType::Write, 0, 1) {
                Ok(()) => "0".to_string(),
                Err(e) => errno_name(e.raw_os_error().unwrap_or(0)),
            };
            format!("getlk {get} setlk {set}")
        }
    };
    println!("{line}");
}

fn lock_conflict(cx: &Context) -> Answer {
    let (path, f) = lock_file("conflict")?;
    let r = (|| {
        probe::set_lock(f.as_fd(), LockType::Write, 0, 1).map_err(|e| format!("F_SETLK: {}", errno(&e)))?;
        let out = setup(
            "start a child",
            Command::new(&cx.exe).arg("--helper").arg("lock").arg(&path).stdin(Stdio::null()).output(),
        )?;
        let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
        let me = std::process::id();
        let want = format!("getlk F_WRLCK {me} setlk ");
        match text.strip_prefix(&want) {
            Some("EAGAIN" | "EACCES") => Ok(format!("the child sees pid {me}'s lock and is refused it")),
            _ => Err(format!("the child read: {text} (expected {want}EAGAIN)")),
        }
    })();
    let _ = fs::remove_dir_all(path.parent().unwrap_or(&path));
    r
}

fn pwritev2() -> Answer {
    let (path, f) = lock_file("pwritev2")?;
    let r = probe::pwritev2(f.as_fd(), b"abc", 2).map_err(|e| format!("pwritev2: {}", errno(&e))).and_then(|n| {
        let got = fs::read(&path).map_err(|e| format!("read back: {e}"))?;
        if n == 3 && got == b"\0\0abc" {
            Ok("3 bytes at offset 2".into())
        } else {
            Err(format!("wrote {n}, file {got:?}"))
        }
    });
    let _ = fs::remove_dir_all(path.parent().unwrap_or(&path));
    r
}

fn kmsg() -> Answer {
    match fs::OpenOptions::new().read(true).custom_flags(0o4000).open("/dev/kmsg") {
        Ok(_) => Ok("readable".into()),
        Err(e) if e.raw_os_error() == Some(13) => Ok("present (EACCES without the log capability)".into()),
        Err(e) => Err(format!("/dev/kmsg: {}", errno(&e))),
    }
}

/// `console-keys`, run in this process (it needs the console): asks for
/// the Up arrow then `x` (+ Enter, in case the terminal is cooked) and
/// reports what Up typed.
pub fn console_keys() -> Outcome {
    use sovereign_sdk::tty;
    if !tty::stdin_is_terminal() {
        return Outcome::fail("stdin is not a terminal");
    }
    let raw = tty::Raw::enter().ok();
    println!("compat-probe: press the Up arrow, then x (and Enter)");
    let _ = io::stdout().flush();
    let mut got = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(15);
    let stdin = io::stdin();
    while !got.contains(&b'x') {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() || !probe::readable_within(stdin.as_fd(), left).unwrap_or(false) {
            break;
        }
        let mut buf = [0u8; 64];
        match stdin.lock().read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => got.extend_from_slice(&buf[..n]),
        }
    }
    drop(raw);
    let Some(x) = got.iter().position(|&b| b == b'x') else {
        return Outcome::fail(format!("no x typed within 15 s (got {got:?})"));
    };
    let up = &got[..x];
    if up == b"\x1b[A" || up == b"\x1bOA" {
        Outcome::ok(format!("Up typed {}", printable(up)))
    } else if up.is_empty() {
        Outcome::gap("the Up arrow typed nothing")
    } else {
        Outcome::gap(format!("the Up arrow typed {}", printable(up)))
    }
}

fn printable(b: &[u8]) -> String {
    b.iter().map(|&c| if c == 0x1b { "ESC ".to_string() } else { format!("{} ", c as char) }).collect::<String>()
}

/// Run check `name` in a child (`EXE --check NAME`), so a kernel that kills
/// or hangs the process shows as a gap, not as the probe's own end.
pub fn run_isolated(cx: &Context, name: &str, limit: Duration) -> Outcome {
    let child = Command::new(&cx.exe)
        .args(["--check", name])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn();
    let mut child = match child {
        Ok(c) => c,
        Err(e) => return Outcome::fail(format!("cannot start the check: {e}")),
    };
    let deadline = Instant::now() + limit;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break Some(st),
            Ok(None) if Instant::now() > deadline => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(10)),
            Err(e) => return Outcome::fail(format!("wait: {e}")),
        }
    };
    let mut out = String::new();
    let mut err = String::new();
    if let Some(mut o) = child.stdout.take() {
        let _ = o.read_to_string(&mut out);
    }
    if let Some(mut e) = child.stderr.take() {
        let _ = e.read_to_string(&mut err);
    }
    use std::os::unix::process::ExitStatusExt;
    match status {
        None => Outcome::gap(format!("no answer within {} s", limit.as_secs())),
        Some(st) => match (st.signal(), Outcome::from_wire(&out)) {
            (Some(sig), _) => Outcome::gap(format!("the kernel ended the process with signal {sig}")),
            (None, Some(o)) if st.success() => o,
            _ => Outcome::fail(format!("the check ended {st}: {}", one_line(err.trim()))),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_is_well_formed() {
        let mut names: Vec<_> = CHECKS.iter().map(|c| c.name).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), CHECKS.len(), "check names are unique");
        for c in CHECKS {
            assert!(c.name.len() <= 16 && !c.name.contains(' '), "{}", c.name);
            assert!(c.fixed_in.is_none_or(|v| version(v).is_some()), "{}", c.name);
        }
        // Every tracked Phase 5 M1 kernel item has a check (PUI-33's is a note).
        for pui in [23, 24, 27, 28, 29, 31, 32, 34, 35, 36, 37, 38, 39, 40] {
            assert!(CHECKS.iter().any(|c| c.pui == pui), "PUI-{pui}");
        }
    }

    #[test]
    fn lines_round_trip() {
        let c = find("getlk-unlocked").expect("in the table");
        let o = Outcome::gap("F_GETLK left F_WRLCK\n(expected F_UNLCK)");
        let l = report_line(c, &o);
        assert_eq!(l, "gap  getlk-unlocked   PUI-38 #38   F_GETLK left F_WRLCK / (expected F_UNLCK)");
        assert_eq!(parse_report_line(&l), Some((Status::Gap, "getlk-unlocked")));
        assert_eq!(parse_report_line("gap  nothing PUI-1 #1"), None);
        assert_eq!(Outcome::from_wire(&o.wire()).expect("in the table").status, Status::Gap);
        assert_eq!(Outcome::from_wire("ok").expect("in the table"), Outcome::ok(""));
        assert_eq!(Outcome::from_wire("maybe so"), None);
        let all = [Outcome::ok(""), Outcome::gap(""), Outcome::gap(""), Outcome::fail("")];
        assert_eq!(summary(&all), "compat-probe: 4 checks: 1 ok, 2 gaps, 1 failed");
    }

    #[test]
    fn expectations_flip_with_the_pin() {
        let lock = find("getlk-unlocked").expect("in the table");
        let link = find("symlink").expect("in the table");
        let hard = find("hardlink").expect("in the table");
        assert_eq!(expected(lock, "v4.1.0"), Status::Gap);
        assert_eq!(expected(lock, "v4.1.1"), Status::Gap);
        assert_eq!(expected(lock, "v4.2.0"), Status::Ok);
        assert_eq!(expected(link, "v4.1.1"), Status::Gap);
        assert_eq!(expected(link, "v4.2.0"), Status::Ok);
        assert_eq!(expected(link, "v4.10.0"), Status::Ok);
        assert_eq!(expected(hard, "v4.2.1"), Status::Gap);
        assert_eq!(expected(hard, "v4.2.2"), Status::Ok);
        assert_eq!(expected(link, "not a version"), Status::Gap);
        // v4.2.1 fixed PUI-39 and PUI-24: hard links and waitid stayed gaps.
        for name in ["landlock-scope", "sys-bus-usb"] {
            let c = find(name).expect("in the table");
            assert_eq!(expected(c, "v4.2.0"), Status::Gap, "{name}");
            assert_eq!(expected(c, "v4.2.1"), Status::Ok, "{name}");
        }
        let gaps: Vec<_> = CHECKS.iter().filter(|c| expected(c, "v4.2.1") == Status::Gap).map(|c| c.name).collect();
        assert_eq!(gaps, ["hardlink", "waitid"]);
        // v4.2.2 fixed PUI-40 and the hard links: no gap is left.
        assert!(CHECKS.iter().all(|c| expected(c, "v4.2.2") == Status::Ok));
        assert_eq!(CHECKS.len(), 28);
    }

    #[test]
    fn errno_names() {
        assert_eq!(errno(&io::Error::from_raw_os_error(38)), "ENOSYS");
        assert_eq!(errno_name(200), "errno 200");
    }
}
