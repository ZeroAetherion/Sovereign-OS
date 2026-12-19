// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: GPL-2.0-only
//! Build the Aetherion kernel from the pinned, read-only `kernel/aetherion`.
//!
//! Cargo runs with the submodule as its working directory (so Aetherion's own
//! `.cargo/config.toml` supplies the kernel target flags) but `--locked`
//! (its `Cargo.lock` is never rewritten) and with every output in our
//! `target/kernel`. Nothing is written inside the submodule.
//!
//! The build is Aetherion's reproducible one (`docs/reproducible-builds.md`
//! in the submodule): the same commit stamp and the same `--remap-path-prefix`
//! flags as its own xtask, with our target directory mapped to the `./target`
//! its builds use, so a release build here is byte-identical to the published
//! `aetherion-kernel` and measures to the published PCR 8.

use std::fs;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::{Result, aetherion_dir, cargo, elf, root, status};

/// SHA-256 of the release `aetherion-kernel` ELF in the pinned release's
/// published manifest (Aetherion v4.3.2, `7673203c526c`, `nightly-2026-12-10`:
/// the `cargo xtask repro` values in the annotated tag's message).
pub const RELEASE_KERNEL_SHA256: &str = "b11be13d2187dff09a210361eb87f2187039f7e644a4a0c9e7a8f20959f323de";
/// PCR 8 of that kernel (software bank, or a TPM PCR 8 nothing extended
/// before Aetherion), from the same manifest.
pub const RELEASE_PCR8: &str = "6142328361b81d9412ccd2ed3d4bc42889a8ca3150576fd240cb7dcebacecf5f";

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

/// The kernel's release line, e.g. `aetherion   v4.2.0 (0562f4829d52)`.
pub fn version_line() -> String {
    format!("aetherion   {} ({})", version(), commit_stamp())
}

/// A TOML basic string.
fn toml_str(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if c.is_control() => out.push_str(&format!("\\u{:04x}", u32::from(c))),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn home_dir(var: &str, default: &str) -> Option<PathBuf> {
    std::env::var_os(var).map(PathBuf::from).or_else(|| std::env::var_os("HOME").map(|h| Path::new(&h).join(default)))
}

/// Aetherion's `--remap-path-prefix` flags (its `repro::remap_flags`: the
/// cargo and toolchain homes first, the checkout last, as rustc applies the
/// last matching prefix), plus our target directory as the checkout's
/// `./target`, where Aetherion's own builds put theirs.
fn remap_flags(
    checkout: &Path,
    target_dir: &Path,
    cargo_home: Option<&Path>,
    rustup_home: Option<&Path>,
) -> Vec<String> {
    let mut flags = Vec::new();
    for (from, to) in
        [(cargo_home, "/cargo"), (rustup_home, "/rustup"), (Some(checkout), "."), (Some(target_dir), "./target")]
    {
        if let Some(from) = from {
            flags.push(format!("--remap-path-prefix={}={to}", from.display()));
        }
    }
    flags
}

/// The kernel ELF's measurement: (SHA-256 of the file, SHA-256 of
/// `__text_start..__rodata_end`, PCR 8), in hex.
pub struct Measurement {
    pub elf_sha256: String,
    pub image_sha256: String,
    pub pcr8: String,
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// Measure a kernel ELF as Aetherion does at boot (`ophanim_attest::pcr`).
pub fn measure(elf_path: &Path) -> Result<Measurement> {
    let data = fs::read(elf_path).map_err(|e| format!("{}: {e}", elf_path.display()))?;
    let image = elf::kernel_image(&data).map_err(|e| format!("{}: {e}", elf_path.display()))?;
    Ok(Measurement {
        elf_sha256: hex(&Sha256::digest(&data)),
        image_sha256: hex(&Sha256::digest(&image)),
        pcr8: hex(&ophanim_attest::pcr::kernel_pcr(&image)),
    })
}

/// What the kernel prints of PCR 8 on its boot `attest` line
/// (`kernel image N KiB -> PCR 8 0a1b2c3d..`).
pub fn logged_pcr8(m: &Measurement) -> String {
    format!("-> PCR 8 {}..", &m.pcr8[..8])
}

/// Build the kernel; returns the ELF. A release build must be the pinned
/// release's published kernel, byte for byte.
pub fn build(release: bool) -> Result<PathBuf> {
    let target_dir = root().join("target").join("kernel");
    let remap = remap_flags(
        &aetherion_dir(),
        &target_dir,
        home_dir("CARGO_HOME", ".cargo").as_deref(),
        home_dir("RUSTUP_HOME", ".rustup").as_deref(),
    );
    let list = remap.iter().map(|f| toml_str(f)).collect::<Vec<_>>().join(", ");
    let mut cmd = cargo();
    cmd.current_dir(aetherion_dir())
        .args(["build", "--locked", "--package", BIN, "--target", TARGET, "--target-dir"])
        .arg(&target_dir)
        // Added to the rustflags of Aetherion's `.cargo/config.toml`, as its
        // own xtask does (`repro::remap_config`).
        .arg("--config")
        .arg(format!("target.{TARGET}.rustflags = [{list}]"))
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
    let m = measure(&elf_path)?;
    println!(
        "xtask: kernel {} ({} KiB): sha256 {}, image sha256 {}, PCR 8 {}",
        elf_path.display(),
        data.len() / 1024,
        m.elf_sha256,
        m.image_sha256,
        m.pcr8
    );
    if release {
        if m.elf_sha256 != RELEASE_KERNEL_SHA256 || m.pcr8 != RELEASE_PCR8 {
            return Err(format!(
                "the release kernel is not Aetherion {}'s published one: sha256 {} (published {RELEASE_KERNEL_SHA256}), \
                 PCR 8 {} (published {RELEASE_PCR8})",
                crate::guard::AETHERION_PIN,
                m.elf_sha256,
                m.pcr8
            ));
        }
        println!(
            "xtask: kernel = Aetherion {}'s published release kernel (sha256 and PCR 8 match)",
            crate::guard::AETHERION_PIN
        );
    }
    Ok(elf_path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remap_flags_map_the_checkout_and_target() {
        let f = remap_flags(
            Path::new("/s/kernel/aetherion"),
            Path::new("/s/target/kernel"),
            Some(Path::new("/h/.cargo")),
            Some(Path::new("/h/.rustup")),
        );
        assert_eq!(
            f,
            [
                "--remap-path-prefix=/h/.cargo=/cargo",
                "--remap-path-prefix=/h/.rustup=/rustup",
                "--remap-path-prefix=/s/kernel/aetherion=.",
                "--remap-path-prefix=/s/target/kernel=./target",
            ]
        );
        assert_eq!(toml_str("a\"b\\c"), "\"a\\\"b\\\\c\"");
    }
}
