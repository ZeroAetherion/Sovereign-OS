// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! The four adaptive Workload Decks (Gaming, Web Server / DevOps,
//! Multimedia Studio, System Health): one-click starting points tailored
//! to the probed hardware, ported from Sovereign AI's `decks.ts`.
//!
//! Every action is a prompt for the assistant, so whatever it runs still
//! goes through the tiers (inspection at once, every change shown and
//! approved first). The prompts name this system's tools and facts, not
//! Windows': Sovereign OS on Aetherion has a RAM root, a software-rendered
//! display on simpledrm until GPU acceleration arrives, and no PowerShell.
//!
//! [`Profile`] is what the decks are tailored to. Aetherion's `/sys` holds no
//! PCI, block or DRM inventory (only `devices/system/cpu` and
//! `kernel/osrelease`), so the profile comes from what a process can ask:
//! CPUID (the brand string; `/proc/cpuinfo` only says `x86-64-v3`),
//! `/proc/meminfo`, `/sys/devices/system/cpu/online`, `/proc/mounts`,
//! `/dev/nvme*` names, and from the compositor, which holds the display
//! (DRM driver and mode), the input devices (evdev names) and the NICs
//! (`/dev/aetherion-net` `NIC_INFO`). The assistant itself keeps no device
//! capability, so the compositor probes and hands it the profile
//! ([`Profile::to_text`] / [`Profile::parse`]).
//!
//! Each deck is a realm of the Principalities (rank 7 of the Nine-Choir
//! Kingdom, [`DeckId::realm`]): Gaming, DevOps, Studio, SystemHealth.

use std::fmt::Write as _;

use sovereign_choir::Realm;

/// A deck.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeckId {
    /// Gaming.
    Gaming,
    /// Web Server / DevOps.
    DevOps,
    /// Multimedia Studio.
    Studio,
    /// System Health.
    Health,
}

impl DeckId {
    /// Every deck, in tab order.
    pub const ALL: [Self; 4] = [Self::Gaming, Self::DevOps, Self::Studio, Self::Health];

    /// Short name (a tab).
    pub const fn short(self) -> &'static str {
        match self {
            Self::Gaming => "Gaming",
            Self::DevOps => "DevOps",
            Self::Studio => "Studio",
            Self::Health => "Health",
        }
    }

    /// Full name.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Gaming => "Gaming",
            Self::DevOps => "Web Server / DevOps",
            Self::Studio => "Multimedia Studio",
            Self::Health => "System Health",
        }
    }

    /// The realm of the Principalities it belongs to.
    pub const fn realm(self) -> Realm {
        match self {
            Self::Gaming => Realm::Gaming,
            Self::DevOps => Realm::DevOps,
            Self::Studio => Realm::Studio,
            Self::Health => Realm::SystemHealth,
        }
    }

    /// One line on what it covers.
    pub const fn tagline(self) -> &'static str {
        match self {
            Self::Gaming => "Display path, CPU and V-Cache, background load, input and network.",
            Self::DevOps => "Network, services, uptime and what survives a reboot.",
            Self::Studio => "Display, memory headroom, scratch space and media files.",
            Self::Health => "Memory, storage, services, network and the file index.",
        }
    }
}

/// The display the desktop drives.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Display {
    /// DRM driver (`simpledrm` is the firmware framebuffer: no acceleration).
    pub driver: String,
    /// Width.
    pub width: u32,
    /// Height.
    pub height: u32,
    /// Refresh rate in Hz.
    pub refresh: u32,
}

impl Display {
    /// Whether it is the firmware framebuffer (software rendering).
    pub fn software(&self) -> bool {
        self.driver == "simpledrm" || self.driver.is_empty()
    }
}

/// A network interface.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Nic {
    /// Driver (`virtio-net`, `rtl8125`).
    pub driver: String,
    /// MAC address.
    pub mac: String,
    /// Link up.
    pub up: bool,
    /// Speed in Mb/s (0: unknown).
    pub mbps: u32,
}

