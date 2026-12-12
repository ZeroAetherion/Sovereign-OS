// SPDX-License-Identifier: GPL-2.0-only
//! QEMU: the USB image booted the way a desktop boots a stick, plus the
//! root volume on NVMe and a USB keyboard.
//!
//! * q35 + OVMF (fresh NVRAM copy each run), KVM when usable;
//! * an IOMMU first (Popcorn attaches xHCI and NVMe only behind one):
//!   Intel VT-d by default, AMD-Vi with `--amd-iommu`;
//! * the USB image `readonly=on` as `usb-storage` on `qemu-xhci`, booted;
//! * `usb-kbd` on a root port of the same xHCI (the console's input);
//! * NVMe namespace 1 = a scratch *copy* of `rootfs.img` (the build output
//!   is never modified);
//! * serial = the kernel console (and user-space stdout/stderr).
//!
//! `--smoke` drives the shell over QMP and checks the serial log.

use std::fs;
use std::io::{BufRead, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::qmp::Qmp;
use crate::{Artifacts, Opts, Result, out_dir};

/// What the kernel prints on entry (v3.1.0 still says v3.0).
pub const BANNER: &str = "Popcorn v3.0 Framekernel: Ring 0 Online";
/// The shell's ready line (`sovereign_sh::READY`).
const SH_READY: &str = "sovereign-sh: ready";
/// Never acceptable in a log.
const FORBIDDEN: &[&str] = &[
    "KERNEL PANIC",
    "DOUBLE PANIC",
    "nested CPU exception",
    "popcorn-frame: unhandled",
    "handler returned from",
    "panicked at",
    "no /sbin/init on the volume",
    "/sbin/init failed to start",
    "finished: exit code",
    "finished: killed by signal",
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
    disk: PathBuf,
    qmp: PathBuf,
}

fn prepare(art: &Artifacts, tag: &str) -> Result<RunFiles> {
    let dir = out_dir().join("run");
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let vars_template = find_firmware(
        "OVMF_VARS",
        &["/usr/share/OVMF/OVMF_VARS_4M.fd", "/usr/share/OVMF/OVMF_VARS.fd", "/usr/share/edk2/x64/OVMF_VARS.4m.fd"],
    )?;
    let files = RunFiles {
        vars: dir.join(format!("OVMF_VARS-{tag}.fd")),
        disk: dir.join(format!("rootfs-{tag}.img")),
        qmp: dir.join(format!("qmp-{tag}.sock")),
    };
    let copy = |from: &Path, to: &Path| {
        let _ = fs::remove_file(to);
        fs::copy(from, to).map(|_| ()).map_err(|e| format!("copy {} -> {}: {e}", from.display(), to.display()))
    };
    copy(&vars_template, &files.vars)?;
    copy(&art.rootfs, &files.disk)?;
    let _ = fs::remove_file(&files.qmp);
    Ok(files)
}

fn command(opts: &Opts, art: &Artifacts, files: &RunFiles) -> Result<Command> {
    let code = find_firmware(
        "OVMF_CODE",
        &["/usr/share/OVMF/OVMF_CODE_4M.fd", "/usr/share/OVMF/OVMF_CODE.fd", "/usr/share/edk2/x64/OVMF_CODE.4m.fd"],
    )?;
    let mut c = Command::new(std::env::var_os("QEMU").unwrap_or_else(|| "qemu-system-x86_64".into()));
    c.args(["-machine", "q35", "-m", opts.memory.as_deref().unwrap_or("1G")])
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
    c.arg("-drive")
        .arg(format!("if=none,id=stick,format=raw,readonly=on,file={}", art.usb.display()))
        .args(["-device", "qemu-xhci,id=xhci"])
        .args(["-device", "usb-storage,bus=xhci.0,drive=stick,bootindex=0"])
        .args(["-device", "usb-kbd,bus=xhci.0"])
        .arg("-drive")
        .arg(format!("if=none,id=nvm,format=raw,file={}", files.disk.display()))
        .args(["-device", "nvme,serial=sovereign0,drive=nvm"])
        .arg("-qmp")
        .arg(format!("unix:{},server=on,wait=off", files.qmp.display()));
    if !opts.no_kvm && kvm_usable() {
        c.args(["-enable-kvm", "-cpu", "host"]);
    } else {
        if !opts.no_kvm {
            eprintln!("xtask: /dev/kvm not usable, using TCG (slow)");
        }
        // TCG's `max` implements x86-64-v3, Popcorn's floor.
        c.args(["-cpu", "max"]);
    }
    if opts.headless || opts.smoke {
        c.args(["-display", "none"]);
    }
    Ok(c)
}

/// Boot interactively, or run the smoke test with `--smoke`.
pub fn run(opts: &Opts, art: &Artifacts) -> Result {
    let tag = if opts.amd_iommu { "amd" } else { "intel" };
    let files = prepare(art, tag)?;
    let mut cmd = command(opts, art, &files)?;
    if opts.smoke {
        return smoke(cmd, &files, tag);
    }
    println!(
        "xtask: booting {} ({} IOMMU). Type in the QEMU window, or type lines here (sent as USB key presses; \
         a line `^C` sends Ctrl+C). Ctrl+C here quits QEMU.",
        art.usb.display(),
        if opts.amd_iommu { "AMD-Vi" } else { "Intel VT-d" }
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
        let r = if line.trim() == "^C" { q.interrupt() } else { q.type_text(&format!("{line}\n")) };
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

/// What a smoke step waits for.
enum Expect {
    /// A substring of the log after the step started.
    Text(&'static str),
    /// A whole output line after the step started.
    Line(&'static str),
}

struct Smoke {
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
                Expect::Text(t) => text.contains(t),
                Expect::Line(l) => has_line(&text, l),
            });
            if ok {
                return Ok(());
            }
            if let Ok(Some(st)) = self.child.try_wait() {
                return Err(format!("{what}: QEMU exited early ({st})"));
            }
            if Instant::now() > deadline {
                return Err(format!("{what}: timed out after {}s", timeout.as_secs()));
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
}

fn smoke(mut cmd: Command, files: &RunFiles, tag: &str) -> Result {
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
    let mut s = Smoke { child, log: log.clone(), qmp: None, qmp_path: files.qmp.clone() };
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
    for want in [BANNER, "popcornfs   mounted ns1", "/sbin/init started as pid", "sovereign-init: Sovereign OS"] {
        if !text.contains(want) {
            problems.push(format!("log lacks {want:?}"));
        }
    }
    for bad in FORBIDDEN {
        if text.contains(bad) {
            problems.push(format!("log contains {bad:?}"));
        }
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
    // Boot -> Popcorn -> sovereign-init (pid 1) -> sovereign-sh, ready on the console.
    s.wait_for(
        0,
        &[
            Expect::Text(BANNER),
            Expect::Text("sovereign-init: Sovereign OS"),
            Expect::Text(SH_READY),
            Expect::Text("# "),
        ],
        Duration::from_secs(180),
        "boot to the shell",
    )?;
    println!("xtask: smoke  shell ready");
    // Typed on the USB keyboard; `$SMOKE` keeps the echoed input from matching.
    s.step("export SMOKE=passed; echo smoke-$SMOKE", &[Expect::Line("smoke-passed")])?;
    s.step("uname -sr", &[Expect::Line("Linux 6.6.0-popcorn")])?;
    s.step("ls -1 /sbin /bin", &[Expect::Line("init"), Expect::Line("sovereign-sh")])?;
    s.step("grep PRETTY /etc/os-release", &[Expect::Line("PRETTY_NAME=\"Sovereign OS 0.1.0 (Phase 1)\"")])?;
    s.step("echo persisted > /tmp/s.txt && cat /tmp/s.txt | wc -l", &[Expect::Line("1")])?;
    s.step("ps", &[Expect::Text(" init"), Expect::Text("sovereign-sh")])?;
    s.step("/bin/sh -c 'exit 5'; echo child-$?", &[Expect::Line("child-5")])?;
    // ^C reaches the foreground child, not the shell.
    let from = s.log.len();
    println!("xtask: smoke  $ /bin/sh -c 'sleep 30'   (then Ctrl+C)");
    s.qmp()?.type_text("/bin/sh -c 'sleep 30'\n")?;
    std::thread::sleep(Duration::from_millis(1500));
    s.qmp()?.interrupt()?;
    s.wait_for(from, &[Expect::Text("^C")], Duration::from_secs(20), "Ctrl+C")?;
    s.step("echo int-$?", &[Expect::Line("int-130")])?;
    // `exit` ends the shell; init restarts it.
    s.step("exit 7", &[Expect::Text("ended: exit code 7; restarting"), Expect::Text(SH_READY)])?;
    // Clean power-off through init.
    s.step("poweroff", &[Expect::Text("sovereign-init: shutdown requested: power off")])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_matching() {
        let t = "sovereign:/# echo smoke-$SMOKE\r\nsmoke-passed\r\nsovereign:/# ";
        assert!(has_line(t, "smoke-passed"));
        assert!(!has_line(t, "smoke-"));
        assert!(!has_line("x smoke-passed", "smoke-passed"));
    }
}
