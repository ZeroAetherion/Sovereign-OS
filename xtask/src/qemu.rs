// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: GPL-2.0-only
//! QEMU: the USB image booted the way a desktop boots a stick, with a USB
//! keyboard and the root volume in RAM.
//!
//! * q35 + OVMF (fresh NVRAM copy each run), KVM when usable;
//! * an IOMMU first (Aetherion attaches xHCI and NVMe only behind one):
//!   Intel VT-d by default, AMD-Vi with `--amd-iommu`;
//! * the USB image `readonly=on` as `usb-storage` on `qemu-xhci`, booted;
//!   Limine loads its `/boot/rootfs.img` module, which Aetherion copies into
//!   RAM and mounts as the root (writable, volatile). An image with a
//!   `SOVLOGS` partition (`--logs`, `--dev-probe`) boots as a writable copy
//!   (`target/sovereign/run/stick-<tag>.img`), whose record files the
//!   kernel overwrites in place;
//! * `usb-kbd` and `usb-mouse` on root ports of the same xHCI (the
//!   console's input; evdev `event0` / `event1`);
//! * no NVMe, or with `--foreign-nvme` one drive that holds no AetherionFS
//!   (a stand-in for the desktop's Windows disk): Aetherion must leave it
//!   untouched, and `--smoke` checks it is byte-identical afterwards;
//! * a `virtio-net-pci` NIC (behind the IOMMU) on QEMU's user-mode network:
//!   DHCP lease 10.0.2.15/24, gateway 10.0.2.2, DNS 10.0.2.3, and two
//!   test services forwarded to the host: an echo (`cat`) at
//!   [`ECHO_ADDR`]:7, `cargo xtask tls-serve` (TLS 1.3 with the
//!   TEST-ONLY certificate) at [`tls_serve::ADDR`]:443 and `cargo xtask
//!   ai-mock` (a scripted OpenAI-compatible model server) at
//!   [`ai_mock::ADDR`]:[`ai_mock::PORT`] and `cargo xtask web-serve` (the
//!   browser's test page over plain HTTP) at
//!   [`web_serve::ADDR`]:[`web_serve::PORT`];
//! * serial = the kernel console (and user-space stdout/stderr).
//!
//! `--smoke` boots to the desktop and drives it with the USB mouse and
//! keyboard over QMP, checking screenshots against reference frames
//! (`desktop`), including the Quick Box asking `sovereign-ai` (on
//! `ai-mock`) to inspect the machine and, approved, write a file; switches to the console shell and drives it, including
//! `drmtest`, the `gabriel-net-angel` and `sovereign-ai` selftests and live
//! networking (`nettest`: lease, DNS, sinkhole, TCP echo, TLS 1.3 HTTPS,
//! deny list, the kernel's policy);
//! returns to the desktop and powers off from its menu.
//!
//! [`logs_smoke`] (ci's `[logs]` stage) boots a dev image with `SOVLOGS`
//! twice (AMD-Vi, foreign NVMe): the flight recorder writes boot 1 into
//! `RECORD00.LOG` and boot 2 into `RECORD01.LOG`, the console shell is
//! refused the records, and afterwards every changed byte of the stick lies
//! inside those two files, whose slots decode with their bundles checked.

mod desktop;
mod web;

use std::fs;
use std::io::{BufRead, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use sovereign_drmtest::{BARS, CURSOR, Pointer, bar_color};

use crate::qmp::Qmp;
use crate::screen::Screen;
use crate::{
    Artifacts, Opts, Result, ai_mock, compat, datavol, devprobe, esp, image, kernel, licence, oauth_serve, out_dir,
    tls_serve, web_serve,
};

/// The guest address QEMU forwards to an echo server (`cat`) on port 7.
pub const ECHO_ADDR: &str = "10.0.2.100";
/// The NIC's MAC address.
const MAC: &str = "52:54:00:12:34:56";

/// The user-mode network with the test services.
fn netdev() -> Result<String> {
    let exe = std::env::current_exe().map_err(|e| format!("xtask's own path: {e}"))?;
    let exe = exe.to_str().filter(|p| !p.contains([',', ' '])).ok_or_else(|| {
        format!("xtask's path {} cannot go into a QEMU option (comma, space or not UTF-8)", exe.display())
    })?;
    Ok(format!(
        "user,id=net0,guestfwd=tcp:{ECHO_ADDR}:7-cmd:cat,guestfwd=tcp:{}:443-cmd:{exe} tls-serve,guestfwd=tcp:{}:{}-cmd:{exe} ai-mock,guestfwd=tcp:{}:{}-cmd:{exe} web-serve",
        tls_serve::ADDR,
        ai_mock::ADDR,
        ai_mock::PORT,
        web_serve::ADDR,
        web_serve::PORT
    ))
}

/// What the kernel prints on entry (version-free since v3.1.1).
pub const BANNER: &str = "Aetherion Framekernel: Ring 0 Online";
/// The RAM root, as the kernel reports it.
const RAM_ROOT: &str = "aetherionfs mounted module /boot/rootfs.img in RAM (volatile, ";
/// ... and that the module itself is never written.
const RAM_ROOT_READ_ONLY: &str = "writes stay in RAM, the module is never written";
/// A drive without AetherionFS is probed and left alone.
/// The foreign NVMe drive's serial number: never in a flight record.
const FOREIGN_SERIAL: &str = "foreign0";
const FOREIGN_UNTOUCHED: &str = "holds no AetherionFS volume (not formatting): not an Aetherion disk, left untouched";
/// The shell's ready line (`sovereign_sh::READY`).
const SH_READY: &str = "sovereign-sh: ready";
/// Size of the foreign NVMe drive.
const FOREIGN_MIB: usize = 16;
/// Higher-half (kernel) addresses written as `0x` + 16 hex digits in `text`.
/// Aetherion v4.1.0 (M8) prints none on its console (no HHDM, GDT/IDT, heap
/// or dynamic-window bases), and nothing in Sovereign OS prints one either.
fn kernel_addresses(text: &str) -> Vec<String> {
    let mut found = Vec::new();
    for (at, _) in text.match_indices("0x") {
        let digits: String = text[at + 2..].chars().take_while(char::is_ascii_hexdigit).collect();
        let address = format!("0x{digits}");
        if digits.len() == 16
            && u64::from_str_radix(&digits, 16).is_ok_and(|v| v >= 0xffff_8000_0000_0000)
            && !found.contains(&address)
        {
            found.push(address);
        }
    }
    found
}

/// Never acceptable in a log.
const FORBIDDEN: &[&str] = &[
    "KERNEL PANIC",
    "DOUBLE PANIC",
    "nested CPU exception",
    "aetherion-frame: unhandled",
    "handler returned from",
    "panicked at",
    "no /sbin/init on the volume",
    "/sbin/init failed to start",
    "finished: exit code",
    "finished: killed by signal",
    "is not a root image",
    "boot module(s) refused",
    ": not copied: ",
    "mount failed",
    "mounted ns1",
];

fn find_firmware(var: &str, candidates: &[&str]) -> Result<PathBuf> {
    if let Some(p) = std::env::var_os(var) {
        return Ok(PathBuf::from(p));
    }
    candidates
        .iter()
        .map(PathBuf::from)
        .find(|p| p.exists())
        .ok_or_else(|| format!("OVMF not found (set {var}); install it with `sudo apt install ovmf`"))
}

fn kvm_usable() -> bool {
    fs::OpenOptions::new().read(true).write(true).open("/dev/kvm").is_ok()
}

/// Scratch files of one run.
struct RunFiles {
    vars: PathBuf,
    /// The foreign NVMe drive and its BLAKE3 before the run.
    foreign: Option<(PathBuf, String)>,
    qmp: PathBuf,
}

/// A deterministic disk that is clearly not AetherionFS: pseudo-random
/// blocks, a GPT header signature at LBA 1 and an NTFS boot sector at 1 MiB,
/// like the first partition of a Windows drive.
fn foreign_disk() -> Vec<u8> {
    let mut d = vec![0u8; FOREIGN_MIB << 20];
    for (i, block) in d.chunks_mut(4096).enumerate() {
        let h = cherub_fs::blake3::hash(format!("sovereign foreign nvme block {i}").as_bytes());
        for c in block.chunks_mut(32) {
            c.copy_from_slice(h.as_bytes());
        }
    }
    d[510..512].copy_from_slice(&[0x55, 0xaa]);
    d[512..520].copy_from_slice(b"EFI PART");
    d[(1 << 20) + 3..(1 << 20) + 11].copy_from_slice(b"NTFS    ");
    d
}

fn prepare(opts: &Opts, tag: &str) -> Result<RunFiles> {
    let dir = out_dir().join("run");
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let vars_template = find_firmware(
        "OVMF_VARS",
        &["/usr/share/OVMF/OVMF_VARS_4M.fd", "/usr/share/OVMF/OVMF_VARS.fd", "/usr/share/edk2/x64/OVMF_VARS.4m.fd"],
    )?;
    let foreign = if opts.foreign_nvme {
        let path = dir.join(format!("foreign-nvme-{tag}.img"));
        let bytes = foreign_disk();
        let _ = fs::remove_file(&path);
        fs::write(&path, &bytes).map_err(|e| format!("{}: {e}", path.display()))?;
        Some((path, image::blake3_hex(&bytes)))
    } else {
        None
    };
    let files =
        RunFiles { vars: dir.join(format!("OVMF_VARS-{tag}.fd")), foreign, qmp: dir.join(format!("qmp-{tag}.sock")) };
    let copy = |from: &Path, to: &Path| {
        let _ = fs::remove_file(to);
        fs::copy(from, to).map(|_| ()).map_err(|e| format!("copy {} -> {}: {e}", from.display(), to.display()))
    };
    copy(&vars_template, &files.vars)?;
    let _ = fs::remove_file(&files.qmp);
    Ok(files)
}

/// The stick QEMU boots: the image itself (`readonly=on`), or for an image
/// with `SOVLOGS` a fresh writable copy in the run directory.
fn stick(art: &Artifacts, tag: &str) -> Result<(PathBuf, bool)> {
    if !art.logs {
        return Ok((art.usb.clone(), false));
    }
    let copy = out_dir().join("run").join(format!("stick-{tag}.img"));
    let _ = fs::remove_file(&copy);
    fs::copy(&art.usb, &copy).map_err(|e| format!("copy {} -> {}: {e}", art.usb.display(), copy.display()))?;
    fs::set_permissions(&copy, std::os::unix::fs::PermissionsExt::from_mode(0o644)).map_err(|e| e.to_string())?;
    Ok((copy, true))
}

fn command(opts: &Opts, stick: (&Path, bool), files: &RunFiles) -> Result<Command> {
    let code = find_firmware(
        "OVMF_CODE",
        &["/usr/share/OVMF/OVMF_CODE_4M.fd", "/usr/share/OVMF/OVMF_CODE.fd", "/usr/share/edk2/x64/OVMF_CODE.4m.fd"],
    )?;
    let mut c = Command::new(std::env::var_os("QEMU").unwrap_or_else(|| "qemu-system-x86_64".into()));
    c.args(["-machine", "q35", "-m", opts.memory.as_deref().unwrap_or("2G")])
        .args(["-smp", opts.smp.as_deref().unwrap_or("4"), "-no-reboot", "-serial", "stdio"])
        .arg("-drive")
        .arg(format!("if=pflash,format=raw,unit=0,readonly=on,file={}", code.display()))
        .arg("-drive")
        .arg(format!("if=pflash,format=raw,unit=1,file={}", files.vars.display()));
    // The IOMMU comes before every PCI device it translates.
    if opts.amd_iommu {
        c.args(["-device", "amd-iommu,dma-remap=on"]);
    } else {
        c.args(["-device", "intel-iommu"]);
    }
    let (stick, writable) = stick;
    c.arg("-drive")
        .arg(format!(
            "if=none,id=stick,format=raw,{}file={}",
            if writable { "" } else { "readonly=on," },
            stick.display()
        ))
        .args(["-device", "qemu-xhci,id=xhci"])
        .args(["-device", "usb-storage,bus=xhci.0,drive=stick,bootindex=0"])
        .args(["-device", "usb-kbd,bus=xhci.0"])
        .args(["-device", "usb-mouse,bus=xhci.0"]);
    c.arg("-netdev")
        .arg(netdev()?)
        .arg("-device")
        .arg(format!("virtio-net-pci,netdev=net0,mac={MAC},iommu_platform=on,disable-legacy=on"));
    if let Some((disk, _)) = &files.foreign {
        // Writable on purpose: the test is that nothing writes it.
        c.arg("-drive")
            .arg(format!("if=none,id=nvm,format=raw,file={}", disk.display()))
            .args(["-device", &format!("nvme,serial={FOREIGN_SERIAL},drive=nvm")]);
    }
    c.arg("-qmp").arg(format!("unix:{},server=on,wait=off", files.qmp.display()));
    if !opts.no_kvm && kvm_usable() {
        c.args(["-enable-kvm", "-cpu", "host"]);
    } else {
        if !opts.no_kvm {
            eprintln!("xtask: /dev/kvm not usable, using TCG (slow)");
        }
        // TCG's `max` implements x86-64-v3, Aetherion's floor.
        c.args(["-cpu", "max"]);
    }
    if opts.headless || opts.smoke {
        c.args(["-display", "none"]);
    }
    Ok(c)
}

/// Boot interactively, or run the smoke test with `--smoke`.
pub fn run(opts: &Opts, art: &Artifacts) -> Result {
    let tag = match (opts.amd_iommu, opts.foreign_nvme) {
        (false, false) => "intel",
        (false, true) => "intel-foreign-nvme",
        (true, false) => "amd",
        (true, true) => "amd-foreign-nvme",
    };
    let files = prepare(opts, tag)?;
    let (usb, writable) = stick(art, tag)?;
    let mut cmd = command(opts, (&usb, writable), &files)?;
    if opts.smoke {
        let pcr8 = kernel::logged_pcr8(&kernel::measure(&art.kernel)?);
        return smoke(cmd, &files, tag, &pcr8);
    }
    println!(
        "xtask: booting {}{} ({} IOMMU, root volume in RAM{}). Type in the QEMU window, or type lines here (sent \
         as USB key presses; a line `^C`, `^D` or `^U` sends that control key, `^chord ctrl-alt-backspace` a key \
         chord and `^screendump PATH` saves the screen). Ctrl+C here quits QEMU.",
        usb.display(),
        if writable { " (a writable copy: its SOVLOGS records take the kernel's writes)" } else { "" },
        if opts.amd_iommu { "AMD-Vi" } else { "Intel VT-d" },
        if opts.foreign_nvme { ", plus a foreign NVMe drive" } else { "" }
    );
    let mut child = cmd.stdin(Stdio::null()).spawn().map_err(|e| format!("cannot start QEMU: {e}"))?;
    let qmp_path = files.qmp.clone();
    std::thread::spawn(move || forward_stdin(&qmp_path));
    let st = child.wait().map_err(|e| e.to_string())?;
    println!("\nxtask: QEMU exited ({st})");
    Ok(())
}

/// Send each line typed in this terminal to the guest keyboard.
fn forward_stdin(qmp: &Path) {
    let mut q = match Qmp::connect(qmp, Duration::from_secs(30)) {
        Ok(q) => q,
        Err(e) => {
            eprintln!("xtask: terminal input disabled: {e}");
            return;
        }
    };
    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else { return };
        let t = line.trim();
        let r = if let Some(keys) = t.strip_prefix("^chord ") {
            // A QEMU key chord, e.g. `^chord ctrl-alt-backspace` or `^chord meta_l`.
            q.chord(&keys.trim().split('-').collect::<Vec<_>>())
        } else if let Some(path) = t.strip_prefix("^screendump ") {
            q.screendump(Path::new(path.trim()))
        } else {
            match t.strip_prefix('^').map(|k| k.chars().collect::<Vec<_>>()) {
                Some(k) if k.len() == 1 && k[0].is_ascii_alphabetic() => q.ctrl(k[0]),
                _ => q.type_text(&format!("{line}\n")),
            }
        };
        if let Err(e) = r {
            eprintln!("xtask: {e}");
        }
    }
}