impl Nic {
    fn line(&self) -> String {
        match (self.up, self.mbps) {
            (true, 0) => format!("{} link up", self.driver),
            (true, s) => format!("{} link up {s} Mb/s", self.driver),
            (false, _) => format!("{} link down", self.driver),
        }
    }
}

/// The machine the decks are tailored to.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Profile {
    /// CPU brand.
    pub cpu: String,
    /// Logical CPUs online.
    pub threads: u32,
    /// Memory in MiB.
    pub mem_mib: u64,
    /// The display, if the desktop has one.
    pub display: Option<Display>,
    /// NICs.
    pub nics: Vec<Nic>,
    /// Keyboards and mice.
    pub inputs: Vec<String>,
    /// NVMe device names under `/dev`.
    pub nvme: Vec<String>,
    /// The root volume.
    pub root: String,
    /// Kernel release.
    pub kernel: String,
}

/// Longest value kept in a profile.
const MAX_VALUE: usize = 96;
/// Most list entries kept.
const MAX_LIST: usize = 8;

fn clean(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_control() || c == '|' { ' ' } else { c })
        .take(MAX_VALUE)
        .collect::<String>()
        .trim()
        .into()
}

/// `n` MiB as GiB with one decimal.
pub fn gib(mib: u64) -> String {
    format!("{}.{} GiB", mib / 1024, (mib % 1024) * 10 / 1024)
}

impl Profile {
    /// `key: value` lines (the profile's form on the socket, in the log
    /// with `|` between lines, and in the `hardware` tool's answer).
    pub fn to_text(&self) -> String {
        let mut o = String::new();
        let _ = writeln!(o, "cpu: {}", self.cpu);
        let _ = writeln!(o, "threads: {}", self.threads);
        let _ = writeln!(o, "memory: {} MiB", self.mem_mib);
        if let Some(d) = &self.display {
            let _ = writeln!(o, "display: {} {}x{} {} Hz", d.driver, d.width, d.height, d.refresh);
        }
        for n in &self.nics {
            let speed = if n.mbps > 0 { format!(" {} Mb/s", n.mbps) } else { String::new() };
            let _ = writeln!(o, "nic: {} {} {}{speed}", n.driver, n.mac, if n.up { "up" } else { "down" });
        }
        for i in &self.inputs {
            let _ = writeln!(o, "input: {i}");
        }
        for n in &self.nvme {
            let _ = writeln!(o, "nvme: {n}");
        }
        let _ = writeln!(o, "root: {}", self.root);
        let _ = write!(o, "kernel: {}", self.kernel);
        o
    }

    /// From [`Profile::to_text`] (lines or `|`-separated); unknown keys
    /// and bad lines are skipped, values cleaned and cut.
    pub fn parse(text: &str) -> Self {
        let mut p = Self::default();
        for line in text.split(['\n', '|']) {
            let Some((k, v)) = line.split_once(':') else { continue };
            let v = clean(v);
            let words: Vec<&str> = v.split_whitespace().collect();
            match k.trim() {
                "cpu" => p.cpu = v,
                "threads" => p.threads = v.parse().unwrap_or(0),
                "memory" => p.mem_mib = words.first().and_then(|n| n.parse().ok()).unwrap_or(0),
                "display" if words.len() >= 3 => {
                    let (w, h) = words[1].split_once('x').unwrap_or(("0", "0"));
                    p.display = Some(Display {
                        driver: words[0].into(),
                        width: w.parse().unwrap_or(0),
                        height: h.parse().unwrap_or(0),
                        refresh: words[2].parse().unwrap_or(0),
                    });
                }
                "nic" if words.len() >= 3 && p.nics.len() < MAX_LIST => p.nics.push(Nic {
                    driver: words[0].into(),
                    mac: words[1].into(),
                    up: words[2] == "up",
                    mbps: words.get(3).and_then(|s| s.parse().ok()).unwrap_or(0),
                }),
                "input" if !v.is_empty() && p.inputs.len() < MAX_LIST => p.inputs.push(v),
                "nvme" if !v.is_empty() && p.nvme.len() < MAX_LIST => p.nvme.push(v),
                "root" => p.root = v,
                "kernel" => p.kernel = v,
                _ => {}
            }
        }
        p
    }

