// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: GPL-2.0-only
//! Build Sovereign OS user space: static ELF64 for Aetherion's Linux personality.

use std::fs;
use std::path::PathBuf;

use crate::{Result, cargo, elf, root, status};

/// User-space target triple.
pub const TARGET: &str = "x86_64-unknown-linux-musl";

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
}

/// Build `dominion-init`, `sovereign-sh`, `sovereign-compositor`,
/// `sovereign-shell`, `wiretest`, `sovereign-terminal`,
/// `sovereign-monitor`, `gabriel-net-angel`, `nettest`, `sovereign-ai`,
/// `uriel-index-angel`, `sovereign-files`, `fstest`, `angelctl`, `baremetal-probe`, `drmtest` and the
/// dev-only `raphael-flight-angel`
/// (release, static musl) and check each
/// is a static, interpreter-free, W^X ELF64 executable.
pub fn build() -> Result<Binaries> {
    status(cargo().current_dir(root()).args([
        "build",
        "--release",
        "--target",
        TARGET,
        "--package",
        "dominion-init",
        "--package",
        "sovereign-sh",
        "--package",
        "sovereign-drmtest",
        "--package",
        "sovereign-compositor",
        "--package",
        "sovereign-shell",
        "--package",
        "sovereign-terminal",
        "--package",
        "sovereign-monitor",
        "--package",
        "gabriel-net-angel",
        "--package",
        "sovereign-ai",
        "--package",
        "sovereign-fs-ux",
        "--package",
        "sovereign-choir",
        "--bins",
    ]))?;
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
    ] {
        let data = fs::read(p).map_err(|e| format!("{}: {e}", p.display()))?;
        elf::check_user(&data).map_err(|e| format!("{}: {e}", p.display()))?;
        println!("xtask: user   {} ({} KiB, static ELF64)", p.display(), data.len() / 1024);
    }
    Ok(bins)
}