/// The serial log, collected by a reader thread.
#[derive(Clone)]
struct Log(Arc<Mutex<Vec<u8>>>);

impl Log {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().map(|g| g.clone()).unwrap_or_default()).into_owned()
    }

    fn len(&self) -> usize {
        self.0.lock().map(|g| g.len()).unwrap_or(0)
    }

    /// Log text from byte `from` on.
    fn since(&self, from: usize) -> String {
        let g = self.0.lock().map(|g| g.clone()).unwrap_or_default();
        String::from_utf8_lossy(g.get(from..).unwrap_or_default()).into_owned()
    }
}

/// Whether `text` has a line that is exactly `line` (ignoring `\r`).
fn has_line(text: &str, line: &str) -> bool {
    text.lines().any(|l| l.trim_end_matches('\r') == line)
}

/// Whether a newline-terminated line of `text` contains `t`.
fn has_ended(text: &str, t: &str) -> bool {
    text.split_inclusive('\n').any(|l| l.ends_with('\n') && l.contains(t))
}

/// What a smoke step waits for.
enum Expect {
    /// A substring of the log after the step started.
    Text(String),
    /// A whole output line after the step started.
    Line(String),
    /// A substring of an output line that has ended (its newline is in), so
    /// a parser never sees half of a line still on the serial port.
    Ended(String),
}

fn text(t: &str) -> Expect {
    Expect::Text(t.to_string())
}

fn line(l: &str) -> Expect {
    Expect::Line(l.to_string())
}

/// `(columns, rows)` from the kernel's `..., console CxR cells` boot line.
fn console_grid(log: &str) -> Option<(u16, u16)> {
    let l =
        log.lines().map(|l| l.trim_end_matches('\r')).find(|l| l.contains("framebuffer ") && l.ends_with(" cells"))?;
    let grid = l.rsplit("console ").next()?.strip_suffix(" cells")?;
    let (c, r) = grid.split_once('x')?;
    Some((c.parse().ok()?, r.parse().ok()?))
}

struct Smoke {
    tag: String,
    child: Child,
    log: Log,
    qmp: Option<Qmp>,
    qmp_path: PathBuf,
}

