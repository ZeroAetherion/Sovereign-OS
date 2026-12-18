// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! The bare-metal probe: a read-only Scout's report of the machine as
//! Aetherion sees it, for review on screen or for a GitHub issue.
//!
//! It reads `/proc/cpuinfo`, `/proc/meminfo`, `/proc/version`, Aetherion's
//! read-only `/sys` inventory (PCI, DRM, NVMe, NICs, input devices, CPU
//! caches), init's `/run/angels/status` and `/etc/os-release`. It never
//! reads what identifies the machine: no MAC address, no NVMe serial.
//!
//! Three ways in: `/bin/baremetal-probe` prints the whole report, the
//! Quick Box's `/probe` shows its summary (no model involved), and the
//! Tier-1 `baremetal_probe` tool gives the assistant the issue-sized
//! report, which it may pass to `browser_issue_draft` (Tier 2, Michael's
//! gate) for the person to review and submit.
//!
//! Gaps in the kernel are reported as gaps, never worked around: a kernel
//! before Aetherion v4.2.1 lists no USB devices (no `/sys/bus/usb`, PUI-24;
//! the input devices are shown then). The kernel log (`/dev/kmsg`, Aetherion v4.2.0) is
//! the flight recorder's alone (init gives no other program the kernel-log
//! capability), so the probe names it and does not read it; on an older
//! kernel it reports the gap (PUI-23).

use std::collections::BTreeMap;
use std::fs;
use std::time::Duration;

use sovereign_choir::status::{self, Record, State};

/// How the probe reads the machine.
pub trait Source {
    /// A file's text (`None`: missing or unreadable).
    fn read(&self, path: &str) -> Option<String>;
    /// A directory's entry names, sorted (`None`: no such directory).
    fn list(&self, dir: &str) -> Option<Vec<String>>;
    /// Where a symbolic link points.
    fn link(&self, path: &str) -> Option<String>;
    /// Whether `path` exists.
    fn exists(&self, path: &str) -> bool;
}

/// The running machine.
#[derive(Debug)]
pub struct Live;

/// Largest file the probe reads.
const MAX_FILE: u64 = 256 * 1024;

impl Source for Live {
    fn read(&self, path: &str) -> Option<String> {
        use std::io::Read;
        let mut s = String::new();
        fs::File::open(path).ok()?.take(MAX_FILE).read_to_string(&mut s).ok()?;
        Some(s)
    }

    fn list(&self, dir: &str) -> Option<Vec<String>> {
        let mut names: Vec<String> =
            fs::read_dir(dir).ok()?.filter_map(|e| e.ok()?.file_name().into_string().ok()).take(1024).collect();
        names.sort();
        Some(names)
    }

    fn link(&self, path: &str) -> Option<String> {
        Some(fs::read_link(path).ok()?.to_string_lossy().into_owned())
    }

    fn exists(&self, path: &str) -> bool {
        fs::symlink_metadata(path).is_ok()
    }
}

/// A made-up machine, for tests: files by path, links by path.
#[derive(Debug, Default)]
pub struct Fake {
    /// Files.
    pub files: BTreeMap<String, String>,
    /// Symbolic links.
    pub links: BTreeMap<String, String>,
}

impl Fake {
    /// Add a file.
    pub fn file(&mut self, path: &str, text: &str) -> &mut Self {
        self.files.insert(path.into(), text.into());
        self
    }
}

impl Source for Fake {
    fn read(&self, path: &str) -> Option<String> {
        self.files.get(path).cloned()
    }

    fn list(&self, dir: &str) -> Option<Vec<String>> {
        let prefix = format!("{}/", dir.trim_end_matches('/'));
        let mut names: Vec<String> = self
            .files
            .keys()
            .chain(self.links.keys())
            .filter_map(|p| p.strip_prefix(&prefix)?.split('/').next().map(str::to_string))
            .collect();
        names.sort();
        names.dedup();
        (!names.is_empty()).then_some(names)
    }

    fn link(&self, path: &str) -> Option<String> {
        self.links.get(path).cloned()
    }

