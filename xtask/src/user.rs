// SPDX-License-Identifier: GPL-2.0-only
//! Build Sovereign OS user space: static ELF64 for Popcorn's Linux personality.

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
    /// `/bin/sovereign-netd`.
    pub netd: PathBuf,
    /// `/bin/nettest`.
    pub nettest: PathBuf,
    /// `/bin/sovereign-ai`.
    pub ai: PathBuf,
    /// `/bin/sovereign-fsd`.
    pub fsd: PathBuf,
    /// `/bin/sovereign-files`.
    pub files: PathBuf,
    /// `/bin/fstest`.
    pub fstest: PathBuf,
}

/// Build `sovereign-init`, `sovereign-sh`, `sovereign-compositor`,
/// `sovereign-shell`, `wiretest`, `sovereign-terminal`,
/// `sovereign-monitor`, `sovereign-netd`, `nettest`, `sovereign-ai`,
/// `sovereign-fsd`, `sovereign-files`, `fstest` and `drmtest`
/// (release, static musl) and check each
/// is a static, interpreter-free, W^X ELF64 executable.
pub fn build() -> Result<Binaries> {
    status(cargo().current_dir(root()).args([
        "build",
        "--release",
        "--target",
        TARGET,
        "--package",
        "sovereign-init",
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
        "sovereign-netd",
        "--package",
        "sovereign-ai",
        "--package",
        "sovereign-fs-ux",
        "--bins",
    ]))?;
    let dir = root().join("target").join(TARGET).join("release");
    let bins = Binaries {
        init: dir.join("sovereign-init"),
        sh: dir.join("sovereign-sh"),
        drmtest: dir.join("drmtest"),
        compositor: dir.join("sovereign-compositor"),
        shell: dir.join("sovereign-shell"),
        wiretest: dir.join("wiretest"),
        terminal: dir.join("sovereign-terminal"),
        monitor: dir.join("sovereign-monitor"),
        netd: dir.join("sovereign-netd"),
        nettest: dir.join("nettest"),
        ai: dir.join("sovereign-ai"),
        fsd: dir.join("sovereign-fsd"),
        files: dir.join("sovereign-files"),
        fstest: dir.join("fstest"),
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
        &bins.netd,
        &bins.nettest,
        &bins.ai,
        &bins.fsd,
        &bins.files,
        &bins.fstest,
    ] {
        let data = fs::read(p).map_err(|e| format!("{}: {e}", p.display()))?;
        elf::check_user(&data).map_err(|e| format!("{}: {e}", p.display()))?;
        println!("xtask: user   {} ({} KiB, static ELF64)", p.display(), data.len() / 1024);
    }
    Ok(bins)
}
