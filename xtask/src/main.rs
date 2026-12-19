// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: GPL-2.0-only
//! Sovereign OS host build runner (`cargo xtask ...`).
//!
//! Host-only: never shipped on an image. GPL-2.0-only because it links
//! Aetherion's `cherub-fs` and carries Aetherion's image writer (`esp.rs`).

mod ai_mock;
mod browser;
mod choir;
mod compat;
mod compat_dev;
mod datavol;
mod deps;
mod devprobe;
mod elf;
mod esp;
mod fonts;
mod guard;
mod image;
mod kernel;
mod licence;
mod limine;
mod oauth_serve;
mod qemu;
mod qmp;
mod rootfs;
mod screen;
mod secrets;
mod third_party;
mod tls_serve;
mod tui;
mod user;
mod web_serve;
mod wine;

use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

/// Result with a human-readable error.
pub type Result<T = ()> = std::result::Result<T, String>;

const USAGE: &str = "\
cargo xtask <command> [options]

commands:
  build          guardrails, Aetherion kernel (pinned submodule), dominion-init,
                 sovereign-sh, sovereign-compositor, sovereign-shell, sovereign-terminal,
                 sovereign-monitor, the Angels (gabriel-net-angel, uriel-index-angel)
                 and angelctl, sovereign-ai, sovereign-files, drmtest (static
                 x86_64-unknown-linux-musl), AetherionFS root
                 volume target/sovereign/rootfs.img, USB image
  check          guardrails only: pinned + clean kernel/aetherion, forbid(unsafe_code),
                 SDK SAFETY comments, licences per LICENSING.md (MPL-2.0 LICENSE, crate
                 manifests, source headers), dependency gate (exact workspace licences,
                 permissive third-party licences, no GPL/LGPL/AGPL, no C-compiling crates
                 such as cc, ring, aws-lc-sys), Angel manifests
                 and the Nine-Choir Kingdom naming convention
  test           host unit tests (cargo test --workspace)
  qemu           build, then boot the USB image in QEMU (q35 + OVMF) with a USB
                 keyboard and mouse and no NVMe: the root volume is the image's rootfs.img
                 module, in RAM. Type in the QEMU window, or type lines in this
                 terminal: they are sent as USB key presses (`^C`, `^D` or `^U`
                 alone on a line sends that control key)
  usb-image      build the read-only Limine UEFI USB image (a regular file only;
                 never a device), with the root volume as the Limine module
                 /boot/rootfs.img (mounted in RAM, volatile).
                 Default target/sovereign/sovereign-usb.img
  fetch-limine   fetch the pinned Limine binary release into target/limine
  fetch-browser  fetch the pinned Sovereign Browser release into target/sovereign-browser (SHA-256 checked)
  fetch-wine     fetch the pinned sovereign-wine release into target/sovereign-wine (SHA-256 checked,
                 SBOM within its LGPL-2.1 exception); refused while no release is pinned
  fonts          fetch the pinned Spleen release into target/spleen and regenerate
                 the fonts baked into sovereign-gfx (src/font/spleen_*.{rs,bin})
  ci             check + fmt + clippy + test + smoke (Intel VT-d without NVMe,
                 AMD-Vi with a foreign NVMe drive; desktop, console and drmtest,
                 checked against reference frames in QMP screenshots), then the
                 [logs] stage: a dev image with SOVLOGS booted twice (AMD-Vi, foreign
                 NVMe): the flight recorder writes boot 1 and boot 2 into RECORD00/01,
                 the shell is refused the records, and every changed byte of the
                 stick lies inside those two files
  logs-smoke     only ci's [logs] stage (builds its dev image, boots it twice)
  flight-logs PATH [--out DIR]
                 unpack the flight recorder's boots from a stick image or from a
                 directory of RECORDnn.LOG files copied off its SOVLOGS partition
                 (default target/sovereign/flight-logs/boot-<n>/)

