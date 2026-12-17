// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! The dev-only bare-metal flight recorder (`/bin/raphael-flight-angel`,
//! Raphael's Angel on images built with `cargo xtask usb-image --dev-probe`;
//! never on a release image).
//!
//! From boot on it samples what Ring 3 can see of the machine's network
//! bring-up: the PCI network functions (`/sys/bus/pci`), the NICs the
//! kernel drives (`NIC_INFO` on `/dev/aetherion-net`), the net angel's
//! status (lease, frame counters) and init's record of the Angels. Each
//! change becomes a timeline event, and the findings say in one line each
//! what the evidence points to. [`Recorder::json`] and
//! [`Recorder::markdown`] carry it all, with the bare-metal probe's report,
//! for an assistant or a person to read after the run.
//!
//! It records locally only: nothing is sent anywhere. No MAC address is
//! kept (`redact_macs`), and the probe it embeds reads no MAC address or
//! drive serial either.
//!
//! The files live on the RAM root, and (Aetherion v4.1, a `--dev-probe`
//! stick) each boot's record also goes to one record file of the stick's
//! `SOVLOGS` partition ([`slot`]), so it survives power-off; where it went is
//! [`Recorder::set_storage`]'s line in both documents.
//!
//! The kernel's own record log (Aetherion v4.2's `/dev/kmsg`, capability
//! kind 13, which init gives this recorder alone) comes with it
//! ([`Recorder::kernel_record`], [`kmsg`]): the release, PCR 8 (checked
//! against the kernel the image was built with, [`Recorder::expect_pcr8`]),
//! SMEP/SMAP/UMIP, the IOMMU and its interrupt remapping, the NVMe
//! controllers and every kernel warning, and the whole boot log goes into
//! the hardware-probe bundle as `log/kernel.txt`. Gaps in the kernel are
//! reported, never worked around: on a kernel without `/dev/kmsg`, or
//! without the capability, the record says so.

pub mod bundle;
pub mod kmsg;
pub mod slot;

use std::fmt::Write as _;

use serde::Serialize;
use serde_json::{Value, json};
use sovereign_choir::status::Record;

use crate::probe::{self, Source};

/// The documents' schema.
pub const SCHEMA: &str = "sovereign-flight/2";
/// Where the recorder writes (the RAM root: gone at power-off).
pub const DIR: &str = "/var/log/sovereign/flight";
/// The JSON document's file name.
pub const JSON_NAME: &str = "boot-latest.json";
/// The Markdown document's file name.
pub const MD_NAME: &str = "boot-latest.md";
/// The marker `cargo xtask usb-image --dev-probe` puts on a dev image.
pub const DEV_MARKER: &str = "/etc/sovereign/dev-probe";
/// The boot stick's log partition (GPT name and FAT label), made by
/// `cargo xtask usb-image --dev-probe` (or `--logs`).
pub const STICK_PARTITION: &str = "SOVLOGS";
/// Where the record is when nothing else is known (no stick write yet).
pub const RAM_ONLY: &str = "RAM root only";

/// The line of the dev marker ([`DEV_MARKER`]) naming the PCR 8 of the
/// kernel the image was built with: `kernel-pcr8 = HEX (what it is)`.
pub const MARKER_PCR8: &str = "kernel-pcr8 = ";

/// The expected PCR 8 a dev marker names: (64 hex digits, what it is).
pub fn marker_pcr8(marker: &str) -> Option<(String, String)> {
    marker.lines().find_map(|l| {
        let v = l.trim().strip_prefix(MARKER_PCR8)?;
        let (hex, what) = v.split_once(' ').unwrap_or((v, ""));
        (hex.len() == 64 && hex.chars().all(|c| c.is_ascii_hexdigit()))
            .then(|| (hex.to_ascii_lowercase(), what.trim().trim_start_matches('(').trim_end_matches(')').to_string()))
    })
}

/// Seconds of link without a received frame before the receive path is
/// suspected.
const NO_RX_AFTER_S: u64 = 10;
/// Seconds of received frames without a lease before DHCP is suspected.
const NO_LEASE_AFTER_S: u64 = 30;

/// The PCI IDs Aetherion's NIC drivers bind (`power-net-mesh`):
/// `(vendor, device, driver)`.
pub const KERNEL_NIC_IDS: &[(&str, &str, &str)] =
    &[("1af4", "1041", "virtio-net"), ("10ec", "8125", "rtl8125"), ("10ec", "3000", "rtl8125")];

/// A PCI network function (class 02xx).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PciNic {
    /// `DDDD:BB:DD.F`.
    pub address: String,
    /// Vendor id (`10ec`).
    pub vendor: String,
    /// Device id (`8125`).
    pub device: String,
    /// Subsystem `vendor:device` (`1458:e000`), if listed.
    pub subsystem: Option<String>,
    /// Revision (`0c`), if listed.
    pub revision: Option<String>,
    /// Class (`020000`).
    pub class: String,
    /// The Aetherion driver whose IDs match, if any.
    pub kernel_driver: Option<&'static str>,
}

/// The PCI network functions `/sys/bus/pci/devices` lists.
pub fn pci_nics(src: &dyn Source) -> Vec<PciNic> {
    let base = "/sys/bus/pci/devices";
    let val = |p: String| {
        src.read(&p).map(|s| s.trim().trim_start_matches("0x").to_ascii_lowercase()).filter(|s| !s.is_empty())
    };
    let mut out = Vec::new();
    for addr in src.list(base).unwrap_or_default() {
        let at = |f: &str| val(format!("{base}/{addr}/{f}"));
        let Some(class) = at("class") else { continue };
        if !class.starts_with("02") {
            continue;
        }
        let (Some(vendor), Some(device)) = (at("vendor"), at("device")) else { continue };
        let subsystem = at("subsystem_vendor").zip(at("subsystem_device")).map(|(v, d)| format!("{v}:{d}"));
        let kernel_driver =
            KERNEL_NIC_IDS.iter().find(|(v, d, _)| *v == vendor && *d == device).map(|(_, _, drv)| *drv);
        let revision = at("revision");
        out.push(PciNic { address: addr, vendor, device, subsystem, revision, class, kernel_driver });
    }
    out
}

/// A NIC the kernel drives (`NIC_INFO`, without its MAC address).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Nic {
    /// Its index.
    pub index: u32,
    /// Driver (`rtl8125`).
    pub driver: String,
    /// Link up.
    pub link_up: bool,
    /// Link speed (Mb/s, 0 unknown).
    pub speed_mbps: u32,
    /// IP MTU.
    pub mtu: u16,
    /// A raw lane is open on it (the net angel's).
    pub raw_open: bool,
}

