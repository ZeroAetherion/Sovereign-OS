// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! Aetherion's shared hardware-probe bundle, `aetherion-hw-probe/1`
//! (Aetherion's `docs/hw-probe.md`): a folder of plain files that the
//! Windows, Linux and Aetherion collectors lay out the same way, so their
//! bundles from one machine diff against each other. This is the
//! `aetherion` collector, written by the flight recorder beside
//! `boot-latest.json`/`.md` (those stay extra files, not the schema).
//!
//! `hw-probe-<UTC yyyyMMddTHHmmssZ>-aetherion/`:
//! - `system.txt`: `key value`, keys padded to 14 columns: `cpu`,
//!   `cpu_cores`, `cpu_threads`, `board`, `bios`, `os`;
//! - `pci/devices.txt`: `Id Subsys Rev Class Location Service`;
//! - `acpi/tables.txt`, `acpi/<SIG>.bin`, `log/kernel.txt`,
//!   `log/kernel-match.txt` and `inventory.txt` when the kernel lets Ring 3
//!   read them;
//! - `MANIFEST.txt`, written last: `key = value` lines (`schema`,
//!   `collector`, `utc`, `elevated`, `kernel`, a `note` for each thing absent
//!   or unreadable, then one sorted `file = <sha256> <bytes> <path>` per
//!   other file).
//!
//! Only `\n` line endings, UTF-8, no serial numbers. Sovereign OS adds one
//! policy on top of the schema: no MAC address in this bundle (noted in the
//! manifest).

use sha2::{Digest, Sha256};

use super::{KERNEL_NIC_IDS, Nic};
use crate::probe::Source;

/// The schema id in `MANIFEST.txt`.
pub const SCHEMA: &str = "aetherion-hw-probe/1";
/// This collector.
pub const COLLECTOR: &str = "aetherion";
/// The ACPI tables a bundle carries (never `MSDM`: it holds a product key).
pub const ACPI_TABLES: [&str; 7] = ["IVRS", "DMAR", "APIC", "MCFG", "FACP", "HPET", "TPM2"];
/// `log/kernel-match.txt`: kernel log lines naming one of these, matched
/// case-insensitively (the schema's `grep -Ei` pattern
/// `r8169|r8125|rtl8125|realtek|bring-up|amd-vi|amd_iommu|ivrs|ivhd|dmar|iommu|aspm|x2apic|xhci`).
pub const KERNEL_MATCH: [&str; 14] = [
    "r8169",
    "r8125",
    "rtl8125",
    "realtek",
    "bring-up",
    "amd-vi",
    "amd_iommu",
    "ivrs",
    "ivhd",
    "dmar",
    "iommu",
    "aspm",
    "x2apic",
    "xhci",
];

/// What the collector read beyond [`Source`]'s text files: on Aetherion
/// v4.2.0 the kernel log (`/dev/kmsg`, to the flight recorder alone); no
/// ACPI tables and no inventory screen.
#[derive(Debug, Default, Clone)]
pub struct Extra {
    /// The ACPI table signatures listed (`None`: no table directory).
    pub acpi_listed: Option<Vec<String>>,
    /// Raw tables of [`ACPI_TABLES`] that could be read.
    pub acpi: Vec<(String, Vec<u8>)>,
    /// The kernel's boot log.
    pub kernel_log: Option<String>,
    /// The kernel's inventory screen.
    pub inventory: Option<String>,
    /// Where the bundle is kept besides the RAM root (`None`: RAM only),
    /// e.g. a record file of the boot stick's `SOVLOGS` partition.
    pub storage: Option<String>,
}

/// `(ISO 8601, folder stamp)` for `secs` since the Unix epoch, in UTC:
/// `("2026-12-15T04:30:00Z", "20261215T043000Z")`.
pub fn utc(secs: u64) -> (String, String) {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let (h, m, s) = (rem / 3600, rem % 3600 / 60, rem % 60);
    // Howard Hinnant's civil_from_days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let mo = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(mo <= 2);
    (format!("{y:04}-{mo:02}-{d:02}T{h:02}:{m:02}:{s:02}Z"), format!("{y:04}{mo:02}{d:02}T{h:02}{m:02}{s:02}Z"))
}

