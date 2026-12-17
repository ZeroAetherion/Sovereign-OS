// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: GPL-2.0-only
//! Build Sovereign OS user space: static ELF64 for Aetherion's Linux personality.

use std::fs;
use std::path::PathBuf;

use crate::{Result, cargo, elf, root, status};

/// User-space target triple.
pub const TARGET: &str = "x86_64-unknown-linux-musl";
/// The packages whose programs go on an image.
pub const PACKAGES: &[&str] = &[
    "dominion-init",
    "sovereign-sh",
    "sovereign-drmtest",
    "sovereign-compositor",
    "sovereign-shell",
    "sovereign-terminal",
    "sovereign-monitor",
    "gabriel-net-angel",
    "sovereign-ai",
    "sovereign-fs-ux",
    "sovereign-choir",
    "virtue-compat",
];

/// The built programs.
#[derive(Debug)]
pub struct Binaries {
    /// `/sbin/init`.
    pub init: PathBuf,
    /// `/bin/sovereign-sh` (and `/bin/sh`).
    pub sh: PathBuf,
    /// `/bin/drmtest`.
    pub drmtest: PathBuf,
    /// `/bin/sovereign-compositor`.
    pub compositor: PathBuf,
    /// `/bin/sovereign-shell`.
    pub shell: PathBuf,
    /// `/bin/wiretest`.
    pub wiretest: PathBuf,
    /// `/bin/sovereign-terminal`.
    pub terminal: PathBuf,
    /// `/bin/sovereign-monitor`.
    pub monitor: PathBuf,
    /// `/bin/gabriel-net-angel`.
    pub net_angel: PathBuf,
    /// `/bin/nettest`.
    pub nettest: PathBuf,
    /// `/bin/sovereign-ai`.
    pub ai: PathBuf,
    /// `/bin/uriel-index-angel`.
    pub index_angel: PathBuf,
    /// `/bin/sovereign-files`.
    pub files: PathBuf,
    /// `/bin/fstest`.
    pub fstest: PathBuf,
    /// `/bin/angelctl`.
    pub angelctl: PathBuf,
    /// `/bin/baremetal-probe`.
    pub probe: PathBuf,
    /// `/bin/raphael-flight-angel`: built always, put on dev images only
    /// (`--dev-probe`, [`crate::devprobe`]).
    pub flight: PathBuf,
    /// `/bin/virtue-compat`.
    pub compat: PathBuf,
    /// `/bin/claude` (the front for `virtue-compat run claude`).
    pub claude: PathBuf,
    /// `/usr/lib/virtue-compat/bin/xdg-open`.
    pub xdg_open: PathBuf,
    /// `/bin/compat-probe`, the kernel conformance probe.
    pub compat_probe: PathBuf,
    /// The stand-in CLI ([`CLI_MOCK`]): TEST-ONLY, never on an image;
    /// `web-serve` serves it to the smoke test.
    pub cli_mock: PathBuf,
}

/// The stand-in CLI's package and program (`crates/compat-cli-mock`).
pub const CLI_MOCK: &str = "compat-cli-mock";

/// Where [`build`] leaves the stand-in CLI.
pub fn cli_mock_path() -> PathBuf {
    root().join("target").join(TARGET).join("release").join(CLI_MOCK)
}

/// Build `dominion-init`, `sovereign-sh`, `sovereign-compositor`,
/// `sovereign-shell`, `wiretest`, `sovereign-terminal`,
/// `sovereign-monitor`, `gabriel-net-angel`, `nettest`, `sovereign-ai`,
/// `uriel-index-angel`, `sovereign-files`, `fstest`, `angelctl`, `baremetal-probe`, `drmtest`,
/// `virtue-compat`, `claude`, `xdg-open`, `compat-probe` and the dev-only `raphael-flight-angel`
/// (release, static musl) and check each
/// is a static, interpreter-free, W^X ELF64 executable. Also the TEST-ONLY
/// stand-in CLI, which no image carries (`web-serve` serves it).
///
/// The plan asked for a dynamically linked stand-in, as the vendor's CLI
/// is; Rust's standard library linked against a dynamic musl needs GCC's
/// `libgcc_s.so.1` for unwinding, which no image carries, so it is static
/// like every other program (the loader itself is checked by the smoke
/// test's virtue-compat steps).
pub fn build() -> Result<Binaries> {
    let mut c = cargo();
    c.current_dir(root()).args(["build", "--release", "--target", TARGET]);
    for p in PACKAGES {
        c.args(["--package", p]);
    }
    status(c.args(["--package", CLI_MOCK, "--bins"]))?;
    let dir = root().join("target").join(TARGET).join("release");
    let bins = Binaries {
        init: dir.join("dominion-init"),
        sh: dir.join("sovereign-sh"),
        drmtest: dir.join("drmtest"),
        compositor: dir.join("sovereign-compositor"),
        shell: dir.join("sovereign-shell"),
        wiretest: dir.join("wiretest"),
        terminal: dir.join("sovereign-terminal"),
        monitor: dir.join("sovereign-monitor"),
        net_angel: dir.join("gabriel-net-angel"),
        nettest: dir.join("nettest"),
        ai: dir.join("sovereign-ai"),
        index_angel: dir.join("uriel-index-angel"),
        files: dir.join("sovereign-files"),
        fstest: dir.join("fstest"),
        angelctl: dir.join("angelctl"),
        probe: dir.join("baremetal-probe"),
        flight: dir.join("raphael-flight-angel"),
        compat: dir.join("virtue-compat"),
        claude: dir.join("claude"),
        xdg_open: dir.join("xdg-open"),
        compat_probe: dir.join("compat-probe"),
        cli_mock: cli_mock_path(),
    };
    for p in [
        &bins.init,
        &bins.sh,
        &bins.drmtest,
        &bins.compositor,
        &bins.shell,
        &bins.wiretest,
        &bins.terminal,
        &bins.monitor,
        &bins.net_angel,
        &bins.nettest,
        &bins.ai,
        &bins.index_angel,
        &bins.files,
        &bins.fstest,
        &bins.angelctl,
        &bins.probe,
        &bins.flight,
        &bins.compat,
        &bins.claude,
        &bins.xdg_open,
        &bins.compat_probe,
        &bins.cli_mock,
    ] {
        let data = fs::read(p).map_err(|e| format!("{}: {e}", p.display()))?;
        elf::check_user(&data).map_err(|e| format!("{}: {e}", p.display()))?;
        println!("xtask: user   {} ({} KiB, static ELF64)", p.display(), data.len() / 1024);
    }
    Ok(bins)
}
