// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! # sovereign-compositor
//!
//! The Sovereign OS desktop, run by `dominion-init` as the desktop
//! session. It owns the display and the input devices:
//!
//! * [`backend`]: the [`DisplayBackend`](backend::DisplayBackend) trait
//!   every display path implements, the in-memory backend, and
//!   [`draw_frame`](backend::draw_frame);
//! * [`kms`]: the `/dev/dri/card0` dumb-buffer backend (probed mode,
//!   CPU drawing, `DIRTYFB` of the damage);
//! * [`input`]: evdev to input events, US keymap, user-space key repeat,
//!   the pointer;
//! * [`desktop`]: client windows (stacking, focus, dragging, close,
//!   minimize), the DeX-style bottom bar (Apps button, a button per window,
//!   CPU/RAM tray, clock), the launcher menu and the software cursor;
//! * [`quickbox`]: the Sovereign AI Quick Box (Ctrl+Space), a
//!   frosted-glass request bar the compositor owns and draws;
//! * [`server`]: the `sovereign-wire` protocol state of every client and
//!   the checks on its requests;
//! * [`theme`]: colours and resolution-derived sizes.
//!
//! The binary (`src/main.rs`) is the epoll loop around them: it listens at
//! `sovereign_wire::SOCKET`, starts `/bin/sovereign-shell` (the first
//! client: the Apps menu entries, the Welcome and Notes windows, and it
//! starts the Terminal and Monitor clients) and restarts it if it dies.
//! Once a second it samples `/proc/stat` and `/proc/meminfo` for the bar's
//! tray ([`Telemetry`]). It exits with
//! a session hand-off code ([`sovereign_sdk::session`]): 202 for the
//! console, 200/201 to power off / restart.

#![forbid(unsafe_code)]

pub mod backend;
pub mod desktop;
pub mod health;
pub mod input;
pub mod kms;
pub mod quickbox;
pub mod server;
pub mod theme;

use sovereign_sdk::sysinfo::{CpuStat, CpuTimes, MemInfo};

/// The bar tray's readings, from successive `/proc` samples.
#[derive(Clone, Debug, Default)]
pub struct Telemetry {
    last: Option<CpuTimes>,
    cpu: Option<f32>,
    mem: Option<MemInfo>,
}

impl Telemetry {
    /// Take a sample (`None`: that file could not be read). CPU usage is
    /// the busy share since the previous sample; with no earlier sample,
    /// or no tick between the two, there is no CPU reading.
    pub fn sample(&mut self, cpu: Option<&CpuStat>, mem: Option<MemInfo>) {
        let now = cpu.map(|c| c.all);
        self.cpu = match (now, self.last) {
            (Some(n), Some(l)) => n.usage(&l),
            _ => None,
        };
        self.last = now;
        self.mem = mem;
    }

    /// The tray text ([`tray_text`]).
    pub fn text(&self) -> String {
        tray_text(self.cpu, self.mem)
    }
}

/// `CPU 12%  RAM 0.4/1.0G`: CPU usage (0.0..=1.0) and memory in use
/// (total less available) of the total, in GiB; `--` for a missing
/// reading. At most [`desktop::TRAY_CHARS`] characters.
pub fn tray_text(cpu: Option<f32>, mem: Option<MemInfo>) -> String {
    let cpu = cpu.map_or_else(|| "--".to_string(), |u| format!("{}%", (u.clamp(0.0, 1.0) * 100.0).round() as u32));
    let gib = |kib: u64| kib as f64 / (1024.0 * 1024.0);
    let mem = mem.filter(|m| m.total_kib > 0).map_or_else(
        || "--".to_string(),
        |m| format!("{:.1}/{:.1}G", gib(m.total_kib.saturating_sub(m.available_kib)), gib(m.total_kib)),
    );
    format!("CPU {cpu:>4}  RAM {mem}")
}

/// `HH:MM` of a Unix time (the kernel's clock: the RTC read as UTC).
pub fn clock_text(unix_secs: u64) -> String {
    format!("{:02}:{:02}", unix_secs / 3600 % 24, unix_secs / 60 % 60)
}

#[cfg(test)]
mod tests {
    #[test]
    fn clock() {
        assert_eq!(super::clock_text(0), "00:00");
        assert_eq!(super::clock_text(1_765_000_000), "05:46");
        assert_eq!(super::clock_text(86_399), "23:59");
    }

    #[test]
    fn tray() {
        use super::*;
        use sovereign_sdk::sysinfo::parse_cpu_stat;
        assert_eq!(tray_text(None, None), "CPU   --  RAM --");
        let mem = MemInfo { total_kib: 1_047_552, free_kib: 0, available_kib: 628_000 };
        assert_eq!(tray_text(Some(0.123), Some(mem)), "CPU  12%  RAM 0.4/1.0G");
        let big = MemInfo { total_kib: 999 << 20, free_kib: 0, available_kib: 0 };
        let t = tray_text(Some(1.0), Some(big));
        assert_eq!(t, "CPU 100%  RAM 999.0/999.0G");
        assert!(t.chars().count() <= desktop::TRAY_CHARS as usize);

        // Aetherion's /proc/stat (irq, softirq, steal = 0) a second apart.
        let mut tm = Telemetry::default();
        let a = parse_cpu_stat("cpu 100 0 50 850 0 0 0 0\n").expect("parses");
        let b = parse_cpu_stat("cpu 130 0 70 900 0 0 0 0\n").expect("parses");
        tm.sample(Some(&a), Some(mem));
        assert!(tm.text().starts_with("CPU   --"), "one sample: no reading yet");
        tm.sample(Some(&b), Some(mem));
        assert_eq!(tm.text(), "CPU  50%  RAM 0.4/1.0G");
        tm.sample(Some(&b), None);
        assert_eq!(tm.text(), "CPU   --  RAM --", "no tick passed, no meminfo");
    }
}
