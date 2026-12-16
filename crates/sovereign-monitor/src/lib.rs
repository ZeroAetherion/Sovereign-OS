// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! # sovereign-monitor
//!
//! The system monitor: CPU (all and per CPU), memory, load, uptime and
//! the process table, from `/proc` once a second, in a compositor window.
//!
//! [`Monitor`] is the whole client as a deterministic state machine:
//! compositor events go in ([`Monitor::handle`]), so do `/proc` samples
//! ([`Monitor::sample`]); requests come out ([`Monitor::take_requests`]).
//! The binary (`src/main.rs`) reads the files and runs the loop.
//!
//! CPU usage is the busy share of the ticks between two samples
//! (`sovereign_sdk::sysinfo::CpuTimes::usage`); until there are two, or
//! when no tick passed, it reads `--`. A process's share is its user +
//! system ticks over the ticks one CPU had in that time. Aetherion reports
//! `irq`, `softirq` and `steal` as 0 (Aetherion #9): they take part in the
//! sums like every field and are not shown.
//!
//! The pointer: a click on a column heading sorts the table by it, the
//! wheel scrolls it.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::time::Duration;

use sovereign_gfx::color::{Color, rgb};
use sovereign_gfx::{Canvas, Damage, Font, Image, Rect};
use sovereign_sdk::sysinfo::{CpuStat, LoadAvg, MemInfo, PAGE_SIZE, ProcStat, format_uptime};
use sovereign_wire::{Area, Event, PointerButton, Request, VERSION};

/// The name the monitor gives the compositor.
pub const NAME: &str = "sovereign-monitor";
/// Window title.
pub const TITLE: &str = "Monitor";
/// The monitor's window id.
pub const WINDOW: u32 = 1;
/// Content size in cells, when the screen has room.
pub const CELLS: (usize, usize) = (64, 28);
/// Most CPUs shown one by one (two per row).
pub const MAX_CPUS_SHOWN: usize = 16;

/// Background.
pub const BG: Color = rgb(0x16, 0x19, 0x21);
/// Text.
pub const FG: Color = rgb(0xd5, 0xd9, 0xe2);
/// Secondary text.
pub const DIM: Color = rgb(0x7a, 0x82, 0x93);
/// Headings and bars.
pub const ACCENT: Color = rgb(0x4f, 0x8c, 0xff);
/// A bar above 80 %.
pub const HOT: Color = rgb(0xe0, 0x6c, 0x75);
/// An empty bar.
pub const TRACK: Color = rgb(0x2a, 0x2f, 0x3a);

/// One reading of the `/proc` files (`None`: that file could not be read).
#[derive(Clone, Debug, Default)]
pub struct Sample {
    /// `/proc/stat`.
    pub cpu: Option<CpuStat>,
    /// `/proc/meminfo`.
    pub mem: Option<MemInfo>,
    /// `/proc/loadavg`.
    pub load: Option<LoadAvg>,
    /// `/proc/uptime`.
    pub uptime: Option<Duration>,
    /// `/proc/<pid>/stat` of every process.
    pub procs: Vec<ProcStat>,
}

/// Table columns (the sort keys).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Column {
    /// Process id.
    Pid,
    /// CPU share.
    Cpu,
    /// Resident memory.
    Mem,
    /// Command name.
    Command,
}

impl Column {
    const ALL: [Column; 4] = [Column::Pid, Column::Cpu, Column::Mem, Column::Command];

    /// Heading text, padded to the column's width (`S` sits between MEM
    /// and COMMAND and does not sort).
    const fn heading(self) -> &'static str {
        match self {
            Column::Pid => "  PID",
            Column::Cpu => "  CPU%",
            Column::Mem => "    MEM",
            Column::Command => "COMMAND",
        }
    }

    /// First cell column of the heading.
    const fn at(self) -> usize {
        match self {
            Column::Pid => 0,
            Column::Cpu => 5,
            Column::Mem => 11,
            Column::Command => 22,
        }
    }
}