options:
  --release      release kernel (user space is always built --release)
  --headless     (qemu) no window: serial console in this terminal
  --smoke        (qemu) headless automated smoke test (exit status = verdict)
  --amd-iommu    (qemu) emulate AMD-Vi like the reference desktop (default VT-d)
  --foreign-nvme (qemu) also attach an NVMe drive without AetherionFS (a stand-in
                 for a Windows disk); --smoke checks it is never written
  --no-kvm       (qemu) force TCG
  --memory SIZE  (qemu) guest RAM (default 2G)
  --smp N        (qemu) guest CPUs (default 4)
  --out PATH     (usb-image) output file
  --force        (usb-image) overwrite an existing file outside target/
  --secrets FILE (usb-image) opt-in: put FILE (sovereign-ai keys file, `name = value`
                 lines) on the image as /etc/sovereign-ai/keys. Never in CI; a FILE
                 inside the repository must be git-ignored. The image then holds
                 your API keys: keep it to yourself
  --dev-probe    (usb-image, qemu without --smoke) a DEV image, never a release: adds
                 Raphael's flight recorder (/bin/raphael-flight-angel), which records
                 the network bring-up into /var/log/sovereign/flight/boot-latest.json
                 and .md on the RAM root and each boot into one record file of the
                 stick's SOVLOGS partition (local only, nothing is sent); implies --logs.
                 Default target/sovereign/sovereign-usb-dev-probe.img; refused by build and ci
  --logs         (usb-image, qemu without --smoke) a 40 MiB FAT32 SOVLOGS partition
                 after the ESP with RECORD00.LOG..RECORD07.LOG (256 KiB each, zeroed),
                 Aetherion's layout: the kernel overwrites them in place and writes
                 nothing else on the stick; qemu then boots a writable copy
  --data --passphrase-file FILE [--data-argon2 M_KIB,T]
                 (usb-image, qemu without --smoke) a 32 MiB SOVDATA partition after
                 those: an AetherionFS volume encrypted under FILE's passphrase
                 (Argon2id, default 64 MiB and 3 passes), which PID 1 asks for on
                 the console and unlocks as /data (Aetherion v4.2.0). A FILE inside
                 the repository must be git-ignored. Never reproducible (random key)
  --compat-dev DIR (qemu without --smoke) a local DEV image for Phase 5 measurements:
                 DIR/ld-musl-x86_64.so.1 as /lib/ld-musl-x86_64.so.1 and
                 /lib/libc.musl-x86_64.so.1, every other file DIR/NAME as
                 /var/lib/virtue-compat/dev/NAME (programs you installed; never
                 shipped). target/sovereign/sovereign-usb-compat-dev.img
  --wine         (usb-image, qemu incl. --smoke) opt-in: the pinned sovereign-wine prebuilt
                 (Wine 11.0, pure WoW64, LGPL-2.1) under /usr/lib/sovereign-wine, about
                 0.5 GB in RAM (decision W-S2); qemu defaults to --memory 4G. Default image
                 target/sovereign/sovereign-usb-wine.img; refused while no release is pinned
";

/// Parsed command-line options.
#[derive(Debug, Default)]
pub struct Opts {
    pub release: bool,
    pub headless: bool,
    pub smoke: bool,
    pub amd_iommu: bool,
    pub foreign_nvme: bool,
    pub no_kvm: bool,
    pub memory: Option<String>,
    pub smp: Option<String>,
    pub out: Option<PathBuf>,
    pub force: bool,
    pub secrets: Option<PathBuf>,
    pub dev_probe: bool,
    pub logs: bool,
    pub compat_dev: Option<PathBuf>,
    pub data: bool,
    pub passphrase_file: Option<PathBuf>,
    pub data_argon2: Option<(u32, u32)>,
    /// `--wine`: the pinned sovereign-wine prebuilt on the root volume.
    pub wine: bool,
}

impl Opts {
    /// Whether the stick gets a `SOVLOGS` partition.
    pub fn with_logs(&self) -> bool {
        self.logs || self.dev_probe
    }

    /// The `SOVDATA` volume `--data` asks for (encrypted, made now).
    pub fn data_volume(&self) -> Result<Option<Vec<u8>>> {
        if !self.data {
            return Ok(None);
        }
        let file = self.passphrase_file.as_deref().ok_or("--data needs --passphrase-file FILE (/data is encrypted)")?;
        let mut params = cherub_fs::crypt::DEFAULT_PARAMS;
        if let Some((m, t)) = self.data_argon2 {
            params.m_kib = m;
            params.t = t;
        }
        let lock = datavol::Lock::from_file(file, params)?;
        datavol::make(&lock).map(Some)
    }
}

