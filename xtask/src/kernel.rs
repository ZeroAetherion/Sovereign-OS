// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: GPL-2.0-only
//! Build the Aetherion kernel from the pinned, read-only `kernel/aetherion`.
//!
//! Cargo runs with the submodule as its working directory (so Aetherion's own
//! `.cargo/config.toml` supplies the kernel target flags) but `--locked`
//! (its `Cargo.lock` is never rewritten) and with every output in our
//! `target/kernel`. Nothing is written inside the submodule.

use std::fs;
use std::path::PathBuf;

use crate::{Result, aetherion_dir, cargo, elf, root, status};

/// Kernel target triple.
pub const TARGET: &str = "x86_64-unknown-none";
/// Kernel package / binary.
pub const BIN: &str = "aetherion-kernel";

/// The 12-digit commit the kernel reports, as Aetherion's own xtask stamps it.
pub fn commit_stamp() -> &'static str {
    &crate::guard::AETHERION_COMMIT[..12]
}

/// The version the pinned kernel reports: `v` + its workspace
/// `Cargo.toml` version (a pin between releases keeps the last one).
pub fn version() -> String {
    let manifest = fs::read_to_string(aetherion_dir().join("Cargo.toml")).unwrap_or_default();
    let mut in_package = false;
    for l in manifest.lines().map(str::trim) {
        if l.starts_with('[') {
            in_package = l == "[workspace.package]";
        } else if in_package && let Some(v) = l.strip_prefix("version = ") {
            return format!("v{}", v.trim_matches('"'));
        }
    }
    "v?".into()
}

/// The kernel's release line, e.g. `aetherion   v4.0.1 (73694ecb7b21)`.
pub fn version_line() -> String {
    format!("aetherion   {} ({})", version(), commit_stamp())
}

/// Build the kernel; returns the ELF.
pub fn build(release: bool) -> Result<PathBuf> {
    let target_dir = root().join("target").join("kernel");
    let mut cmd = cargo();
    cmd.current_dir(aetherion_dir())
        .args(["build", "--locked", "--package", BIN, "--target", TARGET, "--target-dir"])
        .arg(&target_dir)
        // Printed by the kernel as `aetherion   v<version> (<commit>)` (v3.1.1+).
        // The submodule is verified pristine first, so never `-dirty`.
        .env("AETHERION_COMMIT", commit_stamp());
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