    fn exists(&self, path: &str) -> bool {
        self.read(path).is_some() || self.links.contains_key(path) || self.list(path).is_some()
    }
}

/// One part of the report.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Section {
    /// Its heading.
    pub title: &'static str,
    /// Its lines.
    pub lines: Vec<String>,
}

/// The report.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Report {
    /// The kernel's release (`6.6.0-aetherion`).
    pub release: String,
    /// One line per part, for the Quick Box.
    pub summary: Vec<String>,
    /// The parts.
    pub sections: Vec<Section>,
}

/// GitHub's issue address takes at most this many bytes of URL-encoded
/// body here (the browser bridge caps an address at 4096 bytes).
pub const ISSUE_BODY_MAX: usize = 3600;

/// Collect the report from `src`.
pub fn collect(src: &dyn Source) -> Report {
    let val = |p: &str| src.read(p).map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    let release =
        val("/sys/kernel/osrelease").or_else(|| val("/proc/sys/kernel/osrelease")).unwrap_or_else(|| "unknown".into());
    let mut summary = Vec::new();

    // Machine.
    let mut machine = Vec::new();
    if let Some(v) = val("/proc/version") {
        machine.push(format!("kernel: {v}"));
    }
    if let Some(p) = val("/sys/kernel/personality") {
        machine.push(format!("personality: {p}"));
    }
    if let Some(os) = src.read("/etc/os-release").and_then(|t| os_name(&t)) {
        machine.push(format!("system: {os}"));
    }
    let uptime = val("/proc/uptime").and_then(|u| u.split_whitespace().next()?.parse::<f64>().ok());
    if let Some(u) = uptime {
        machine.push(format!("uptime: {}", human(Duration::from_secs_f64(u.max(0.0)))));
    }
    let meminfo = src.read("/proc/meminfo").unwrap_or_default();
    let kib = |key: &str| {
        meminfo
            .lines()
            .find_map(|l| l.strip_prefix(key)?.strip_prefix(':')?.split_whitespace().next()?.parse::<u64>().ok())
    };
    if let Some(total) = kib("MemTotal") {
        let avail = kib("MemAvailable").map_or_else(String::new, |a| format!(", {} MiB available", a / 1024));
        machine.push(format!("memory: {} MiB{avail}", total / 1024));
        summary.push(format!("Memory {} MiB, kernel {release}", total / 1024));
    }

    // CPU.
    let cpuinfo = src.read("/proc/cpuinfo").unwrap_or_default();
    let field = |key: &str| {
        cpuinfo.lines().find_map(|l| {
            let (k, v) = l.split_once(':')?;
            (k.trim() == key).then(|| v.trim().to_string())
        })
    };
    let threads = cpuinfo.lines().filter(|l| l.split(':').next().is_some_and(|k| k.trim() == "processor")).count();
    let mut cpu = Vec::new();
    let model = field("model name").unwrap_or_else(|| "unknown model".into());
    cpu.push(format!("{model} ({threads} logical CPUs in /proc/cpuinfo)"));
    if let (Some(v), Some(f), Some(m), Some(s)) =
        (field("vendor_id"), field("cpu family"), field("model"), field("stepping"))
    {
        cpu.push(format!("vendor {v}, family {f}, model {m}, stepping {s}"));
    }
    if let Some(mhz) = field("cpu MHz") {
        cpu.push(format!("clock: {mhz} MHz"));
    }
    if let Some(online) = val("/sys/devices/system/cpu/online") {
        cpu.push(format!("online: {online}"));
    }
    if let Some(flags) = field("flags") {
        let have: Vec<&str> = flags.split_whitespace().collect();
        let (yes, no): (Vec<&str>, Vec<&str>) = NOTABLE_FLAGS.iter().partition(|f| have.contains(f));
        cpu.push(format!("flags: {} listed; of note: {} (absent: {})", have.len(), list(&yes), list(&no)));
    }
    let caches = cpu_caches(src);
    if !caches.is_empty() {
        cpu.push(format!("caches (cpu0): {caches}"));
    }
    summary.push(format!("CPU {model}, {threads} threads"));

    // PCI.
    let mut pci = Vec::new();
    let base = "/sys/bus/pci/devices";
    for addr in src.list(base).unwrap_or_default() {
        let at = |f: &str| val(&format!("{base}/{addr}/{f}")).map(|v| v.trim_start_matches("0x").to_string());
        let (vendor, device) = (at("vendor").unwrap_or_default(), at("device").unwrap_or_default());
        let class = at("class").unwrap_or_default();
        let rev = at("revision").map_or_else(String::new, |r| format!(" rev {r}"));
        pci.push(format!(
            "{addr} {vendor}:{device} {} ({}){rev}",
            class_name(&class),
            vendor_name(&vendor).unwrap_or("vendor not in the probe's table")
        ));
    }
    if pci.is_empty() {
        pci.push("no /sys/bus/pci inventory".into());
    } else {
        summary.push(format!("PCI {} functions", pci.len()));
    }

    // USB and input.
    let mut usb = Vec::new();
    match src.list("/sys/bus/usb/devices") {
        Some(devs) => {
            for d in devs {
                let at = |f: &str| val(&format!("/sys/bus/usb/devices/{d}/{f}"));
                if let (Some(v), Some(p)) = (at("idVendor"), at("idProduct")) {
                    let name = [at("manufacturer"), at("product")].into_iter().flatten().collect::<Vec<_>>().join(" ");
                    usb.push(format!("{d} {v}:{p} {name}").trim_end().to_string());
                }
            }
        }
        None => usb.push(
            "no /sys/bus/usb on this kernel (PUI-24, fixed in v4.2.1): the input devices it attached follow".into(),
        ),
    }
    let mut inputs = Vec::new();
    for ev in src.list("/sys/class/input").unwrap_or_default() {
        if let Some(name) = val(&format!("/sys/class/input/{ev}/device/name")) {
            inputs.push(name.clone());
            usb.push(format!("{ev}: {name}"));
        }
    }
    summary.push(format!("Input {}", if inputs.is_empty() { "none".into() } else { inputs.join(", ") }));

    // Display.
    let mut display = Vec::new();
    let drm = "/sys/class/drm";
    let cards = src.list(drm).unwrap_or_default();
    let is_card =
        |c: &str| c.strip_prefix("card").is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
    for card in cards.iter().filter(|c| is_card(c)) {
        let dev = val(&format!("{drm}/{card}/dev")).unwrap_or_else(|| "?".into());
        let pci_at = src
            .link(&format!("{drm}/{card}/device"))
            .and_then(|l| l.rsplit('/').next().map(str::to_string))
            .map_or_else(|| "no PCI function (firmware GOP framebuffer)".into(), |a| format!("PCI {a}"));
        display.push(format!("{card} (dev {dev}): {pci_at}"));
        for conn in cards.iter().filter(|c| c.starts_with(&format!("{card}-"))) {
            let st = val(&format!("{drm}/{conn}/status")).unwrap_or_else(|| "?".into());
            let modes = src.read(&format!("{drm}/{conn}/modes")).unwrap_or_default();
            let modes: Vec<&str> = modes.lines().map(str::trim).filter(|m| !m.is_empty()).collect();
            let first = modes.first().map_or_else(String::new, |m| format!(", mode {m}"));
            display.push(format!("{conn}: {st}{first} ({} modes)", modes.len()));
            if summary.iter().all(|s| !s.starts_with("Display")) && st == "connected" {
                summary.push(format!("Display {conn}{first}"));
            }
        }
    }
    if display.is_empty() {
        display.push("no /sys/class/drm card".into());
    }

    // Storage.
    let mut storage = Vec::new();
    for c in src.list("/sys/class/nvme").unwrap_or_default() {
        let at = |f: &str| val(&format!("/sys/class/nvme/{c}/{f}"));
        storage.push(format!(
            "{c}: {} (firmware {})",
            at("model").unwrap_or_else(|| "?".into()),
            at("firmware_rev").unwrap_or_else(|| "?".into())
        ));
    }
    for b in src.list("/sys/block").unwrap_or_default() {
        if let Some(sectors) =
            val(&format!("/sys/block/{b}/size")).and_then(|s| s.parse::<u64>().ok()).filter(|&n| n > 0)
        {
            storage.push(format!("{b}: {} GB", sectors * 512 / 1_000_000_000));
        }
    }
    let nvme = storage.iter().filter(|l| !l.contains(" GB")).count();
    if let Some(root) = src
        .read("/proc/mounts")
        .and_then(|m| m.lines().find(|l| l.split_whitespace().nth(1) == Some("/")).map(str::to_string))
    {
        storage.push(format!("root: {}", root.split_whitespace().take(3).collect::<Vec<_>>().join(" ")));
    }
    summary.push(format!("NVMe {nvme} controller{}", if nvme == 1 { "" } else { "s" }));

    // Network.
    let mut net = Vec::new();
    for n in src.list("/sys/class/net").unwrap_or_default() {
        let at = |f: &str| val(&format!("/sys/class/net/{n}/{f}"));
        let speed = at("speed").filter(|s| s != "-1").map_or_else(String::new, |s| format!(", {s} Mb/s"));
        net.push(format!(
            "{n}: {}{speed}, mtu {}",
            at("operstate").unwrap_or_else(|| "?".into()),
            at("mtu").unwrap_or_else(|| "?".into())
        ));
    }
    summary.push(format!("Network {}", if net.is_empty() { "none".into() } else { net.join("; ") }));
    if net.is_empty() {
        net.push("no /sys/class/net interface".into());
    }

    // Angels.
    let mut angels = Vec::new();
    let now = uptime.map(|u| (u * 1000.0) as u64);
    match src.read(sovereign_choir::STATUS_PATH).map(|t| status::parse(&t)) {
        Some(Ok(records)) => {
            angels.push(format!("{:<14} {:<10} {:<8} {:<6} {:<6} UP", "ANGEL", "ARCHANGEL", "STATE", "PID", "STARTS"));
            for r in &records {
                angels.push(angel_row(r, now));
            }
            summary.push(format!(
                "Angels {}",
                records.iter().map(|r| format!("{} {}", r.name, r.state.name())).collect::<Vec<_>>().join(", ")
            ));
        }
        Some(Err(e)) => angels.push(format!("{}: {e}", sovereign_choir::STATUS_PATH)),
        None => angels.push(format!("init has published no {}", sovereign_choir::STATUS_PATH)),
    }

    // Kernel log.
    let (log, said) = if src.exists("/dev/kmsg") {
        (
            "/dev/kmsg: the kernel's record log; only the kernel-log capability reads it, which init gives the \
             flight recorder (raphael-flight, dev-probe images) alone, so this probe does not read it"
                .to_string(),
            "Kernel log /dev/kmsg (flight recorder only)",
        )
    } else {
        (
            "not readable from Ring 3 on this kernel: no /dev/kmsg or /proc/kmsg, and syslog(2) is ENOSYS \
             (PUI-23, fixed in Aetherion v4.2.0); the kernel prints to the console and serial port only"
                .to_string(),
            "Kernel log not readable from Ring 3 (PUI-23)",
        )
    };
    let log = vec![log];
    summary.push(said.into());

    let sections = vec![
        Section { title: "Machine", lines: machine },
        Section { title: "CPU", lines: cpu },
        Section { title: "PCI", lines: pci },
        Section { title: "Display", lines: display },
        Section { title: "Network", lines: net },
        Section { title: "Storage", lines: storage },
        Section { title: "USB and input", lines: usb },
        Section { title: "Angels", lines: angels },
        Section { title: "Kernel log", lines: log },
    ];
    Report { release, summary, sections }
}

