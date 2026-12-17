// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! `/bin/raphael-flight-angel`: Raphael's dev-only flight recorder
//! (`sovereign_ai::flight`). Only `cargo xtask usb-image --dev-probe`
//! (or `cargo xtask qemu --dev-probe`) puts it and its manifest
//! (`/etc/angels/raphael-flight.angel`) on an image; release images never
//! carry it, and `cargo xtask check` keeps it that way.
//!
//! As an Angel (no arguments) it samples the network bring-up every
//! second for the first two minutes of uptime, then every 15 s, and
//! rewrites `/var/log/sovereign/flight/boot-latest.{json,md}` whenever
//! something changed (at least every 30 s), each file written whole and
//! renamed into place. Beside them it keeps Aetherion's hardware-probe
//! bundle of this boot, `hw-probe-<UTC>-aetherion/` (`aetherion-hw-probe/1`,
//! [`flight::bundle`]), so the boot diffs against the Windows and Linux
//! bundles of the same machine. `--once DIR` takes one sample and writes
//! all of it into `DIR`.
//!
//! On a stick made with `--dev-probe` (Aetherion v4.1 serves its `SOVLOGS`
//! record files as `/dev/aetherion-logs/RECORDnn.LOG`) each boot's record
//! also goes to one record file, overwritten in place ([`flight::slot`]:
//! `boot-latest.md`, the bundle with its `MANIFEST.txt`, `boot-latest.json`),
//! when it changes and at least every 5 minutes, so it survives power-off;
//! the stick keeps the last eight boots.
//!
//! On Aetherion v4.2 it also reads the kernel's record log (`/dev/kmsg`,
//! `KernelLog`, which init gives no other program), from the oldest record
//! the kernel keeps on: the record's `## Kernel` section (PCR 8 checked
//! against the kernel the image was built with, which the dev marker names;
//! SMEP/SMAP/UMIP; the IOMMU and its interrupt remapping; NVMe; warnings)
//! and the bundle's `log/kernel.txt`.
//!
//! It keeps only the volume (to write its files), READ on
//! `/dev/aetherion-net` (to list the NICs), READ | WRITE on the record
//! files (`Logs`) and READ on the kernel log (`KernelLog`); its child scope
//! is empty. It sends nothing anywhere.
#![forbid(unsafe_code)]

use std::fs::OpenOptions;
use std::io::{ErrorKind, Read as _};
use std::os::unix::fs::{FileExt as _, OpenOptionsExt as _};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::mpsc;
use std::time::{Duration, Instant};
use std::{fs, thread};

use sovereign_ai::flight::bundle::{self, Extra};
use sovereign_ai::flight::{self, Angel, Nic, Recorder, Sample, kmsg, slot};
use sovereign_ai::probe::{self, Live};
use sovereign_sdk::caps::{self, Kind};

const NAME: &str = "raphael-flight-angel";
/// Fast sampling until this uptime.
const FAST_UNTIL_MS: u64 = 120_000;
const FAST: Duration = Duration::from_secs(1);
const SLOW: Duration = Duration::from_secs(15);
/// Rewrite at least this often.
const REFRESH: Duration = Duration::from_secs(30);
/// Rewrite the boot stick's record at least this often (it changes with
/// every event or finding anyway; this spares the flash).
const STICK_REFRESH: Duration = Duration::from_secs(300);
/// How long one status question to the net angel may take.
const NET_WAIT: Duration = Duration::from_secs(2);

macro_rules! say {
    ($($t:tt)*) => {{
        use std::io::Write as _;
        let line = format!("{NAME}: {}\n", format_args!($($t)*));
        let _ = std::io::stdout().lock().write_all(line.as_bytes());
    }};
}

