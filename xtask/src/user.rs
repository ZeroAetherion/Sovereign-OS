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
}

/// Build `sovereign-init`, `sovereign-sh`, `sovereign-compositor` and
/// `drmtest` (release, static musl) and check each is a static, interpreter-free, W^X ELF64 executable.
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
        "--bins",
    ]))?;
    let dir = root().join("target").join(TARGET).join("release");
    let bins = Binaries {
        init: dir.join("sovereign-init"),
        sh: dir.join("sovereign-sh"),
        drmtest: dir.join("drmtest"),
        compositor: dir.join("sovereign-compositor"),
    };
    for p in [&bins.init, &bins.sh, &bins.drmtest, &bins.compositor] {
        let data = fs::read(p).map_err(|e| format!("{}: {e}", p.display()))?;
        elf::check_user(&data).map_err(|e| format!("{}: {e}", p.display()))?;
        println!("xtask: user   {} ({} KiB, static ELF64)", p.display(), data.len() / 1024);
    }
    Ok(bins)
}
