// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! The kernel's record log as the flight recorder keeps it (Aetherion v4.2,
//! `/dev/kmsg`, capability kind 13, PUI-23 / ZeroAetherion/Aetherion#24).
//!
//! `/dev/kmsg` yields one record per `read`, in Linux's format
//! (`PRIORITY,SEQ,USEC,FLAGS;TEXT`, bytes outside printable ASCII escaped as
//! `\xNN`): the console's lines, cut by the kernel, colour escapes removed.
//! That is the whole console: after the kernel starts `/sbin/init`
//! ([`BOOT_END`]), Ring 3's console output is in it too, and every record
//! has level 6 (0 during a panic), so nothing tells a kernel line from a
//! program's. [`Facts`] are therefore read from the boot section alone,
//! which only the kernel writes.
//! [`parse`] reads one; [`KernelLog`] keeps the boot's first records whole
//! and a window of the latest ones, and [`Facts`] reads from them what a
//! bare-metal run must show: the release, PCR 8, the Ring-3 protections
//! (SMEP, SMAP, UMIP), the IOMMU and its interrupt remapping, and the NVMe
//! controllers (serial numbers removed).
//!
//! No I/O here: the recorder reads the device and hands each record in.

use std::collections::VecDeque;
use std::fmt::Write as _;

use serde::Serialize;

/// Where Aetherion serves the kernel's record log.
pub const DEVICE: &str = "/dev/kmsg";
/// The first records of the boot kept whole (bytes of text).
pub const HEAD_BYTES: usize = 96 * 1024;
/// The latest records kept after those (bytes of text).
pub const TAIL_BYTES: usize = 48 * 1024;
/// The kernel's line that ends its boot section (`  linux       /sbin/init
/// started as pid 1`): from here on Ring 3 writes to the console too.
pub const BOOT_END: &str = "/sbin/init started as pid";
/// Records at or below this level (Linux's `KERN_WARNING`) are warnings.
pub const WARNING_LEVEL: u8 = 4;
/// At most this many warnings are listed.
pub const WARNINGS_LISTED: usize = 20;

/// One kernel record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Record {
    /// Its sequence number.
    pub seq: u64,
    /// Microseconds since boot.
    pub usec: u64,
    /// Its level (0 = emergency .. 7 = debug).
    pub level: u8,
    /// Its text (one console line).
    pub text: String,
}

/// One record as `/dev/kmsg` gives it (Linux's format; continuation lines,
/// which Linux uses for device properties, are ignored). `None` for
/// anything else.
pub fn parse(raw: &[u8]) -> Option<Record> {
    let raw = std::str::from_utf8(raw).ok()?;
    let first = raw.split('\n').next()?;
    let (head, text) = first.split_once(';')?;
    let mut f = head.split(',');
    let pri: u32 = f.next()?.parse().ok()?;
    let seq: u64 = f.next()?.parse().ok()?;
    let usec: u64 = f.next()?.parse().ok()?;
    f.next()?; // flags
    Some(Record { seq, usec, level: (pri & 7) as u8, text: unescape(text) })
}