impl From<&sovereign_sdk::net::NicInfo> for Nic {
    fn from(n: &sovereign_sdk::net::NicInfo) -> Self {
        Self {
            index: n.nic,
            driver: n.driver.clone(),
            link_up: n.link_up,
            speed_mbps: n.speed_mbps,
            mtu: n.mtu,
            raw_open: n.raw_open,
        }
    }
}

/// The net angel's status (`gabriel-net-angel`, over `sovereign/net-1`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NetAngel {
    /// `no link`, `configuring` or `up`.
    pub state: &'static str,
    /// The leased address (`a.b.c.d/len`).
    pub address: Option<String>,
    /// The default gateway.
    pub gateway: Option<String>,
    /// DNS servers.
    pub dns: Vec<String>,
    /// The NIC in a line, MAC address removed.
    pub link: String,
    /// Frames received.
    pub frames_in: u64,
    /// Frames sent.
    pub frames_out: u64,
    /// Sends the kernel's blackhole refused.
    pub kernel_blocked: u64,
    /// Frames the net angel dropped in Ring 3, before the kernel saw them.
    pub send_dropped: u64,
    /// Sends the kernel kept bouncing as busy (`EAGAIN`) until the net
    /// angel gave up on them.
    pub send_busy: u64,
    /// Sends the kernel rejected (`EINVAL`, `EMSGSIZE`).
    pub send_rejected: u64,
    /// Receive slots the kernel would not take back.
    pub recycle_failed: u64,
    /// Names the DNS sinkhole refused.
    pub sinkholed: u32,
    /// The most TCP connections open at once.
    pub tcp_peak: u32,
    /// The most client connections at once.
    pub sessions_peak: u32,
    /// Requests refused `Busy` for want of room (clients, connections,
    /// lookups).
    pub busy: u64,
    /// Requests that waited for room instead.
    pub waited: u32,
    /// Sends a full device queue bounced and the net angel submitted again.
    pub send_retries: u64,
}

/// Each kind of lost send now and before, with what it means: Ring 3's
/// own drops apart from the kernel's two answers.
fn lost(n: &NetAngel, w: &NetAngel) -> [(u64, u64, &'static str); 3] {
    [
        (n.send_dropped, w.send_dropped, "dropped in Ring 3 by the net angel (no free transmit slot)"),
        (n.send_busy, w.send_busy, "the kernel kept answering busy (EAGAIN: device queue full)"),
        (n.send_rejected, w.send_rejected, "the kernel rejected them (EINVAL/EMSGSIZE)"),
    ]
}

impl From<&sovereign_net::Status> for NetAngel {
    fn from(s: &sovereign_net::Status) -> Self {
        Self {
            state: match s.state {
                sovereign_net::LinkState::NoLink => "no link",
                sovereign_net::LinkState::Configuring => "configuring",
                sovereign_net::LinkState::Up => "up",
            },
            address: s.address.map(|(a, len)| format!("{a}/{len}")),
            gateway: s.gateway.map(|g| g.to_string()),
            dns: s.dns.iter().map(ToString::to_string).collect(),
            link: redact_macs(&s.link),
            frames_in: s.frames_in,
            frames_out: s.frames_out,
            kernel_blocked: s.kernel_blocked,
            send_dropped: s.send_dropped,
            send_busy: s.send_busy,
            send_rejected: s.send_rejected,
            recycle_failed: s.recycle_failed,
            sinkholed: s.blocked,
            tcp_peak: s.load.tcp_peak,
            sessions_peak: s.load.sessions_peak,
            busy: s.load.busy(),
            waited: s.load.waited,
            send_retries: s.load.send_retries,
        }
    }
}

/// An Angel as init records it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Angel {
    /// Its name.
    pub name: String,
    /// Its Archangel.
    pub archangel: &'static str,
    /// `running`, `ended`, ...
    pub state: &'static str,
    /// Its process.
    pub pid: Option<u32>,
    /// Starts so far.
    pub starts: u32,
    /// How it last ended.
    pub last_exit: Option<String>,
}

impl From<&Record> for Angel {
    fn from(r: &Record) -> Self {
        Self {
            name: r.name.clone(),
            archangel: r.archangel.name(),
            state: r.state.name(),
            pid: r.pid,
            starts: r.starts,
            last_exit: r.last_exit.clone(),
        }
    }
}

/// Everything read at one moment; an `Err` says why a part could not be
/// read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sample {
    /// System uptime (ms).
    pub uptime_ms: u64,
    /// The PCI network functions.
    pub pci: Vec<PciNic>,
    /// The kernel's NICs.
    pub nics: Result<Vec<Nic>, String>,
    /// The net angel.
    pub net: Result<NetAngel, String>,
    /// init's record of the Angels.
    pub angels: Result<Vec<Angel>, String>,
}

/// One thing that changed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Event {
    /// System uptime (ms).
    pub at_ms: u64,
    /// What changed.
    pub what: String,
}

/// The recorder: the first and latest samples and what changed between.
#[derive(Debug)]
pub struct Recorder {
    first: Option<Sample>,
    last: Option<Sample>,
    samples: u64,
    events: Vec<Event>,
    /// When a link was first seen up / down (ms).
    link_up_ms: Option<u64>,
    link_down_since_ms: Option<u64>,
    /// When the first frame came in.
    first_rx_ms: Option<u64>,
    /// When a lease was first held.
    lease_ms: Option<u64>,
    /// Where the record is kept besides the RAM root.
    storage: Option<String>,
    /// The kernel's records (or why there are none).
    kernel: Result<kmsg::KernelLog, String>,
    /// The kernel facts last put on the timeline.
    kernel_noted: String,
    /// The PCR 8 of the kernel the image was built with, and what it is.
    expected_pcr8: Option<(String, String)>,
}

impl Default for Recorder {
    fn default() -> Self {
        Self {
            first: None,
            last: None,
            samples: 0,
            events: Vec::new(),
            link_up_ms: None,
            link_down_since_ms: None,
            first_rx_ms: None,
            lease_ms: None,
            storage: None,
            kernel: Err(format!("{} not read yet", kmsg::DEVICE)),
            kernel_noted: String::new(),
            expected_pcr8: None,
        }
    }
}