/// One table row.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    /// Process id.
    pub pid: u32,
    /// CPU share since the last sample (1.0 = one CPU busy), if known.
    pub cpu: Option<f32>,
    /// Resident memory, KiB.
    pub rss_kib: u64,
    /// State letter.
    pub state: char,
    /// Command name.
    pub comm: String,
}

/// What the window shows, computed from two samples.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Stats {
    /// All CPUs' busy share.
    pub cpu: Option<f32>,
    /// Each CPU's.
    pub cpus: Vec<Option<f32>>,
    /// Memory.
    pub mem: Option<MemInfo>,
    /// Load averages.
    pub load: Option<LoadAvg>,
    /// Time since boot.
    pub uptime: Option<Duration>,
    /// Processes (unsorted).
    pub rows: Vec<Row>,
}

impl Stats {
    /// The view of `now` given the `earlier` sample (if any).
    pub fn between(earlier: Option<&Sample>, now: &Sample) -> Stats {
        let prev_cpu = earlier.and_then(|e| e.cpu.as_ref());
        let cpu = match (&now.cpu, prev_cpu) {
            (Some(n), Some(p)) => n.all.usage(&p.all),
            _ => None,
        };
        let cpus = match &now.cpu {
            Some(n) => n
                .cpus
                .iter()
                .enumerate()
                .map(|(i, c)| prev_cpu.and_then(|p| p.cpus.get(i)).and_then(|p| c.usage(p)))
                .collect(),
            None => Vec::new(),
        };
        // Ticks one CPU had between the samples.
        let per_cpu_ticks = match (&now.cpu, prev_cpu) {
            (Some(n), Some(p)) => {
                let total = n.all.total().saturating_sub(p.all.total());
                Some(total / n.cpus.len().max(1) as u64).filter(|&t| t > 0)
            }
            _ => None,
        };
        let before: BTreeMap<u32, u64> =
            earlier.map(|e| e.procs.iter().map(|p| (p.pid, p.cpu_ticks())).collect()).unwrap_or_default();
        let rows = now
            .procs
            .iter()
            .map(|p| Row {
                pid: p.pid,
                cpu: per_cpu_ticks
                    .zip(before.get(&p.pid))
                    .map(|(t, b)| p.cpu_ticks().saturating_sub(*b) as f32 / t as f32),
                rss_kib: p.rss_pages.saturating_mul(PAGE_SIZE) / 1024,
                state: p.state,
                comm: p.comm.clone(),
            })
            .collect();
        Stats { cpu, cpus, mem: now.mem, load: now.load, uptime: now.uptime, rows }
    }
}

/// `12%`, or `--` without a reading.
fn percent(v: Option<f32>) -> String {
    v.map_or_else(|| "--".into(), |v| format!("{}%", (v.max(0.0) * 100.0).round() as u32))
}

/// `512K`, `37M`, `1.2G`.
fn size_kib(kib: u64) -> String {
    match kib {
        k if k < 10 * 1024 => format!("{k}K"),
        k if k < 1024 * 1024 => format!("{}M", k / 1024),
        k => format!("{:.1}G", k as f64 / (1024.0 * 1024.0)),
    }
}

/// Sizes for a screen: the compositor's font rule.
#[derive(Clone, Copy, Debug)]
struct Metrics {
    font: &'static Font,
    fw: i32,
    fh: i32,
    pad: i32,
    cols: usize,
    rows: usize,
}

impl Metrics {
    fn cell(&self, x: usize, y: usize) -> (i32, i32) {
        (self.pad + x as i32 * self.fw, self.pad + y as i32 * self.fh)
    }
}

/// The monitor's state.
pub struct Monitor {
    m: Option<Metrics>,
    image: Option<Image>,
    damage: Option<Damage>,
    waiting: bool,
    last: Option<Sample>,
    stats: Stats,
    sort: Column,
    /// First table row shown.
    scroll: usize,
    serial: u32,
    out: Vec<Request>,
    log: Vec<String>,
    closed: bool,
}