/// `\xNN` escapes back to their bytes (invalid UTF-8 replaced).
fn unescape(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\\'
            && b.get(i + 1) == Some(&b'x')
            && let Some(v) = s.get(i + 2..i + 4).and_then(|h| u8::from_str_radix(h, 16).ok())
        {
            out.push(v);
            i += 4;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The records of this boot the recorder holds.
#[derive(Debug, Default, Clone)]
pub struct KernelLog {
    head: Vec<Record>,
    head_bytes: usize,
    tail: VecDeque<Record>,
    tail_bytes: usize,
    /// Records the recorder let go between the head and the tail.
    skipped: u64,
    /// Times the kernel dropped records before the recorder read them
    /// (`EPIPE`).
    pub dropped: u64,
    /// Records taken in.
    pub total: u64,
    facts: Facts,
}

impl KernelLog {
    /// An empty log.
    pub fn new() -> Self {
        Self::default()
    }

    /// Take `r` in.
    pub fn push(&mut self, r: Record) {
        self.total += 1;
        self.facts.observe(&r);
        let n = r.text.len() + 1;
        if self.tail.is_empty() && self.head_bytes + n <= HEAD_BYTES {
            self.head_bytes += n;
            self.head.push(r);
            return;
        }
        self.tail_bytes += n;
        self.tail.push_back(r);
        while self.tail_bytes > TAIL_BYTES
            && let Some(old) = self.tail.pop_front()
        {
            self.tail_bytes -= old.text.len() + 1;
            self.skipped += 1;
        }
    }

    /// The kernel dropped records under the reader.
    pub fn note_dropped(&mut self) {
        self.dropped += 1;
    }

    /// Records held.
    pub fn records(&self) -> impl Iterator<Item = &Record> {
        self.head.iter().chain(self.tail.iter())
    }

    /// What the records say.
    pub fn facts(&self) -> &Facts {
        &self.facts
    }

    /// The records as `dmesg` prints them (`[SECONDS.MICROS] TEXT`), with
    /// a line where records were let go.
    pub fn text(&self) -> String {
        let mut out = String::new();
        let line = |out: &mut String, r: &Record| {
            let _ = writeln!(out, "[{:5}.{:06}] {}", r.usec / 1_000_000, r.usec % 1_000_000, clean(&r.text));
        };
        self.head.iter().for_each(|r| line(&mut out, r));
        if self.skipped > 0 {
            let _ = writeln!(out, "[... {} records not kept by the flight recorder ...]", self.skipped);
        }
        self.tail.iter().for_each(|r| line(&mut out, r));
        out
    }

    /// The lines naming `needle` (case-insensitive), e.g. a PCI address.
    pub fn lines_naming(&self, needle: &str) -> Vec<String> {
        let n = needle.to_ascii_lowercase();
        self.records().filter(|r| r.text.to_ascii_lowercase().contains(&n)).map(|r| clean(r.text.trim())).collect()
    }
}

/// What a boot's kernel records say about the machine.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize)]
pub struct Facts {
    /// `v4.2.0 (0562f4829d52)`.
    pub release: Option<String>,
    /// PCR 8 as the kernel logs it: the first 8 hex digits.
    pub pcr8: Option<String>,
    /// Where the PCRs live (`software bank (no TPM)`, or the TPM's).
    pub pcrs: Option<String>,
    /// SMEP, SMAP and UMIP as the `ring 3` line reports them (`on`/`off`).
    pub smep: Option<String>,
    /// See [`Facts::smep`].
    pub smap: Option<String>,
    /// See [`Facts::smep`]: CR4.UMIP (Ring-3 SGDT/SIDT/SLDT/SMSW/STR fault).
    pub umip: Option<String>,
    /// The `iommu` lines.
    pub iommu: Vec<String>,
    /// Each IOMMU unit's interrupt remapping (`on`, or `off (why)`).
    pub interrupt_remapping: Vec<String>,
    /// The `nvme` lines, serial numbers removed.
    pub nvme: Vec<String>,
    /// Warnings and worse (level <= 4), at most [`WARNINGS_LISTED`].
    pub warnings: Vec<String>,
    /// How many warnings there were in all.
    pub warning_count: u64,
    /// The kernel's boot section was read to its end ([`BOOT_END`]).
    pub boot_complete: bool,
    /// Records in the boot section.
    pub boot_records: u64,
    #[serde(skip)]
    tag: String,
}

/// A console line's tag (`attest`, `ring 3`, `iommu`, ...): the inventory
/// column, two spaces in and 12 wide; continuation lines keep the last one.
fn tag(text: &str) -> Option<&str> {
    let rest = text.strip_prefix("  ")?;
    if rest.starts_with(' ') || rest.len() <= 12 || !rest.is_char_boundary(12) {
        return None;
    }
    let (t, after) = rest.split_at(12);
    (after.starts_with(|c: char| c != ' ') || t.ends_with(' ')).then(|| t.trim()).filter(|t| !t.is_empty())
}

/// The word after `key ` in `line` (`UMIP on` -> `on`).
fn word_after(line: &str, key: &str) -> Option<String> {
    let at = line.find(key)? + key.len();
    let w: String = line[at..].trim_start().chars().take_while(|c| c.is_ascii_alphanumeric()).collect();
    (!w.is_empty()).then_some(w)
}

/// The clause of `line` from `key` to the next `, ` or `; ` outside
/// parentheses (or the end).
fn clause(line: &str, key: &str) -> Option<String> {
    let start = line.find(key)?;
    let s = &line[start..];
    let mut depth = 0i32;
    let mut end = s.len();
    for (i, c) in s.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            ',' | ';' if depth <= 0 && s[i + 1..].starts_with(' ') => {
                end = i;
                break;
            }
            _ => {}
        }
    }
    Some(s[..end].trim().to_string())
}