const USAGE: &str = "usage: raphael-flight-angel [--once DIR]\n\
  (no option)  Raphael's dev-only flight recorder: samples the network bring-up and keeps\n\
               /var/log/sovereign/flight/boot-latest.json and .md up to date\n\
  --once DIR   one sample: both files and the hw-probe bundle written into DIR";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        [] => {
            narrow();
            serve();
            ExitCode::SUCCESS
        }
        ["--once", dir] => {
            let mut net = NetAsker::default();
            let mut rec = Recorder::new();
            rec.expect_pcr8(expected_pcr8());
            let mut klog = KernelReader::open(&mut rec);
            klog.drain(&mut rec);
            rec.observe(sample(&mut net));
            let folder = bundle::folder(&bundle::utc(now_secs()).1);
            match documents(&rec, &folder, None).and_then(|docs| put_all(Path::new(dir), &docs)) {
                Ok(()) => {
                    println!(
                        "{NAME}: wrote {dir}/{}, {dir}/{} and {dir}/{folder}/",
                        flight::JSON_NAME,
                        flight::MD_NAME
                    );
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("{NAME}: {e}");
                    ExitCode::FAILURE
                }
            }
        }
        ["-h" | "--help"] => {
            println!("{USAGE}");
            ExitCode::SUCCESS
        }
        _ => {
            eprintln!("{USAGE}");
            ExitCode::from(2)
        }
    }
}

/// Keep the volume (READ | WRITE), READ on the network device, READ |
/// WRITE on the boot stick's record files and READ on the kernel log; drop
/// everything else and empty the child scope.
fn narrow() {
    if !caps::supported() {
        say!("kernel capability scopes unavailable");
        return;
    }
    for k in Kind::RESTRICTABLE {
        let keep = match k {
            Kind::Volume | Kind::Logs => caps::READ | caps::WRITE,
            Kind::Net | Kind::KernelLog => caps::READ,
            _ => 0,
        };
        match caps::restrict(k, keep) {
            Ok(()) => {}
            Err(e) if e.raw_os_error() == Some(2) => {} // not held
            Err(e) => say!("could not narrow the {} capability: {e}", k.name()),
        }
    }
    if let Err(e) = caps::set_child_scope(None, 0) {
        say!("could not empty the child scope: {e}");
    }
}

fn serve() {
    let dir = PathBuf::from(flight::DIR);
    say!(
        "dev flight recorder (Raphael): recording the network bring-up into {}/{} and {} (RAM root)",
        flight::DIR,
        flight::JSON_NAME,
        flight::MD_NAME,
    );
    let folder = bundle::folder(&bundle::utc(now_secs()).1);
    say!("hardware-probe bundle ({}): {}/{folder}/", bundle::SCHEMA, flight::DIR);
    let mut rec = Recorder::new();
    rec.expect_pcr8(expected_pcr8());
    let mut klog = KernelReader::open(&mut rec);
    match &klog.file {
        Some(_) => say!("kernel log: reading {} (the kernel's record log)", kmsg::DEVICE),
        None => say!("kernel log: not readable: {}", klog.error),
    }
    let mut stick = match Stick::open() {
        Ok(s) => {
            say!(
                "boot stick: this boot's record goes to {} {} (boot {}, {}, {} KiB, overwritten in place)",
                flight::STICK_PARTITION,
                s.name,
                s.seq,
                slot::SCHEMA,
                s.size / 1024
            );
            rec.set_storage(format!("RAM root and {}", s.describe()));
            Some(s)
        }
        Err(e) => {
            say!("boot stick: record not kept on the stick: {e}");
            rec.set_storage(format!("{} (boot stick: {e})", flight::RAM_ONLY));
            None
        }
    };
    let mut net = NetAsker::default();
    let mut written: Option<Instant> = None;
    let mut on_stick: Option<Instant> = None;
    let mut last_findings = Vec::new();
    let mut kernel_said = false;
    loop {
        klog.drain(&mut rec);
        if !kernel_said && let Some(k) = rec.kernel_log() {
            let f = k.facts();
            say!(
                "kernel log: {} records; PCR 8 {}.., UMIP {}, {} iommu line(s), {} nvme line(s), {} warning(s)",
                k.total,
                f.pcr8.as_deref().unwrap_or("?"),
                f.umip.as_deref().unwrap_or("?"),
                f.iommu.len(),
                f.nvme.len(),
                f.warning_count
            );
            kernel_said = true;
        }
        let s = sample(&mut net);
        let uptime = s.uptime_ms;
        let events = rec.observe(s);
        for e in &events {
            say!("{:>6} ms  {}", e.at_ms, e.what);
        }
        let findings = rec.findings();
        let changed = !events.is_empty() || findings != last_findings;
        let stick_due = stick.is_some() && (changed || on_stick.is_none_or(|t| t.elapsed() >= STICK_REFRESH));
        if changed || stick_due || written.is_none_or(|t| t.elapsed() >= REFRESH) {
            let storage = stick.as_ref().map(Stick::describe);
            match documents(&rec, &folder, storage) {
                Ok(docs) => {
                    match put_all(&dir, &docs) {
                        Ok(()) => {
                            if written.is_none() {
                                say!("first record written ({} events)", rec.events().len());
                            }
                            written = Some(Instant::now());
                        }
                        Err(e) => say!("cannot write the record: {e}"),
                    }
                    if stick_due && let Some(st) = stick.as_mut() {
                        match st.write(&stick_order(&docs, &folder), uptime) {
                            Ok(w) => {
                                if on_stick.is_none() {
                                    say!(
                                        "record written to the boot stick: {} (boot {}, rev {}, {} bytes, {} files, {} \
                                         omitted)",
                                        st.name,
                                        st.seq,
                                        st.rev,
                                        w.bytes,
                                        w.files,
                                        w.omitted
                                    );
                                }
                                on_stick = Some(Instant::now());
                            }
                            Err(e) => {
                                say!(
                                    "boot stick: cannot write {}: {e}; keeping the record on the RAM root only",
                                    st.name
                                );
                                rec.set_storage(format!("{} (boot stick write failed: {e})", flight::RAM_ONLY));
                                stick = None;
                            }
                        }
                    }
                }
                Err(e) => say!("cannot build the record: {e}"),
            }
        }
        if findings != last_findings {
            for f in &findings {
                say!("finding: {f}");
            }
            last_findings = findings;
        }
        thread::sleep(if uptime < FAST_UNTIL_MS { FAST } else { SLOW });
    }
}