fn parse_opts(args: &[String]) -> Result<Opts> {
    let mut o = Opts::default();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut value = |name: &str| it.next().cloned().ok_or_else(|| format!("{name} needs a value"));
        match a.as_str() {
            "--release" => o.release = true,
            "--headless" => o.headless = true,
            "--smoke" => o.smoke = true,
            "--amd-iommu" => o.amd_iommu = true,
            "--foreign-nvme" => o.foreign_nvme = true,
            "--no-kvm" => o.no_kvm = true,
            "--memory" => o.memory = Some(value(a)?),
            "--smp" => o.smp = Some(value(a)?),
            "--out" => o.out = Some(PathBuf::from(value(a)?)),
            "--force" => o.force = true,
            "--secrets" => o.secrets = Some(PathBuf::from(value(a)?)),
            "--dev-probe" => o.dev_probe = true,
            "--logs" => o.logs = true,
            "--compat-dev" => o.compat_dev = Some(PathBuf::from(value(a)?)),
            "--data" => o.data = true,
            "--wine" => o.wine = true,
            "--passphrase-file" => o.passphrase_file = Some(PathBuf::from(value(a)?)),
            "--data-argon2" => {
                let v = value(a)?;
                let (m, t) = v
                    .split_once(',')
                    .and_then(|(m, t)| Some((m.parse().ok()?, t.parse().ok()?)))
                    .ok_or(format!("--data-argon2 {v:?}: M_KIB,T (e.g. 8192,2)"))?;
                o.data_argon2 = Some((m, t));
            }
            other => return Err(format!("unknown option {other:?}\n\n{USAGE}")),
        }
    }
    Ok(o)
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(cmd) = args.first() else {
        println!("{USAGE}");
        return ExitCode::FAILURE;
    };
    if cmd == "flight-logs" {
        let result = match &args[1..] {
            [path] => devprobe::flight_logs(Path::new(path), None),
            [path, flag, dir] if flag == "--out" => devprobe::flight_logs(Path::new(path), Some(Path::new(dir))),
            _ => Err(format!("usage: cargo xtask flight-logs PATH [--out DIR]\n\n{USAGE}")),
        };
        return match result {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("xtask: error: {e}");
                ExitCode::FAILURE
            }
        };
    }
    let result = parse_opts(&args[1..]).and_then(|opts| {
        if opts.secrets.is_some() && cmd != "usb-image" {
            return Err("--secrets is accepted by usb-image only (never by build, qemu or ci)".into());
        }
        // A dev image is never what a release ships or the release smoke
        // test boots (ci's [logs] stage builds its own).
        if opts.dev_probe && !(cmd == "usb-image" || (cmd == "qemu" && !opts.smoke)) {
            return Err("--dev-probe is accepted by usb-image and qemu (without --smoke) only; \
                        build, ci and the smoke test always use the release image"
                .into());
        }
        // Third-party programs for local measurements: an interactive QEMU
        // boot only, never a stick, a build, CI or the smoke test.
        if opts.compat_dev.is_some() && !(cmd == "qemu" && !opts.smoke) {
            return Err("--compat-dev is accepted by qemu (without --smoke) only".into());
        }
        if opts.compat_dev.is_some() && opts.dev_probe {
            return Err("--compat-dev and --dev-probe make different images: use one".into());
        }
        if opts.logs && !(cmd == "usb-image" || (cmd == "qemu" && !opts.smoke)) {
            return Err("--logs is accepted by usb-image and qemu (without --smoke) only".into());
        }
        if (opts.data || opts.passphrase_file.is_some() || opts.data_argon2.is_some())
            && !(cmd == "usb-image" || (cmd == "qemu" && !opts.smoke))
        {
            return Err("--data is accepted by usb-image and qemu (without --smoke) only".into());
        }
        if !opts.data && (opts.passphrase_file.is_some() || opts.data_argon2.is_some()) {
            return Err("--passphrase-file and --data-argon2 go with --data".into());
        }
        // Opt-in (W-S2): never the default image, build or ci (ci gets a
        // [wine] stage once a release is pinned).
        if opts.wine && !(cmd == "usb-image" || cmd == "qemu") {
            return Err("--wine is accepted by usb-image and qemu (with or without --smoke) only".into());
        }
        if opts.wine && (opts.dev_probe || opts.compat_dev.is_some()) {
            return Err("--wine and --dev-probe/--compat-dev make different images: use one".into());
        }
        Ok(opts)
    });
    let result = result.and_then(|mut opts| match cmd.as_str() {
        "build" => build(&opts).map(|_| ()),
        "check" => guard::check(),
        "test" => test(),
        "qemu" => {
            if opts.wine && opts.memory.is_none() {
                // The Wine tree lives in the RAM root too (W-S2).
                opts.memory = Some("4G".into());
            }
            qemu::run(&opts, &build(&opts)?)
        }
        "usb-image" => usb_image(&opts),
        "fetch-limine" => limine::fetch().map(|_| ()),
        "fetch-browser" => browser::fetch_cmd(),
        "fetch-wine" => wine::fetch_cmd(),
        "fonts" => fonts::generate(),
        "ci" => ci(&opts),
        // Internal: QEMU runs it per guest connection (`guestfwd`).
        "tls-serve" => tls_serve::run(),
        "ai-mock" => ai_mock::run(),
        "web-serve" => web_serve::run(),
        // ci's [logs] stage alone (kernel + the stage's dev image + two boots).
        "logs-smoke" => guard::check().and_then(|()| {
            let logs = logs_stage_image(&kernel::build(opts.release)?)?;
            qemu::logs_smoke(&logs, opts.no_kvm)
        }),
        "help" | "-h" | "--help" => {
            println!("{USAGE}");
            Ok(())
        }
        other => Err(format!("unknown command {other:?}\n\n{USAGE}")),
    });
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("xtask: error: {e}");
            ExitCode::FAILURE
        }
    }
}