    /// The display in words.
    pub fn display_line(&self) -> String {
        match &self.display {
            Some(d) => format!("{} {}x{} at {} Hz", d.driver, d.width, d.height, d.refresh),
            None => "no display (console session)".into(),
        }
    }

    /// The first NIC with a link, else the first, in words.
    pub fn nic_line(&self) -> String {
        match self.nics.iter().find(|n| n.up).or(self.nics.first()) {
            Some(n) => n.line(),
            None => "no network interface".into(),
        }
    }

    /// Whether the CPU has AMD 3D V-Cache.
    pub fn x3d(&self) -> bool {
        self.cpu.contains("X3D")
    }

    /// One line for the decks' heading.
    pub fn summary(&self) -> String {
        format!("{}, {} threads, {}, {}", self.cpu, self.threads, gib(self.mem_mib), self.display_line())
    }

    fn pc(&self) -> String {
        format!(
            "CPU: {} ({} threads). RAM: {}. Display: {}. Network: {}. Root volume: {}.",
            self.cpu,
            self.threads,
            gib(self.mem_mib),
            self.display_line(),
            self.nic_line(),
            self.root
        )
    }
}

/// The CPU's brand string from CPUID (leaves 0x8000_0002..4), if it has one.
pub fn cpu_brand() -> Option<String> {
    #[cfg(target_arch = "x86_64")]
    {
        use core::arch::x86_64::__cpuid;
        if __cpuid(0x8000_0000).eax < 0x8000_0004 {
            return None;
        }
        let mut b = Vec::with_capacity(48);
        for leaf in 0x8000_0002u32..=0x8000_0004 {
            let r = __cpuid(leaf);
            for w in [r.eax, r.ebx, r.ecx, r.edx] {
                b.extend_from_slice(&w.to_le_bytes());
            }
        }
        let s =
            String::from_utf8_lossy(&b).trim_matches(char::from(0)).split_whitespace().collect::<Vec<_>>().join(" ");
        if s.is_empty() { None } else { Some(clean(&s)) }
    }
    #[cfg(not(target_arch = "x86_64"))]
    None
}

/// `model name` of `/proc/cpuinfo`.
pub fn cpu_from_cpuinfo(text: &str) -> Option<String> {
    text.lines()
        .find_map(|l| l.strip_prefix("model name")?.split_once(':').map(|(_, v)| clean(v)))
        .filter(|v| !v.is_empty())
}

/// CPUs in a list like `0-3,6,8-9` (`/sys/devices/system/cpu/online`).
pub fn count_cpus(list: &str) -> u32 {
    list.trim()
        .split(',')
        .filter_map(|r| match r.split_once('-') {
            Some((a, b)) => Some(b.trim().parse::<u32>().ok()?.checked_sub(a.trim().parse::<u32>().ok()?)? + 1),
            None => r.trim().parse::<u32>().ok().map(|_| 1),
        })
        .sum()
}

/// `MemTotal` of `/proc/meminfo`, in MiB.
pub fn mem_from_meminfo(text: &str) -> u64 {
    text.lines().find_map(|l| l.strip_prefix("MemTotal:")?.split_whitespace().next()?.parse::<u64>().ok()).unwrap_or(0)
        / 1024
}

/// The root volume from `/proc/mounts`: AetherionFS on Sovereign's normal
/// boot is the stick's image copied into RAM (no NVMe namespace holds one).
pub fn root_from_mounts(text: &str, nvme: &[String]) -> String {
    let fs = text
        .lines()
        .find_map(|l| {
            let f: Vec<&str> = l.split_whitespace().collect();
            (f.get(1) == Some(&"/")).then(|| f.get(2).copied().unwrap_or("?").to_string())
        })
        .unwrap_or_else(|| "unknown".into());
    if fs == "aetherionfs" && nvme.is_empty() {
        "AetherionFS in RAM (discarded at power-off)".into()
    } else {
        clean(&format!("{fs} (in RAM unless an NVMe volume was found)"))
    }
}