/// System uptime in ms (0 if unreadable).
fn uptime_ms() -> u64 {
    fs::read_to_string("/proc/uptime")
        .ok()
        .and_then(|u| u.split_whitespace().next()?.parse::<f64>().ok())
        .map_or(0, |s| (s.max(0.0) * 1000.0) as u64)
}

fn sample(net: &mut NetAsker) -> Sample {
    let nics = sovereign_sdk::net::NetDevice::open()
        .and_then(|d| d.nics())
        .map(|list| list.iter().map(Nic::from).collect())
        .map_err(|e| format!("{}: {e}", sovereign_sdk::net::DEVICE));
    let angels = match fs::read_to_string(sovereign_choir::STATUS_PATH) {
        Ok(t) => sovereign_choir::status::parse(&t).map(|r| r.iter().map(Angel::from).collect()),
        Err(e) => Err(format!("{}: {e}", sovereign_choir::STATUS_PATH)),
    };
    Sample { uptime_ms: uptime_ms(), pci: flight::pci_nics(&Live), nics, net: net.ask(), angels }
}

/// Asks the net angel for its status from a helper thread, so a net angel
/// that does not answer never stops the recorder; at most one question is
/// outstanding.
#[derive(Default)]
struct NetAsker {
    pending: Option<(mpsc::Receiver<Result<flight::NetAngel, String>>, Instant)>,
}

impl NetAsker {
    fn ask(&mut self) -> Result<flight::NetAngel, String> {
        let (rx, since) = match self.pending.take() {
            Some(p) => p,
            None => {
                let (tx, rx) = mpsc::channel();
                thread::spawn(move || {
                    let r = sovereign_net::Net::new().status().map(|s| flight::NetAngel::from(&s));
                    let _ = tx.send(r.map_err(|e| e.to_string()));
                });
                (rx, Instant::now())
            }
        };
        match rx.recv_timeout(NET_WAIT) {
            Ok(r) => r,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                let waited = since.elapsed().as_secs();
                self.pending = Some((rx, since));
                Err(format!("no answer to a status question (waiting {waited} s)"))
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => Err("the status question failed".into()),
        }
    }
}

/// The PCR 8 of the kernel this image was built with (the dev marker's
/// `kernel-pcr8 = ` line, written by `cargo xtask`).
fn expected_pcr8() -> Option<(String, String)> {
    fs::read_to_string(flight::DEV_MARKER).ok().and_then(|m| flight::marker_pcr8(&m))
}

/// `/dev/kmsg`, opened once without blocking: every sample takes in the
/// records written since the last.
struct KernelReader {
    file: Option<fs::File>,
    error: String,
}