fn nic_line(n: &Nic) -> String {
    let speed = if n.speed_mbps > 0 { format!(", {} Mb/s", n.speed_mbps) } else { String::new() };
    format!("nic{} ({}): link {}{speed}", n.index, n.driver, if n.link_up { "up" } else { "down" })
}

fn secs(ms: u64) -> String {
    format!("{}.{} s", ms / 1000, (ms % 1000) / 100)
}

impl Recorder {
    /// An empty recorder.
    pub fn new() -> Self {
        Self::default()
    }

    /// Samples taken.
    pub fn samples(&self) -> u64 {
        self.samples
    }

    /// The kernel's NICs in the latest sample (none if unread).
    pub fn nics(&self) -> Vec<Nic> {
        self.last.as_ref().and_then(|s| s.nics.as_ref().ok()).cloned().unwrap_or_default()
    }

    /// The timeline.
    pub fn events(&self) -> &[Event] {
        &self.events
    }

    /// Take one kernel record in (read from [`kmsg::DEVICE`]).
    pub fn kernel_record(&mut self, r: kmsg::Record) {
        if self.kernel.is_err() {
            self.kernel = Ok(kmsg::KernelLog::new());
        }
        if let Ok(k) = &mut self.kernel {
            k.push(r);
        }
    }

    /// The kernel dropped records before they were read (`EPIPE`).
    pub fn kernel_dropped(&mut self) {
        if let Ok(k) = &mut self.kernel {
            k.note_dropped();
        }
    }

    /// The kernel log cannot be read, and why (kept if records came
    /// before).
    pub fn kernel_unreadable(&mut self, why: impl Into<String>) {
        if self.kernel.is_err() {
            self.kernel = Err(why.into());
        }
    }

    /// The kernel's records held, if any could be read.
    pub fn kernel_log(&self) -> Option<&kmsg::KernelLog> {
        self.kernel.as_ref().ok()
    }

    /// The PCR 8 of the kernel this image was built with (the dev marker's
    /// [`MARKER_PCR8`] line): checked against what the kernel logged.
    pub fn expect_pcr8(&mut self, expected: Option<(String, String)>) {
        self.expected_pcr8 = expected;
    }

    /// One line on the kernel's state for the timeline.
    fn kernel_summary(&self) -> String {
        match &self.kernel {
            Err(e) => format!("kernel log unreadable: {e}"),
            Ok(k) => {
                let f = k.facts();
                let or = |v: &Option<String>| v.clone().unwrap_or_else(|| "?".into());
                format!(
                    "kernel log: aetherion {}, PCR 8 {}.., SMEP {}, SMAP {}, UMIP {}, {} IOMMU line(s), interrupt \
                     remapping {}, {} NVMe line(s), {} warning(s)",
                    or(&f.release),
                    or(&f.pcr8),
                    or(&f.smep),
                    or(&f.smap),
                    or(&f.umip),
                    f.iommu.len(),
                    if f.interrupt_remapping.is_empty() { "?".into() } else { f.interrupt_remapping.join(" / ") },
                    f.nvme.len(),
                    f.warning_count
                )
            }
        }
    }

    /// The kernel's findings, most telling first.
    fn kernel_findings(&self) -> Vec<String> {
        let k = match &self.kernel {
            Ok(k) => k,
            Err(e) => return vec![format!("the kernel log could not be read: {e}")],
        };
        let f = k.facts();
        let mut out = Vec::new();
        match (&f.pcr8, &self.expected_pcr8) {
            (Some(got), Some((want, what))) if want.starts_with(got.as_str()) => {
                out.push(format!("kernel: PCR 8 {got}.. = the kernel this image was built with ({what})"));
            }
            (Some(got), Some((want, what))) => out.push(format!(
                "kernel: PCR 8 {got}.. but the image's kernel ({what}) measures {}..: another kernel booted, or \
                 something extended the TPM's PCR 8 before Aetherion",
                &want[..8]
            )),
            (None, _) => out.push("kernel: no PCR 8 (attest) line in the kernel log".into()),
            (Some(got), None) => out.push(format!("kernel: PCR 8 {got}.. (the image names no expected value)")),
        }
        if f.umip.as_deref() != Some("on") {
            out.push(format!(
                "kernel: UMIP {} (Ring 3 can run SGDT/SIDT and read kernel table addresses)",
                f.umip.as_deref().unwrap_or("not reported")
            ));
        }
        if !f.iommu.iter().any(|l| l.contains("enforcing")) {
            out.push("kernel: no enforcing IOMMU in the kernel log (xHCI and NVMe need one)".into());
        }
        if f.warning_count > 0 {
            out.push(format!(
                "kernel: {} warning(s) or worse in the kernel log, first: {}",
                f.warning_count,
                f.warnings.first().map_or("-", String::as_str)
            ));
        }
        if k.dropped > 0 {
            out.push(format!("kernel: records were dropped before the recorder read them ({} time(s))", k.dropped));
        }
        out
    }