/// `line` as the record may hold it: no drive serial number, no MAC
/// address.
pub fn clean(line: &str) -> String {
    super::redact_macs(&without_serials(line))
}

/// `line` without drive serial numbers (`sn 'X'` -> `sn [removed]`).
pub fn without_serials(line: &str) -> String {
    let mut out = String::new();
    let mut rest = line;
    while let Some(at) = rest.find("sn '") {
        out.push_str(&rest[..at]);
        out.push_str("sn [removed]");
        let after = &rest[at + 4..];
        rest = after.find('\'').map_or("", |q| &after[q + 1..]);
    }
    out.push_str(rest);
    out
}

impl Facts {
    fn observe(&mut self, r: &Record) {
        if r.level <= WARNING_LEVEL {
            self.warning_count += 1;
            if self.warnings.len() < WARNINGS_LISTED {
                self.warnings.push(clean(r.text.trim()));
            }
        }
        // After the boot section a line may be any program's.
        if self.boot_complete {
            return;
        }
        self.boot_records += 1;
        let text = r.text.as_str();
        // The line without its tag column.
        let mut entry = text.trim();
        if let Some(t) = tag(text) {
            self.tag = t.to_string();
            entry = text[14..].trim();
        } else if !text.starts_with("    ") {
            self.tag.clear();
        }
        let body = text.trim();
        if body.contains(BOOT_END) {
            self.boot_complete = true;
        }
        match self.tag.as_str() {
            "aetherion" if self.release.is_none() => {
                self.release = body.strip_prefix("aetherion").map(|v| v.trim().to_string());
            }
            "attest" => {
                if let Some(at) = body.find("-> PCR 8 ") {
                    let hex: String = body[at + 9..].chars().take_while(char::is_ascii_hexdigit).collect();
                    if !hex.is_empty() {
                        self.pcr8 = Some(hex);
                    }
                }
                if let Some(at) = body.find("PCRs: ") {
                    let v = &body[at + 6..];
                    self.pcrs = Some(v.split(';').next().unwrap_or(v).trim().to_string());
                }
            }
            "iommu" => self.iommu.push(entry.to_string()),
            "nvme" => self.nvme.push(clean(entry)),
            _ => {}
        }
        if body.contains("UMIP ") {
            self.smep = word_after(body, "SMEP").or(self.smep.take());
            self.smap = word_after(body, "SMAP").or(self.smap.take());
            self.umip = word_after(body, "UMIP").or(self.umip.take());
        }
        if let Some(c) = clause(body, "interrupt remapping ") {
            self.interrupt_remapping.push(c.trim_start_matches("interrupt remapping ").to_string());
        }
    }

