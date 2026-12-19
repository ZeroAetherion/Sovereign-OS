// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MIT OR Apache-2.0
//! System information: `uname(2)` and parsers for Aetherion's `/proc` files.
//!
//! The parsers are pure functions over the file text so they are host
//! tested; the `read_*` helpers read the live files.
//!
//! CPU usage comes from two samples of `/proc/stat` ([`CpuTimes::usage`]):
//! the busy share of the ticks that passed between them. Aetherion (v3.1.2)
//! reports `irq`, `softirq` and `steal` as 0 (it does not account them
//! separately: interrupt time is part of `system`), so they add nothing to
//! either side and need no special case; a kernel that does count them
//! gets them treated as busy time, as `top` does.

use std::fs;
use std::time::Duration;

/// `uname(2)` fields.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Uname {
    /// Kernel name (`Linux` on Aetherion's personality).
    pub sysname: String,
    /// Host name.
    pub nodename: String,
    /// Kernel release (`6.6.0-aetherion`).
    pub release: String,
    /// Kernel version string.
    pub version: String,
    /// Machine (`x86_64`).
    pub machine: String,
}

/// The running kernel's `uname(2)`.
pub fn uname() -> Uname {
    let u = rustix::system::uname();
    let s = |c: &std::ffi::CStr| c.to_string_lossy().into_owned();
    Uname {
        sysname: s(u.sysname()),
        nodename: s(u.nodename()),
        release: s(u.release()),
        version: s(u.version()),
        machine: s(u.machine()),
    }
}

/// Memory figures from `/proc/meminfo`, in KiB.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MemInfo {
    /// `MemTotal`.
    pub total_kib: u64,
    /// `MemFree`.
    pub free_kib: u64,
    /// `MemAvailable` (falls back to `MemFree`).
    pub available_kib: u64,
}

/// Parse `/proc/meminfo` text; `None` without a `MemTotal` line.
pub fn parse_meminfo(text: &str) -> Option<MemInfo> {
    let mut m = MemInfo::default();
    let (mut total, mut avail) = (false, false);
    for line in text.lines() {
        let Some((key, rest)) = line.split_once(':') else { continue };
        let Some(kib) = rest.split_whitespace().next().and_then(|v| v.parse::<u64>().ok()) else { continue };
        match key.trim() {
            "MemTotal" => {
                m.total_kib = kib;
                total = true;
            }
            "MemFree" => m.free_kib = kib,
            "MemAvailable" => {
                m.available_kib = kib;
                avail = true;
            }
            _ => {}
        }
    }
    if !avail {
        m.available_kib = m.free_kib;
    }
    total.then_some(m)
}

/// Parse `/proc/uptime` (`"<seconds> <idle>"`).
pub fn parse_uptime(text: &str) -> Option<Duration> {
    let secs: f64 = text.split_whitespace().next()?.parse().ok()?;
    (secs.is_finite() && secs >= 0.0).then(|| Duration::from_secs_f64(secs))
}

/// One process from `/proc/<pid>/stat`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProcStat {
    /// Process id.
    pub pid: u32,
    /// Command name (`comm`, may contain spaces or parentheses).
    pub comm: String,
    /// State letter (`R`, `S`, `Z`, ...).
    pub state: char,
    /// Parent process id.
    pub ppid: u32,
    /// Process group (on Aetherion, the process itself).
    pub pgrp: u32,
    /// Session id: the pid of the session's leader.
    pub session: u32,
    /// Controlling terminal's device number (0: none).
    pub tty_nr: u32,
    /// User-mode CPU time, in clock ticks ([`TICKS_PER_SEC`]).
    pub utime: u64,
    /// Kernel-mode CPU time, in clock ticks.
    pub stime: u64,
    /// Threads.
    pub threads: u32,
    /// Resident set, in pages ([`PAGE_SIZE`]).
    pub rss_pages: u64,
}

/// Clock ticks per second in `/proc` times (`USER_HZ`).
pub const TICKS_PER_SEC: u64 = 100;
/// Bytes per page in `/proc` page counts.
pub const PAGE_SIZE: u64 = 4096;

impl ProcStat {
    /// User + kernel CPU time, in ticks.
    pub const fn cpu_ticks(&self) -> u64 {
        self.utime.saturating_add(self.stime)
    }

    /// Whether it has ended and waits to be reaped.
    pub const fn is_zombie(&self) -> bool {
        self.state == 'Z'
    }
}