    /// Take `s` in; returns the events it added.
    pub fn observe(&mut self, s: Sample) -> Vec<Event> {
        let at = s.uptime_ms;
        let mut new = Vec::new();
        let mut push = |what: String| new.push(Event { at_ms: at, what });
        let prev = self.last.as_ref();

        // The PCI network functions (fixed after boot; recorded once).
        if prev.is_none() {
            for p in &s.pci {
                let drv = p.kernel_driver.map_or_else(|| "no Aetherion driver".into(), |d| format!("Aetherion: {d}"));
                push(format!(
                    "PCI {} {}:{} rev {} subsystem {} ({drv})",
                    p.address,
                    p.vendor,
                    p.device,
                    p.revision.as_deref().unwrap_or("?"),
                    p.subsystem.as_deref().unwrap_or("?")
                ));
            }
        }

        // The kernel's NICs.
        let before = prev.map(|p| &p.nics);
        match (&s.nics, before) {
            (Ok(now), Some(Ok(was))) => {
                for n in now {
                    match was.iter().find(|w| w.index == n.index) {
                        Some(w) if w.link_up == n.link_up && w.speed_mbps == n.speed_mbps => {}
                        _ => push(nic_line(n)),
                    }
                }
                if now.len() != was.len() {
                    push(format!("the kernel drives {} NIC(s) (was {})", now.len(), was.len()));
                }
            }
            (Ok(now), _) => {
                push(format!("the kernel drives {} NIC(s)", now.len()));
                for n in now {
                    push(nic_line(n));
                }
            }
            (Err(e), Some(Err(was))) if e == was => {}
            (Err(e), _) => push(format!("NIC list unreadable: {e}")),
        }
        if let Ok(nics) = &s.nics {
            if nics.iter().any(|n| n.link_up) {
                self.link_up_ms.get_or_insert(at);
                self.link_down_since_ms = None;
            } else {
                self.link_down_since_ms.get_or_insert(at);
            }
        }

        // The net angel.
        match (&s.net, prev.map(|p| &p.net)) {
            (Ok(n), Some(Ok(w))) => {
                if n.state != w.state {
                    push(format!("net angel: {} (was {})", n.state, w.state));
                }
                if n.address != w.address {
                    if let Some(a) = &n.address {
                        push(format!(
                            "DHCP lease {a}, gateway {}, DNS {}",
                            n.gateway.as_deref().unwrap_or("-"),
                            if n.dns.is_empty() { "-".into() } else { n.dns.join(" ") }
                        ));
                    } else {
                        push("DHCP lease lost".into());
                    }
                }
                if n.frames_in > 0 && w.frames_in == 0 {
                    push(format!("first frames received ({} in, {} out)", n.frames_in, n.frames_out));
                }
                for (now, was, what) in lost(n, w) {
                    if now > was && was == 0 {
                        push(format!("sends lost: {now} {what}"));
                    }
                }
                if n.busy > w.busy && w.busy == 0 {
                    push(format!("net angel busy: {} requests refused for want of room", n.busy));
                }
            }
            (Ok(n), _) => {
                push(format!(
                    "net angel answers: {} ({}; {} frames in, {} out)",
                    n.state,
                    if n.link.is_empty() { "no NIC" } else { &n.link },
                    n.frames_in,
                    n.frames_out
                ));
                if let Some(a) = &n.address {
                    push(format!("DHCP lease {a}, gateway {}", n.gateway.as_deref().unwrap_or("-")));
                }
            }
            (Err(e), Some(Err(was))) if e == was => {}
            (Err(e), _) => push(format!("net angel not answering: {e}")),
        }
        if let Ok(n) = &s.net {
            if n.frames_in > 0 {
                self.first_rx_ms.get_or_insert(at);
            }
            if n.address.is_some() {
                self.lease_ms.get_or_insert(at);
            }
        }

        // The Angels.
        match (&s.angels, prev.map(|p| &p.angels)) {
            (Ok(now), Some(Ok(was))) => {
                for a in now {
                    match was.iter().find(|w| w.name == a.name) {
                        Some(w) if w.state == a.state && w.starts == a.starts => {}
                        _ => push(format!(
                            "angel {} ({}): {}, starts {}{}",
                            a.name,
                            a.archangel,
                            a.state,
                            a.starts,
                            a.last_exit.as_deref().map_or_else(String::new, |e| format!(", last exit {e}"))
                        )),
                    }
                }
            }
            (Ok(now), _) => push(format!(
                "angels: {}",
                now.iter().map(|a| format!("{} {}", a.name, a.state)).collect::<Vec<_>>().join(", ")
            )),
            (Err(e), Some(Err(was))) if e == was => {}
            (Err(e), _) => push(format!("angel status unreadable: {e}")),
        }

        let kernel = self.kernel_summary();
        if kernel != self.kernel_noted {
            push(kernel.clone());
            self.kernel_noted = kernel;
        }

        self.samples += 1;
        if self.first.is_none() {
            self.first = Some(s.clone());
        }
        self.last = Some(s);
        self.events.extend(new.iter().cloned());
        new
    }

    /// What the evidence points to, one line each (most telling first).
    pub fn findings(&self) -> Vec<String> {
        let Some(s) = &self.last else { return vec!["no sample yet".into()] };
        let now = s.uptime_ms;
        let mut f = Vec::new();
        let supported: Vec<&PciNic> = s.pci.iter().filter(|p| p.kernel_driver.is_some()).collect();
        let driven = s.nics.as_ref().map_or(0, Vec::len);
        if supported.len() > driven {
            for p in &supported {
                let why = match &self.kernel {
                    Ok(k) => match k.lines_naming(&p.address).as_slice() {
                        [] => "the kernel log names it nowhere".to_string(),
                        lines => format!("the kernel log says: {}", lines.join(" / ")),
                    },
                    Err(e) => format!("the reason is only in the kernel log, which could not be read: {e}"),
                };
                f.push(format!(
                    "PCI {} {}:{} rev {} matches Aetherion's {} driver, but the kernel drives {driven} NIC(s): \
                     it was not attached ({why})",
                    p.address,
                    p.vendor,
                    p.device,
                    p.revision.as_deref().unwrap_or("?"),
                    p.kernel_driver.unwrap_or("?")
                ));
            }
        }
        for p in s.pci.iter().filter(|p| p.kernel_driver.is_none()) {
            f.push(format!("PCI {} {}:{} (class {}): no Aetherion driver", p.address, p.vendor, p.device, p.class));
        }
        match &s.nics {
            Ok(nics) if nics.is_empty() && supported.is_empty() => {
                f.push("no NIC Aetherion drives is present".into());
            }
            Ok(nics) => {
                if let Some(since) = self.link_down_since_ms.filter(|_| nics.iter().all(|n| !n.link_up)) {
                    let ever = if self.link_up_ms.is_some() { "lost again" } else { "never came up" };
                    f.push(format!(
                        "link down on every NIC for {} (it {ever}): the PHY did not bring the link up",
                        secs(now.saturating_sub(since))
                    ));
                }
            }
            Err(e) => f.push(format!("the kernel's NIC list could not be read: {e}")),
        }
        match &s.net {
            Ok(n) => {
                let up_for = self.link_up_ms.map(|t| now.saturating_sub(t));
                if n.frames_in == 0 && up_for.is_some_and(|d| d >= NO_RX_AFTER_S * 1000) {
                    f.push(format!(
                        "link up for {} but not one frame received ({} sent): the receive path delivers nothing",
                        secs(up_for.unwrap_or(0)),
                        n.frames_out
                    ));
                }
                if n.address.is_none()
                    && let Some(rx) = self.first_rx_ms.filter(|t| now.saturating_sub(*t) >= NO_LEASE_AFTER_S * 1000)
                {
                    f.push(format!(
                        "frames flow ({} in, {} out) but no DHCP lease {} after the first",
                        n.frames_in,
                        n.frames_out,
                        secs(now.saturating_sub(rx))
                    ));
                }
                if let (Some(a), Some(t)) = (&n.address, self.lease_ms) {
                    f.push(format!("online: lease {a} at {}", secs(t)));
                }
                for (now, _, what) in lost(n, n) {
                    if now > 0 {
                        f.push(format!("{now} sends lost: {what}"));
                    }
                }
                if n.recycle_failed > 0 {
                    f.push(format!("{} receive slots the kernel would not take back", n.recycle_failed));
                }
                if n.busy > 0 {
                    f.push(format!(
                        "net angel busy: {} requests refused for want of room (peak {} connections, {} clients)",
                        n.busy, n.tcp_peak, n.sessions_peak
                    ));
                }
            }
            Err(e) => f.push(format!("the net angel does not answer: {e}")),
        }
        if let Ok(angels) = &s.angels {
            // Not yet started is init still at work; a restart or an end is not.
            for a in angels.iter().filter(|a| a.starts > 1 || (a.starts >= 1 && a.state != "running")) {
                f.push(format!("angel {} is {} after {} start(s)", a.name, a.state, a.starts));
            }
        }
        let kernel = self.kernel_findings();
        // A PCR 8 that matches is no finding of its own.
        if f.is_empty() && kernel.iter().all(|k| k.contains(" = the kernel this image was built with")) {
            f.push("nothing unusual".into());
        }
        f.extend(kernel);
        f
    }