    /// One line per fact, for the Markdown record.
    pub fn lines(&self) -> Vec<String> {
        let or = |v: &Option<String>| v.clone().unwrap_or_else(|| "not in the log".into());
        let mut l = vec![
            format!("release: {}", or(&self.release)),
            format!("PCR 8: {}", self.pcr8.as_ref().map_or_else(|| "not in the log".into(), |p| format!("{p}.."))),
            format!("PCRs: {}", or(&self.pcrs)),
            format!("Ring 3: SMEP {}, SMAP {}, UMIP {}", or(&self.smep), or(&self.smap), or(&self.umip)),
        ];
        if self.iommu.is_empty() {
            l.push("iommu: no iommu line in the log".into());
        }
        l.extend(self.iommu.iter().map(|i| format!("iommu: {i}")));
        l.extend(self.interrupt_remapping.iter().map(|i| format!("interrupt remapping: {i}")));
        if self.nvme.is_empty() {
            l.push("nvme: no nvme line in the log".into());
        }
        l.extend(self.nvme.iter().map(|n| format!("nvme: {n}")));
        l.push(format!("warnings: {}", self.warning_count));
        l.push(if self.boot_complete {
            format!("boot section: {} kernel records up to /sbin/init (facts read from these alone)", self.boot_records)
        } else {
            format!("boot section: {} records, its end (/sbin/init) not seen", self.boot_records)
        });
        l
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The console lines of an Aetherion boot under AMD-Vi with a foreign
    /// NVMe drive (as QEMU logs them), as records.
    const BOOT: &[&str] = &[
        "Aetherion Framekernel: Ring 0 Online",
        "  aetherion   v4.2.0 (0562f4829d52)",
        "  iommu       IOMMU: AMD-Vi default-deny on 1 unit(s)",
        "              unit 0xfed80000 segment 0 (all devices): enforcing, efr 0x29d3, interrupt remapping off (no I/O APIC in the IVRS)",
        "  ring 3      SYSCALL/SYSRET on 4/4 CPUs (STAR 0x13000800000000, FMASK 0x57700); SMEP on, SMAP on, UMIP on; RSP0 per CPU",
        "  attest      PCRs: software bank (no TPM); machine key: per boot (no persistent TPM NV); kernel image 3748 KiB -> PCR 8 4714e3a0..; 8 events in 11 ms",
        "              security: iommu amd-vi (enforcing), kernel W^X 7508 leaves / 0 violations",
        "  nvme        0000:00:05.0 'QEMU NVMe Ctrl' sn 'foreign0' fw '10.2.1' NVMe 1.4; IOMMU domain 2, bus mastering on",
        "              no AetherionFS volume: detached, never written",
        "  net         0000:00:04.0 virtio-net 52:54:00:12:34:56 = 10.77.0.1: IOMMU domain 2",
    ];

    fn raw(i: usize, level: u8, text: &str) -> Vec<u8> {
        format!("{},{i},{},-;{text}\n", 8 + u32::from(level), i * 1000).into_bytes()
    }

    fn log() -> KernelLog {
        let mut k = KernelLog::new();
        for (i, t) in BOOT.iter().enumerate() {
            k.push(parse(&raw(i, 6, t)).expect("a record"));
        }
        k
    }

    #[test]
    fn records_parse_as_linux_writes_them() {
        let r = parse(b"6,17,2500123,-;  usb         ok\\x0a\\xe2\\x9c\\x94\n SUBSYSTEM=usb\n").expect("a record");
        assert_eq!((r.seq, r.usec, r.level), (17, 2_500_123, 6));
        assert_eq!(r.text, "  usb         ok\n✔");
        assert_eq!(parse(b"3,1,0,c;x").map(|r| r.level), Some(3));
        assert_eq!(parse(b"\\x41 no header"), None);
        assert_eq!(parse(b"a,1,0,-;x"), None);
        assert_eq!(parse(b"6,1,0;x"), None);
        assert_eq!(unescape("\\xZZ \\x4"), "\\xZZ \\x4");
    }

    #[test]
    fn facts_of_a_boot() {
        let f = log().facts().clone();
        assert_eq!(f.release.as_deref(), Some("v4.2.0 (0562f4829d52)"));
        assert_eq!(f.pcr8.as_deref(), Some("4714e3a0"));
        assert_eq!(f.pcrs.as_deref(), Some("software bank (no TPM)"));
        assert_eq!((f.smep.as_deref(), f.smap.as_deref(), f.umip.as_deref()), (Some("on"), Some("on"), Some("on")));
        assert_eq!(f.iommu.len(), 2, "{:?}", f.iommu);
        assert_eq!(f.iommu[0], "IOMMU: AMD-Vi default-deny on 1 unit(s)");
        assert!(f.iommu[1].starts_with("unit 0xfed80000") && f.iommu[1].contains("enforcing"));
        assert!(f.nvme[0].starts_with("0000:00:05.0 'QEMU NVMe Ctrl'"), "{:?}", f.nvme);
        assert_eq!(f.interrupt_remapping, ["off (no I/O APIC in the IVRS)"]);
        assert_eq!(f.nvme.len(), 2);
        assert!(f.nvme[0].contains("sn [removed] fw '10.2.1'") && !f.nvme[0].contains("foreign0"), "{:?}", f.nvme);
        assert_eq!(f.warning_count, 0);
        let lines = f.lines().join("\n");
        assert!(lines.contains("PCR 8: 4714e3a0..") && lines.contains("UMIP on") && !lines.contains("foreign0"));
    }

    #[test]
    fn only_the_boot_section_gives_facts() {
        let mut k = log();
        k.push(parse(b"6,20,9,-;  linux       /sbin/init started as pid 1").expect("a record"));
        // A program printing lines that look like the kernel's.
        for t in [
            "raphael-flight-angel: kernel log: interrupt remapping off (x), UMIP off",
            "  attest      kernel image 1 KiB -> PCR 8 deadbeef..",
            "  iommu       IOMMU: none",
        ] {
            k.push(Record { seq: 21, usec: 10, level: 6, text: t.into() });
        }
        let f = k.facts();
        assert!(f.boot_complete);
        assert_eq!(f.boot_records, BOOT.len() as u64 + 1);
        assert_eq!(f.pcr8.as_deref(), Some("4714e3a0"));
        assert_eq!(f.umip.as_deref(), Some("on"));
        assert_eq!(f.interrupt_remapping.len(), 1);
        assert_eq!(f.iommu.len(), 2);
        assert_eq!(k.records().count(), BOOT.len() + 4, "the console's lines are all kept");
        // A panic (level 0) is a warning wherever it comes.
        k.push(Record { seq: 30, usec: 11, level: 0, text: "KERNEL PANIC at x".into() });
        assert_eq!(k.facts().warning_count, 1);
    }

    #[test]
    fn warnings_and_naming() {
        let mut k = log();
        k.push(parse(b"4,99,5,-;  net         0000:07:00.0 rtl8125: not attached (timeout)").expect("a record"));
        assert_eq!(k.facts().warning_count, 1);
        assert_eq!(k.lines_naming("0000:07:00.0"), ["net         0000:07:00.0 rtl8125: not attached (timeout)"]);
        assert!(k.text().starts_with("[    0.000000] Aetherion Framekernel: Ring 0 Online\n"));
    }

    #[test]
    fn the_head_stays_and_the_tail_rolls() {
        let mut k = KernelLog::new();
        let line = "x".repeat(1023);
        let n = (HEAD_BYTES + 3 * TAIL_BYTES) / 1024;
        for i in 0..n {
            k.push(Record { seq: i as u64, usec: 0, level: 6, text: line.clone() });
        }
        assert_eq!(k.total, n as u64);
        let held: Vec<u64> = k.records().map(|r| r.seq).collect();
        assert_eq!(held[0], 0);
        assert_eq!(*held.last().expect("records"), n as u64 - 1);
        assert_eq!(k.records().count(), HEAD_BYTES / 1024 + TAIL_BYTES / 1024);
        assert!(k.text().contains(&format!("[... {} records not kept", 2 * TAIL_BYTES / 1024)));
        assert!(k.text().len() < HEAD_BYTES + TAIL_BYTES + 32 * 1024);
    }

    #[test]
    fn serials_are_removed() {
        assert_eq!(without_serials("a sn 'X1' b sn 'Y' c"), "a sn [removed] b sn [removed] c");
        assert_eq!(without_serials("sn 'unterminated"), "sn [removed]");
        assert_eq!(without_serials("no serial"), "no serial");
        let mut k = log();
        k.push(parse(b"4,50,9,-;  net         0000:00:04.0 52:54:00:12:34:56 down sn 'S1'").expect("a record"));
        let all = format!("{}{:?}{:?}", k.text(), k.lines_naming("0000:00:04.0"), k.facts());
        assert!(!all.contains("52:54:00") && !all.contains("foreign0") && !all.contains("S1'"), "{all}");
        assert!(k.text().contains("sn [removed] fw '10.2.1'"));
    }
}