/// CPU flags worth a line (Aetherion masks the AVX family: Ring 3 has
/// FXSAVE state only).
const NOTABLE_FLAGS: [&str; 8] = ["sse4_2", "aes", "sha_ni", "rdrand", "avx", "avx2", "avx512f", "xsave"];

fn list(v: &[&str]) -> String {
    if v.is_empty() { "none".into() } else { v.join(" ") }
}

fn os_name(text: &str) -> Option<String> {
    text.lines().find_map(|l| Some(l.strip_prefix("PRETTY_NAME=")?.trim_matches('"').to_string()))
}

/// `L1d 48K, L1i 32K, L2 1024K, L3 98304K (cpus 0-15)`.
fn cpu_caches(src: &dyn Source) -> String {
    let base = "/sys/devices/system/cpu/cpu0/cache";
    let mut out = Vec::new();
    for idx in src.list(base).unwrap_or_default() {
        let at = |f: &str| src.read(&format!("{base}/{idx}/{f}")).map(|s| s.trim().to_string());
        let (Some(level), Some(kind), Some(size)) = (at("level"), at("type"), at("size")) else { continue };
        let tag = match kind.as_str() {
            "Data" => "d",
            "Instruction" => "i",
            _ => "",
        };
        let shared =
            at("shared_cpu_list").filter(|s| s.contains('-')).map_or_else(String::new, |s| format!(" (cpus {s})"));
        out.push(format!("L{level}{tag} {size}{shared}"));
    }
    out.join(", ")
}

