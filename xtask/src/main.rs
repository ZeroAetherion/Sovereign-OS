// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: GPL-2.0-only
//! Sovereign OS host build runner (`cargo xtask ...`).
//!
//! Host-only: never shipped on an image. GPL-2.0-only because it links
//! Aetherion's `cherub-fs` and carries Aetherion's image writer (`esp.rs`).

mod ai_mock;
mod browser;
mod choir;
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
mod qemu;
mod qmp;
mod rootfs;
mod screen;
mod secrets;
mod third_party;
mod tls_serve;
mod user;
mod web_serve;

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
  fonts          fetch the pinned Spleen release into target/spleen and regenerate
                 the fonts baked into sovereign-gfx (src/font/spleen_*.{rs,bin})
  ci             check + fmt + clippy + test + smoke (Intel VT-d without NVMe,
                 AMD-Vi with a foreign NVMe drive; desktop, console and drmtest,
                 checked against reference frames in QMP screenshots)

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
                 and .md on the RAM root (local only, nothing is sent), and (usb-image)
                 a FAT32 SOVLOGS partition after the ESP for those files (written once
                 Aetherion lets Ring 3 write USB storage: PUI-26).
                 Default target/sovereign/sovereign-usb-dev-probe.img; refused by build and ci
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
    let result = parse_opts(&args[1..]).and_then(|opts| {
        if opts.secrets.is_some() && cmd != "usb-image" {
            return Err("--secrets is accepted by usb-image only (never by build, qemu or ci)".into());
        }
        // A dev image is never what CI tests or a release ships.
        if opts.dev_probe && !(cmd == "usb-image" || (cmd == "qemu" && !opts.smoke)) {
            return Err("--dev-probe is accepted by usb-image and qemu (without --smoke) only; \
                        build, ci and the smoke test always use the release image"
                .into());
        }
        Ok(opts)
    });
    let result = result.and_then(|opts| match cmd.as_str() {
        "build" => build(&opts).map(|_| ()),
        "check" => guard::check(),
        "test" => test(),
        "qemu" => qemu::run(&opts, &build(&opts)?),
        "usb-image" => usb_image(&opts),
        "fetch-limine" => limine::fetch().map(|_| ()),
        "fetch-browser" => browser::fetch_cmd(),
        "fonts" => fonts::generate(),
        "ci" => ci(&opts),
        // Internal: QEMU runs it per guest connection (`guestfwd`).
        "tls-serve" => tls_serve::run(),
        "ai-mock" => ai_mock::run(),
        "web-serve" => web_serve::run(),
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
}

fn build(opts: &Opts) -> Result<Artifacts> {
    guard::check()?;
    let kernel = kernel::build(opts.release)?;
    let bins = user::build()?;
    let rootfs = out_dir().join("rootfs.img");
    let mut extra = browser::rootfs_files(&browser::fetch()?)?;
    let name = if opts.dev_probe {
        // `qemu --dev-probe`: the recorder on the root volume (QEMU's stick
        // needs no SOVLOGS partition: nothing writes it yet).
        extra.extend(devprobe::root_files(&bins.flight)?);
        devprobe::DEV_IMAGE_NAME
    } else {
        image::DEFAULT_NAME
    };
    rootfs::make(&rootfs, &bins, &extra)?;
    let usb = image::write(&kernel, &rootfs, &out_dir().join(name), false, None)?;
    // A build never leaves anything behind in the pinned submodule.
    guard::check_submodule()?;
    Ok(Artifacts { kernel, usb })
}

fn usb_image(opts: &Opts) -> Result {
    guard::check()?;
    // Checked before the (long) build; never printed.
    let keys = opts.secrets.as_deref().map(secrets::load).transpose()?;
    let kernel = kernel::build(opts.release)?;
    let bins = user::build()?;
    let rootfs = out_dir().join("rootfs.img");
    let browser = browser::rootfs_files(&browser::fetch()?)?;
    let extra: Vec<(String, Vec<u8>)> = keys.into_iter().map(|k| (secrets::IMAGE_PATH.to_string(), k)).collect();
    let has_keys = !extra.is_empty();
    let dev = if opts.dev_probe { devprobe::root_files(&bins.flight)? } else { Vec::new() };
    let sovlogs = if opts.dev_probe { Some(devprobe::sovlogs_volume()?) } else { None };
    rootfs::make(&rootfs, &bins, &[browser, extra, dev].concat())?;
    let name = if opts.dev_probe { devprobe::DEV_IMAGE_NAME } else { image::DEFAULT_NAME };
    let out = opts.out.clone().unwrap_or_else(|| out_dir().join(name));
    let written = image::write(&kernel, &rootfs, &out, opts.force, sovlogs.as_deref());
    if has_keys {
        // The intermediate root volume holds the keys too: do not leave it.
        let _ = std::fs::remove_file(&rootfs);
    }
    let out = written?;
    guard::check_submodule()?;
    image::print_flash_instructions(&out);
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
            .args(["-p", "sovereign-choir", "-p", "sovereign-fs-ux"])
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
    println!("xtask: ci passed");
    Ok(())
}