/// The bundle's folder name for a [`utc`] stamp.
pub fn folder(stamp: &str) -> String {
    format!("hw-probe-{stamp}-{COLLECTOR}")
}

fn trimmed(src: &dyn Source, path: &str) -> Option<String> {
    src.read(path).map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

/// `system.txt` (`board` and `bios` are `-` without DMI).
pub fn system_txt(src: &dyn Source) -> String {
    let cpuinfo = src.read("/proc/cpuinfo").unwrap_or_default();
    let field = |key: &str| {
        cpuinfo.lines().find_map(|l| {
            let (k, v) = l.split_once(':')?;
            (k.trim() == key).then(|| v.trim().to_string())
        })
    };
    let threads = cpuinfo.lines().filter(|l| l.split(':').next().is_some_and(|k| k.trim() == "processor")).count();
    let dmi = |a: &str, b: &str| {
        let parts: Vec<String> =
            [a, b].iter().filter_map(|f| trimmed(src, &format!("/sys/class/dmi/id/{f}"))).collect();
        if parts.is_empty() { "-".to_string() } else { parts.join(" ") }
    };
    let os = src
        .read("/etc/os-release")
        .and_then(|t| t.lines().find_map(|l| l.strip_prefix("PRETTY_NAME=").map(|v| v.trim_matches('"').to_string())))
        .unwrap_or_else(|| "Sovereign OS".into());
    let rows = [
        ("cpu", field("model name").unwrap_or_else(|| "-".into())),
        ("cpu_cores", field("cpu cores").unwrap_or_else(|| "-".into())),
        ("cpu_threads", if threads == 0 { "-".into() } else { threads.to_string() }),
        ("board", dmi("board_vendor", "board_name")),
        ("bios", dmi("bios_vendor", "bios_version")),
        ("os", os),
    ];
    rows.iter().map(|(k, v)| format!("{k:<14}{v}\n")).collect()
}

/// `pci/devices.txt`: every PCI function, in the Linux collector's columns.
/// Service = the Aetherion network driver of a function whose NIC
/// `NIC_INFO` lists, else `-` (Aetherion lists no driver per function).
pub fn pci_devices(src: &dyn Source, nics: &[Nic]) -> String {
    let base = "/sys/bus/pci/devices";
    let row = |c: [&str; 6]| format!("{:<10} {:<9} {:<3} {:<6} {:<14} {}\n", c[0], c[1], c[2], c[3], c[4], c[5]);
    let mut out = row(["Id", "Subsys", "Rev", "Class", "Location", "Service"]);
    for addr in src.list(base).unwrap_or_default() {
        let at = |f: &str| {
            trimmed(src, &format!("{base}/{addr}/{f}")).map(|s| s.trim_start_matches("0x").to_ascii_lowercase())
        };
        let (Some(vendor), Some(device)) = (at("vendor"), at("device")) else { continue };
        let subsys = at("subsystem_device").zip(at("subsystem_vendor")).map_or("-".into(), |(d, v)| format!("{d}{v}"));
        let rev = at("revision").map_or_else(|| "-".to_string(), |r| format!("{r:0>2}"));
        let class = at("class").map_or_else(|| "-".to_string(), |c| format!("{c:0>6}").chars().take(4).collect());
        let service = KERNEL_NIC_IDS
            .iter()
            .find(|(v, d, drv)| *v == vendor && *d == device && nics.iter().any(|n| n.driver == *drv))
            .map_or("-", |(_, _, drv)| *drv);
        out += &row([&format!("{vendor}-{device}"), &subsys, &rev, &class, &addr, service]);
    }
    out
}

/// `log/kernel-match.txt`: the lines of `log` naming one of [`KERNEL_MATCH`].
pub fn kernel_match(log: &str) -> String {
    log.lines()
        .filter(|l| {
            let l = l.to_ascii_lowercase();
            KERNEL_MATCH.iter().any(|w| l.contains(w))
        })
        .map(|l| format!("{l}\n"))
        .collect()
}

fn sha256_hex(b: &[u8]) -> String {
    Sha256::digest(b).iter().map(|x| format!("{x:02x}")).collect()
}

/// Every file of the bundle (paths relative to its folder), `MANIFEST.txt`
/// last. `utc` is the ISO time of the collection.
pub fn files(src: &dyn Source, nics: &[Nic], extra: &Extra, utc: &str) -> Vec<(String, Vec<u8>)> {
    let mut out: Vec<(String, Vec<u8>)> = vec![
        ("system.txt".into(), system_txt(src).into_bytes()),
        ("pci/devices.txt".into(), pci_devices(src, nics).into_bytes()),
    ];
    let mut notes = Vec::new();
    if trimmed(src, "/sys/class/dmi/id/board_vendor").is_none() {
        notes.push("system.txt: board and bios are - (Aetherion exposes no DMI to Ring 3)".to_string());
    }
    notes.push(
        "pci/devices.txt: Service names the Aetherion driver only for a NIC that NIC_INFO lists; every other \
         function shows - (Aetherion lists no driver per PCI function)"
            .into(),
    );
    match &extra.acpi_listed {
        None => notes.push("acpi/: Aetherion exposes no ACPI tables to Ring 3 (no /sys/firmware/acpi/tables)".into()),
        Some(listed) => {
            out.push(("acpi/tables.txt".into(), listed.iter().map(|s| format!("{s}\n")).collect::<String>().into()));
            for sig in ACPI_TABLES {
                match extra.acpi.iter().find(|(s, _)| s == sig) {
                    Some((_, bytes)) => out.push((format!("acpi/{sig}.bin"), bytes.clone())),
                    None if listed.iter().any(|s| s == sig) => notes.push(format!("acpi/{sig}.bin: not readable")),
                    None => notes.push(format!("acpi/{sig}.bin: not present on this machine")),
                }
            }
        }
    }
    match &extra.kernel_log {
        Some(log) => {
            out.push(("log/kernel.txt".into(), super::redact_macs(log).into_bytes()));
            out.push(("log/kernel-match.txt".into(), super::redact_macs(&kernel_match(log)).into_bytes()));
        }
        None => notes.push(
            "log/kernel.txt, log/kernel-match.txt: the kernel log was not readable (/dev/kmsg needs Aetherion \
             v4.2.0 and the kernel-log capability, which init gives the flight recorder alone; PUI-23, \
             ZeroAetherion/Aetherion#24)"
                .into(),
        ),
    }
    match &extra.inventory {
        Some(inv) => out.push(("inventory.txt".into(), super::redact_macs(inv).into_bytes())),
        None => notes.push(if extra.kernel_log.is_some() {
            "inventory.txt: Aetherion prints its inventory screen only after /sbin/init ends, so Ring 3 never \
             sees it; its boot-log lines (each RTL8125's bring-up: line among them) are in log/kernel.txt"
                .into()
        } else {
            "inventory.txt: Aetherion prints its inventory screen only after /sbin/init ends, so Ring 3 never \
             sees it"
                .into()
        }),
    }
    notes.push("Sovereign OS policy: no MAC address in this bundle".into());
    notes.push(match &extra.storage {
        Some(at) => format!("written on the RAM root ({}) and to {at}", super::DIR),
        None => format!("written on the RAM root ({}) only", super::DIR),
    });

    let elevated = src
        .read("/proc/self/status")
        .and_then(|t| t.lines().find_map(|l| l.strip_prefix("Uid:").map(|v| v.split_whitespace().next() == Some("0"))))
        .unwrap_or(false);
    let kernel = trimmed(src, "/sys/kernel/osrelease")
        .or_else(|| trimmed(src, "/proc/sys/kernel/osrelease"))
        .unwrap_or_else(|| "-".into());
    out.sort_by(|a, b| a.0.cmp(&b.0));
    let mut m = format!(
        "schema = {SCHEMA}\ncollector = {COLLECTOR}\nutc = {utc}\nelevated = {}\nkernel = {kernel}\n",
        if elevated { "True" } else { "False" }
    );
    for n in notes {
        m += &format!("note = {n}\n");
    }
    for (path, bytes) in &out {
        m += &format!("file = {} {} {path}\n", sha256_hex(bytes), bytes.len());
    }
    out.push(("MANIFEST.txt".into(), m.into_bytes()));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::probe::Fake;

    fn machine() -> Fake {
        let mut f = Fake::default();
        f.file(
            "/proc/cpuinfo",
            "processor\t: 0\nmodel name\t: AMD Ryzen 7 9800X3D 8-Core Processor\ncpu cores\t: 8\n\n\
             processor\t: 1\nmodel name\t: AMD Ryzen 7 9800X3D 8-Core Processor\ncpu cores\t: 8\n",
        )
        .file("/etc/os-release", "NAME=\"Sovereign OS\"\nPRETTY_NAME=\"Sovereign OS 0.4.0 (Phase 4)\"\n")
        .file("/sys/kernel/osrelease", "6.6.0-aetherion\n")
        .file("/proc/self/status", "Name:\tx\nUid:\t0\t0\t0\t0\n");
        for (addr, v, d, sv, sd, rev, class) in [
            ("0000:00:14.0", "0x1022", "0x790b", "0x1458", "0x5001", "0x71", "0x0c0500"),
            ("0000:07:00.0", "0x10ec", "0x8125", "0x1458", "0xe000", "0x0c", "0x020000"),
        ] {
            let p = format!("/sys/bus/pci/devices/{addr}");
            f.file(&format!("{p}/vendor"), v)
                .file(&format!("{p}/device"), d)
                .file(&format!("{p}/subsystem_vendor"), sv)
                .file(&format!("{p}/subsystem_device"), sd)
                .file(&format!("{p}/revision"), rev)
                .file(&format!("{p}/class"), class);
        }
        f
    }

    fn rtl() -> Nic {
        Nic { index: 0, driver: "rtl8125".into(), link_up: false, speed_mbps: 0, mtu: 1500, raw_open: true }
    }

    #[test]
    fn utc_times() {
        assert_eq!(utc(0), ("1970-01-01T00:00:00Z".into(), "19700101T000000Z".into()));
        // 2026-12-15T04:30:05Z
        assert_eq!(utc(1_797_309_005).0, "2026-12-15T04:30:05Z");
        assert_eq!(utc(951_782_400).0, "2000-02-29T00:00:00Z");
        assert_eq!(folder("20261215T043005Z"), "hw-probe-20261215T043005Z-aetherion");
    }

    #[test]
    fn system_txt_matches_the_linux_collector() {
        let s = system_txt(&machine());
        assert_eq!(
            s,
            "cpu           AMD Ryzen 7 9800X3D 8-Core Processor\n\
             cpu_cores     8\n\
             cpu_threads   2\n\
             board         -\n\
             bios          -\n\
             os            Sovereign OS 0.4.0 (Phase 4)\n"
        );
    }

    #[test]
    fn pci_devices_match_the_linux_collector() {
        let t = pci_devices(&machine(), &[rtl()]);
        let lines: Vec<&str> = t.lines().collect();
        assert_eq!(lines[0], "Id         Subsys    Rev Class  Location       Service");
        assert_eq!(lines[1], "1022-790b  50011458  71  0c05   0000:00:14.0   -");
        assert_eq!(lines[2], "10ec-8125  e0001458  0c  0200   0000:07:00.0   rtl8125");
        // Not attached: no NIC_INFO entry, no service.
        assert!(pci_devices(&machine(), &[]).lines().nth(2).is_some_and(|l| l.ends_with(" -")));
    }

    #[test]
    fn the_manifest_closes_the_bundle() {
        let files = files(&machine(), &[rtl()], &Extra::default(), "2026-12-15T04:30:05Z");
        let (name, manifest) = files.last().expect("a manifest");
        assert_eq!(name, "MANIFEST.txt");
        let m = String::from_utf8(manifest.clone()).expect("UTF-8");
        let mut lines = m.lines();
        assert_eq!(lines.next(), Some("schema = aetherion-hw-probe/1"));
        assert_eq!(lines.next(), Some("collector = aetherion"));
        assert_eq!(lines.next(), Some("utc = 2026-12-15T04:30:05Z"));
        assert_eq!(lines.next(), Some("elevated = True"));
        assert_eq!(lines.next(), Some("kernel = 6.6.0-aetherion"));
        // Every gap is a note (without the kernel log: a kernel before v4.2.0).
        for gap in ["acpi/:", "log/kernel.txt", "inventory.txt", "no MAC", "RAM root", "board and bios"] {
            assert!(m.lines().any(|l| l.starts_with("note = ") && l.contains(gap)), "{gap}: {m}");
        }
        // One sorted file line per other file, with its hash and size.
        let entries: Vec<&str> = m.lines().filter_map(|l| l.strip_prefix("file = ")).collect();
        let paths: Vec<&str> = entries.iter().filter_map(|e| e.split(' ').nth(2)).collect();
        assert_eq!(paths, ["pci/devices.txt", "system.txt"]);
        for (e, (path, bytes)) in entries.iter().zip(files.iter()) {
            assert_eq!(*e, format!("{} {} {path}", sha256_hex(bytes), bytes.len()));
        }
        assert!(!m.contains('\r'));
    }

    #[test]
    fn the_kernel_log_without_the_inventory_screen() {
        let extra = Extra { kernel_log: Some("  aetherion   v4.2.0 (0562f4829d52)\n".into()), ..Extra::default() };
        let files = files(&machine(), &[rtl()], &extra, "2026-12-16T04:30:05Z");
        let m = String::from_utf8_lossy(&files.last().expect("a manifest").1).into_owned();
        assert!(files.iter().any(|(p, _)| p == "log/kernel.txt"));
        assert!(!m.contains("note = log/kernel.txt"), "{m}");
        assert!(m.contains("note = inventory.txt: Aetherion prints its inventory screen only after /sbin/init ends"));
        assert!(m.contains("are in log/kernel.txt\n"), "{m}");
        assert!(!m.contains("PUI-23"), "{m}");
    }

    #[test]
    fn tables_and_logs_when_the_kernel_offers_them() {
        let extra = Extra {
            acpi_listed: Some(vec!["APIC".into(), "IVRS".into(), "MSDM".into()]),
            acpi: vec![("IVRS".into(), b"IVRS....".to_vec()), ("APIC".into(), b"APIC".to_vec())],
            kernel_log: Some(
                "net 0000:07:00.0 rtl8125 RTL8125D aa:bb:cc:dd:ee:ff up\n\
                 net 0000:07:00.0 bring-up: oob 1; irq 40; rx 0 tx 3 bad 0 refused 0\n\
                 usb: keyboard\nAMD-Vi: IVHD 00:00.2\n"
                    .into(),
            ),
            inventory: Some("ethernet rtl8125 bring-up: link down\n".into()),
            storage: Some("the boot stick's SOVLOGS RECORD02.LOG (sovereign-flight-slot/1, boot 3)".into()),
        };
        let files = files(&machine(), &[rtl()], &extra, "2026-12-15T04:30:05Z");
        let get = |p: &str| files.iter().find(|(n, _)| n == p).map(|(_, b)| String::from_utf8_lossy(b).into_owned());
        assert_eq!(get("acpi/IVRS.bin").as_deref(), Some("IVRS...."));
        assert!(get("acpi/MSDM.bin").is_none(), "never the product key table");
        assert_eq!(get("acpi/tables.txt").as_deref(), Some("APIC\nIVRS\nMSDM\n"));
        let m = get("MANIFEST.txt").unwrap_or_default();
        assert!(m.contains("note = acpi/DMAR.bin: not present on this machine"), "{m}");
        assert!(
            m.contains(
                "note = written on the RAM root (/var/log/sovereign/flight) and to the boot stick's SOVLOGS \
                 RECORD02.LOG (sovereign-flight-slot/1, boot 3)\n"
            ),
            "{m}"
        );
        assert!(m.contains("note = Sovereign OS policy: no MAC address in this bundle\n"), "{m}");
        let k = get("log/kernel-match.txt").unwrap_or_default();
        // The attach line (`rtl8125`), the diagnostic line (`bring-up`, no
        // driver word) and AMD-Vi (any case); not the keyboard.
        assert_eq!(
            k,
            "net 0000:07:00.0 rtl8125 RTL8125D [mac] up\n\
             net 0000:07:00.0 bring-up: oob 1; irq 40; rx 0 tx 3 bad 0 refused 0\n\
             AMD-Vi: IVHD 00:00.2\n"
        );
        assert!(!get("log/kernel.txt").unwrap_or_default().contains("aa:bb"));
        assert!(get("inventory.txt").is_some_and(|i| i.contains("bring-up:")));
    }
}
