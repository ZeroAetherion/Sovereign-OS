// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: GPL-2.0-only
//! The Limine UEFI loader: fetched (not vendored) at a pinned commit of the
//! `v8.x-binary` branch into `target/limine` (never into the submodule),
//! and its `BOOTX64.EFI` checked against a pinned BLAKE3 digest.

use std::fs;
use std::path::PathBuf;
use std::process::Command;

use crate::{Result, root, status};

const REPO: &str = "https://github.com/limine-bootloader/limine.git";
/// Pinned commit of `v8.x-binary` (Limine 8.x, the protocol Aetherion v3.1.1 uses).
pub const COMMIT: &str = "aad3edd370955449717a334f0289dee10e2c5f01";
/// BLAKE3 of the pinned `BOOTX64.EFI`.
pub const BOOTX64_BLAKE3: &str = "54065f9ad15155715f188b42e0e96d4bc5ea85745a5edecfb51d90c023d2f407";
/// BLAKE3 of the pinned `LICENSE` (BSD-2-Clause), which images carry as
/// `/usr/share/licenses/limine/LICENSE`.
pub const LICENSE_BLAKE3: &str = "1d4ef6c4229affccf9f860d8e668d29d9f4c380aaafee058013b6314c84e12fc";

/// Where Limine lives: `$LIMINE_DIR`, else `target/limine`.
pub fn dir() -> PathBuf {
    std::env::var_os("LIMINE_DIR").map(PathBuf::from).unwrap_or_else(|| root().join("target").join("limine"))
}

fn digest(data: &[u8]) -> String {
    cherub_fs::blake3::hash(data).as_bytes().iter().map(|b| format!("{b:02x}")).collect()
}

/// `BOOTX64.EFI`, verified.
pub fn bootx64() -> Result<Vec<u8>> {
    let path = dir().join("BOOTX64.EFI");
    if !path.exists() {
        fetch()?;
    }
    let data = fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let got = digest(&data);
    if got != BOOTX64_BLAKE3 {
        return Err(format!(
            "{}: BLAKE3 {got} does not match the pinned {BOOTX64_BLAKE3}; delete {} and run `cargo xtask fetch-limine`",
            path.display(),
            dir().display()
        ));
    }
    Ok(data)
}

/// Limine's `LICENSE`, verified.
pub fn licence() -> Result<Vec<u8>> {
    let path = dir().join("LICENSE");
    if !path.exists() {
        fetch()?;
    }
    let data = fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let got = digest(&data);
    if got != LICENSE_BLAKE3 {
        return Err(format!(
            "{}: BLAKE3 {got} does not match the pinned {LICENSE_BLAKE3}; delete {} and run `cargo xtask fetch-limine`",
            path.display(),
            dir().display()
        ));
    }
    Ok(data)
}

/// Fetch the pinned commit (shallow) if it is not there yet.
pub fn fetch() -> Result<PathBuf> {
    let d = dir();
    if d.join("BOOTX64.EFI").exists() {
        println!("xtask: limine {} already present", d.display());
        return Ok(d);
    }
    fs::create_dir_all(&d).map_err(|e| format!("{}: {e}", d.display()))?;
    let git = |args: &[&str]| {
        let mut c = Command::new("git");
        c.arg("-C").arg(&d).args(args);
        status(&mut c)
    };
    git(&["init", "--quiet"])?;
    git(&["fetch", "--quiet", "--depth=1", REPO, COMMIT])?;
    git(&["-c", "advice.detachedHead=false", "checkout", "--quiet", "FETCH_HEAD"])?;
    let data = fs::read(d.join("BOOTX64.EFI")).map_err(|e| format!("BOOTX64.EFI missing after fetch: {e}"))?;
    println!("xtask: limine {} at {COMMIT} (BOOTX64.EFI BLAKE3 {})", d.display(), digest(&data));
    Ok(d)
}