/// Parse `/proc/<pid>/stat`: `pid (comm) state ppid pgrp session tty_nr
/// ...`. The command name ends at the *last* `)`. Fields after `ppid` that
/// are missing read as 0.
pub fn parse_stat(text: &str) -> Option<ProcStat> {
    let open = text.find('(')?;
    let close = text.rfind(')')?;
    if close < open {
        return None;
    }
    let pid = text[..open].trim().parse().ok()?;
    let comm = text[open + 1..close].to_string();
    // Fields 3.. (1-based, as in proc(5)).
    let rest: Vec<&str> = text[close + 1..].split_whitespace().collect();
    let state = rest.first()?.chars().next()?;
    let ppid = rest.get(1)?.parse().ok()?;
    let num = |field: usize| rest.get(field - 3).and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
    let small = |field: usize| u32::try_from(num(field)).unwrap_or(0);
    Some(ProcStat {
        pid,
        comm,
        state,
        ppid,
        pgrp: small(5),
        session: small(6),
        tty_nr: small(7),
        utime: num(14),
        stime: num(15),
        threads: small(20),
        rss_pages: num(24),
    })
}

/// One `cpu` line of `/proc/stat`, in clock ticks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CpuTimes {
    /// `user` (includes `guest`).
    pub user: u64,
    /// `nice`.
    pub nice: u64,
    /// `system`.
    pub system: u64,
    /// `idle`.
    pub idle: u64,
    /// `iowait`.
    pub iowait: u64,
    /// `irq` (always 0 on Aetherion).
    pub irq: u64,
    /// `softirq` (always 0 on Aetherion).
    pub softirq: u64,
    /// `steal` (always 0 on Aetherion).
    pub steal: u64,
}

impl CpuTimes {
    /// Every tick counted.
    pub const fn total(&self) -> u64 {
        self.user
            .saturating_add(self.nice)
            .saturating_add(self.system)
            .saturating_add(self.idle)
            .saturating_add(self.iowait)
            .saturating_add(self.irq)
            .saturating_add(self.softirq)
            .saturating_add(self.steal)
    }

    /// Ticks spent doing something (all but `idle` and `iowait`).
    pub const fn busy(&self) -> u64 {
        self.total().saturating_sub(self.idle).saturating_sub(self.iowait)
    }

    /// The busy share (0.0..=1.0) of the ticks between `earlier` and
    /// `self`; `None` if no tick passed (or the counters went backwards),
    /// so a caller shows "no reading" rather than 0 % or a division by
    /// zero.
    pub fn usage(&self, earlier: &CpuTimes) -> Option<f32> {
        let total = self.total().checked_sub(earlier.total()).filter(|&t| t > 0)?;
        let busy = self.busy().saturating_sub(earlier.busy()).min(total);
        Some(busy as f32 / total as f32)
    }
}

/// `/proc/stat`'s CPU lines.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CpuStat {
    /// The `cpu` line: every CPU together.
    pub all: CpuTimes,
    /// `cpu0`, `cpu1`, ... in order.
    pub cpus: Vec<CpuTimes>,
}

fn parse_cpu_line(fields: std::str::SplitWhitespace<'_>) -> CpuTimes {
    let v: Vec<u64> = fields.map(|f| f.parse().unwrap_or(0)).collect();
    let at = |i: usize| v.get(i).copied().unwrap_or(0);
    CpuTimes {
        user: at(0),
        nice: at(1),
        system: at(2),
        idle: at(3),
        iowait: at(4),
        irq: at(5),
        softirq: at(6),
        steal: at(7),
    }
}

/// Parse `/proc/stat`'s `cpu` and `cpuN` lines (other lines are ignored;
/// missing fields read as 0). `None` without a `cpu` line.
pub fn parse_cpu_stat(text: &str) -> Option<CpuStat> {
    let mut all = None;
    let mut cpus = Vec::new();
    for line in text.lines() {
        let mut fields = line.split_whitespace();
        let Some(name) = fields.next() else { continue };
        if name == "cpu" {
            all = Some(parse_cpu_line(fields));
        } else if name.strip_prefix("cpu").is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())) {
            cpus.push(parse_cpu_line(fields));
        }
    }
    Some(CpuStat { all: all?, cpus })
}