impl Smoke {
    fn wait_for(&mut self, from: usize, expect: &[Expect], timeout: Duration, what: &str) -> Result {
        let deadline = Instant::now() + timeout;
        loop {
            let text = self.log.since(from);
            let ok = expect.iter().all(|e| match e {
                Expect::Text(t) => text.contains(t.as_str()),
                Expect::Line(l) => has_line(&text, l),
                Expect::Ended(t) => has_ended(&text, t),
            });
            if ok {
                return Ok(());
            }
            if let Ok(Some(st)) = self.child.try_wait() {
                return Err(format!("{what}: QEMU exited early ({st})"));
            }
            if Instant::now() > deadline {
                // The screen as the step left it, for the person reading the failure.
                let shot = match self.screenshot("timeout") {
                    Ok(_) => {
                        format!("; screen: {}", out_dir().join(format!("screen-{}-timeout.ppm", self.tag)).display())
                    }
                    Err(_) => String::new(),
                };
                return Err(format!("{what}: timed out after {}s{shot}", timeout.as_secs()));
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    fn qmp(&mut self) -> Result<&mut Qmp> {
        if self.qmp.is_none() {
            self.qmp = Some(Qmp::connect(&self.qmp_path, Duration::from_secs(30))?);
        }
        self.qmp.as_mut().ok_or_else(|| "qmp unavailable".to_string())
    }

    /// Type `line` + Enter and wait for `expect` in what follows.
    fn step(&mut self, line: &str, expect: &[Expect]) -> Result {
        let from = self.log.len();
        println!("xtask: smoke  $ {line}");
        self.qmp()?.type_text(&format!("{line}\n"))?;
        self.wait_for(from, expect, Duration::from_secs(45), line)
    }

    /// A screenshot, kept as `target/sovereign/screen-<tag>-<name>.ppm`.
    fn screenshot(&mut self, name: &str) -> Result<Screen> {
        let path = out_dir().join(format!("screen-{}-{name}.ppm", self.tag));
        self.qmp()?.screendump(&path)?;
        // QEMU writes the file before it answers; allow for a slow disk.
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Ok(b) = fs::read(&path)
                && let Ok(s) = Screen::parse(&b)
            {
                return Ok(s);
            }
            if Instant::now() > deadline {
                return Err(format!("screendump {}: no valid PPM", path.display()));
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    /// Press Ctrl+`key` and wait for `expect` in what follows.
    fn ctrl(&mut self, key: char, expect: &[Expect]) -> Result<usize> {
        let from = self.log.len();
        println!("xtask: smoke  ^{}", key.to_ascii_uppercase());
        self.qmp()?.ctrl(key)?;
        self.wait_for(from, expect, Duration::from_secs(30), &format!("Ctrl+{}", key.to_ascii_uppercase()))?;
        Ok(from)
    }
}

/// `pcr8`: what the kernel must print of the PCR 8 the booted ELF measures
/// to ([`kernel::logged_pcr8`]).
fn smoke(mut cmd: Command, files: &RunFiles, tag: &str, pcr8: &str) -> Result {
    let log_path = out_dir().join(format!("smoke-{tag}.log"));
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("cannot start QEMU: {e}"))?;
    let log = Log(Arc::new(Mutex::new(Vec::new())));
    let mut stdout = child.stdout.take().ok_or("no QEMU stdout")?;
    let sink = log.clone();
    let reader = std::thread::spawn(move || {
        let mut chunk = [0u8; 4096];
        while let Ok(n) = stdout.read(&mut chunk) {
            if n == 0 {
                break;
            }
            if let Ok(mut g) = sink.0.lock() {
                g.extend_from_slice(&chunk[..n]);
            }
        }
    });
    let mut stderr = child.stderr.take();
    let mut s = Smoke { tag: tag.to_string(), child, log: log.clone(), qmp: None, qmp_path: files.qmp.clone() };
    println!("xtask: smoke  [{tag}] booting...");
    let started = Instant::now();
    let result = smoke_steps(&mut s);

    // Make sure QEMU is gone, then judge the whole log.
    if result.is_err() {
        let _ = s.child.kill();
    }
    let deadline = Instant::now() + Duration::from_secs(30);
    let exit = loop {
        match s.child.try_wait() {
            Ok(Some(st)) => break Some(st),
            Ok(None) if Instant::now() > deadline => {
                let _ = s.child.kill();
                let _ = s.child.wait();
                break None;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(100)),
            Err(_) => break None,
        }
    };
    let _ = reader.join();
    let mut err_text = String::new();
    if let Some(e) = stderr.as_mut() {
        let _ = e.read_to_string(&mut err_text);
    }
    let text = log.text();
    let _ = fs::File::create(&log_path).and_then(|mut f| f.write_all(text.as_bytes()));

    let mut problems = Vec::new();
    if let Err(e) = result {
        problems.push(e);
    } else {
        match exit {
            Some(st) if st.success() => {}
            Some(st) => problems.push(format!("QEMU exited with {st} after poweroff")),
            None => problems.push("QEMU did not exit after poweroff".into()),
        }
    }
    let version = kernel::version_line();
    let storage = if files.foreign.is_some() { FOREIGN_UNTOUCHED } else { "storage     no NVMe controller" };
    for want in [
        BANNER,
        version.as_str(),
        storage,
        RAM_ROOT,
        RAM_ROOT_READ_ONLY,
        "/sbin/init started as pid",
        "dominion-init: Sovereign OS",
        "dominion-init: Dominions (rank 4 of 9, Second Sphere): orchestrating the session and 2 supervised programs under 4 archangels",
        "dominion-init: archangels: Michael (no angels), Gabriel (gabriel-net), Raphael (no angels), Uriel (uriel-index)",
        KERNEL_LOG_SCOPED,
        WX_SCOPED,
        "dominion-init: Gabriel: started angel gabriel-net (pid ",
        "dominion-init: Uriel: started angel uriel-index (pid ",
        "uriel-index-angel: Scribe pass 1: indexed ",
        "gabriel-net-angel: blocklist: ",
        "gabriel-net-angel: using NIC ",
        "gabriel-net-angel: DHCP lease 10.0.2.15/24",
        "gabriel-net-angel: link configured: address 10.0.2.15",
        "gabriel-net-angel: AF_INET provider registered (/dev/aetherion-inet)",
        "gabriel-net-angel: DNS stub on 127.0.0.53:53 (UDP and TCP)",
        "sovereign-ai: kernel capabilities: kept ",
    ] {
        if !text.contains(want) {
            problems.push(format!("log lacks {want:?}"));
        }
    }
    if let Some((disk, before)) = &files.foreign {
        match fs::read(disk) {
            Ok(b) if image::blake3_hex(&b) == *before => {
                println!("xtask: smoke  [{tag}] foreign NVMe drive unchanged (BLAKE3 {})", &before[..16]);
            }
            Ok(_) => problems.push(format!("the foreign NVMe drive {} was WRITTEN", disk.display())),
            Err(e) => problems.push(format!("{}: {e}", disk.display())),
        }
    }
    if !text.contains(pcr8) {
        problems.push(format!("log lacks the booted kernel's PCR 8 {pcr8:?} on its attest line"));
    }
    for bad in FORBIDDEN {
        if text.contains(bad) {
            problems.push(format!("log contains {bad:?}"));
        }
    }
    let leaked = kernel_addresses(&text);
    if !leaked.is_empty() {
        problems
            .push(format!("log shows kernel addresses (Aetherion's console is pointer-free since v4.1.0): {leaked:?}"));
    }
    if problems.is_empty() {
        println!("xtask: smoke  [{tag}] PASS in {}s (log {})", started.elapsed().as_secs(), log_path.display());
        Ok(())
    } else {
        let tail: Vec<&str> = text.lines().rev().take(30).collect::<Vec<_>>().into_iter().rev().collect();
        eprintln!("---- last lines of {} ----\n{}\n----", log_path.display(), tail.join("\n"));
        if !err_text.trim().is_empty() {
            eprintln!("---- QEMU stderr ----\n{}\n----", err_text.trim());
        }
        Err(format!("smoke [{tag}] FAILED:\n  {}", problems.join("\n  ")))
    }
}

fn smoke_steps(s: &mut Smoke) -> Result {
    // Boot -> Aetherion -> RAM root -> dominion-init (pid 1) -> the desktop.
    s.wait_for(
        0,
        &[
            text(BANNER),
            text(RAM_ROOT),
            text("dominion-init: Sovereign OS"),
            text("dominion-init: first session: desktop session"),
            text(desktop::READY),
        ],
        Duration::from_secs(180),
        "boot to the desktop",
    )?;
    let tty_sizes = desktop::first_session(s)?;
    let console_from = s.log.len();
    // Typed on the USB keyboard; `$SMOKE` keeps the echoed input from matching.
    s.step("export SMOKE=passed; echo smoke-$SMOKE", &[line("smoke-passed")])?;
    if s.log.since(console_from).contains("command not found") {
        return Err("text typed on the desktop ran in the console shell".into());
    }
    s.step("uname -sr", &[line("Linux 6.6.0-aetherion")])?;
    // TIOCGWINSZ is the framebuffer console's grid (PUI-5).
    let (cols, rows) = console_grid(&s.log.text()).ok_or("log lacks the `console CxR cells` boot line")?;
    s.step("stty size", &[line(&format!("{rows} {cols}"))])?;
    s.step(
        "ls -1 /sbin /bin",
        &[
            line("init"),
            line("sovereign-sh"),
            line("sovereign-compositor"),
            line("sovereign-shell"),
            line("sovereign-terminal"),
            line("sovereign-monitor"),
            line("gabriel-net-angel"),
            line("nettest"),
            line("sovereign-ai"),
            line("uriel-index-angel"),
            line("angelctl"),
            line("baremetal-probe"),
            line("compat-probe"),
            line("sovereign-files"),
            line("fstest"),
            line("wiretest"),
            line("sovereign-browser"),
        ],
    )?;
    let pretty = format!("PRETTY_NAME=\"Sovereign OS {}\"", crate::rootfs::os_release_name());
    s.step("grep PRETTY /etc/os-release", &[line(&pretty)])?;
    licence_steps(s)?;
    compat_steps(s)?;
    probe_steps(s)?;
    // The RAM root is writable.
    s.step("echo persisted > /tmp/s.txt && cat /tmp/s.txt | wc -l", &[line("1")])?;
    // What the terminal's shell wrote on the desktop.
    s.step("cat /tmp/term.txt", &[line("terminal-ok")])?;
    s.step("cat /tmp/clip.txt", &[line("pasted-clip-me-ok")])?;
    // NT sync in the desktop terminal: refused natively, open under `run`.
    for (path, found) in desktop::NTSYNC_FILES {
        s.step(&format!("cat {path}"), &[line(found)])?;
    }
    // What `stty size` said in the terminal snapped to half the screen and
    // then maximized: the pty took each resized grid (TIOCSWINSZ).
    for (path, size) in &tty_sizes {
        s.step(&format!("cat {path}"), &[line(size)])?;
    }
    // The path the Open dialog gave `fstest` on the desktop, and the file
    // index: hits re-hashed by `fstest` (BLAKE3) match the index.
    s.step("cat /tmp/open.txt", &[line("fstest: open: chose /home/user/notes.txt")])?;
    s.step(
        "fstest search marmalade",
        &[
            line("fstest: search: 2 hits"),
            text(" verified /home/user/Documents/recipes.md:3 "),
            text(" verified /home/user/notes.txt:1 "),
        ],
    )?;
    s.step("fstest status", &[text("fstest: status: "), text(" files, ")])?;
    // What the assistant wrote on the desktop once approved, and its audit
    // log: the hash chain holds, and the approval and the write are in it.
    s.step(&format!("cat {}", ai_mock::NOTE_PATH), &[line(ai_mock::NOTE.trim_end())])?;
    let note = format!("{} ({} bytes)", ai_mock::NOTE_PATH, ai_mock::NOTE.len());
    s.step(
        "sovereign-ai --audit",
        &[
            text("sovereign-ai: audit /var/lib/sovereign-ai/audit.jsonl: "),
            text(" entries, hash chain verified (Ophanim's record)"),
            text(&format!(
                "provider: local model server http://{}:{}/v1, model {}",
                ai_mock::ADDR,
                ai_mock::PORT,
                ai_mock::MODEL
            )),
            text("tool: system_info (tier 1, Scout)"),
            text(&format!("approval: #1 requested (tier 2, Scribe) at Michael's gate: create {note}")),
            text(&format!("approval: #1 approved at Michael's gate: create {note}")),
            text(&format!("tool: write_file (tier 2, Scribe): wrote {note}")),
        ],
    )?;
    let from = s.log.len();
    s.step("ps", &[text(" init"), text("sovereign-sh")])?;
    leftovers(&s.log.since(from))?;
    angel_steps(s)?;
    // memfd seals and descriptor passing, as the compositor uses them.
    s.step("wiretest", &[line("wiretest: all 5 checks passed")])?;
    // Networking on a simulated LAN inside the net angel (DHCP, DNS, sinkhole, TCP,
    // TLS 1.3 against the test CA). Threads, getrandom and the RTC clock
    // are the kernel's.
    s.step(
        "gabriel-net-angel --selftest",
        &[
            text("gabriel-net-angel: selftest ok: lease 10.0.2.15/24"),
            text("DNS (EDNS0 1232, TCP fallback)"),
            text("localhost relayed to loopback, DNS stub (UDP, TCP), AF_INET provider (TCP and UDP echo, refusals)"),
        ],
    )?;
    net_steps(s)?;
    browser_steps(s)?;
    // The assistant end to end against a scripted provider: tiers,
    // approvals, snapshot and rollback, the audit chain, key redaction,
    // inspecting this machine's /proc.
    let from = s.log.len();
    // Tier 3 must be a real AetherionFS directory snapshot ('P' ioctls),
    // never the copy fallback (the selftest refuses it on Aetherion too).
    s.step("sovereign-ai --selftest", &[text("sovereign-ai: selftest ok: "), text("tier 3 kernel snapshot+rollback")])?;
    let summary = s.log.since(from);
    let summary = summary.lines().find(|l| l.contains("selftest ok: ")).unwrap_or("").trim().to_string();
    println!("xtask: smoke  {summary}");
    if s.log.text().contains("selftest FAILED") {
        return Err("a selftest failed (gabriel-net-angel or sovereign-ai)".into());
    }
    s.step("/bin/sh -c 'exit 5'; echo child-$?", &[line("child-5")])?;
    drmtest_steps(s)?;
    // ^U erases the typed line (the shell's line editor, in raw mode).
    let from = s.log.len();
    println!("xtask: smoke  $ echo erased-$SMOKE ^U echo kept-$SMOKE");
    s.qmp()?.type_text("echo erased-$SMOKE")?;
    s.qmp()?.ctrl('u')?;
    s.step("echo kept-$SMOKE", &[line("kept-passed")])?;
    if has_line(&s.log.since(from), "erased-passed") {
        return Err("^U: the erased line still ran".into());
    }
    // Editing inside the line and recalling it. The console types no bytes
    // for the arrow keys yet (Aetherion #34), so the editor's ^ keys: ^H
    // erases the X, ^A and ^F x5 move after "echo ", "re" is inserted there;
    // then ^P recalls the line and Enter runs it again.
    println!("xtask: smoke  $ echo edit-$SMOKEX ^H ^A ^F^F^F^F^F re; ^P");
    let from = s.log.len();
    s.qmp()?.type_text("echo edit-$SMOKEX")?;
    for k in ['h', 'a', 'f', 'f', 'f', 'f', 'f'] {
        s.qmp()?.ctrl(k)?;
    }
    s.qmp()?.type_text("re\n")?;
    s.wait_for(from, &[line("reedit-passed")], Duration::from_secs(20), "the edited line")?;
    let from = s.log.len();
    s.qmp()?.ctrl('p')?;
    s.qmp()?.type_text("\n")?;
    s.wait_for(from, &[line("reedit-passed")], Duration::from_secs(20), "the recalled line")?;
    // ^C (ISIG) reaches the foreground child, not the shell; echoed as ^C.
    println!("xtask: smoke  $ /bin/sh -c 'sleep 30'");
    s.qmp()?.type_text("/bin/sh -c 'sleep 30'\n")?;
    std::thread::sleep(Duration::from_millis(1500));
    s.ctrl('c', &[text("^C")])?;
    s.step("echo int-$?", &[line("int-130")])?;
    // ^D on an empty line is end-of-file: the shell leaves, init restarts it.
    s.ctrl('d', &[text("ended: exit code 0; restarting"), text(SH_READY)])?;
    s.step("exit 7", &[text("ended: exit code 7; restarting"), text(SH_READY)])?;
    // Back to the desktop (203), then a clean power-off from its menu (200)
    // through init: sync, then ACPI S5.
    desktop::second_session(s)?;
    Ok(())
}

/// Sovereign Browser on the guest without a window. First the guest
/// fetches the test page from both test servers through the net angel (`nettest`,
/// by checksum). Then the browser renders headless: its start page, and
/// the test page over HTTPS (TLS 1.3 in the browser's process against the
/// TEST-ONLY CA, through the net angel). Each frame must be the one the
/// pinned binary renders on the host, byte for byte.
/// The licence texts on the image (`licence::IMAGE_DIR`): every
/// component's directory is there, and every file has the lines, words and
/// bytes the host's copy has, as the shell's `wc` counts them.
fn licence_steps(s: &mut Smoke) -> Result {
    let files = licence::image_files()?;
    let mut dirs: Vec<&str> = files
        .iter()
        .filter_map(|(p, _)| p.strip_prefix(licence::IMAGE_DIR)?.trim_start_matches('/').split('/').next())
        .collect();
    dirs.dedup();
    s.step(&format!("ls -1 {}", licence::IMAGE_DIR), &dirs.iter().map(|d| line(d)).collect::<Vec<_>>())?;
    for (path, data) in &files {
        s.step(&format!("wc {path}"), &[line(&wc(data))])?;
    }
    Ok(())
}

/// The `virtue-compat` tree (`compat::tree`): musl's loader, brush and
/// coreutils run on Aetherion; `virtue-compat doctor` finds the tree and
/// names the kernel gaps; the stand-in CLI's credentials from the desktop
/// sign-in hold the token the stand-in server gave; `virtue-compat run`
/// confines a program with Landlock (Aetherion v4.2.1, PUI-39): the tree's
/// shell writes its home and `/tmp` and reads the tree, and is refused the
/// demo home, `/etc/angels`, `/var` and `/bin`; brush starts external
/// commands, natively and confined (Aetherion v4.2.2's `waitid`, PUI-40),
/// and makes a hard link in its home (v4.2.2); `/dev/ntsync` opens only
/// under `run` (the console shell closed it for native programs);
/// `/bin/claude` goes through
/// `run` (nothing installed, so it says how to install); `xdg-open` on
/// the console, where no session serves `app.session.open_url`, prints
/// the address for the person.
fn compat_steps(s: &mut Smoke) -> Result {
    let bin = compat::BIN;
    // Run as a program, musl's loader prints its version and usage.
    s.step(compat::MUSL_NAMES[0], &[line("musl libc (x86_64)"), line("Version 1.2.6")])?;
    s.step(&format!("{bin}/bash -c 'echo brush-$((6 * 7)) $BASH_VERSION'"), &[text("brush-42 ")])?;
    // brush starts external commands and collects them (Aetherion v4.2.2,
    // PUI-40: it polls every job with `waitid`): a command, a pipeline, a
    // command substitution, a background job it waits for and an exit
    // status handed back.
    s.step(
        &format!(
            "{bin}/bash -c 'PATH={bin}; uname -s; echo a b c | wc -w; echo sub-$(uname -m); sleep 0 & wait $!; echo job-$?; ls /nonexistent 2>/dev/null || echo ls-failed'; echo brush-$?"
        ),
        &[line("Linux"), line("3"), line("sub-x86_64"), line("job-0"), line("ls-failed"), line("brush-0")],
    )?;
    // coreutils' multicall binary by the name it was started under.
    s.step(&format!("{bin}/uname -sr"), &[line("Linux 6.6.0-aetherion")])?;
    let tree = compat::tree()?;
    let names = tree
        .files
        .iter()
        .chain(tree.licences.iter())
        .map(|(p, _)| p.as_str())
        .chain(tree.links.iter().map(|(p, _)| p.as_str()));
    let in_bin = names.filter(|p| p.starts_with(&format!("{bin}/"))).count() + 1; // + xdg-open
    s.step(&format!("{bin}/ls {bin} | {bin}/wc -l"), &[line(&in_bin.to_string())])?;
    s.step(&format!("{bin}/ls {bin}/bash"), &[line(&format!("{bin}/bash"))])?;
    // The tree's other names are symbolic links (v4.2.0, PUI-34): musl's
    // second name and coreutils' names, each resolved by the kernel.
    for (path, target) in tree.links.iter().filter(|(p, _)| *p == compat::MUSL_NAMES[1] || p.ends_with("/uname")) {
        s.step(&format!("{bin}/readlink {path}"), &[line(target)])?;
    }
    let ca = compat::ca_bundle();
    s.step(
        &format!("{bin}/sha256sum {}", compat::CA_BUNDLE),
        &[line(&format!("{}  {}", crate::browser::sha256(&ca), compat::CA_BUNDLE))],
    )?;
    s.step(
        "virtue-compat doctor",
        &[
            text("ok       musl loader"),
            text("ok       bash (brush)"),
            text("ok       CA certificates"),
            text("missing  program"),
            text("ok       Landlock          ABI 3: run confines claude"),
            text("ok       NT sync           /dev/ntsync opens: run keeps it"),
            // Aetherion v4.3.0's kind 15 reached virtue-compat down the
            // console session's line (init, sovereign-sh), as NT sync does.
            text("ok       W^X opt-in        kind 15 held: run wine passes it on to Wine"),
        ],
    )?;
    // NT sync (Wine 11's in-kernel waits) reaches foreign programs only
    // through `virtue-compat run`: the console shell closed it for what it
    // starts natively, so the tree's shell run directly is refused the
    // device, and the same shell under `run` opens it.
    let probe = "if : < /dev/ntsync; then echo ntsync-open; else echo ntsync-refused; fi";
    s.step(&format!("{bin}/bash -c '{probe}'"), &[line("ntsync-refused")])?;
    s.step(
        &format!("virtue-compat run bash -c '{probe}'; echo run-$?"),
        &[text("keeps Volume rw-, Net rw-, Ntsync rw-"), line("ntsync-open"), line("run-0")],
    )?;
    s.step(
        "claude; echo claude-$?",
        &[text("virtue-compat: claude is not installed (virtue-compat install claude"), line("claude-1")],
    )?;
    // Landlock in force (v4.2.1): the tree's shell, run as a program, may
    // write its home and /tmp and read what the rules name ... (builtins
    // here, so each refusal is the shell's own open).
    let home = virtue_compat::layout::Layout::ram().home.display().to_string();
    s.step(
        "virtue-compat run bash -c 'echo inside > $HOME/ll && echo t > /tmp/ll && read -r h < /etc/hosts && read -r v < $HOME/ll && echo allowed-$v'; echo run-$?",
        &[text("confined by Landlock (ABI 3, "), line("allowed-inside"), line("run-0")],
    )?;
    // ... and nothing else: each refusal falls through to the next, so the
    // last echo runs only when all four were refused.
    s.step(
        "virtue-compat run bash -c 'read -r v < /home/user/notes.txt || read -r v < /etc/angels/gabriel-net.angel || echo x > /var/ll || read -r v < /bin/angelctl || echo refused-4'; echo run-$?",
        &[text("confined by Landlock (ABI 3, "), text("Permission denied"), line("refused-4"), line("run-0")],
    )?;
    // External commands under `run` (v4.2.2): they inherit the confinement.
    // coreutils makes a hard link in the home (`link`, v4.2.2) and reads
    // its count back, and `ls` of the demo home is refused.
    s.step(
        "virtue-compat run bash -c 'uname -s && ln $HOME/ll $HOME/ll2 && stat -c links-%h $HOME/ll && ls /home/user || echo ls-refused'; echo run-$?",
        &[
            text("confined by Landlock (ABI 3, "),
            line("Linux"),
            line("links-2"),
            text("Permission denied"),
            line("ls-refused"),
            line("run-0"),
        ],
    )?;
    // The console shell is not confined, and nothing reached /var.
    s.step(
        &format!("{bin}/cat {home}/ll /tmp/ll; {bin}/cat /var/ll; echo var-$?"),
        &[line("inside"), line("t"), line("var-1")],
    )?;
    // The stand-in CLI's sign-in on the desktop (`desktop::cli_mock_steps`)
    // left its credentials, mode 600, with the token the stand-in server
    // gives for the smoke test's code.
    let token = oauth_serve::access_token(&oauth_serve::code(&oauth_serve::smoke_authorize()));
    let creds = format!("/root/{}", compat_cli_mock::CREDENTIALS);
    s.step(&format!("{bin}/stat -c %a {creds}"), &[line("600")])?;
    s.step(&format!("{bin}/cat {creds}"), &[text(&format!("\"accessToken\":\"{token}\""))])?;
    let url = format!("http://{}", web::plain_address());
    s.step(
        &format!("{} {url}; echo open-$?", sovereign_bridge::session::OPEN_URL_CALLER),
        &[text("xdg-open: the session did not open it ("), line(&url), line("open-3")],
    )?;
    println!(
        "xtask: smoke  virtue-compat tree: musl, brush and coreutils run; brush starts external commands (waitid), natively and confined; a hard link; doctor; Landlock confines run (home, tree and /tmp only); /dev/ntsync only through run; the W^X opt-in (kind 15) reaches virtue-compat; claude and xdg-open answer as they should"
    );
    Ok(())
}

/// `compat-probe --keys` on the console, gated by `virtue_compat::probe`'s
/// table: every check whose fix is filed for a release at or below the
/// pinned kernel must say `ok`, every other one `gap` (`TODO(PUI-N)`, the
/// row's comment), and none may `fail`. A pin bump that fixes an item
/// flips its row; one that does not, or a fix that comes early, stops here
/// until the table says so.
fn probe_steps(s: &mut Smoke) -> Result {
    use virtue_compat::probe::{self, CHECKS, Status};
    let pin = crate::guard::AETHERION_PIN;
    let from = s.log.len();
    println!("xtask: smoke  $ compat-probe --keys");
    s.qmp()?.type_text("compat-probe --keys\n")?;
    s.wait_for(from, &[text("press the Up arrow, then x")], Duration::from_secs(180), "compat-probe")?;
    // The Up arrow, then `x` and Enter: what Up typed is what came before x.
    s.qmp()?.chord(&["up"])?;
    s.qmp()?.type_text("x\n")?;
    let done = format!("compat-probe: {} checks: ", CHECKS.len());
    s.wait_for(from, &[Expect::Ended(done)], Duration::from_secs(60), "compat-probe")?;
    let out = s.log.since(from);
    let mut problems = Vec::new();
    let (mut ok, mut gaps) = (0, 0);
    for c in CHECKS {
        let found =
            out.lines().find_map(|l| probe::parse_report_line(l).filter(|(_, n)| *n == c.name).map(|(st, _)| (st, l)));
        let Some((got, l)) = found else {
            problems.push(format!("{}: no report line", c.name));
            continue;
        };
        let want = probe::expected(c, pin);
        let item = probe::item(c);
        match (got, want) {
            (Status::Ok, Status::Ok) => ok += 1,
            (Status::Gap, Status::Gap) => gaps += 1,
            (Status::Ok, _) => problems.push(format!(
                "{}: ok on {pin}, so {item} is fixed: set its fixed_in in virtue_compat::probe::CHECKS ({})",
                c.name,
                l.trim()
            )),
            (Status::Gap, _) => {
                problems.push(format!("{}: still a gap on {pin}, which should fix {item}: {}", c.name, l.trim()))
            }
            (Status::Fail, _) => problems.push(format!("{}: the check failed: {}", c.name, l.trim())),
        }
    }
    if !problems.is_empty() {
        return Err(format!("compat-probe on Aetherion {pin}:\n  {}", problems.join("\n  ")));
    }
    println!("xtask: smoke  compat-probe on Aetherion {pin}: {ok} ok, {gaps} gaps as expected (TODO(PUI-N) rows)");
    Ok(())
}

/// `lines words bytes`, as `sovereign-sh`'s `wc` prints them for `data`.
fn wc(data: &[u8]) -> String {
    let lines = data.iter().filter(|&&b| b == b'\n').count();
    let words = String::from_utf8_lossy(data).split_whitespace().count();
    format!("{lines} {words} {}", data.len())
}

fn browser_steps(s: &mut Smoke) -> Result {
    let page = web_serve::test_page().ok_or("the pinned release has no test.html")?;
    let sum = format!("{} bytes, fnv1a {:016x}", page.len(), tls_serve::fnv1a(&page));
    s.step(
        &format!("nettest http {} {} {}", web_serve::ADDR, web_serve::PORT, web_serve::TEST_PATH),
        &[text(&format!(": 200, {sum}"))],
    )?;
    s.step(
        &format!("nettest https {} 443 {} {}", tls_serve::ADDR, sovereign_net::testing::HOST, web_serve::HTTPS_PATH),
        &[text(&format!("TLS 1.3 verified, 200, {sum}"))],
    )?;
    let screen = (1280, 800);
    headless(s, screen, "sovereign:start", "")?;
    let dir = web::GUEST_CA_DIR;
    s.step(
        &format!("nettest test-ca {dir} {}", tls_serve::ADDR),
        &[text(&format!("nettest: test CA in {dir}/ca.pem"))],
    )?;
    headless(s, screen, &web::https_address(), &format!("--ca {dir}/ca.pem --hosts {dir}/hosts "))
}

/// `sovereign-browser --headless` on the guest renders `address` exactly as
/// the pinned binary does on the host.
fn headless(s: &mut Smoke, screen: (u32, u32), address: &str, options: &str) -> Result {
    let want = web::render(screen, &[address.to_string()])?;
    if address != "sovereign:start" && want.title != "Network test - Sovereign Browser" {
        return Err(format!("host render of {address}: title {:?}", want.title));
    }
    let line = format!(
        "sovereign-browser --headless --screen {}x{} {options}--out /tmp/browser.ppm {address}",
        screen.0, screen.1
    );
    let from = s.log.len();
    println!("xtask: smoke  $ {line}");
    s.qmp()?.type_text(&format!("{line}\n"))?;
    s.wait_for(
        from,
        &[
            text(&format!("sovereign-browser: shown {address} (")),
            text(&format!(" sha256 {} title {:?}", want.sha256, want.title)),
        ],
        Duration::from_secs(120),
        "the browser's headless render",
    )
    .map_err(|e| format!("{e} (expected sha256 {}, title {:?})", want.sha256, want.title))?;
    println!("xtask: smoke  browser: {address} rendered headless as on the host (sha256 {})", &want.sha256[..16]);
    Ok(())
}

/// What a program that knows nothing of `sovereign-net` sees (Aetherion
/// v4.2.0's `AF_INET`): the C library's resolver asks the net angel's stub
/// on `127.0.0.53` (a `.localhost` name it answers itself, a blocklisted
/// name `NXDOMAIN`), a plain `std::net::TcpStream` to the echo goes through
/// the kernel to the net angel as its provider (the local end is the
/// lease), a denied port is `ECONNREFUSED` and port 53 anywhere but the
/// stub `EACCES`; and the net angel relays `localhost` only for the
/// browser and the assistant.
fn inet_steps(s: &mut Smoke) -> Result {
    s.step("nettest inet-resolve smoke.localhost", &[line("nettest: inet-resolved smoke.localhost: 127.0.0.1")])?;
    s.step(
        "nettest inet-resolve ads.taboola.com",
        &[text("nettest: inet-resolve ads.taboola.com: failed to lookup address information")],
    )?;
    s.step(
        &format!("nettest inet {ECHO_ADDR} 7 100000"),
        &[text(&format!("nettest: inet echo 100000 bytes intact to {ECHO_ADDR}:7 from 10.0.2.15:"))],
    )?;
    let from = s.log.len();
    s.step(
        &format!("nettest inet {ECHO_ADDR} 4317 1"),
        &[text(&format!("nettest: inet {ECHO_ADDR}:4317: Connection refused (os error 111)"))],
    )?;
    s.wait_for(
        from,
        &[text("gabriel-net-angel: refused pid "), text(&format!("'s connection to {ECHO_ADDR}:4317: "))],
        Duration::from_secs(20),
        "the provider's refusal of a denied port",
    )?;
    s.step("nettest inet 10.0.2.3 53 1", &[text("nettest: inet 10.0.2.3:53: Permission denied (os error 13)")])?;
    s.step(
        "nettest connect localhost 1",
        &[text("nettest: connect localhost:1: Blocked (/bin/nettest reaches loopback itself")],
    )?;
    Ok(())
}

/// Live networking: `gabriel-net-angel` (Gabriel's network Angel) on a raw lane of
/// `/dev/aetherion-net` over the virtio NIC and QEMU's user-mode network.
fn net_steps(s: &mut Smoke) -> Result {
    s.step("nettest status --wait 30", &[line("nettest: lease 10.0.2.15/24 gateway 10.0.2.2 dns 10.0.2.3")])?;
    // A real DNS answer from QEMU's resolver at 10.0.2.3.
    s.step("nettest resolve localhost", &[line("nettest: resolved localhost: 127.0.0.1")])?;
    // The sinkhole answers before anything leaves the machine.
    s.step("nettest resolve telemetry.example.com", &[text("nettest: resolve telemetry.example.com: Blocked (")])?;
    // The ad/tracker blocklist (sovereign_net::blocklist) at DNS: the first
    // level of the browser's two (its own request filter is the second).
    s.step(
        "nettest resolve ads.taboola.com",
        &[text("nettest: resolve ads.taboola.com: Blocked (ad/tracker blocklist (taboola.com))")],
    )?;
    s.step(&format!("nettest echo {ECHO_ADDR} 7 100000"), &[text("nettest: echo 100000 bytes intact")])?;
    // TLS 1.3 in the guest's process, verified against the TEST-ONLY CA, to
    // `cargo xtask tls-serve` on the host: 1 MiB compared by checksum.
    let n = 1 << 20;
    let sum = tls_serve::fnv1a(&tls_serve::bytes_body(n));
    s.step(
        &format!("nettest https {} 443 {} /bytes/{n}", tls_serve::ADDR, sovereign_net::testing::HOST),
        &[text(&format!("TLS 1.3 verified, 200, {n} bytes, fnv1a {sum:016x}"))],
    )?;
    // The net angel's deny list (a telemetry port) and the kernel's copy of it.
    s.step(
        &format!("nettest connect {ECHO_ADDR} 4317"),
        &[text(&format!("nettest: connect {ECHO_ADDR}:4317: Blocked ("))],
    )?;
    let from = s.log.len();
    s.step("nettest policy", &[text("nettest: kernel: ")])?;
    let out = s.log.since(from);
    let (total, builtin) = policy_counts(&out).ok_or("nettest policy: no `kernel policy:` line")?;
    if builtin < 5 || total < builtin + 5 {
        return Err(format!(
            "kernel policy: {total} rules, {builtin} built-in; expected 5+ built-in and the net angel's 5"
        ));
    }
    inet_steps(s)?;
    // Nothing the net angel sent was refused by the kernel (no IPv6, no malformed
    // frame) or lost.
    let from = s.log.len();
    s.step("nettest status", &[text("nettest: frames in "), text("nettest: sends lost: ")])?;
    let out = s.log.since(from);
    let none_lost = "sends lost: 0 dropped in Ring 3 (no free transmit slot), 0 kernel busy (EAGAIN), \
                     0 kernel rejected (EINVAL/EMSGSIZE)";
    if !out.contains("kernel-blocked 0,") || !out.contains(none_lost) {
        return Err(format!("the net angel's sends were refused or lost: {}", out.trim()));
    }
    Ok(())
}

/// `(rules, built-in)` from `nettest: kernel policy: N rules, B built-in`.
fn policy_counts(out: &str) -> Option<(usize, usize)> {
    let l = out.lines().find_map(|l| l.split_once("nettest: kernel policy: ").map(|(_, r)| r))?;
    let (total, rest) = l.split_once(" rules, ")?;
    let builtin = rest.split_whitespace().next()?;
    Some((total.parse().ok()?, builtin.parse().ok()?))
}

/// Nothing of the desktop may outlive it: not the shell, not a terminal or
/// the monitor, not a program a terminal ran (only the console's
/// `sovereign-sh` is left), in `ps` output (`PID PPID S COMMAND`).
/// The Nine-Choir Kingdom on the guest: the map of all nine Choirs (with
/// the Angels the manifests declare), the Archangels' hierarchy, what init
/// supervises (both Angels running since boot, never restarted) and one
/// Angel inspected through `/proc`.
fn angel_steps(s: &mut Smoke) -> Result {
    s.step(
        "angelctl choir",
        &[
            line("First Sphere"),
            line("Second Sphere"),
            line("Third Sphere"),
            text("1 Seraphim"),
            text("2 Cherubim"),
            text("3 Ophanim (Thrones)"),
            text("4 Dominions"),
            text("ring 3   dominion-init (/sbin/init, PID 1)"),
            text("5 Virtues"),
            text("6 Powers"),
            text("planned  power-shield-angel"),
            text("7 Principalities"),
            text("realms   Gaming (sovereign-void, planned), DevOps, Studio (sovereign-studio, planned), SystemHealth"),
            text("8 Archangels"),
            text("9 Angels"),
            text("angels   gabriel-net (Gabriel), uriel-index (Uriel)"),
            text("workers  Scout, Scribe, Sentinel, Watcher"),
            line("9 choirs in 3 spheres"),
        ],
    )?;
    s.step(
        "angelctl list",
        &[
            line("4 archangels, 2 angels (/etc/angels)"),
            text("Michael   security: "),
            text("gabriel-net    /bin/gabriel-net-angel"),
            text("uriel-index    /bin/uriel-index-angel"),
            text("workers: Scout reads and inspects"),
        ],
    )?;
    s.step(
        "angelctl status",
        &[
            text("gabriel-net    Gabriel    running  "),
            text("uriel-index    Uriel      running  "),
            line("2 angels supervised by init"),
        ],
    )?;
    let from = s.log.len();
    s.step(
        "angelctl inspect gabriel-net",
        &[
            line("exec         /bin/gabriel-net-angel"),
            line("choir        Angels (rank 9, Third Sphere)"),
            text("process      "),
        ],
    )?;
    let out = s.log.since(from);
    if !out.contains("state        running (pid ") || !out.contains(", 1 start, up ") {
        return Err(format!("gabriel-net is not running from its first start: {}", out.trim()));
    }
    if !out.contains("(gabriel-net-ang)") {
        return Err(format!("angelctl did not find gabriel-net's process in /proc: {}", out.trim()));
    }
    // The bare-metal probe reads the guest's /proc and /sys inventory.
    let from = s.log.len();
    s.step(
        "baremetal-probe",
        &[
            line("## Sovereign OS bare-metal probe"),
            text("kernel: Linux version 6.6.0-aetherion"),
            text("logical CPUs in /proc/cpuinfo)"),
            text("Ethernet [020000] (virtio (Red Hat))"),
            text("eth0: up"),
            // `/sys/bus/usb` since Aetherion v4.2.1 (PUI-24): QEMU's keyboard.
            text(" 0627:0001"),
            text("gabriel-net    Gabriel    running  "),
            text("uriel-index    Uriel      running  "),
            text("/dev/kmsg: the kernel's record log; only the kernel-log capability reads it"),
        ],
    )?;
    let out = s.log.since(from);
    if out.to_ascii_lowercase().contains("52:54:00") {
        return Err(format!("the probe printed the NIC's MAC address: {}", out.trim()));
    }
    println!("xtask: smoke  baremetal-probe: the guest's CPU, PCI, network and Angels, no MAC address");
    Ok(())
}

fn leftovers(ps: &str) -> Result {
    let comms: Vec<&str> = ps
        .lines()
        .filter_map(|l| match l.split_whitespace().collect::<Vec<_>>()[..] {
            [pid, _, _, comm] if pid.parse::<u32>().is_ok() => Some(comm),
            _ => None,
        })
        .collect();
    for gone in ["sovereign-shell", "sovereign-terminal", "sovereign-monitor", "sovereign-ai", "sh"] {
        if comms.contains(&gone) {
            return Err(format!("{gone} outlived the desktop session (ps: {comms:?})"));
        }
    }
    let shells = comms.iter().filter(|c| **c == "sovereign-sh").count();
    if shells != 1 {
        return Err(format!("{shells} sovereign-sh processes after the desktop, expected only the console's"));
    }
    Ok(())
}

/// `(width, height, x, y)` from `drmtest: ready WxH, pointer at X,Y`.
fn parse_ready(log: &str) -> Option<(u32, u32, u32, u32)> {
    let l = log.lines().find_map(|l| l.split_once("drmtest: ready ").map(|(_, r)| r))?;
    let (size, rest) = l.split_once(", pointer at ")?;
    let (w, h) = size.split_once('x')?;
    let pos: String = rest.chars().take_while(|c| c.is_ascii_digit() || *c == ',').collect();
    let (x, y) = pos.split_once(',')?;
    Some((w.parse().ok()?, h.parse().ok()?, x.parse().ok()?, y.parse().ok()?))
}

/// `drmtest` from the shell: mode setting, the colour bars on screen, a page
/// flip event, the mouse moving the pointer through `DIRTYFB`, buttons, the
/// wheel and a key over grabbed evdev devices, then Esc back to the shell.
fn drmtest_steps(s: &mut Smoke) -> Result {
    let from = s.log.len();
    println!("xtask: smoke  $ drmtest");
    s.qmp()?.type_text("drmtest\n")?;
    s.wait_for(
        from,
        &[text("grabbed"), text("drmtest: page flip to fb "), text("drmtest: ready ")],
        Duration::from_secs(60),
        "drmtest start",
    )?;
    let (w, h, px, py) = parse_ready(&s.log.since(from)).ok_or("drmtest: unreadable `ready` line")?;
    let start = Pointer::centred(w, h);
    if (start.x, start.y) != (px, py) {
        return Err(format!("drmtest: pointer starts at {px},{py}, expected the centre"));
    }
    let shot = s.screenshot("drmtest-bars")?;
    if (shot.width, shot.height) != (w, h) {
        return Err(format!("screenshot is {}x{}, drmtest drives {w}x{h}", shot.width, shot.height));
    }
    for (i, &colour) in BARS.iter().enumerate() {
        let x = (2 * i as u32 + 1) * w / 16;
        for y in [h / 8, h - h / 8] {
            shot.expect(x, y, colour, &format!("colour bar {i}"))?;
        }
    }
    shot.expect(px + 8, py + 8, CURSOR, "pointer square")?;
    println!("xtask: smoke  drmtest: {w}x{h} colour bars and pointer on screen");

    // Relative motion moves the square; only the two squares are redrawn.
    let next = start.moved(40, -24);
    let from = s.log.len();
    s.qmp()?.mouse_move(40, -24)?;
    let want = format!("drmtest: pointer at {},{}", next.x, next.y);
    s.wait_for(from, &[Expect::Text(want)], Duration::from_secs(20), "mouse motion")?;
    let shot = s.screenshot("drmtest-moved")?;
    shot.expect(next.x + 8, next.y + 8, CURSOR, "moved pointer square")?;
    shot.expect(px + 8, py + 8, bar_color(px + 8, w), "pointer's old place redrawn")?;
    println!("xtask: smoke  drmtest: pointer moved to {},{} (DIRTYFB)", next.x, next.y);

    let from = s.log.len();
    s.qmp()?.mouse_click("left")?;
    s.wait_for(
        from,
        &[text("drmtest: button left down"), text("drmtest: button left up")],
        Duration::from_secs(20),
        "left click",
    )?;
    let from = s.log.len();
    s.qmp()?.mouse_click("wheel-up")?;
    s.wait_for(from, &[text("drmtest: wheel ")], Duration::from_secs(20), "wheel")?;
    let from = s.log.len();
    s.qmp()?.type_text("a")?;
    s.wait_for(from, &[text("drmtest: key 30 pressed")], Duration::from_secs(20), "key over evdev")?;

    // Esc ends it; the display goes back to the console and the keys typed
    // meanwhile never reach the shell.
    let from = s.log.len();
    s.qmp()?.chord(&["esc"])?;
    s.wait_for(from, &[text("drmtest: Esc pressed"), text("drmtest: done")], Duration::from_secs(20), "Esc")?;
    s.step("echo back-$SMOKE", &[line("back-passed")])?;
    Ok(())
}

/// init's line closing the kernel log (kind 13) and the inet provider role
/// (kind 12) for its children (Aetherion v4.2.0).
const KERNEL_LOG_SCOPED: &str = "dominion-init: kernel log: /dev/kmsg readable only by raphael-flight; only gabriel-net \
                                 may register as the /dev/aetherion-inet provider";

/// init's line closing the W^X opt-in (Aetherion v4.3.0's kind 15) for
/// every child but the session.
const WX_SCOPED: &str = "dominion-init: W^X opt-in: kind 15 only along the session's line to virtue-compat run wine \
                         (sovereign-compositor, sovereign-shell, sovereign-terminal, sovereign-sh, virtue-compat); \
                         no Angel holds it";

/// init's line before it asks for the `/data` passphrase.
const DATA_LOCKED: &str = "dominion-init: /data: SOVDATA holds an encrypted volume; type its passphrase to unlock it";
/// The file each `[logs]` boot writes on `/data` (boot 2 reads boot 1's).
const DATA_SMOKE_FILE: &str = "/data/sovereign-smoke";
/// init's prompt for it.
const PROMPT_DATA: &str = dominion_init::data::PROMPT;

/// The init line of a stick that serves the record files.
const RECORDS_SERVED: &str =
    "dominion-init: boot-stick records: /dev/aetherion-logs serves 8 record files; only raphael-flight may write them";
/// The guest's MAC address in any case: never in a record.
fn has_mac(b: &[u8]) -> bool {
    String::from_utf8_lossy(b).to_ascii_lowercase().contains(MAC)
}

/// ci's `[logs]` stage: boot `art` (a dev image with `SOVLOGS` and an
/// encrypted `SOVDATA`) twice from one writable copy, under AMD-Vi with a
/// foreign NVMe drive. Each boot, PID 1 unlocks `/data` with the TEST-ONLY
/// passphrase typed on the console (boot 1 after a wrong one), and the
/// console shell writes the boot's number there; boot 2 reads boot 1's.
pub fn logs_smoke(art: &Artifacts, no_kvm: bool) -> Result {
    let tag = "logs";
    let started = Instant::now();
    let opts = Opts { smoke: true, headless: true, amd_iommu: true, foreign_nvme: true, no_kvm, ..Opts::default() };
    let base = fs::read(&art.usb).map_err(|e| format!("{}: {e}", art.usb.display()))?;
    let files = prepare(&opts, tag)?;
    let (usb, writable) = stick(art, tag)?;
    if !writable {
        return Err("the [logs] stage needs an image with SOVLOGS".into());
    }
    // What the kernel logs of PCR 8, which the recorder must find in the
    // kernel log and match against the dev marker's value.
    let measured = kernel::measure(&art.kernel)?;
    let pcr8 = &measured.pcr8[..8];
    for boot in 1..=2u64 {
        let cmd = command(&opts, (&usb, true), &files)?;
        logs_boot(cmd, &files, boot, pcr8)?;
    }
    let mut problems = Vec::new();
    if let Some((disk, before)) = &files.foreign {
        match fs::read(disk) {
            Ok(b) if image::blake3_hex(&b) == *before => {}
            Ok(_) => problems.push(format!("the foreign NVMe drive {} was WRITTEN", disk.display())),
            Err(e) => problems.push(format!("{}: {e}", disk.display())),
        }
    }
    let after = fs::read(&usb).map_err(|e| format!("{}: {e}", usb.display()))?;
    let records = esp::log_records(&base)?;
    if esp::log_records(&after)? != records {
        problems.push("the SOVLOGS layout (names, sizes, chains) changed".into());
    }
    // Only the two record files and the data volume may differ from the
    // image as built.
    let allowed: Vec<&esp::LogRecord> =
        records.iter().filter(|r| r.name == "RECORD00.LOG" || r.name == "RECORD01.LOG").collect();
    let (data_off, data_len) = esp::partition_range(&base, esp::DATA_PART_NAME, esp::DATA_TYPE)?;
    if esp::partition_range(&after, esp::DATA_PART_NAME, esp::DATA_TYPE)? != (data_off, data_len) {
        problems.push("the SOVDATA partition moved or changed size".into());
    }
    let in_data = |off: u64| off >= data_off && off + 512 <= data_off + data_len;
    let mut data_changed = 0usize;
    let mut changed = 0usize;
    if after.len() != base.len() {
        problems.push("the stick changed size".into());
    } else {
        for (i, (a, b)) in after.chunks(512).zip(base.chunks(512)).enumerate() {
            if a != b {
                changed += 1;
                let off = (i * 512) as u64;
                if in_data(off) {
                    data_changed += 1;
                } else if !allowed.iter().any(|r| r.covers(off, 512)) {
                    problems.push(format!("the stick changed outside RECORD00/01.LOG and SOVDATA, at byte {off}"));
                    break;
                }
            }
        }
    }
    let out = out_dir().join("flight-logs-smoke");
    let named: Vec<(String, Vec<u8>)> = records.iter().map(|r| (r.name.clone(), r.read(&after))).collect();
    match devprobe::unpack(&named, &out) {
        Ok(found) => {
            for u in &found {
                let want = match u.record.as_str() {
                    "RECORD00.LOG" => Some(1),
                    "RECORD01.LOG" => Some(2),
                    _ => None,
                };
                let Some(slot) = &u.slot else {
                    if want.is_some() {
                        problems.push(format!("{}: no boot wrote it", u.record));
                    }
                    continue;
                };
                if want != Some(slot.seq) {
                    problems.push(format!("{} holds boot {} (expected {want:?})", u.record, slot.seq));
                }
                let get = |suffix: &str| {
                    slot.files.iter().find(|(p, _)| p.ends_with(suffix)).map(|(_, b)| String::from_utf8_lossy(b))
                };
                let stored =
                    format!("the boot stick's SOVLOGS {} (sovereign-flight-slot/1, boot {})", u.record, slot.seq);
                match get("boot-latest.md") {
                    Some(md) if md.contains(&format!("- stored: RAM root and {stored}")) => {}
                    _ => problems.push(format!("{}: boot-latest.md does not say it is stored there", u.record)),
                }
                match get("-aetherion/MANIFEST.txt") {
                    Some(m)
                        if m.contains(&format!("and to {stored}\n"))
                            && m.contains("note = Sovereign OS policy: no MAC address in this bundle\n") => {}
                    _ => problems.push(format!("{}: MANIFEST.txt lacks its storage or MAC-policy note", u.record)),
                }
                if !slot.files.iter().any(|(p, _)| p == "boot-latest.json") {
                    problems.push(format!("{}: no boot-latest.json", u.record));
                }
                // The kernel's record log (/dev/kmsg, Aetherion v4.2.0): the
                // facts in the summary, the boot log in the bundle.
                let md = get("boot-latest.md").unwrap_or_default();
                for want in [
                    "## Kernel (/dev/kmsg)".to_string(),
                    format!("- PCR 8: {pcr8}.."),
                    "- Ring 3: SMEP on, SMAP on, UMIP on".into(),
                    format!("kernel: PCR 8 {pcr8}.. = the kernel this image was built with"),
                    "- iommu: IOMMU: AMD-Vi default-deny on ".into(),
                    "- interrupt remapping: ".into(),
                    "- nvme: ".into(),
                    "- boot section: ".into(),
                    " kernel records up to /sbin/init (facts read from these alone)".into(),
                ] {
                    if !md.contains(&want) {
                        problems.push(format!("{}: boot-latest.md lacks {want:?}", u.record));
                    }
                }
                // The kernel's facts are fixed once its boot section is read:
                // one timeline line (the recorder's own console lines, which
                // /dev/kmsg also carries, must never feed them back).
                let noted = md.matches("  kernel log: aetherion ").count();
                if noted != 1 {
                    problems.push(format!("{}: {noted} kernel-log lines on the timeline (expected 1)", u.record));
                }
                match get("-aetherion/log/kernel.txt") {
                    Some(k) if k.contains(&kernel::version_line()) && k.contains(&kernel::logged_pcr8(&measured)) => {}
                    Some(_) => problems.push(format!(
                        "{}: log/kernel.txt lacks the kernel's release or attest (PCR 8) line",
                        u.record
                    )),
                    None => problems.push(format!("{}: no log/kernel.txt in the bundle", u.record)),
                }
                if get("-aetherion/MANIFEST.txt").is_some_and(|m| m.contains("note = log/kernel.txt")) {
                    problems.push(format!("{}: MANIFEST.txt still notes the kernel log as unreadable", u.record));
                }
                if slot.files.iter().any(|(_, b)| String::from_utf8_lossy(b).contains(FOREIGN_SERIAL)) {
                    problems.push(format!("{}: a record holds the NVMe drive's serial number", u.record));
                }
                if slot.files.iter().any(|(_, b)| has_mac(b)) {
                    problems.push(format!("{}: a record holds the NIC's MAC address", u.record));
                }
                println!(
                    "xtask: smoke  [{tag}] {}: boot {} rev {}, {} files{}, bundle checked -> {}",
                    u.record,
                    slot.seq,
                    slot.rev,
                    slot.files.len(),
                    if slot.omitted.is_empty() { String::new() } else { format!(" ({} omitted)", slot.omitted.len()) },
                    u.dir.as_ref().map_or_else(String::new, |d| d.display().to_string())
                );
            }
        }
        Err(e) => problems.push(e),
    }
    // The data volume, read on the host: boot 2's file, unlocked with the
    // passphrase alone, and nothing of it in clear on the stick.
    let volume = after.get(data_off as usize..(data_off + data_len) as usize).unwrap_or_default();
    let name = DATA_SMOKE_FILE.trim_start_matches("/data");
    match datavol::read_file(volume, name, datavol::SMOKE_PASSPHRASE) {
        Ok(b) if b == b"boot 2\n" => {}
        Ok(b) => problems.push(format!("SOVDATA {name} reads {:?}, not \"boot 2\"", String::from_utf8_lossy(&b))),
        Err(e) => problems.push(format!("SOVDATA {name}: {e}")),
    }
    if datavol::read_file(volume, datavol::README_PATH, b"not the passphrase").is_ok() {
        problems.push("SOVDATA unlocks with a wrong passphrase".into());
    }
    if volume.windows(7).any(|w| w == b"boot 2\n") || volume.windows(16).any(|w| w == &datavol::README.as_bytes()[..16])
    {
        problems.push("SOVDATA holds plaintext".into());
    }
    if data_changed == 0 {
        problems.push("nothing was written inside SOVDATA".into());
    }
    if problems.is_empty() {
        println!(
            "xtask: smoke  [{tag}] PASS in {}s: two boots recorded on SOVLOGS and /data unlocked by PID 1 \
             ({changed} blocks changed, all inside RECORD00/01.LOG or SOVDATA ({data_changed}); GPT, ESP and FAT \
             metadata identical; boot 2's file read on the host with the passphrase, no plaintext), foreign NVMe \
             drive unchanged",
            started.elapsed().as_secs()
        );
        Ok(())
    } else {
        Err(format!("smoke [{tag}] FAILED:\n  {}", problems.join("\n  ")))
    }
}

/// One boot of the `[logs]` stage: the recorder takes slot `boot - 1` and
/// writes it; the console shell cannot read the records; power off.
fn logs_boot(mut cmd: Command, files: &RunFiles, boot: u64, pcr8: &str) -> Result {
    let tag = format!("logs-boot{boot}");
    let log_path = out_dir().join(format!("smoke-{tag}.log"));
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("cannot start QEMU: {e}"))?;
    let log = Log(Arc::new(Mutex::new(Vec::new())));
    let mut stdout = child.stdout.take().ok_or("no QEMU stdout")?;
    let sink = log.clone();
    let reader = std::thread::spawn(move || {
        let mut chunk = [0u8; 4096];
        while let Ok(n) = stdout.read(&mut chunk) {
            if n == 0 {
                break;
            }
            if let Ok(mut g) = sink.0.lock() {
                g.extend_from_slice(&chunk[..n]);
            }
        }
    });
    let mut s = Smoke { tag: tag.clone(), child, log: log.clone(), qmp: None, qmp_path: files.qmp.clone() };
    println!("xtask: smoke  [{tag}] booting the SOVLOGS stick...");
    let record = format!("RECORD{:02}.LOG", boot - 1);
    let steps = (|| -> Result {
        // PID 1 asks for the /data passphrase before the first session.
        s.wait_for(
            0,
            &[text(BANNER), text(DATA_LOCKED), text(PROMPT_DATA)],
            Duration::from_secs(180),
            "the /data prompt",
        )?;
        let pass = String::from_utf8_lossy(datavol::SMOKE_PASSPHRASE).into_owned();
        let unlocked = if boot == 1 {
            // A wrong passphrase first: refused, the kernel's back-off waited out, asked again.
            let from = s.log.len();
            println!("xtask: smoke  [{tag}] a wrong /data passphrase");
            s.qmp()?.type_text("not the passphrase\n")?;
            s.wait_for(
                from,
                &[text("dominion-init: /data: wrong passphrase (1 of 5); the next try waits "), text(PROMPT_DATA)],
                Duration::from_secs(60),
                "the wrong passphrase refused",
            )?;
            "dominion-init: /data: unlocked after 1 wrong passphrase(s) (SOVDATA mounted for every program)"
        } else {
            "dominion-init: /data: unlocked (SOVDATA mounted for every program)"
        };
        let from = s.log.len();
        println!("xtask: smoke  [{tag}] the /data passphrase");
        s.qmp()?.type_text(&format!("{pass}\n"))?;
        s.wait_for(from, &[text(unlocked)], Duration::from_secs(60), "/data unlocked")?;
        s.wait_for(
            0,
            &[
                text(BANNER),
                text(RECORDS_SERVED),
                text(KERNEL_LOG_SCOPED),
                text("dominion-init: Raphael: started angel raphael-flight (pid "),
                text("raphael-flight-angel: kernel log: reading /dev/kmsg (the kernel's record log)"),
                text(&format!("; PCR 8 {pcr8}.., UMIP on, ")),
                text(&format!(
                    "raphael-flight-angel: boot stick: this boot's record goes to SOVLOGS {record} (boot {boot}, \
                     sovereign-flight-slot/1, 256 KiB, overwritten in place)"
                )),
                text(&format!(
                    "raphael-flight-angel: record written to the boot stick: {record} (boot {boot}, rev 1, "
                )),
                text(desktop::READY),
            ],
            Duration::from_secs(180),
            "boot and the first record on the stick",
        )?;
        println!("xtask: smoke  [{tag}] {record} written by the flight recorder; Ctrl+Alt+Backspace");
        let from = s.log.len();
        s.qmp()?.chord(&["ctrl", "alt", "backspace"])?;
        s.wait_for(from, &[text(SH_READY), text("# ")], Duration::from_secs(45), "switch to the console")?;
        // The shell (forked by init with an empty Logs scope) holds no Logs
        // capability: not even READ.
        s.step(
            "cat /dev/aetherion-logs/RECORD00.LOG",
            &[line("cat: /dev/aetherion-logs/RECORD00.LOG: Permission denied")],
        )?;
        // Nor the kernel log (kind 13, the flight recorder's alone).
        s.step("cat /dev/kmsg", &[line("cat: /dev/kmsg: Permission denied")])?;
        // /data is mounted for every program, but only PID 1 may unlock it:
        // a forked child's kind-14 capability never carries EXECUTE.
        s.step("cat /dev/aetherion-data", &[line("cat: /dev/aetherion-data: Permission denied")])?;
        s.step(
            &format!("cat {}", datavol::README_PATH.replacen('/', "/data/", 1)),
            &[line(datavol::README.trim_end())],
        )?;
        if boot == 2 {
            s.step(&format!("cat {DATA_SMOKE_FILE}"), &[line("boot 1")])?;
        }
        s.step(
            &format!("echo boot {boot} > {DATA_SMOKE_FILE} && cat {DATA_SMOKE_FILE}"),
            &[line(&format!("boot {boot}"))],
        )?;
        // A program `virtue-compat run` starts keeps no data-volume
        // capability (kind 14, DataVolume): /data is out of its reach even
        // without Landlock (--unconfined), so no sign-in token lands on the
        // stick (D3). Only `run wine` keeps it, for its prefixes there.
        s.step(
            &format!(
                "virtue-compat run --unconfined bash -c 'read -r v < {DATA_SMOKE_FILE} && echo data-reached || echo data-refused'"
            ),
            &[line("data-refused")],
        )?;
        let from = s.log.len();
        println!("xtask: smoke  $ poweroff");
        s.qmp()?.type_text("poweroff\n")?;
        s.wait_for(from, &[text("dominion-init: shutdown requested: ")], Duration::from_secs(30), "poweroff")
    })();
    if steps.is_err() {
        let _ = s.child.kill();
    }
    let deadline = Instant::now() + Duration::from_secs(30);
    let exit = loop {
        match s.child.try_wait() {
            Ok(Some(st)) => break Some(st),
            Ok(None) if Instant::now() > deadline => {
                let _ = s.child.kill();
                let _ = s.child.wait();
                break None;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(100)),
            Err(_) => break None,
        }
    };
    let _ = reader.join();
    let text = log.text();
    let _ = fs::File::create(&log_path).and_then(|mut f| f.write_all(text.as_bytes()));
    let mut problems = Vec::new();
    match (steps, exit) {
        (Err(e), _) => problems.push(e),
        (Ok(()), Some(st)) if st.success() => {}
        (Ok(()), _) => problems.push("QEMU did not power off cleanly".into()),
    }
    for bad in FORBIDDEN.iter().chain(&["boot stick: cannot write", "record not kept on the stick"]) {
        if text.contains(bad) {
            problems.push(format!("log contains {bad:?}"));
        }
    }
    let leaked = kernel_addresses(&text);
    if !leaked.is_empty() {
        problems
            .push(format!("log shows kernel addresses (Aetherion's console is pointer-free since v4.1.0): {leaked:?}"));
    }
    if problems.is_empty() {
        println!("xtask: smoke  [{tag}] ok (log {})", log_path.display());
        Ok(())
    } else {
        let tail: Vec<&str> = text.lines().rev().take(30).collect::<Vec<_>>().into_iter().rev().collect();
        eprintln!("---- last lines of {} ----\n{}\n----", log_path.display(), tail.join("\n"));
        Err(format!("smoke [{tag}] FAILED:\n  {}", problems.join("\n  ")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kernel_addresses_are_found() {
        let old = "  hhdm        0xffff800000000000\n  gdt         base 0xffffffff803ab020 limit 0x37\n\
                   heap at 0xffffe08000000000 and again 0xffff800000000000\n";
        assert_eq!(kernel_addresses(old), ["0xffff800000000000", "0xffffffff803ab020", "0xffffe08000000000"]);
        let user = "ld-musl at 0x7f0000000000, MSI 0xfee00000, colour 0xffffff, mask 0x00007fffffffffff";
        assert!(kernel_addresses(user).is_empty());
    }

    #[test]
    fn wc_counts() {
        assert_eq!(wc(b""), "0 0 0");
        assert_eq!(wc(b"MIT License\n\nCopyright (c) 2026\n"), "3 5 32");
        assert_eq!(wc(b"no newline"), "0 2 10");
    }

    #[test]
    fn line_matching() {
        let t = "sovereign:/# echo smoke-$SMOKE\r\nsmoke-passed\r\nsovereign:/# ";
        assert!(has_line(t, "smoke-passed"));
        assert!(!has_line(t, "smoke-"));
        assert!(!has_line("x smoke-passed", "smoke-passed"));
    }

    #[test]
    fn nothing_of_the_desktop_left() {
        let ok = "ps\r\n  PID  PPID S COMMAND\r\n    1     0 R init\r\n   40     1 R sovereign-sh\r\n";
        assert!(leftovers(ok).is_ok());
        assert!(leftovers(&format!("{ok}\r\n# ")).is_ok(), "the prompt and short lines");
        assert!(leftovers(&format!("{ok}   41    30 R sh\r\n")).is_err(), "an orphaned `sh -c`");
        assert!(leftovers(&format!("{ok}   42     1 R sovereign-sh\r\n")).is_err(), "a terminal's shell");
        assert!(leftovers(&format!("{ok}   43    20 R sovereign-monitor\r\n")).is_err());
        let net = "    1     0 R init\r\n    9     1 S gabriel-net-ang\r\n   40     1 R sovereign-sh\r\n";
        assert!(leftovers(net).is_ok(), "the network Angel stays");
    }

    #[test]
    fn ended_lines_only() {
        let half = "boot\r\nsovereign-compositor: ready 1280x8";
        assert!(!has_ended(half, "sovereign-compositor: ready "));
        let whole = "boot\r\nsovereign-compositor: ready 1280x800, pointer at 640,400\r\n";
        assert!(has_ended(whole, "sovereign-compositor: ready "));
        assert!(has_ended(whole, "boot"));
    }

    #[test]
    fn kernel_policy_line() {
        let out = "nettest policy\r\nnettest: kernel policy: 10 rules, 5 built-in\r\n";
        assert_eq!(policy_counts(out), Some((10, 5)));
        assert_eq!(policy_counts("nettest: kernel: 1 NICs"), None);
    }

    #[test]
    fn drmtest_ready_line() {
        let log = "x\r\ndrmtest: ready 1280x800, pointer at 640,400 (move the mouse; Esc ends)\r\n";
        assert_eq!(parse_ready(log), Some((1280, 800, 640, 400)));
        assert_eq!(parse_ready("drmtest: ready soon"), None);
    }

    #[test]
    fn grid_from_the_boot_line() {
        let log = "  aetherion   v3.1.2 (d0576be5b48a)\r\n  framebuffer 2560x1440 32bpp (r8@16 g8@8 b8@0), console 320x90 cells\r\n";
        assert_eq!(console_grid(log), Some((320, 90)));
        assert_eq!(console_grid("no framebuffer"), None);
    }

    #[test]
    fn foreign_disk_is_deterministic_and_not_aetherionfs() {
        let d = foreign_disk();
        assert_eq!(d.len(), FOREIGN_MIB << 20);
        assert_eq!(&d[512..520], b"EFI PART");
        assert_eq!(image::blake3_hex(&d), image::blake3_hex(&foreign_disk()));
    }
}