/// The Sovereign OS repository root.
pub fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).parent().expect("xtask lives in the repository").to_path_buf()
}

/// `target/sovereign`: every artifact xtask writes.
pub fn out_dir() -> PathBuf {
    root().join("target").join("sovereign")
}

/// The pinned kernel submodule.
pub fn aetherion_dir() -> PathBuf {
    root().join("kernel").join("aetherion")
}

/// A `cargo` command with the outer `cargo xtask` invocation's build
/// settings removed, so nested builds are not steered by them.
pub fn cargo() -> Command {
    let mut c = Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()));
    for v in ["RUSTFLAGS", "CARGO_ENCODED_RUSTFLAGS", "CARGO_BUILD_TARGET", "CARGO_TARGET_DIR", "CARGO_BUILD_RUSTFLAGS"]
    {
        c.env_remove(v);
    }
    c
}

/// Run `cmd`, failing on a non-zero exit.
pub fn status(cmd: &mut Command) -> Result {
    let what = format!("{:?}", cmd.get_program());
    let st = cmd.status().map_err(|e| format!("cannot run {what}: {e}"))?;
    if st.success() { Ok(()) } else { Err(format!("{what} failed: {st}")) }
}

/// Everything `build` produced.
#[derive(Debug)]
pub struct Artifacts {
    pub kernel: PathBuf,
    pub usb: PathBuf,
    /// The stick has a partition the kernel writes, `SOVLOGS` or `SOVDATA`
    /// (QEMU boots a writable copy).
    pub logs: bool,
}

fn build(opts: &Opts) -> Result<Artifacts> {
    guard::check()?;
    // Before the long builds: refused at once while no release is pinned.
    let wine_bundle = opts.wine.then(wine::fetch_pinned).transpose()?;
    let kernel = kernel::build(opts.release)?;
    let bins = user::build()?;
    let rootfs = out_dir().join("rootfs.img");
    let mut extra = browser::rootfs_files(&browser::fetch()?)?;
    if let Some(w) = &wine_bundle {
        extra.extend(wine::rootfs_files(w)?);
    }
    let name = if opts.dev_probe {
        // `qemu --dev-probe`: the recorder on the root volume.
        extra.extend(devprobe::root_files(&bins.flight, &kernel)?);
        devprobe::DEV_IMAGE_NAME
    } else if let Some(dir) = &opts.compat_dev {
        // `qemu --compat-dev DIR`: the user's musl loader and programs.
        extra.extend(compat_dev::root_files(dir)?);
        compat_dev::IMAGE_NAME
    } else if opts.wine {
        wine::IMAGE_NAME
    } else if opts.data {
        "sovereign-usb-data.img"
    } else if opts.logs {
        "sovereign-usb-logs.img"
    } else {
        image::DEFAULT_NAME
    };
    rootfs::make(&rootfs, &bins, &extra)?;
    let logs = opts.with_logs().then(devprobe::log_spec);
    let data = opts.data_volume()?;
    let usb = image::write(&kernel, &rootfs, &out_dir().join(name), false, logs.as_ref(), data.as_deref())?;
    // A build never leaves anything behind in the pinned submodule.
    guard::check_submodule()?;
    Ok(Artifacts { kernel, usb, logs: logs.is_some() || data.is_some() })
}