impl std::fmt::Debug for Monitor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Monitor({} processes)", self.stats.rows.len())
    }
}

impl Default for Monitor {
    fn default() -> Self {
        Self::new()
    }
}

impl Monitor {
    /// A monitor about to say hello.
    pub fn new() -> Self {
        Self {
            m: None,
            image: None,
            damage: None,
            waiting: false,
            last: None,
            stats: Stats::default(),
            sort: Column::Cpu,
            scroll: 0,
            serial: 0,
            out: vec![Request::Hello { version: VERSION, name: NAME.into() }],
            log: Vec::new(),
            closed: false,
        }
    }

    /// What the window shows.
    pub const fn stats(&self) -> &Stats {
        &self.stats
    }

    /// The table's sort column.
    pub const fn sort(&self) -> Column {
        self.sort
    }

    /// Whether the user closed the window.
    pub const fn closed(&self) -> bool {
        self.closed
    }

    /// The window's pixels.
    pub fn image(&self, id: u32) -> Option<&Image> {
        (id == WINDOW).then_some(self.image.as_ref()).flatten()
    }

    /// Log lines since the last call.
    pub fn take_log(&mut self) -> Vec<String> {
        std::mem::take(&mut self.log)
    }

    /// The table rows in display order.
    pub fn sorted_rows(&self) -> Vec<&Row> {
        let mut rows: Vec<&Row> = self.stats.rows.iter().collect();
        match self.sort {
            Column::Pid => rows.sort_by_key(|r| r.pid),
            Column::Cpu => {
                rows.sort_by(|a, b| b.cpu.unwrap_or(0.0).total_cmp(&a.cpu.unwrap_or(0.0)).then(a.pid.cmp(&b.pid)))
            }
            Column::Mem => rows.sort_by(|a, b| b.rss_kib.cmp(&a.rss_kib).then(a.pid.cmp(&b.pid))),
            Column::Command => rows.sort_by(|a, b| a.comm.cmp(&b.comm).then(a.pid.cmp(&b.pid))),
        }
        rows
    }

    /// Take a `/proc` reading.
    pub fn sample(&mut self, now: Sample) {
        self.stats = Stats::between(self.last.as_ref(), &now);
        self.last = Some(now);
        self.clamp_scroll();
        self.redraw();
    }

    /// Requests to send, in order (see `sovereign_client::Connection::send`).
    pub fn take_requests(&mut self) -> Vec<Request> {
        let mut out = std::mem::take(&mut self.out);
        if !self.waiting
            && let Some(d) = self.damage.as_mut().filter(|d| !d.is_empty())
        {
            self.serial = self.serial.wrapping_add(1);
            let damage =
                d.take().into_iter().map(|r| Area::new(r.x as u32, r.y as u32, r.w as u32, r.h as u32)).collect();
            out.push(Request::Commit { id: WINDOW, serial: self.serial, damage });
            self.waiting = true;
        }
        out
    }

    /// Apply one event from the compositor. `Err`: stop (refused).
    pub fn handle(&mut self, ev: Event) -> Result<(), String> {
        match ev {
            Event::Welcome { version, width, height } => {
                if version != VERSION {
                    return Err(format!("compositor speaks protocol {version}, the monitor {VERSION}"));
                }
                if self.m.is_none() {
                    self.open(width, height);
                }
            }
            Event::Button { id: WINDOW, x, y, button: PointerButton::Left, pressed: true } => {
                if let Some(c) = self.heading_at(x, y)
                    && c != self.sort
                {
                    self.sort = c;
                    self.scroll = 0;
                    self.log.push(format!("sorted by {}", c.heading().trim()));
                    self.redraw();
                }
            }
            Event::Scroll { id: WINDOW, delta, .. } => {
                let before = self.scroll;
                let step = 3 * delta.unsigned_abs() as usize;
                self.scroll = if delta > 0 { self.scroll.saturating_sub(step) } else { self.scroll + step };
                self.clamp_scroll();
                if self.scroll != before {
                    self.redraw();
                }
            }
            Event::Closed { id: WINDOW } => {
                self.closed = true;
                self.image = None;
            }
            Event::Done { id: WINDOW, .. } => self.waiting = false,
            Event::Configure { id: WINDOW, width, height, .. } => self.configure(width, height),
            Event::Error { message } => return Err(format!("the compositor refused the monitor: {message}")),
            _ => {}
        }
        Ok(())
    }