/// Whether `name` (under `/dev`) is an NVMe namespace: `nvme<N>n<M>`
/// (not a partition, and not Aetherion's `nvme-lane` bypass device).
pub fn is_nvme_namespace(name: &str) -> bool {
    let Some(rest) = name.strip_prefix("nvme") else { return false };
    let Some((ctrl, ns)) = rest.split_once('n') else { return false };
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    digits(ctrl) && digits(ns)
}

/// What this process can learn itself (CPU, memory, storage, kernel);
/// the compositor adds the display, NICs and input devices.
pub fn probe_host() -> Profile {
    let read = |p: &str| std::fs::read_to_string(p).unwrap_or_default();
    let cpuinfo = read("/proc/cpuinfo");
    let threads = match count_cpus(&read("/sys/devices/system/cpu/online")) {
        0 => cpuinfo.lines().filter(|l| l.starts_with("processor")).count() as u32,
        n => n,
    };
    let mut nvme: Vec<String> = std::fs::read_dir("/dev")
        .map(|d| d.filter_map(|e| e.ok()?.file_name().into_string().ok()).filter(|n| is_nvme_namespace(n)).collect())
        .unwrap_or_default();
    nvme.sort();
    nvme.truncate(MAX_LIST);
    let kernel = match read("/sys/kernel/osrelease").trim() {
        "" => "unknown".to_string(),
        r => clean(r),
    };
    Profile {
        cpu: cpu_brand().or_else(|| cpu_from_cpuinfo(&cpuinfo)).unwrap_or_else(|| "unknown CPU".into()),
        threads,
        mem_mib: mem_from_meminfo(&read("/proc/meminfo")),
        display: None,
        nics: Vec::new(),
        inputs: Vec::new(),
        root: root_from_mounts(&read("/proc/mounts"), &nvme),
        nvme,
        kernel,
    }
}

/// One card of a deck.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Action {
    /// Title.
    pub title: String,
    /// One line under it.
    pub detail: String,
    /// What is asked when it runs.
    pub prompt: String,
}

fn act(title: impl Into<String>, detail: impl Into<String>, prompt: impl Into<String>) -> Action {
    Action { title: title.into(), detail: detail.into(), prompt: prompt.into() }
}

const SERVICES: &str = "dominion-init, sovereign-compositor, sovereign-shell, gabriel-net-angel, uriel-index-angel, sovereign-files and sovereign-ai";

fn display_facts(p: &Profile) -> String {
    match &p.display {
        Some(d) if d.software() => format!(
            "The desktop draws in software on {} (the firmware framebuffer: no GPU acceleration until the Vulkan / NVIDIA GSP path arrives).",
            p.display_line()
        ),
        Some(_) => format!("The display is {}.", p.display_line()),
        None => "There is no desktop display (console session).".into(),
    }
}