/// ci's `[logs]` stage image: the release user space plus the dev-probe
/// files, with `SOVLOGS` and an encrypted `SOVDATA` under the TEST-ONLY
/// passphrase (`target/sovereign/smoke-logs.img`).
fn logs_stage_image(kernel: &Path) -> Result<Artifacts> {
    let bins = user::build()?;
    let rootfs = out_dir().join("rootfs-logs.img");
    let mut extra = browser::rootfs_files(&browser::fetch()?)?;
    extra.extend(devprobe::root_files(&bins.flight, kernel)?);
    rootfs::make(&rootfs, &bins, &extra)?;
    let data = datavol::make(&datavol::Lock::new(datavol::SMOKE_PASSPHRASE.to_vec(), datavol::SMOKE_PARAMS)?)?;
    let usb = image::write(
        kernel,
        &rootfs,
        &out_dir().join("smoke-logs.img"),
        false,
        Some(&devprobe::log_spec()),
        Some(&data),
    )?;
    let _ = std::fs::remove_file(&rootfs);
    Ok(Artifacts { kernel: kernel.to_path_buf(), usb, logs: true })
}

fn usb_image(opts: &Opts) -> Result {
    guard::check()?;
    // Checked before the (long) build; never printed.
    let keys = opts.secrets.as_deref().map(secrets::load).transpose()?;
    let wine_bundle = opts.wine.then(wine::fetch_pinned).transpose()?;
    let kernel = kernel::build(opts.release)?;
    let bins = user::build()?;
    let rootfs = out_dir().join("rootfs.img");
    let browser = browser::rootfs_files(&browser::fetch()?)?;
    let extra: Vec<(String, Vec<u8>)> = keys.into_iter().map(|k| (secrets::IMAGE_PATH.to_string(), k)).collect();
    let has_keys = !extra.is_empty();
    let dev = if opts.dev_probe { devprobe::root_files(&bins.flight, &kernel)? } else { Vec::new() };
    let logs = opts.with_logs().then(devprobe::log_spec);
    let data = opts.data_volume()?;
    let wine_files = wine_bundle.as_ref().map(wine::rootfs_files).transpose()?.unwrap_or_default();
    rootfs::make(&rootfs, &bins, &[browser, wine_files, extra, dev].concat())?;
    let name = if opts.dev_probe {
        devprobe::DEV_IMAGE_NAME
    } else if opts.wine {
        wine::IMAGE_NAME
    } else if opts.data {
        "sovereign-usb-data.img"
    } else {
        image::DEFAULT_NAME
    };
    let out = opts.out.clone().unwrap_or_else(|| out_dir().join(name));
    let written = image::write(&kernel, &rootfs, &out, opts.force, logs.as_ref(), data.as_deref());
    if has_keys {
        // The intermediate root volume holds the keys too: do not leave it.
        let _ = std::fs::remove_file(&rootfs);
    }
    let out = written?;
    guard::check_submodule()?;
    image::print_flash_instructions(&out, logs.is_some(), data.is_some());
    Ok(())
}

fn test() -> Result {
    status(cargo().current_dir(root()).args(["test", "--workspace"]))
}

fn ci(opts: &Opts) -> Result {
    guard::check()?;
    status(cargo().current_dir(root()).args(["fmt", "--all", "--check"]))?;
    status(cargo().current_dir(root()).args(["clippy", "--workspace", "--all-targets", "--", "-D", "warnings"]))?;
    status(
        cargo()
            .current_dir(root())
            .args(["clippy", "--release", "--target", user::TARGET, "-p", "dominion-init", "-p", "sovereign-sh"])
            .args(["-p", "sovereign-drmtest", "-p", "sovereign-compositor", "-p", "sovereign-gfx"])
            .args(["-p", "sovereign-shell", "-p", "sovereign-wire", "-p", "sovereign-sdk"])
            .args(["-p", "sovereign-client", "-p", "sovereign-terminal", "-p", "sovereign-monitor"])
            .args(["-p", "sovereign-net", "-p", "gabriel-net-angel", "-p", "sovereign-ai"])
            .args(["-p", "sovereign-choir", "-p", "sovereign-fs-ux", "-p", "virtue-compat", "-p", "compat-cli-mock"])
            .args(["--", "-D", "warnings"]),
    )?;
    test()?;
    let art = build(opts)?;
    // Intel: no NVMe at all. AMD (the reference desktop): plus a non-Aetherion
    // NVMe drive that must come out byte-identical.
    for amd in [false, true] {
        let o = Opts {
            smoke: true,
            headless: true,
            amd_iommu: amd,
            foreign_nvme: amd,
            no_kvm: opts.no_kvm,
            ..Opts::default()
        };
        qemu::run(&o, &art)?;
    }
    // The [wine] stage (W-S2) joins ci once a sovereign-wine release is pinned.
    // [logs]: a dev image whose SOVLOGS the flight recorder writes, booted
    // twice; only its two record files may change.
    let logs = logs_stage_image(&art.kernel)?;
    qemu::logs_smoke(&logs, opts.no_kvm)?;
    println!("xtask: ci passed");
    Ok(())
}