fn angel_row(r: &Record, now: Option<u64>) -> String {
    let up = match (r.state, r.since_ms, now) {
        (State::Running, Some(since), Some(now)) => human(Duration::from_millis(now.saturating_sub(since))),
        _ => "-".into(),
    };
    let row = format!(
        "{:<14} {:<10} {:<8} {:<6} {:<6} {up}",
        r.name,
        r.archangel.name(),
        r.state.name(),
        r.pid.map_or_else(|| "-".into(), |p| p.to_string()),
        r.starts
    );
    match &r.last_exit {
        Some(e) => format!("{row} (last exit: {e})"),
        None => row,
    }
}

/// `2h 3m`, `4m 5s`, `6s`.
fn human(d: Duration) -> String {
    let s = d.as_secs();
    match (s / 3600, s / 60 % 60, s % 60) {
        (0, 0, sec) => format!("{sec}s"),
        (0, m, sec) => format!("{m}m {sec}s"),
        (h, m, _) => format!("{h}h {m}m"),
    }
}

/// The PCI class (`030000`) by name.
fn class_name(class: &str) -> String {
    let name = match class.get(..4).unwrap_or("") {
        "0100" => "SCSI storage",
        "0101" => "IDE storage",
        "0104" => "RAID storage",
        "0106" => "SATA storage",
        "0108" => "NVMe storage",
        "0200" => "Ethernet",
        "0280" => "network",
        "0300" => "VGA display",
        "0302" => "3D display",
        "0380" => "display",
        "0401" => "audio",
        "0403" => "HD audio",
        "0600" => "host bridge",
        "0601" => "ISA bridge",
        "0604" => "PCI bridge",
        "0800" => "interrupt controller",
        "0806" => "IOMMU",
        "0880" => "system peripheral",
        "0c03" => "USB controller",
        "0c05" => "SMBus",
        "1080" => "encryption controller",
        "1300" => "non-essential instrumentation",
        _ => return format!("class {class}"),
    };
    format!("{name} [{class}]")
}