impl KernelReader {
    fn open(rec: &mut Recorder) -> Self {
        // O_NONBLOCK: at the end, EAGAIN instead of a wait for the next record.
        match OpenOptions::new().read(true).custom_flags(0o4000).open(kmsg::DEVICE) {
            Ok(f) => Self { file: Some(f), error: String::new() },
            Err(e) => {
                let why = match e.kind() {
                    ErrorKind::PermissionDenied => format!("{}: {e} (no kernel-log capability)", kmsg::DEVICE),
                    ErrorKind::NotFound => {
                        format!("{}: {e} (a kernel before Aetherion v4.2.0: PUI-23)", kmsg::DEVICE)
                    }
                    _ => format!("{}: {e}", kmsg::DEVICE),
                };
                rec.kernel_unreadable(why.clone());
                Self { file: None, error: why }
            }
        }
    }

    /// Take in every record waiting (one per `read`).
    fn drain(&mut self, rec: &mut Recorder) {
        let Some(f) = self.file.as_mut() else { return };
        let mut buf = vec![0u8; 8192];
        // Bounded, so a kernel that writes faster than this reads never
        // stalls the sample.
        for _ in 0..20_000 {
            match f.read(&mut buf) {
                Ok(0) => return,
                Ok(n) => match kmsg::parse(&buf[..n]) {
                    Some(r) => rec.kernel_record(r),
                    None => say!("kernel log: a record not in /dev/kmsg's format ({n} bytes) skipped"),
                },
                // The kernel dropped records under this reader (once).
                Err(e) if e.raw_os_error() == Some(32) => rec.kernel_dropped(),
                Err(e) if e.kind() == ErrorKind::WouldBlock => return,
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) => {
                    say!("kernel log: reading {} failed: {e}; no more records", kmsg::DEVICE);
                    rec.kernel_unreadable(format!("{}: {e}", kmsg::DEVICE));
                    self.file = None;
                    return;
                }
            }
        }
    }
}

/// What the image says it is (the dev marker's first line).
fn image() -> String {
    fs::read_to_string(flight::DEV_MARKER)
        .ok()
        .and_then(|t| t.lines().next().map(str::trim).map(str::to_string))
        .filter(|l| !l.is_empty())
        .unwrap_or_else(|| "unknown image (no dev-probe marker)".into())
}

/// Seconds since the Unix epoch (0 if the clock is before it).
fn now_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// What Ring 3 can read beyond text files: the ACPI tables, if the kernel
/// offers them (the kernel log is the recorder's: [`documents`] adds it).
fn extra() -> Extra {
    let base = Path::new("/sys/firmware/acpi/tables");
    let acpi_listed = fs::read_dir(base).ok().map(|d| {
        let mut v: Vec<String> = d
            .filter_map(|e| e.ok()?.file_name().into_string().ok())
            .filter(|n| n != "dynamic" && n != "data")
            .collect();
        v.sort();
        v
    });
    let acpi = match acpi_listed {
        Some(_) => {
            bundle::ACPI_TABLES.iter().filter_map(|s| fs::read(base.join(s)).ok().map(|b| (s.to_string(), b))).collect()
        }
        None => Vec::new(),
    };
    Extra { acpi_listed, acpi, kernel_log: None, inventory: None, storage: None }
}

/// Write `bytes` to `path` whole: a temporary file renamed into place.
fn put(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let parent = path.parent().ok_or_else(|| format!("{}: no parent", path.display()))?;
    fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let tmp = parent.join(format!(".{name}.tmp"));
    fs::write(&tmp, bytes).map_err(|e| format!("{}: {e}", tmp.display()))?;
    fs::rename(&tmp, path).map_err(|e| format!("{}: {e}", path.display()))
}

/// Both documents, then the hardware-probe bundle under `folder/` (its
/// `MANIFEST.txt` last), as paths relative to the record's directory.
/// `storage`: where the bundle is kept besides the RAM root.
fn documents(rec: &Recorder, folder: &str, storage: Option<String>) -> Result<Vec<(String, Vec<u8>)>, String> {
    let report = probe::collect(&Live);
    let image = image();
    let json = serde_json::to_string_pretty(&rec.json(&image, &report)).map_err(|e| e.to_string())?;
    let mut docs = vec![
        (flight::JSON_NAME.to_string(), (json + "\n").into_bytes()),
        (flight::MD_NAME.to_string(), rec.markdown(&image, &report).into_bytes()),
    ];
    let extra = Extra { storage, kernel_log: rec.kernel_log().map(kmsg::KernelLog::text), ..extra() };
    for (rel, bytes) in bundle::files(&Live, &rec.nics(), &extra, &bundle::utc(now_secs()).0) {
        docs.push((format!("{folder}/{rel}"), bytes));
    }
    Ok(docs)
}