    fn open(&mut self, width: u32, height: u32) {
        let font = Font::for_screen(height);
        let (fw, fh) = (font.width as i32, font.height as i32);
        let pad = fw;
        let cols = CELLS.0.min(((width as i32 - 8 * fw) / fw).max(40) as usize);
        let rows = CELLS.1.min(((height as i32 - 8 * fh) / fh).max(16) as usize);
        let m = Metrics { font, fw, fh, pad, cols, rows };
        self.m = Some(m);
        let (w, h) = ((cols as i32 * fw + 2 * pad) as u32, (rows as i32 * fh + 2 * pad) as u32);
        self.image = Some(Image::new(w, h, BG));
        self.damage = Some(Damage::new(w, h));
        self.log.push(format!("connected: {width}x{height}, font {}", font.name));
        self.out.push(Request::CreateWindow { id: WINDOW, title: TITLE.into(), width: w, height: h });
        let (min_w, min_h) = self.min_size();
        self.out.push(Request::Resizable { id: WINDOW, min_width: min_w, min_height: min_h });
        self.out.push(Request::Attach { id: WINDOW, width: w, height: h, stride: w });
        self.redraw();
    }

    /// The smallest window: 40 columns, the table's heading and a few rows.
    fn min_size(&self) -> (u32, u32) {
        let Some(m) = self.m else { return (1, 1) };
        let rows = self.heading_row() + 4;
        ((40 * m.fw + 2 * m.pad) as u32, (rows as i32 * m.fh + 2 * m.pad) as u32)
    }

    /// The compositor resized the window (maximized, its frame dragged):
    /// as many columns and rows as fit, the rest of the cell grid blank.
    fn configure(&mut self, width: u32, height: u32) {
        let Some(mut m) = self.m else { return };
        if self.closed || self.image.as_ref().is_some_and(|i| (i.width(), i.height()) == (width, height)) {
            return;
        }
        m.cols = ((width as i32 - 2 * m.pad) / m.fw).max(1) as usize;
        m.rows = ((height as i32 - 2 * m.pad) / m.fh).max(1) as usize;
        self.m = Some(m);
        self.image = Some(Image::new(width, height, BG));
        self.damage = Some(Damage::new(width, height));
        self.out.push(Request::Attach { id: WINDOW, width, height, stride: width });
        self.log.push(format!("resized to {width}x{height} ({} x {} cells)", m.cols, m.rows));
        self.clamp_scroll();
        self.redraw();
    }

    /// Rows kept for CPU bars (two CPUs per row): always room for
    /// [`MAX_CPUS_SHOWN`], so the table does not move with the CPU count
    /// (and the smoke test knows where its headings are without `/proc`).
    const fn cpu_rows(&self) -> usize {
        MAX_CPUS_SHOWN / 2
    }

    /// The table heading's row.
    fn heading_row(&self) -> usize {
        // Summary, total bar, CPU rows, gap, memory line and bar, gap.
        2 + self.cpu_rows() + 1 + 2 + 1
    }

    /// Table rows that fit.
    fn visible_rows(&self) -> usize {
        self.m.map_or(0, |m| m.rows.saturating_sub(self.heading_row() + 1))
    }

    fn clamp_scroll(&mut self) {
        let max = self.stats.rows.len().saturating_sub(self.visible_rows());
        self.scroll = self.scroll.min(max);
    }