/// `/proc/loadavg`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LoadAvg {
    /// 1, 5 and 15 minute load averages.
    pub load: [f32; 3],
    /// Runnable threads.
    pub running: u32,
    /// Threads in all.
    pub threads: u32,
}

/// Parse `/proc/loadavg` (`"0.12 0.34 0.56 1/42 99"`).
pub fn parse_loadavg(text: &str) -> Option<LoadAvg> {
    let mut f = text.split_whitespace();
    let mut load = [0.0f32; 3];
    for l in &mut load {
        *l = f.next()?.parse().ok().filter(|v: &f32| v.is_finite() && *v >= 0.0)?;
    }
    let (running, threads) = f.next().and_then(|rt| rt.split_once('/')).unwrap_or(("0", "0"));
    Some(LoadAvg { load, running: running.parse().unwrap_or(0), threads: threads.parse().unwrap_or(0) })
}

/// Memory figures of the running system.
pub fn read_meminfo() -> Option<MemInfo> {
    parse_meminfo(&fs::read_to_string("/proc/meminfo").ok()?)
}

/// The CPU lines of the running system's `/proc/stat`.
pub fn read_cpu_stat() -> Option<CpuStat> {
    parse_cpu_stat(&fs::read_to_string("/proc/stat").ok()?)
}

/// The running system's load averages.
pub fn read_loadavg() -> Option<LoadAvg> {
    parse_loadavg(&fs::read_to_string("/proc/loadavg").ok()?)
}

/// Time since boot.
pub fn read_uptime() -> Option<Duration> {
    parse_uptime(&fs::read_to_string("/proc/uptime").ok()?)
}

/// Every process visible in `/proc`, sorted by pid.
pub fn processes() -> Vec<ProcStat> {
    let mut out: Vec<ProcStat> = fs::read_dir("/proc")
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.file_name().to_str().and_then(|n| n.parse::<u32>().ok()))
        .filter_map(|pid| fs::read_to_string(format!("/proc/{pid}/stat")).ok().and_then(|t| parse_stat(&t)))
        .collect();
    out.sort_by_key(|p| p.pid);
    out
}

