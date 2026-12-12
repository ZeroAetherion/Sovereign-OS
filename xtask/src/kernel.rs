// SPDX-License-Identifier: GPL-2.0-only
//! Build the Popcorn kernel from the pinned, read-only `kernel/popcorn`.
//!
//! Cargo runs with the submodule as its working directory (so Popcorn's own
//! `.cargo/config.toml` supplies the kernel target flags) but `--locked`
//! (its `Cargo.lock` is never rewritten) and with every output in our
//! `target/kernel`. Nothing is written inside the submodule.

use std::fs;
use std::path::PathBuf;

use crate::{Result, cargo, elf, popcorn_dir, root, status};

/// Kernel target triple.
pub const TARGET: &str = "x86_64-unknown-none";
/// Kernel package / binary.
pub const BIN: &str = "popcorn-kernel";

/// Build the kernel; returns the ELF.
pub fn build(release: bool) -> Result<PathBuf> {
    let target_dir = root().join("target").join("kernel");
    let mut cmd = cargo();
    cmd.current_dir(popcorn_dir())
        .args(["build", "--locked", "--package", BIN, "--target", TARGET, "--target-dir"])
        .arg(&target_dir);
    if release {
        cmd.arg("--release");
    }
    status(&mut cmd)?;
    let elf_path = target_dir.join(TARGET).join(if release { "release" } else { "debug" }).join(BIN);
    let data = fs::read(&elf_path).map_err(|e| format!("{}: {e}", elf_path.display()))?;
    elf::check_kernel(&data).map_err(|e| format!("{}: {e}", elf_path.display()))?;
    println!("xtask: kernel {} ({} KiB)", elf_path.display(), data.len() / 1024);
    Ok(elf_path)
}