/// A PCI vendor by name, for the common ones.
fn vendor_name(id: &str) -> Option<&'static str> {
    Some(match id {
        "1022" => "AMD",
        "1002" => "AMD/ATI",
        "10de" => "NVIDIA",
        "8086" => "Intel",
        "10ec" => "Realtek",
        "1cc1" => "ADATA",
        "1b21" => "ASMedia",
        "1d79" => "Transcend",
        "144d" => "Samsung",
        "15b7" => "Sandisk/WD",
        "1987" => "Phison",
        "1e0f" => "KIOXIA",
        "14c3" => "MediaTek",
        "1af4" => "virtio (Red Hat)",
        "1b36" => "QEMU (Red Hat)",
        "1234" => "QEMU",
        _ => return None,
    })
}

impl Report {
    /// The whole report, as Markdown.
    pub fn markdown(&self) -> String {
        self.render(usize::MAX)
    }

    /// The report cut to fit a GitHub issue address: each part keeps at
    /// most as many lines as fit within [`ISSUE_BODY_MAX`] URL-encoded
    /// bytes, with a note where lines were left out.
    pub fn issue_body(&self) -> String {
        let longest = self.sections.iter().map(|s| s.lines.len()).max().unwrap_or(0);
        for keep in (1..=longest).rev() {
            let body = self.render(keep);
            if sovereign_bridge::encode(&body).len() <= ISSUE_BODY_MAX {
                return body;
            }
        }
        let mut body = self.render(1);
        while sovereign_bridge::encode(&body).len() > ISSUE_BODY_MAX && body.pop().is_some() {}
        body
    }