/// Format a duration as `[Dd ]HH:MM:SS`.
pub fn format_uptime(d: Duration) -> String {
    let s = d.as_secs();
    let (days, h, m, sec) = (s / 86_400, s / 3600 % 24, s / 60 % 60, s % 60);
    if days > 0 { format!("{days}d {h:02}:{m:02}:{sec:02}") } else { format!("{h:02}:{m:02}:{sec:02}") }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn meminfo() {
        let t = "MemTotal:        1024000 kB\nMemFree:          512000 kB\nMemAvailable:     600000 kB\n";
        assert_eq!(parse_meminfo(t), Some(MemInfo { total_kib: 1_024_000, free_kib: 512_000, available_kib: 600_000 }));
        let t = "MemTotal: 10 kB\nMemFree: 4 kB\n";
        assert_eq!(parse_meminfo(t).map(|m| m.available_kib), Some(4));
        assert_eq!(parse_meminfo("garbage\n"), None);
    }

    #[test]
    fn uptime() {
        assert_eq!(parse_uptime("12.50 40.00\n"), Some(Duration::from_millis(12_500)));
        assert_eq!(parse_uptime(""), None);
        assert_eq!(parse_uptime("-1 0"), None);
        assert_eq!(format_uptime(Duration::from_secs(3_725)), "01:02:05");
        assert_eq!(format_uptime(Duration::from_secs(90_061)), "1d 01:01:01");
    }

    #[test]
    fn stat() {
        let p = parse_stat("42 (sovereign-sh) S 1 42 42 0 -1").expect("parses");
        assert_eq!(
            p,
            ProcStat {
                pid: 42,
                comm: "sovereign-sh".into(),
                state: 'S',
                ppid: 1,
                pgrp: 42,
                session: 42,
                ..Default::default()
            }
        );
        // Aetherion v3.1.2's line: session, tty, CPU ticks, threads, RSS.
        let line = "7 (sovereign-sh) R 5 7 7 34816 9 4194304 0 0 0 0 12 3 40 5 20 0 1 0 250 1048576 37 \
                    18446744073709551615 0 0 0 0 0 0 0 0 0 0 0 0 17 0 0 0 0 0 0 0 0 0 0 0 0 0 0\n";
        let p = parse_stat(line).expect("parses");
        assert_eq!((p.pgrp, p.session, p.tty_nr), (7, 7, 34816));
        assert_eq!((p.utime, p.stime, p.cpu_ticks()), (12, 3, 15));
        assert_eq!((p.threads, p.rss_pages), (1, 37));
        assert!(!p.is_zombie());
        let p = parse_stat("7 (a) b) (c) R 3 0").expect("parses");
        assert_eq!(p.comm, "a) b) (c");
        assert_eq!(p.ppid, 3);
        assert_eq!(parse_stat("nonsense"), None);
    }

    /// Aetherion v3.1.2's `/proc/stat`: `irq`, `softirq` and `steal` are 0.
    const AETHERION_STAT: &str = "cpu  300 0 100 1600 0 0 0 0 0 0\n\
                                cpu0 200 0 50 750 0 0 0 0 0 0\n\
                                cpu1 100 0 50 850 0 0 0 0 0 0\n\
                                intr 0\nctxt 1234\nbtime 0\nprocesses 9\nprocs_running 1\nprocs_blocked 0\n";

    #[test]
    fn cpu_stat_and_usage() {
        let s = parse_cpu_stat(AETHERION_STAT).expect("parses");
        assert_eq!(s.cpus.len(), 2);
        assert_eq!(s.all.total(), 2000);
        assert_eq!(s.all.busy(), 400);
        assert_eq!((s.all.irq, s.all.softirq, s.all.steal), (0, 0, 0));
        let later = CpuTimes { user: 450, system: 150, idle: 1900, ..s.all };
        // 200 of 500 ticks busy.
        assert_eq!(later.usage(&s.all), Some(0.4));
        // No tick passed, or counters went backwards: no reading.
        assert_eq!(s.all.usage(&s.all), None);
        assert_eq!(s.all.usage(&later), None);
        // A kernel that counts irq/softirq/steal: busy, as `top` has it.
        let linux = parse_cpu_stat("cpu 10 0 10 70 5 2 2 1\n").expect("parses");
        assert_eq!((linux.all.total(), linux.all.busy()), (100, 25));
        // Short lines (older kernels) and garbage.
        assert_eq!(parse_cpu_stat("cpu 1 2 3 4\n").map(|s| s.all.total()), Some(10));
        assert_eq!(parse_cpu_stat("cpux 1\nintr 0\n"), None);
    }

    #[test]
    fn loadavg() {
        let l = parse_loadavg("0.50 0.25 0.00 1/42 99\n").expect("parses");
        assert_eq!(l.load, [0.5, 0.25, 0.0]);
        assert_eq!((l.running, l.threads), (1, 42));
        assert!(parse_loadavg("0.1 x 0.3 1/2 3").is_none());
        assert_eq!(parse_loadavg("1 2 3").map(|l| l.threads), Some(0));
    }
}

/// A file system's size and free space, from `statvfs(3)`, in bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Space {
    /// Its size.
    pub total: u64,
    /// What an unprivileged process may still write.
    pub available: u64,
}

impl Space {
    /// From `statvfs` fields: `None` when the file system reports no
    /// blocks at all (Aetherion's `statfs`, through v4.3.0, gives only its type and
    /// block size, draft PUI-47), so its free space is unknown.
    pub fn from_blocks(frsize: u64, blocks: u64, available: u64) -> Option<Self> {
        (frsize > 0 && blocks > 0)
            .then(|| Self { total: blocks.saturating_mul(frsize), available: available.saturating_mul(frsize) })
    }
}

/// The space of the file system holding `path`; `Ok(None)` when it does
/// not say ([`Space::from_blocks`]).
pub fn space(path: &std::path::Path) -> std::io::Result<Option<Space>> {
    let s = rustix::fs::statvfs(path)?;
    Ok(Space::from_blocks(s.f_frsize, s.f_blocks, s.f_bavail))
}

#[cfg(test)]
mod space_tests {
    use super::*;

    #[test]
    fn space_from_blocks_and_from_linux() {
        assert_eq!(Space::from_blocks(4096, 0, 0), None, "Aetherion through v4.3.0: no blocks reported");
        assert_eq!(Space::from_blocks(0, 10, 10), None);
        assert_eq!(Space::from_blocks(4096, 256, 64), Some(Space { total: 1 << 20, available: 1 << 18 }));
        let s = space(std::path::Path::new("/")).expect("statvfs /").expect("Linux reports blocks");
        assert!(s.total > 0 && s.available <= s.total);
    }
}