/// Write every document under `dir`, each file whole, in order.
fn put_all(dir: &Path, docs: &[(String, Vec<u8>)]) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    docs.iter().try_for_each(|(rel, bytes)| put(&dir.join(rel), bytes))
}

/// The documents in the order a slot keeps them when it runs out of room:
/// the summary, the bundle's manifest, the rest of the bundle, the JSON.
fn stick_order(docs: &[(String, Vec<u8>)], folder: &str) -> Vec<(String, Vec<u8>)> {
    let manifest = format!("{folder}/MANIFEST.txt");
    let rank = |p: &str| match p {
        p if p == flight::MD_NAME => 0,
        p if p == manifest => 1,
        p if p == flight::JSON_NAME => 3,
        _ => 2,
    };
    let mut out = docs.to_vec();
    out.sort_by_key(|(p, _)| rank(p)); // stable: the bundle keeps its order
    out
}

/// What one stick write stored.
struct Written {
    bytes: usize,
    files: usize,
    omitted: usize,
}

/// This boot's slot: one record file of the boot stick's `SOVLOGS`
/// partition, overwritten in place (never created, grown, truncated or
/// mapped; `docs/abi/aetherion-logs.md`).
struct Stick {
    file: fs::File,
    name: String,
    size: usize,
    seq: u64,
    rev: u64,
    /// The furthest any write of this boot reached.
    high: usize,
}

impl Stick {
    /// Choose this boot's slot ([`slot::choose`]) among the record files
    /// the kernel serves, and open it for writing.
    fn open() -> Result<Self, String> {
        let dir = Path::new(slot::DIR);
        let mut names: Vec<String> = fs::read_dir(dir)
            .map_err(|e| format!("{}: {e}", dir.display()))?
            .filter_map(|e| e.ok()?.file_name().into_string().ok())
            .collect();
        names.sort();
        let seqs: Vec<Option<u64>> = names
            .iter()
            .map(|n| {
                let f = fs::File::open(dir.join(n)).ok()?;
                let mut head = vec![0u8; slot::HEADER_MAX];
                let got = f.read_at(&mut head, 0).ok()?;
                slot::parse_header(&head[..got]).map(|(h, _)| h.seq)
            })
            .collect();
        let (i, seq) = slot::choose(&seqs).ok_or_else(|| format!("{} lists no record file", dir.display()))?;
        let path = dir.join(&names[i]);
        // Read and write, in place: no create, no truncate, no append.
        let file =
            OpenOptions::new().read(true).write(true).open(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        let size = file.metadata().map_err(|e| format!("{}: {e}", path.display()))?.len();
        let size = usize::try_from(size).map_err(|e| e.to_string())?;
        Ok(Self { file, name: names[i].clone(), size, seq, rev: 0, high: 0 })
    }

    /// Where the record is, for the documents.
    fn describe(&self) -> String {
        format!("the boot stick's {} {} ({}, boot {})", flight::STICK_PARTITION, self.name, slot::SCHEMA, self.seq)
    }

    /// Rewrite the slot with `files`: on the stick when this returns.
    fn write(&mut self, files: &[(String, Vec<u8>)], uptime_ms: u64) -> Result<Written, String> {
        let rev = self.rev + 1;
        let mut b = slot::encode(self.seq, rev, &bundle::utc(now_secs()).0, uptime_ms, files, self.size)?;
        let len = b.len();
        b.resize(slot::cover(len, self.high, self.size), 0);
        self.file.write_all_at(&b, 0).map_err(|e| e.to_string())?;
        self.rev = rev;
        self.high = self.high.max(len);
        let (h, _) = slot::parse_header(&b).ok_or("the slot just written has no header")?;
        Ok(Written { bytes: len, files: h.files, omitted: h.omitted })
    }
}