    /// Say where the record is kept (shown in both documents).
    pub fn set_storage(&mut self, line: impl Into<String>) {
        self.storage = Some(line.into());
    }

    /// Where the record is kept.
    pub fn storage(&self) -> &str {
        self.storage.as_deref().unwrap_or(RAM_ONLY)
    }

    /// What this record cannot hold, and why.
    pub fn gaps(&self) -> Vec<String> {
        match &self.kernel {
            Ok(_) => vec![
                "the kernel prints its inventory screen (the `ethernet` lines) only after /sbin/init ends, so it \
                 is not in this record; its boot-log lines (each NIC's `bring-up:` line among them) are"
                    .into(),
            ],
            Err(e) => vec![format!(
                "the kernel log could not be read ({e}), so the boot log, the inventory's `ethernet` line and \
                 any `net ... not attached` line are not in this record (PUI-23 before Aetherion v4.2.0)"
            )],
        }
    }

    /// The whole record as JSON (`image`: what the image says it is).
    pub fn json(&self, image: &str, report: &probe::Report) -> Value {
        let s = self.last.as_ref();
        let either = |r: Option<Result<Value, &String>>| match r {
            Some(Ok(v)) => v,
            Some(Err(e)) => json!({ "error": e }),
            None => Value::Null,
        };
        json!({
            "schema": SCHEMA,
            "image": image,
            "kernel": report.release,
            "storage": self.storage(),
            "recorded": {
                "uptime_ms": s.map(|s| s.uptime_ms),
                "first_ms": self.first.as_ref().map(|s| s.uptime_ms),
                "samples": self.samples,
                "link_up_ms": self.link_up_ms,
                "first_rx_ms": self.first_rx_ms,
                "lease_ms": self.lease_ms,
            },
            "findings": self.findings(),
            "timeline": self.events,
            "network": {
                "pci": s.map(|s| &s.pci),
                "kernel_nics": either(s.map(|s| s.nics.as_ref().map(|n| json!(n)))),
                "net_angel": either(s.map(|s| s.net.as_ref().map(|n| json!(n)))),
            },
            "angels": either(s.map(|s| s.angels.as_ref().map(|a| json!(a)))),
            "probe": {
                "summary": report.summary,
                "sections": report.sections.iter().map(|x| json!({ "title": x.title, "lines": x.lines })).collect::<Vec<_>>(),
            },
            "kernel_log": match &self.kernel {
                Ok(k) => json!({
                    "device": kmsg::DEVICE,
                    "records": k.total,
                    "held": k.records().count(),
                    "dropped": k.dropped,
                    "facts": k.facts(),
                    "expected_pcr8": self.expected_pcr8.as_ref().map(|(hex, what)| json!({ "pcr8": hex, "what": what })),
                }),
                Err(e) => json!({ "device": kmsg::DEVICE, "error": e }),
            },
            "gaps": self.gaps(),
        })
    }

    /// The whole record as Markdown.
    pub fn markdown(&self, image: &str, report: &probe::Report) -> String {
        let mut m = String::new();
        let at = self.last.as_ref().map_or_else(|| "-".into(), |s| secs(s.uptime_ms));
        let _ = writeln!(m, "# Sovereign OS flight record ({SCHEMA})\n");
        let _ = writeln!(
            m,
            "- image: {image}\n- kernel: {}\n- recorded at uptime {at}, {} samples\n- stored: {}\n",
            report.release,
            self.samples,
            self.storage()
        );
        let _ = writeln!(m, "## Findings\n");
        for l in self.findings() {
            let _ = writeln!(m, "- {l}");
        }
        let _ = writeln!(m, "\n## Timeline\n");
        for e in &self.events {
            let _ = writeln!(m, "- {:>8}  {}", secs(e.at_ms), e.what);
        }
        if let Some(s) = &self.last {
            let _ = writeln!(m, "\n## Network now\n");
            match &s.nics {
                Ok(n) if n.is_empty() => m.push_str("- the kernel drives no NIC\n"),
                Ok(n) => n.iter().for_each(|n| {
                    let _ = writeln!(
                        m,
                        "- {}, mtu {}, raw lane {}",
                        nic_line(n),
                        n.mtu,
                        if n.raw_open { "open" } else { "closed" }
                    );
                }),
                Err(e) => {
                    let _ = writeln!(m, "- NIC list: {e}");
                }
            }
            match &s.net {
                Ok(n) => {
                    let _ = writeln!(
                        m,
                        "- net angel: {}, address {}, gateway {}, {} frames in, {} out, {} kernel-blocked; sends lost: \
                         {} dropped in Ring 3, {} kernel busy (EAGAIN), {} kernel rejected (EINVAL/EMSGSIZE); \
                         {} sends retried; peak {} connections and {} clients, {} waited for room, {} refused busy",
                        n.state,
                        n.address.as_deref().unwrap_or("-"),
                        n.gateway.as_deref().unwrap_or("-"),
                        n.frames_in,
                        n.frames_out,
                        n.kernel_blocked,
                        n.send_dropped,
                        n.send_busy,
                        n.send_rejected,
                        n.send_retries,
                        n.tcp_peak,
                        n.sessions_peak,
                        n.waited,
                        n.busy
                    );
                }
                Err(e) => {
                    let _ = writeln!(m, "- net angel: {e}");
                }
            }
        }
        let _ = writeln!(m, "\n## Kernel ({})\n", kmsg::DEVICE);
        match &self.kernel {
            Ok(k) => {
                let _ = writeln!(
                    m,
                    "- {} console records read (the kernel's, and after /sbin/init Ring 3's too), {} kept in the \
                     bundle's log/kernel.txt, dropped by the kernel before they were read: {}",
                    k.total,
                    k.records().count(),
                    k.dropped
                );
                if let Some((hex, what)) = &self.expected_pcr8 {
                    let _ = writeln!(m, "- expected PCR 8: {}.. ({what})", &hex[..8]);
                }
                for l in k.facts().lines() {
                    let _ = writeln!(m, "- {l}");
                }
                for w in &k.facts().warnings {
                    let _ = writeln!(m, "- warning: {w}");
                }
            }
            Err(e) => {
                let _ = writeln!(m, "- not readable: {e}");
            }
        }
        let _ = writeln!(m, "\n## Gaps\n");
        for g in self.gaps() {
            let _ = writeln!(m, "- {g}");
        }
        m.push('\n');
        m.push_str(&report.markdown());
        m
    }
}

