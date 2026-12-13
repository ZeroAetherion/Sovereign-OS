//! System information: `uname(2)` and parsers for Popcorn's `/proc` files.
//!
//! The parsers are pure functions over the file text so they are host
//! tested; the `read_*` helpers read the live files.

use std::fs;
use std::time::Duration;

/// `uname(2)` fields.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Uname {
    /// Kernel name (`Linux` on Popcorn's personality).
    pub sysname: String,
    /// Host name.
    pub nodename: String,
    /// Kernel release (`6.6.0-popcorn`).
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
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProcStat {
    /// Process id.
    pub pid: u32,
    /// Command name (`comm`, may contain spaces or parentheses).
    pub comm: String,
    /// State letter (`R`, `S`, `Z`, ...).
    pub state: char,
    /// Parent process id.
    pub ppid: u32,
}

/// Parse `/proc/<pid>/stat`: `pid (comm) state ppid ...`. The command
/// name ends at the *last* `)`.
pub fn parse_stat(text: &str) -> Option<ProcStat> {
    let open = text.find('(')?;
    let close = text.rfind(')')?;
    if close < open {
        return None;
    }
    let pid = text[..open].trim().parse().ok()?;
    let comm = text[open + 1..close].to_string();
    let mut rest = text[close + 1..].split_whitespace();
    let state = rest.next()?.chars().next()?;
    let ppid = rest.next()?.parse().ok()?;
    Some(ProcStat { pid, comm, state, ppid })
}

/// Memory figures of the running system.
pub fn read_meminfo() -> Option<MemInfo> {
    parse_meminfo(&fs::read_to_string("/proc/meminfo").ok()?)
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
        assert_eq!(p, ProcStat { pid: 42, comm: "sovereign-sh".into(), state: 'S', ppid: 1 });
        let p = parse_stat("7 (a) b) (c) R 3 0").expect("parses");
        assert_eq!(p.comm, "a) b) (c");
        assert_eq!(p.ppid, 3);
        assert_eq!(parse_stat("nonsense"), None);
    }
}