    /// The suggested issue title.
    pub fn issue_title(&self) -> String {
        let cpu = self.summary.iter().find(|l| l.starts_with("CPU "));
        format!("[{}] Bare-metal probe: {}", self.release, cpu.map_or("machine report", String::as_str))
    }

    /// The Quick Box's answer to `/probe`.
    pub fn quick_answer(&self) -> String {
        let mut s = String::from("Bare-metal probe (Scout, tier 1, read-only):");
        for l in &self.summary {
            s.push_str(&format!("\n{l}"));
        }
        s.push_str(
            "\nFull report: run baremetal-probe in a Terminal. To post it, ask me to file it as a GitHub issue (Tier 2: you review the draft).",
        );
        s
    }

    fn render(&self, keep: usize) -> String {
        let mut s = format!(
            "## Sovereign OS bare-metal probe\n\nCollected by `baremetal-probe` (a Scout: tier 1, read-only) on Aetherion {}. No MAC address or drive serial is included.\n",
            self.release
        );
        for sec in &self.sections {
            s.push_str(&format!("\n### {}\n\n```\n", sec.title));
            for l in sec.lines.iter().take(keep) {
                s.push_str(l);
                s.push('\n');
            }
            if sec.lines.len() > keep {
                s.push_str(&format!("... {} more (run baremetal-probe for all)\n", sec.lines.len() - keep));
            }
            s.push_str("```\n");
        }
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 9800X3D-like machine as Aetherion's `/sys` shows it.
    fn machine() -> Fake {
        let mut f = Fake::default();
        f.file("/proc/version", "Linux version 6.6.0-aetherion (aetherion@aetherion) v4.0.1\n")
            .file("/sys/kernel/osrelease", "6.6.0-aetherion\n")
            .file("/sys/kernel/personality", "linux\n")
            .file("/etc/os-release", "NAME=\"Sovereign OS\"\nPRETTY_NAME=\"Sovereign OS (Phase 4)\"\n")
            .file("/proc/uptime", "3723.50 100.00\n")
            .file("/proc/meminfo", "MemTotal:       32768000 kB\nMemFree: 1 kB\nMemAvailable:   30000000 kB\n")
            .file(
                "/proc/cpuinfo",
                "processor\t: 0\nvendor_id\t: AuthenticAMD\ncpu family\t: 26\nmodel\t\t: 68\nmodel name\t: AMD Ryzen 7 9800X3D 8-Core Processor\nstepping\t: 0\ncpu MHz\t\t: 4700.000\nflags\t\t: fpu sse4_2 aes rdrand sha_ni\n\nprocessor\t: 1\nmodel name\t: AMD Ryzen 7 9800X3D 8-Core Processor\n",
            )
            .file("/sys/devices/system/cpu/online", "0-15\n")
            .file("/sys/devices/system/cpu/cpu0/cache/index0/level", "1")
            .file("/sys/devices/system/cpu/cpu0/cache/index0/type", "Data")
            .file("/sys/devices/system/cpu/cpu0/cache/index0/size", "48K")
            .file("/sys/devices/system/cpu/cpu0/cache/index0/shared_cpu_list", "0,8")
            .file("/sys/devices/system/cpu/cpu0/cache/index3/level", "3")
            .file("/sys/devices/system/cpu/cpu0/cache/index3/type", "Unified")
            .file("/sys/devices/system/cpu/cpu0/cache/index3/size", "98304K")
            .file("/sys/devices/system/cpu/cpu0/cache/index3/shared_cpu_list", "0-15")
            .file("/sys/bus/pci/devices/0000:01:00.0/vendor", "0x10de")
            .file("/sys/bus/pci/devices/0000:01:00.0/device", "0x2f04")
            .file("/sys/bus/pci/devices/0000:01:00.0/class", "0x030000")
            .file("/sys/bus/pci/devices/0000:01:00.0/revision", "0xa1")
            .file("/sys/bus/pci/devices/0000:0e:00.0/vendor", "0x10ec")
            .file("/sys/bus/pci/devices/0000:0e:00.0/device", "0x8126")
            .file("/sys/bus/pci/devices/0000:0e:00.0/class", "0x020000")
            .file("/sys/class/drm/card0/dev", "226:0")
            .file("/sys/class/drm/card0-GOP-1/status", "connected")
            .file("/sys/class/drm/card0-GOP-1/modes", "2560x1440\n")
            .file("/sys/class/nvme/nvme0/model", "ADATA LEGEND 860")
            .file("/sys/class/nvme/nvme0/firmware_rev", "1.0")
            .file("/sys/class/nvme/nvme0/serial", "SECRET-SERIAL")
            .file("/sys/block/nvme0n1/size", "3907029168")
            .file("/proc/mounts", "rootfs / aetherionfs rw 0 0\n")
            .file("/sys/class/net/eth0/address", "aa:bb:cc:dd:ee:ff")
            .file("/sys/class/net/eth0/operstate", "up")
            .file("/sys/class/net/eth0/speed", "2500")
            .file("/sys/class/net/eth0/mtu", "1500")
            .file("/sys/class/input/event0/device/name", "USB Keyboard")
            .file("/sys/class/input/event1/device/name", "USB Mouse")
            .file(
                "/run/angels/status",
                "angels 1\nangel gabriel-net gabriel running 12 1 900 -\nangel uriel-index uriel running 13 2 1000 exit status 1\n",
            );
        f
    }

    #[test]
    fn the_report() {
        let r = collect(&machine());
        assert_eq!(r.release, "6.6.0-aetherion");
        let md = r.markdown();
        for want in [
            "AMD Ryzen 7 9800X3D 8-Core Processor (2 logical CPUs in /proc/cpuinfo)",
            "vendor AuthenticAMD, family 26, model 68, stepping 0",
            "flags: 5 listed; of note: sse4_2 aes sha_ni rdrand (absent: avx avx2 avx512f xsave)",
            "caches (cpu0): L1d 48K, L3 98304K (cpus 0-15)",
            "memory: 32000 MiB, 29296 MiB available",
            "uptime: 1h 2m",
            "system: Sovereign OS (Phase 4)",
            "0000:01:00.0 10de:2f04 VGA display [030000] (NVIDIA) rev a1",
            "0000:0e:00.0 10ec:8126 Ethernet [020000] (Realtek)",
            "card0 (dev 226:0): no PCI function (firmware GOP framebuffer)",
            "card0-GOP-1: connected, mode 2560x1440 (1 modes)",
            "nvme0: ADATA LEGEND 860 (firmware 1.0)",
            "nvme0n1: 2000 GB",
            "root: rootfs / aetherionfs",
            "eth0: up, 2500 Mb/s, mtu 1500",
            "no /sys/bus/usb on this kernel (PUI-24, fixed in v4.2.1)",
            "event1: USB Mouse",
            "gabriel-net    Gabriel    running  12     1      1h 2m",
            "(last exit: exit status 1)",
            "no /dev/kmsg or /proc/kmsg, and syslog(2) is ENOSYS",
        ] {
            assert!(md.contains(want), "missing {want:?} in\n{md}");
        }
        // Nothing that identifies the machine.
        assert!(!md.contains("SECRET-SERIAL") && !md.contains("aa:bb:cc"), "{md}");
        assert_eq!(
            r.summary,
            [
                "Memory 32000 MiB, kernel 6.6.0-aetherion",
                "CPU AMD Ryzen 7 9800X3D 8-Core Processor, 2 threads",
                "PCI 2 functions",
                "Input USB Keyboard, USB Mouse",
                "Display card0-GOP-1, mode 2560x1440",
                "NVMe 1 controller",
                "Network eth0: up, 2500 Mb/s, mtu 1500",
                "Angels gabriel-net running, uriel-index running",
                "Kernel log not readable from Ring 3 (PUI-23)",
            ]
        );
        assert_eq!(
            r.issue_title(),
            "[6.6.0-aetherion] Bare-metal probe: CPU AMD Ryzen 7 9800X3D 8-Core Processor, 2 threads"
        );
        assert!(r.quick_answer().starts_with("Bare-metal probe (Scout, tier 1, read-only):\nMemory 32000 MiB"));
        // Small enough for an issue address as it is.
        assert_eq!(r.issue_body(), md);
    }

    #[test]
    fn a_long_report_is_cut_to_fit_an_issue_address() {
        let mut m = machine();
        for i in 0..80 {
            let d = format!("/sys/bus/pci/devices/0000:{i:02x}:1f.0");
            m.file(&format!("{d}/vendor"), "0x1022")
                .file(&format!("{d}/device"), "0x14d8")
                .file(&format!("{d}/class"), "0x060400");
        }
        let r = collect(&m);
        let body = r.issue_body();
        assert!(sovereign_bridge::encode(&body).len() <= ISSUE_BODY_MAX);
        assert!(body.contains("more (run baremetal-probe for all)"), "{body}");
        assert!(body.contains("### Kernel log"), "every part keeps its heading");
        assert!(r.markdown().len() > body.len());
        // And it makes a draft the browser bridge accepts.
        let url = crate::browser::issue_draft_url("ZeroAetherion/Aetherion", &r.issue_title(), &body).expect("fits");
        assert!(url.len() <= usize::from(sovereign_bridge::MAX_URL));
    }

    #[test]
    fn a_bare_machine_reports_what_is_missing() {
        let r = collect(&Fake::default());
        let md = r.markdown();
        for want in [
            "no /sys/bus/pci inventory",
            "no /sys/class/drm card",
            "no /sys/class/net interface",
            "init has published no /run/angels/status",
        ] {
            assert!(md.contains(want), "missing {want:?} in\n{md}");
        }
        let mut kmsg = Fake::default();
        kmsg.file("/dev/kmsg", "");
        let r = collect(&kmsg);
        assert!(r.markdown().contains("/dev/kmsg: the kernel's record log; only the kernel-log capability reads it"));
        assert_eq!(r.summary.last().map(String::as_str), Some("Kernel log /dev/kmsg (flight recorder only)"));
    }

    /// The layout requested in PUI-24 (Linux's): devices listed by port
    /// path with vendor:product and names, interface directories skipped,
    /// serial numbers never read.
    #[test]
    fn usb_devices_are_listed_once_the_kernel_has_them() {
        let mut m = Fake::default();
        let dev = "/sys/bus/usb/devices";
        m.file(&format!("{dev}/1-3/idVendor"), "046d\n")
            .file(&format!("{dev}/1-3/idProduct"), "c08b\n")
            .file(&format!("{dev}/1-3/manufacturer"), "Logitech\n")
            .file(&format!("{dev}/1-3/product"), "G502 HERO Gaming Mouse\n")
            .file(&format!("{dev}/1-3/serial"), "SERIAL123456\n")
            .file(&format!("{dev}/1-3:1.0/bInterfaceProtocol"), "02\n")
            .file(&format!("{dev}/1-4.2/idVendor"), "04d9\n")
            .file(&format!("{dev}/1-4.2/idProduct"), "0169\n")
            .file("/sys/class/input/event1/device/name", "USB mouse\n");
        let md = collect(&m).markdown();
        assert!(md.contains("1-3 046d:c08b Logitech G502 HERO Gaming Mouse"), "{md}");
        assert!(md.contains("1-4.2 04d9:0169"), "{md}");
        assert!(md.contains("event1: USB mouse"), "{md}");
        assert!(!md.contains("1-3:1.0"), "{md}");
        assert!(!md.contains("SERIAL123456"), "{md}");
        assert!(!md.contains("PUI-24"), "{md}");
    }
}