    /// The heading under content pixel (`x`, `y`), if any.
    fn heading_at(&self, x: u32, y: u32) -> Option<Column> {
        let m = self.m?;
        let (_, top) = m.cell(0, self.heading_row());
        if !(top..top + m.fh).contains(&(y as i32)) {
            return None;
        }
        let col = (x as i32 - m.pad).div_euclid(m.fw);
        Column::ALL.into_iter().find(|c| (c.at() as i32..(c.at() + c.heading().len()) as i32).contains(&col))
    }

    /// Where heading `c` is, in content pixels (once connected).
    pub fn heading_rect(&self, c: Column) -> Option<Rect> {
        let m = self.m?;
        let (x, y) = m.cell(c.at(), self.heading_row());
        Some(Rect::new(x, y, c.heading().len() as i32 * m.fw, m.fh))
    }

    /// Repaint the whole content (it is small; most of it changes every
    /// second anyway).
    fn redraw(&mut self) {
        let Some(m) = self.m else { return };
        let rows: Vec<Row> =
            self.sorted_rows().into_iter().skip(self.scroll).take(self.visible_rows()).cloned().collect();
        let (heading, cpu_rows, sort) = (self.heading_row(), self.cpu_rows(), self.sort);
        let st = &self.stats;
        let (Some(img), Some(damage)) = (self.image.as_mut(), self.damage.as_mut()) else { return };
        let mut c = img.canvas();
        let all = Rect::new(0, 0, c.width(), c.height());
        c.fill(all, BG);
        let text = |c: &mut Canvas<'_>, x: usize, y: usize, s: &str, ink: Color| {
            let (px, py) = m.cell(x, y);
            c.text(m.font, px, py, s, ink);
        };
        let bar = |c: &mut Canvas<'_>, x: usize, y: usize, cells: usize, v: Option<f32>| {
            let (px, py) = m.cell(x, y);
            let r = Rect::new(px, py + m.fh / 4, cells as i32 * m.fw, m.fh / 2);
            c.fill(r, TRACK);
            if let Some(v) = v {
                let v = v.clamp(0.0, 1.0);
                let w = (r.w as f32 * v).round() as i32;
                c.fill(Rect::new(r.x, r.y, w, r.h), if v > 0.8 { HOT } else { ACCENT });
            }
        };
        // Summary.
        let ncpu = st.cpus.len();
        text(&mut c, 0, 0, "CPU", ACCENT);
        text(&mut c, 4, 0, &format!("{:>4}", percent(st.cpu)), FG);
        let mut info = format!("{ncpu} CPU{}", if ncpu == 1 { "" } else { "s" });
        if let Some(l) = st.load {
            info += &format!("  load {:.2} {:.2} {:.2}", l.load[0], l.load[1], l.load[2]);
        }
        if let Some(u) = st.uptime {
            info += &format!("  up {}", format_uptime(u));
        }
        text(&mut c, 10, 0, &info, DIM);
        bar(&mut c, 0, 1, m.cols, st.cpu);
        // Per CPU, two to a row.
        let half = m.cols / 2;
        for (i, u) in st.cpus.iter().take(MAX_CPUS_SHOWN).enumerate() {
            let (x, y) = ((i % 2) * half, 2 + i / 2);
            text(&mut c, x, y, &format!("cpu{i:<2}"), DIM);
            text(&mut c, x + 5, y, &format!("{:>4}", percent(*u)), FG);
            bar(&mut c, x + 10, y, half.saturating_sub(12), *u);
        }
        // Memory.
        let y = 2 + cpu_rows + 1;
        text(&mut c, 0, y, "Memory", ACCENT);
        match st.mem {
            Some(mm) if mm.total_kib > 0 => {
                let used = mm.total_kib.saturating_sub(mm.available_kib);
                let share = used as f32 / mm.total_kib as f32;
                let line =
                    format!("{} of {} in use ({})", size_kib(used), size_kib(mm.total_kib), percent(Some(share)));
                text(&mut c, 7, y, &line, FG);
                bar(&mut c, 0, y + 1, m.cols, Some(share));
            }
            _ => {
                text(&mut c, 7, y, "--", FG);
                bar(&mut c, 0, y + 1, m.cols, None);
            }
        }
        // Table.
        for col in Column::ALL {
            let ink = if col == sort { ACCENT } else { DIM };
            text(&mut c, col.at(), heading, col.heading(), ink);
        }
        text(&mut c, 19, heading, "S", DIM);
        for (i, r) in rows.iter().enumerate() {
            let line = format!(
                "{:>5} {:>5} {:>7}  {}  {}",
                r.pid,
                r.cpu.map_or_else(|| "--".into(), |v| format!("{:.1}", v * 100.0)),
                size_kib(r.rss_kib),
                r.state,
                r.comm
            );
            let line: String = line.chars().take(m.cols).collect();
            text(&mut c, 0, heading + 1 + i, &line, FG);
        }
        damage.add_screen();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sovereign_sdk::sysinfo::{parse_cpu_stat, parse_loadavg, parse_meminfo, parse_stat};

    fn connected() -> Monitor {
        let mut m = Monitor::new();
        assert_eq!(m.take_requests(), [Request::Hello { version: VERSION, name: NAME.into() }]);
        m.handle(Event::Welcome { version: VERSION, width: 1280, height: 800 }).expect("welcome");
        m
    }

    /// Aetherion v3.1.2 files: `irq`, `softirq`, `steal` are 0.
    fn sample(cpu: &str, procs: &[&str]) -> Sample {
        Sample {
            cpu: parse_cpu_stat(cpu),
            mem: parse_meminfo("MemTotal: 1047552 kB\nMemFree: 600000 kB\nMemAvailable: 628000 kB\n"),
            load: parse_loadavg("0.50 0.25 0.10 1/9 12\n"),
            uptime: Some(Duration::from_secs(125)),
            procs: procs.iter().filter_map(|p| parse_stat(p)).collect(),
        }
    }

    const T0: &str = "cpu 100 0 100 1800 0 0 0 0\ncpu0 50 0 50 900 0 0 0 0\ncpu1 50 0 50 900 0 0 0 0\n";
    const T1: &str = "cpu 250 0 150 1800 0 0 0 0\ncpu0 150 0 50 900 0 0 0 0\ncpu1 100 0 100 900 0 0 0 0\n";

    fn proc_line(pid: u32, comm: &str, utime: u64, rss: u64) -> String {
        format!("{pid} ({comm}) R 1 {pid} 1 0 -1 0 0 0 0 0 {utime} 0 0 0 20 0 1 0 0 0 {rss}")
    }

    #[test]
    fn usage_from_two_samples() {
        let a = sample(T0, &[&proc_line(1, "init", 10, 100), &proc_line(5, "sovereign-sh", 0, 300)]);
        let b = sample(
            T1,
            &[&proc_line(1, "init", 10, 100), &proc_line(5, "sovereign-sh", 50, 300), &proc_line(9, "new", 3, 1)],
        );
        let first = Stats::between(None, &a);
        assert_eq!((first.cpu, first.cpus.clone()), (None, vec![None, None]), "one sample: no reading");
        let s = Stats::between(Some(&a), &b);
        // 200 ticks passed, all busy: 100 %; cpu0 100 of 100, cpu1 100 of 100.
        assert_eq!(s.cpu, Some(1.0));
        assert_eq!(s.cpus, vec![Some(1.0), Some(1.0)]);
        // sovereign-sh: 50 of the 100 ticks one CPU had.
        let sh = s.rows.iter().find(|r| r.pid == 5).expect("sh");
        assert_eq!(sh.cpu, Some(0.5));
        assert_eq!(sh.rss_kib, 1200);
        assert_eq!(s.rows.iter().find(|r| r.pid == 9).expect("new").cpu, None, "no earlier reading");
        // No tick between the samples: no reading rather than 0 % or NaN.
        let same = Stats::between(Some(&b), &b);
        assert_eq!(same.cpu, None);
        assert!(same.rows.iter().all(|r| r.cpu.is_none()));
        assert_eq!(percent(None), "--");
        assert_eq!((size_kib(512), size_kib(40_000), size_kib(3 << 20)), ("512K".into(), "39M".into(), "3.0G".into()));
    }

    #[test]
    fn sorting_and_scrolling_by_pointer() {
        let mut m = connected();
        let procs: Vec<String> =
            (1..=40).map(|p| proc_line(p, &format!("p{p:02}"), u64::from(p), u64::from(41 - p))).collect();
        let refs: Vec<&str> = procs.iter().map(String::as_str).collect();
        m.sample(sample(T0, &refs));
        m.sample(sample(T1, &refs));
        assert_eq!(m.sort(), Column::Cpu);
        let r = m.heading_rect(Column::Mem).expect("heading");
        let click = |m: &mut Monitor, r: Rect| {
            let (x, y) = ((r.x + 1) as u32, (r.y + 1) as u32);
            m.handle(Event::Button { id: WINDOW, x, y, button: PointerButton::Left, pressed: true }).expect("press");
            m.handle(Event::Button { id: WINDOW, x, y, button: PointerButton::Left, pressed: false }).expect("release");
        };
        click(&mut m, r);
        assert_eq!(m.sort(), Column::Mem);
        assert_eq!(m.sorted_rows()[0].pid, 1, "largest RSS first");
        let r = m.heading_rect(Column::Command).expect("heading");
        click(&mut m, r);
        assert_eq!(m.sorted_rows()[0].comm, "p01");
        assert_eq!(m.take_log(), ["connected: 1280x800, font Spleen 8x16", "sorted by MEM", "sorted by COMMAND"]);
        // Clicking elsewhere changes nothing.
        click(&mut m, Rect::new(1, 1, 1, 1));
        assert_eq!(m.sort(), Column::Command);
        // The wheel scrolls, within the table.
        m.handle(Event::Scroll { id: WINDOW, x: 5, y: 5, delta: -2 }).expect("scroll");
        assert_eq!(m.scroll, 6);
        m.handle(Event::Scroll { id: WINDOW, x: 5, y: 5, delta: -100 }).expect("scroll");
        assert_eq!(m.scroll, 40 - m.visible_rows());
        m.handle(Event::Scroll { id: WINDOW, x: 5, y: 5, delta: 100 }).expect("scroll");
        assert_eq!(m.scroll, 0);
    }

    #[test]
    fn window_and_commits() {
        let mut m = connected();
        let r = m.take_requests();
        assert!(matches!(&r[0], Request::CreateWindow { id: WINDOW, width: 528, height: 464, .. }), "{r:?}");
        assert!(matches!(r[1], Request::Resizable { id: WINDOW, min_width: 336, min_height: 304 }), "{r:?}");
        assert!(matches!(r[3], Request::Commit { id: WINDOW, serial: 1, .. }));
        m.sample(sample(T0, &[]));
        assert!(m.take_requests().is_empty(), "waiting for Done");
        m.handle(Event::Done { id: WINDOW, serial: 1 }).expect("done");
        assert!(matches!(m.take_requests()[..], [Request::Commit { serial: 2, .. }]));
        let img = m.image(WINDOW).expect("image");
        assert!(img.pixels().contains(&ACCENT), "headings drawn");
        // Resized: an image of exactly that size, more columns and rows.
        let rows_before = m.visible_rows();
        m.handle(Event::Configure { id: WINDOW, serial: 1, width: 900, height: 700 }).expect("configure");
        assert_eq!(m.image(WINDOW).map(|i| (i.width(), i.height())), Some((900, 700)));
        assert!(m.visible_rows() > rows_before);
        let r = m.take_requests();
        assert_eq!(r[0], Request::Attach { id: WINDOW, width: 900, height: 700, stride: 900 });
        m.handle(Event::Closed { id: WINDOW }).expect("closed");
        assert!(m.closed() && m.image(WINDOW).is_none());
    }
}