/// The cards of deck `id` for `p`.
pub fn actions(id: DeckId, p: &Profile) -> Vec<Action> {
    let ram = gib(p.mem_mib);
    let mut out = Vec::new();
    match id {
        DeckId::Gaming => {
            out.push(act(
                "Gaming readiness review",
                "Step by step; nothing changes without approval",
                format!(
                    "Review this machine for gaming, one step at a time, and wait for me between steps.\n\nThis PC: {}\n\n1. Inspect (read-only): with system_info, hardware and list_processes, report the CPU, memory, display driver and mode, input devices and the network link.\n2. Background load: list what runs besides the Sovereign OS services ({SERVICES}) and how loaded the CPU is.\n3. Be plain about what Sovereign OS can run for games today: {} Windows games need the planned compatibility layer. Install nothing.\n4. Propose changes only as files under /home/user, each shown as a diff for my approval. Never touch /boot, /etc/sovereign-ai or a system service.",
                    p.pc(),
                    display_facts(p)
                ),
            ));
            let (title, detail) = match &p.display {
                Some(d) if d.software() => ("Display path: software rendering".to_string(), p.display_line()),
                Some(d) => (format!("{} display driver", d.driver), p.display_line()),
                None => ("Display path".to_string(), p.display_line()),
            };
            out.push(act(
                title,
                detail,
                format!(
                    "Use the hardware tool to report the display driver, resolution and refresh rate. {} Explain what that means for games and video today and what GPU acceleration would change. Read-only.",
                    display_facts(p)
                ),
            ));
            out.push(act(
                "Background load audit",
                "Processes taking CPU time from games",
                format!(
                    "Use list_processes and system_info to find what runs besides the Sovereign OS services ({SERVICES}) and how busy the CPU is (load average against my {} threads). Rank what could cause stutter and say what is safe to close. Change nothing.",
                    p.threads
                ),
            ));
            if p.x3d() {
                out.push(act(
                    "X3D V-Cache readiness",
                    p.cpu.clone(),
                    format!(
                        "My CPU is an {} with AMD 3D V-Cache ({} threads). Explain how games benefit from the extra L3 cache, which cores share it, and why a game should stay on those cores with background work kept off them. Read-only.",
                        p.cpu, p.threads
                    ),
                ));
            } else {
                out.push(act(
                    "CPU headroom for games",
                    format!("{}, {} threads", p.cpu, p.threads),
                    format!(
                        "My CPU is {} with {} threads. Use system_info and list_processes to show how much of it is free for a game right now. Read-only.",
                        p.cpu, p.threads
                    ),
                ));
            }
            let inputs = if p.inputs.is_empty() { "none found".to_string() } else { p.inputs.join(", ") };
            out.push(act(
                "Keyboards and mice",
                clean(&inputs),
                format!(
                    "My input devices are: {inputs}. Use the hardware tool to confirm them. Sovereign OS reads USB keyboards and mice only on the controller's own ports (not through a hub): tell me if anything I use for games could be missing. Read-only."
                ),
            ));
            out.push(act(
                "Network for online play",
                p.nic_line(),
                "Use network_status to report my link, address, gateway and DNS servers, and whether anything was blocked; tell me what matters for online games. Change nothing.",
            ));
        }
        DeckId::DevOps => {
            out.push(act(
                "Network and DNS",
                p.nic_line(),
                "Use network_status to report the link, the DHCP lease, gateway and DNS servers, and how many connections the telemetry sinkhole and the deny list blocked. Change nothing.",
            ));
            out.push(act(
                "Running services",
                "gabriel-net-angel, uriel-index-angel, sovereign-ai, the desktop and anything else",
                format!(
                    "List the running processes and pick out the Sovereign OS services ({SERVICES}). Say what each does, and flag anything else that is running. Read-only."
                ),
            ));
            out.push(act(
                "Uptime and load",
                format!("{} threads, {ram} RAM", p.threads),
                format!(
                    "Report uptime, the load average against my {} CPU threads and memory use ({ram} total), and whether this machine has headroom to serve something. Read-only.",
                    p.threads
                ),
            ));
            out.push(act(
                "What survives a reboot?",
                p.root.clone(),
                format!(
                    "My root volume is: {}. Explain what is kept and what is lost at power-off, and list what I have under /home/user that I would lose. Read-only.",
                    p.root
                ),
            ));
            out.push(act(
                "Project and config files",
                "From the file index, with citations",
                "Search my files (search_files) for project and configuration files: plan, config, toml, yaml, json, Dockerfile. Summarise what you find and cite each file.",
            ));
        }
        DeckId::Studio => {
            out.push(act(
                "Display for editing",
                p.display_line(),
                format!(
                    "Use the hardware tool to report my display's driver, resolution and refresh rate. {} The scanout is 8 bits per channel (XRGB8888) with no HDR on this path: tell me what that means for colour work. Read-only.",
                    display_facts(p)
                ),
            ));
            out.push(act(
                "Memory headroom",
                format!("{ram} RAM, root volume in RAM"),
                format!(
                    "I edit media on a machine with {ram} of RAM, and the root volume lives in RAM too, so files use memory. Show what uses memory now and how much is free for a session. Read-only."
                ),
            ));
            out.push(act(
                "Scratch space",
                p.root.clone(),
                format!(
                    "My files live on: {}. List the largest folders under /home/user and say how much room a scratch folder has before memory runs short. Read-only.",
                    p.root
                ),
            ));
            out.push(act(
                "Find my media",
                "Images, audio, video and projects",
                "Search my files (search_files) for media and project files: png, jpg, wav, flac, mp4, mov, project. List what you find with citations.",
            ));
            out.push(act(
                "Encoding on this machine",
                format!("CPU encoding: {} threads", p.threads),
                format!(
                    "{} So video encoding is CPU-only on my {} ({} threads). Suggest CPU-friendly encoding settings for recording and export. Read-only.",
                    display_facts(p),
                    p.cpu,
                    p.threads
                ),
            ));
        }
        DeckId::Health => {
            out.push(act(
                "Full health check",
                "Read-only: system, processes, network, index",
                "Run a read-only health check: system_info (load, memory, uptime), list_processes (anything stuck or unexpected), network_status, and search_files for a common word to confirm the file index answers. Summarise what needs attention.",
            ));
            out.push(act(
                "Memory pressure",
                format!("{ram} RAM"),
                format!(
                    "What is using my {ram} of RAM right now? Show the biggest processes, memory available, and whether the system is under pressure. Read-only."
                ),
            ));
            let storage = if p.nvme.is_empty() {
                "RAM root; no NVMe drive seen".to_string()
            } else {
                format!("RAM root; NVMe: {}", p.nvme.join(", "))
            };
            out.push(act(
                "Storage",
                clean(&storage),
                format!(
                    "Report my storage: root volume {}; NVMe namespaces seen: {}. Sovereign OS never writes to a drive it did not create (a Windows drive stays untouched). Explain what each is used for. Read-only.",
                    p.root,
                    if p.nvme.is_empty() { "none".into() } else { p.nvme.join(", ") }
                ),
            ));
            out.push(act(
                "Network link",
                p.nic_line(),
                "Use network_status to check the link, the lease and DNS, and tell me whether anything looks wrong. Change nothing.",
            ));
            out.push(act(
                "Kernel and uptime",
                format!("Aetherion {}", p.kernel),
                "Use system_info to report the kernel, uptime and load, and whether anything about them needs attention. Read-only.",
            ));
            out.push(act(
                "Snapshots and rollback",
                "Undo with Files (F5) or /rollback",
                "List what is under /home/user and explain how I can protect it: a snapshot in Files (F5) that can be rolled back, and the snapshot every Tier-3 action takes first (/rollback ID). Read-only.",
            ));
        }
    }
    for a in &mut out {
        a.title = clean(&a.title);
        a.detail = clean(&a.detail);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_deck_is_one_realm() {
        let realms: Vec<Realm> = DeckId::ALL.into_iter().map(DeckId::realm).collect();
        assert_eq!(realms, Realm::ALL, "the decks are the Principalities, in order");
    }

    fn bare_metal() -> Profile {
        Profile {
            cpu: "AMD Ryzen 7 9800X3D 8-Core Processor".into(),
            threads: 16,
            mem_mib: 31_890,
            display: Some(Display { driver: "simpledrm".into(), width: 2560, height: 1440, refresh: 60 }),
            nics: vec![Nic { driver: "rtl8125".into(), mac: "a8:a1:59:00:00:01".into(), up: true, mbps: 2500 }],
            inputs: vec!["USB Keyboard".into(), "USB Mouse".into()],
            nvme: vec!["nvme0n1".into()],
            root: "AetherionFS in RAM (discarded at power-off)".into(),
            kernel: "6.6.0-aetherion".into(),
        }
    }

    #[test]
    fn profile_round_trip() {
        let p = bare_metal();
        let text = p.to_text();
        assert!(text.starts_with("cpu: AMD Ryzen 7 9800X3D 8-Core Processor\nthreads: 16\nmemory: 31890 MiB\n"));
        assert!(text.contains("display: simpledrm 2560x1440 60 Hz\nnic: rtl8125 a8:a1:59:00:00:01 up 2500 Mb/s\n"));
        assert_eq!(Profile::parse(&text), p);
        assert_eq!(Profile::parse(&text.replace('\n', " | ")), p, "the log form");
        assert_eq!(
            p.summary(),
            "AMD Ryzen 7 9800X3D 8-Core Processor, 16 threads, 31.1 GiB, simpledrm 2560x1440 at 60 Hz"
        );
        let hostile = Profile::parse("cpu: a\u{1b}[2Jb|kernel: k\nnic: x\nbogus: 1\ninput: |input: q");
        assert_eq!((hostile.cpu.as_str(), hostile.kernel.as_str()), ("a [2Jb", "k"));
        assert!(hostile.nics.is_empty() && hostile.inputs == ["q"]);
    }

    #[test]
    fn probes() {
        assert_eq!(count_cpus("0-15\n"), 16);
        assert_eq!(count_cpus("0-3,6,8-9"), 7);
        assert_eq!(count_cpus("junk"), 0);
        assert_eq!(
            cpu_from_cpuinfo("processor\t: 0\nvendor_id\t: Aetherion\nmodel name\t: x86-64-v3\n").as_deref(),
            Some("x86-64-v3")
        );
        assert_eq!(mem_from_meminfo("MemTotal:       32654336 kB\nMemFree: 1 kB\n"), 31_889);
        let mounts = "aetherionfs / aetherionfs rw 0 0\nproc /proc proc rw 0 0\n";
        assert_eq!(root_from_mounts(mounts, &[]), "AetherionFS in RAM (discarded at power-off)");
        assert!(root_from_mounts(mounts, &["nvme0n1".into()]).starts_with("aetherionfs"));
        let host = probe_host();
        assert!(host.threads >= 1 && host.mem_mib > 0 && !host.cpu.is_empty(), "{host:?}");
        assert_eq!(gib(1536), "1.5 GiB");
        for (n, yes) in [
            ("nvme0n1", true),
            ("nvme12n3", true),
            ("nvme-lane", false),
            ("nvme0n1p1", false),
            ("nvme0", false),
            ("nvmen1", false),
        ] {
            assert_eq!(is_nvme_namespace(n), yes, "{n}");
        }
    }

    #[test]
    fn decks_follow_the_hardware() {
        let p = bare_metal();
        let gaming = actions(DeckId::Gaming, &p);
        let titles: Vec<&str> = gaming.iter().map(|a| a.title.as_str()).collect();
        assert_eq!(
            titles,
            [
                "Gaming readiness review",
                "Display path: software rendering",
                "Background load audit",
                "X3D V-Cache readiness",
                "Keyboards and mice",
                "Network for online play"
            ]
        );
        assert!(gaming[0].prompt.contains("RAM: 31.1 GiB") && gaming[0].prompt.contains("rtl8125 link up 2500 Mb/s"));
        assert_eq!(gaming[5].detail, "rtl8125 link up 2500 Mb/s");
        let mut vm = p.clone();
        vm.cpu = "QEMU Virtual CPU version 2.5+".into();
        vm.nvme.clear();
        assert_eq!(actions(DeckId::Gaming, &vm)[3].title, "CPU headroom for games");
        assert_eq!(actions(DeckId::Health, &vm)[2].detail, "RAM root; no NVMe drive seen");
        assert_eq!(actions(DeckId::Health, &p)[2].detail, "RAM root; NVMe: nvme0n1");
        for id in DeckId::ALL {
            let cards = actions(id, &p);
            assert!((5..=7).contains(&cards.len()), "{id:?}");
            for a in &cards {
                assert!(a.title.chars().count() <= 40 && a.detail.chars().count() <= MAX_VALUE, "{a:?}");
                for windows in ["PowerShell", "Get-", "WSL", "Defender", "C:\\", "$env"] {
                    assert!(!a.prompt.contains(windows), "{id:?}: {windows}");
                }
            }
        }
        let none = Profile::default();
        assert!(actions(DeckId::Studio, &none)[0].detail.contains("no display"));
    }
}