/// `s` with every `xx:xx:xx:xx:xx:xx` MAC address replaced by `[mac]`.
pub fn redact_macs(s: &str) -> String {
    let b = s.as_bytes();
    let hex = |i: usize| b.get(i).is_some_and(u8::is_ascii_hexdigit);
    let is_mac = |i: usize| {
        (0..6).all(|k| hex(i + 3 * k) && hex(i + 3 * k + 1) && (k == 5 || b.get(i + 3 * k + 2) == Some(&b':')))
            && !hex(i + 17)
            && !(b.get(i + 17) == Some(&b':') && hex(i + 18))
            && (i == 0 || !b[i - 1].is_ascii_hexdigit() && b[i - 1] != b':')
    };
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < b.len() {
        if is_mac(i) {
            out.push_str("[mac]");
            i += 17;
        } else {
            let ch = s[i..].chars().next().unwrap_or('?');
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::probe::Fake;

    fn rtl_machine() -> Fake {
        let mut f = Fake::default();
        let d = "/sys/bus/pci/devices/0000:07:00.0";
        f.file(&format!("{d}/class"), "0x020000\n")
            .file(&format!("{d}/vendor"), "0x10ec\n")
            .file(&format!("{d}/device"), "0x8125\n")
            .file(&format!("{d}/revision"), "0x0c\n")
            .file(&format!("{d}/subsystem_vendor"), "0x1458\n")
            .file(&format!("{d}/subsystem_device"), "0xe000\n");
        let w = "/sys/bus/pci/devices/0000:08:00.0";
        f.file(&format!("{w}/class"), "0x028000\n")
            .file(&format!("{w}/vendor"), "0x10ec\n")
            .file(&format!("{w}/device"), "0x8922\n");
        let g = "/sys/bus/pci/devices/0000:01:00.0";
        f.file(&format!("{g}/class"), "0x030000\n").file(&format!("{g}/vendor"), "0x10de\n");
        f
    }

    fn nic(up: bool) -> Nic {
        Nic {
            index: 0,
            driver: "rtl8125".into(),
            link_up: up,
            speed_mbps: if up { 2500 } else { 0 },
            mtu: 1500,
            raw_open: true,
        }
    }

    fn net(state: &'static str, rx: u64, lease: bool) -> NetAngel {
        NetAngel {
            state,
            address: lease.then(|| "192.168.1.20/24".into()),
            gateway: lease.then(|| "192.168.1.1".into()),
            dns: vec![],
            link: "rtl8125 [mac], link up".into(),
            frames_in: rx,
            frames_out: 4,
            kernel_blocked: 0,
            send_dropped: 0,
            send_busy: 0,
            send_rejected: 0,
            recycle_failed: 0,
            sinkholed: 0,
            tcp_peak: 0,
            sessions_peak: 0,
            busy: 0,
            waited: 0,
            send_retries: 0,
        }
    }

    fn sample(ms: u64, pci: &[PciNic], nics: Vec<Nic>, n: NetAngel) -> Sample {
        Sample { uptime_ms: ms, pci: pci.to_vec(), nics: Ok(nics), net: Ok(n), angels: Ok(vec![]) }
    }

    #[test]
    fn pci_network_functions_and_kernel_drivers() {
        let p = pci_nics(&rtl_machine());
        assert_eq!(p.len(), 2, "the GPU is not a network function: {p:?}");
        assert_eq!(p[0].address, "0000:07:00.0");
        assert_eq!((p[0].vendor.as_str(), p[0].device.as_str()), ("10ec", "8125"));
        assert_eq!(p[0].revision.as_deref(), Some("0c"));
        assert_eq!(p[0].subsystem.as_deref(), Some("1458:e000"));
        assert_eq!(p[0].kernel_driver, Some("rtl8125"));
        assert_eq!(p[1].kernel_driver, None, "the Wi-Fi 7 card has no Aetherion driver");
    }

    #[test]
    fn an_unattached_nic_is_named() {
        let pci = pci_nics(&rtl_machine());
        let mut r = Recorder::new();
        r.observe(Sample {
            uptime_ms: 900,
            pci,
            nics: Ok(vec![]),
            net: Ok(net("no link", 0, false)),
            angels: Ok(vec![]),
        });
        let f = r.findings();
        assert!(
            f[0].contains("10ec:8125 rev 0c") && f[0].contains("not attached") && f[0].contains("could not be read"),
            "{f:?}"
        );
        assert!(f.iter().any(|l| l.contains("10ec:8922") && l.contains("no Aetherion driver")), "{f:?}");
        // With the kernel log, its lines about the function are the reason.
        r.kernel_record(kmsg::Record {
            seq: 1,
            usec: 5,
            level: 4,
            text: "  net         0000:07:00.0 rtl8125: no link partner (timeout)".into(),
        });
        let f = r.findings();
        assert!(f[0].contains("the kernel log says: net         0000:07:00.0 rtl8125: no link partner"), "{f:?}");
        assert!(f.iter().any(|l| l.starts_with("kernel: 1 warning(s)")), "{f:?}");
    }

    /// A recorder fed the kernel records of a clean boot.
    fn kernel_booted(r: &mut Recorder, pcr8: &str, umip: &str) {
        let lines = [
            "  aetherion   v4.2.0 (0562f4829d52)".to_string(),
            "  iommu       IOMMU: AMD-Vi default-deny on 1 unit(s)".into(),
            "              unit 0xfed80000 segment 0 (all devices): enforcing, interrupt remapping on".into(),
            format!("  ring 3      SYSCALL/SYSRET on 16/16 CPUs; SMEP on, SMAP on, UMIP {umip}; RSP0 per CPU"),
            format!("  attest      PCRs: software bank (no TPM); kernel image 3748 KiB -> PCR 8 {pcr8}..; 8 events"),
            "  nvme        0000:02:00.0 'ADATA LEGEND 860' sn 'SERIAL123' fw '1.0' NVMe 2.0; not AetherionFS".into(),
        ];
        for (i, t) in lines.into_iter().enumerate() {
            r.kernel_record(kmsg::Record { seq: i as u64, usec: i as u64 * 10, level: 6, text: t });
        }
    }

    #[test]
    fn the_kernel_log_is_checked_and_recorded() {
        let marker =
            format!("Sovereign OS dev-probe image\n{MARKER_PCR8}{} (published v4.2.0)\n", "4714e3a0".repeat(8));
        let expected = marker_pcr8(&marker);
        assert_eq!(expected, Some(("4714e3a0".repeat(8), "published v4.2.0".into())));
        assert_eq!(marker_pcr8("kernel-pcr8 = 4714e3a0"), None);

        let quiet = || Sample {
            uptime_ms: 1000,
            pci: vec![],
            nics: Ok(vec![]),
            net: Ok(net("offline", 0, false)),
            angels: Ok(vec![]),
        };
        let mut r = Recorder::new();
        r.expect_pcr8(expected.clone());
        kernel_booted(&mut r, "4714e3a0", "on");
        let events = r.observe(quiet());
        assert!(
            events.iter().any(|e| e.what.starts_with("kernel log: aetherion v4.2.0 (0562f4829d52), PCR 8 4714e3a0..")),
            "{events:?}"
        );
        assert!(r.observe(quiet()).is_empty(), "the kernel line is noted once");
        let f = r.findings();
        assert!(
            f.iter().any(|l| l.contains("PCR 8 4714e3a0.. = the kernel this image was built with (published v4.2.0)")),
            "{f:?}"
        );
        assert!(!f.iter().any(|l| l.contains("UMIP") || l.contains("IOMMU") || l.contains("warning")), "{f:?}");

        let report = probe::collect(&Fake::default());
        let md = r.markdown("dev-probe", &report);
        for want in [
            "## Kernel (/dev/kmsg)",
            "- 6 console records read (the kernel's, and after /sbin/init Ring 3's too), 6 kept",
            "- PCR 8: 4714e3a0..",
            "UMIP on",
            "interrupt remapping: on",
            "nvme: 0000:02:00.0",
            "inventory screen",
        ] {
            assert!(md.contains(want), "{want}: {md}");
        }
        let ours = md.split("## Sovereign OS bare-metal probe").next().unwrap_or_default();
        assert!(!md.contains("SERIAL123") && !ours.contains("PUI-23"), "{md}");
        let j = r.json("dev-probe", &report);
        assert_eq!(j["kernel_log"]["facts"]["pcr8"], "4714e3a0");
        assert_eq!(j["kernel_log"]["facts"]["umip"], "on");
        assert_eq!(j["kernel_log"]["records"], 6);
        assert!(!j.to_string().contains("SERIAL123"));

        // Another kernel, UMIP off: both are findings.
        let mut bad = Recorder::new();
        bad.expect_pcr8(expected);
        kernel_booted(&mut bad, "deadbeef", "off");
        bad.observe(quiet());
        let f = bad.findings();
        assert!(
            f.iter()
                .any(|l| l.contains("PCR 8 deadbeef.. but the image's kernel (published v4.2.0) measures 4714e3a0..")),
            "{f:?}"
        );
        assert!(f.iter().any(|l| l.contains("UMIP off")), "{f:?}");

        // Unreadable: said so, and the gap names why.
        let mut none = Recorder::new();
        none.kernel_unreadable("/dev/kmsg: Permission denied (no kernel-log capability)");
        none.observe(quiet());
        assert!(none.findings().iter().any(|l| l.contains("could not be read: /dev/kmsg: Permission denied")));
        assert!(none.gaps()[0].contains("PUI-23 before Aetherion v4.2.0"));
        assert_eq!(
            none.json("dev-probe", &report)["kernel_log"]["error"],
            "/dev/kmsg: Permission denied (no kernel-log capability)"
        );
    }

    #[test]
    fn a_link_that_never_comes_up() {
        let pci = pci_nics(&rtl_machine());
        let mut r = Recorder::new();
        r.observe(sample(1_000, &pci, vec![nic(false)], net("configuring", 0, false)));
        let again = r.observe(sample(2_000, &pci, vec![nic(false)], net("configuring", 0, false)));
        assert!(again.is_empty(), "nothing changed: {again:?}");
        r.observe(sample(61_000, &pci, vec![nic(false)], net("configuring", 0, false)));
        let f = r.findings();
        assert!(f.iter().any(|l| l.contains("link down on every NIC for 60.0 s (it never came up)")), "{f:?}");
    }

    #[test]
    fn link_up_without_frames_then_frames_without_a_lease_then_online() {
        let pci = pci_nics(&rtl_machine());
        let mut r = Recorder::new();
        r.observe(sample(1_000, &pci, vec![nic(false)], net("configuring", 0, false)));
        let ev = r.observe(sample(3_000, &pci, vec![nic(true)], net("configuring", 0, false)));
        assert_eq!(ev.len(), 1);
        assert_eq!(ev[0].what, "nic0 (rtl8125): link up, 2500 Mb/s");
        r.observe(sample(14_000, &pci, vec![nic(true)], net("configuring", 0, false)));
        assert!(r.findings().iter().any(|l| l.contains("not one frame received")), "{:?}", r.findings());

        let ev = r.observe(sample(15_000, &pci, vec![nic(true)], net("configuring", 7, false)));
        assert!(ev.iter().any(|e| e.what.starts_with("first frames received (7 in")), "{ev:?}");
        r.observe(sample(46_000, &pci, vec![nic(true)], net("configuring", 90, false)));
        assert!(
            r.findings().iter().any(|l| l.contains("but no DHCP lease 31.0 s after the first")),
            "{:?}",
            r.findings()
        );

        let ev = r.observe(sample(47_000, &pci, vec![nic(true)], net("up", 95, true)));
        assert!(ev.iter().any(|e| e.what == "net angel: up (was configuring)"), "{ev:?}");
        assert!(ev.iter().any(|e| e.what.starts_with("DHCP lease 192.168.1.20/24, gateway 192.168.1.1")), "{ev:?}");
        let f = r.findings();
        assert!(f.iter().any(|l| l == "online: lease 192.168.1.20/24 at 47.0 s"), "{f:?}");
        assert!(!f.iter().any(|l| l.contains("no DHCP lease")), "{f:?}");
    }

    #[test]
    fn documents_carry_everything_and_no_mac() {
        let pci = pci_nics(&rtl_machine());
        let mut r = Recorder::new();
        r.observe(sample(1_000, &pci, vec![nic(true)], net("configuring", 0, false)));
        let mut machine = rtl_machine();
        machine.file("/sys/kernel/osrelease", "6.6.0-aetherion\n");
        let report = probe::collect(&machine);
        let j = r.json("dev-probe", &report);
        assert_eq!(j["schema"], SCHEMA);
        assert_eq!(j["kernel"], "6.6.0-aetherion");
        assert_eq!(j["network"]["pci"][0]["revision"], "0c");
        assert_eq!(j["network"]["kernel_nics"][0]["driver"], "rtl8125");
        assert_eq!(j["network"]["net_angel"]["state"], "configuring");
        assert!(j["timeline"].as_array().is_some_and(|t| !t.is_empty()));
        assert_eq!(j["gaps"].as_array().map(Vec::len), Some(1));
        assert_eq!(j["storage"], RAM_ONLY);
        let md = r.markdown("dev-probe", &report);
        assert!(md.contains("## Findings") && md.contains("## Timeline") && md.contains("PUI-23"), "{md}");
        assert!(md.contains("- stored: RAM root only"), "{md}");
        r.set_storage("RAM root and the boot stick's SOVLOGS RECORD03.LOG (boot 4)");
        assert_eq!(
            r.json("dev-probe", &report)["storage"],
            "RAM root and the boot stick's SOVLOGS RECORD03.LOG (boot 4)"
        );
        assert!(
            r.markdown("dev-probe", &report).contains("- stored: RAM root and the boot stick's SOVLOGS RECORD03.LOG")
        );
        for text in [j.to_string(), md] {
            assert!(redact_macs(&text) == text, "a MAC address in the record: {text}");
        }
    }

    #[test]
    fn errors_are_recorded_once() {
        let mut r = Recorder::new();
        let s = |ms| Sample {
            uptime_ms: ms,
            pci: vec![],
            nics: Err("/dev/aetherion-net: No such device".into()),
            net: Err("connection refused".into()),
            angels: Err("missing".into()),
        };
        assert_eq!(r.observe(s(100)).len(), 4, "the three errors and the unread kernel log");
        assert!(r.observe(s(200)).is_empty());
        let f = r.findings();
        assert!(
            f.iter().any(|l| l.contains("No such device")) && f.iter().any(|l| l.contains("does not answer")),
            "{f:?}"
        );
    }

    #[test]
    fn only_restarted_or_ended_angels_are_findings() {
        let angel = |name: &str, state: &'static str, starts| Angel {
            name: name.into(),
            archangel: "Gabriel",
            state,
            pid: None,
            starts,
            last_exit: None,
        };
        let mut r = Recorder::new();
        let mut s = sample(1_000, &[], vec![nic(true)], net("up", 5, true));
        s.angels = Ok(vec![
            angel("a", "waiting", 0),
            angel("b", "running", 1),
            angel("c", "waiting", 3),
            angel("d", "ended", 1),
        ]);
        r.observe(s);
        let f: Vec<String> = r.findings().into_iter().filter(|l| l.starts_with("angel ")).collect();
        assert_eq!(f, ["angel c is waiting after 3 start(s)", "angel d is ended after 1 start(s)"]);
    }

    /// The 9800X3D's record said "33 sends lost (device queue full or
    /// malformed)": Ring 3's drops and the kernel's two answers now each
    /// have their own line.
    #[test]
    fn lost_sends_say_where_they_were_lost() {
        let mut r = Recorder::new();
        r.observe(sample(1_000, &[], vec![nic(true)], net("up", 5, true)));
        let mut n = net("up", 9, true);
        (n.send_dropped, n.send_rejected) = (33, 2);
        let ev: Vec<String> = r.observe(sample(2_000, &[], vec![nic(true)], n)).into_iter().map(|e| e.what).collect();
        assert!(
            ev.contains(&"sends lost: 33 dropped in Ring 3 by the net angel (no free transmit slot)".into()),
            "{ev:?}"
        );
        assert!(ev.contains(&"sends lost: 2 the kernel rejected them (EINVAL/EMSGSIZE)".into()), "{ev:?}");
        let f: Vec<String> = r.findings().into_iter().filter(|l| l.contains("sends lost")).collect();
        assert_eq!(
            f,
            [
                "33 sends lost: dropped in Ring 3 by the net angel (no free transmit slot)",
                "2 sends lost: the kernel rejected them (EINVAL/EMSGSIZE)"
            ]
        );
        let mut n = net("up", 9, true);
        n.send_busy = 4;
        r.observe(sample(3_000, &[], vec![nic(true)], n));
        assert!(
            r.findings().contains(&"4 sends lost: the kernel kept answering busy (EAGAIN: device queue full)".into())
        );
    }

    #[test]
    fn macs_are_redacted() {
        assert_eq!(redact_macs("rtl8125 00:e0:4c:68:00:01, link up"), "rtl8125 [mac], link up");
        assert_eq!(redact_macs("a 52:54:00:12:34:56 and AA:BB:CC:DD:EE:FF."), "a [mac] and [mac].");
        assert_eq!(redact_macs("10:20 and 1:2:3:4:5:6 stay"), "10:20 and 1:2:3:4:5:6 stay");
        assert_eq!(redact_macs("aa:bb:cc:dd:ee:ff:00 is no MAC"), "aa:bb:cc:dd:ee:ff:00 is no MAC");
        assert_eq!(redact_macs("é 00:11:22:33:44:55"), "é [mac]");
    }
}
