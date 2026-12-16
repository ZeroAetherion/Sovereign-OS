// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: GPL-2.0-only
//! Sovereign Browser: a pinned, prebuilt binary release, never compiled
//! here.
//!
//! The browser (Servo, MPL-2.0, with SpiderMonkey's C++) is built in its
//! own repository (`ZeroAetherion/sovereign-browser`, `tools/build.sh` +
//! `tools/release.sh`). A release is a set of plain files described by its
//! `MANIFEST` (`sha256  size  path` per file). This module pins the
//! MANIFEST's SHA-256 ([`MANIFEST_SHA256`]); every other file is checked
//! against the MANIFEST. So `cargo xtask ci` never compiles Servo or
//! SpiderMonkey, and the image gets exactly the reviewed bytes.
//!
//! The licence boundary: the strict gate of [`crate::deps`] (permissive
//! licences, no C, no `links`) stays on every crate under `crates/`. The
//! one exception is this bundle: its SBOM (`sbom.spdx.json`, SPDX 2.3) may
//! also name [`BROWSER_ONLY`] licences (MPL-2.0 for Servo and SpiderMonkey,
//! and the C/C++ components' own permissive licences), never GPL, LGPL or
//! AGPL. Its files may land only at `/bin/sovereign-browser` and under
//! `/usr/share/sovereign-browser/`.
//!
//! Where a release comes from, in order: `target/sovereign-browser/TAG`
//! (already verified), `$SOVEREIGN_BROWSER_DIST`, the local release cache
//! `~/.cache/sovereign-browser/TAG` (what `tools/release.sh` writes), and
//! the GitHub release `TAG` of [`REPO`] (`gh release download`).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::{Result, root};

/// The browser's repository.
pub const REPO: &str = "ZeroAetherion/sovereign-browser";
/// The pinned release.
pub const TAG: &str = "v0.4.0";
/// SHA-256 of the pinned release's `MANIFEST`.
// DEVELOPMENT BUILD of v0.4.0 from the uncommitted sovereign-browser tree
// (unpublished): re-pin to the published release, built `--locked` from
// the pushed Sovereign-OS commit, before any push.
pub const MANIFEST_SHA256: &str = "11618b9431eace6318fa3c0f6dcb3b7d95cedf9df38dff27de3647ea1f63e19e";
/// Where its files may go on the image (relative to `/`).
pub const BINARY: &str = "bin/sovereign-browser";
/// The browser's data directory on the image (relative to `/`).
pub const SHARE: &str = "usr/share/sovereign-browser/";
/// Licences the browser bundle may use besides [`crate::deps::ALLOWED`].
pub const BROWSER_ONLY: &[&str] = &[
    // Servo, SpiderMonkey, SWGL, the browser itself.
    "MPL-2.0",
    // FreeType (FTL of FTL OR GPL-2.0-or-later).
    "FTL",
    // SQLite: public domain.
    "blessing",
    "Unlicense",
    // The DejaVu fonts (Bitstream Vera and Arev licences, text in the SBOM).
    "LicenseRef-DejaVu",
];

/// One file of a release.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    /// SHA-256, hex.
    pub sha256: String,
    /// Bytes.
    pub size: u64,
    /// Install path, relative to `/`.
    pub path: String,
}

impl Entry {
    /// The release asset's name: the path's last component.
    pub fn asset(&self) -> &str {
        self.path.rsplit('/').next().unwrap_or(&self.path)
    }
}

/// A verified release in a directory.
#[derive(Debug)]
pub struct Bundle {
    /// Its directory (asset names).
    pub dir: PathBuf,
    /// Its files.
    pub files: Vec<Entry>,
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// SHA-256 of `data`, hex.
pub fn sha256(data: &[u8]) -> String {
    hex(&Sha256::digest(data))
}

fn read(p: &Path) -> Result<Vec<u8>> {
    fs::read(p).map_err(|e| format!("{}: {e}", p.display()))
}

/// Parse a MANIFEST: comments, then `sha256  size  path` lines.
pub fn parse_manifest(text: &str) -> Result<Vec<Entry>> {
    let mut out: Vec<Entry> = Vec::new();
    for line in text.lines().filter(|l| !l.trim().is_empty() && !l.starts_with('#')) {
        let f: Vec<&str> = line.split_whitespace().collect();
        let [sha, size, path] = f[..] else { return Err(format!("MANIFEST: bad line {line:?}")) };
        if sha.len() != 64 || !sha.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()) {
            return Err(format!("MANIFEST: bad SHA-256 in {line:?}"));
        }
        let size = size.parse::<u64>().map_err(|_| format!("MANIFEST: bad size in {line:?}"))?;
        let clean = !path.starts_with('/')
            && path.split('/').all(|c| !c.is_empty() && c != "." && c != "..")
            && path.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-/".contains(&b));
        let placed = path == BINARY || (path.starts_with(SHARE) && path.len() > SHARE.len());
        if !clean || !placed {
            return Err(format!("MANIFEST: {path} is outside /{BINARY} and /{SHARE}"));
        }
        let e = Entry { sha256: sha.into(), size, path: path.into() };
        if out.iter().any(|o| o.asset() == e.asset()) {
            return Err(format!("MANIFEST: two files named {}", e.asset()));
        }
        out.push(e);
    }
    if !out.iter().any(|e| e.path == BINARY) {
        return Err(format!("MANIFEST: no /{BINARY}"));
    }
    Ok(out)
}

/// Check `dir` holds the pinned release: its MANIFEST and every file in it.
pub fn verify(dir: &Path) -> Result<Bundle> {
    let manifest = read(&dir.join("MANIFEST"))?;
    let got = sha256(&manifest);
    if got != MANIFEST_SHA256 {
        return Err(format!(
            "{}: MANIFEST SHA-256 {got} is not the pinned {MANIFEST_SHA256} ({REPO} {TAG})",
            dir.display()
        ));
    }
    let files = parse_manifest(&String::from_utf8(manifest).map_err(|_| "MANIFEST is not UTF-8")?)?;
    for e in &files {
        let p = dir.join(e.asset());
        let data = read(&p)?;
        if data.len() as u64 != e.size || sha256(&data) != e.sha256 {
            return Err(format!("{}: does not match the MANIFEST", p.display()));
        }
    }
    Ok(Bundle { dir: dir.to_path_buf(), files })
}

/// Where the verified release is kept.
pub fn dir() -> PathBuf {
    root().join("target").join("sovereign-browser").join(TAG)
}

fn cache_dir() -> Option<PathBuf> {
    let base = std::env::var_os("SOVEREIGN_BROWSER_CACHE")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache").join("sovereign-browser")))?;
    Some(base.join(TAG))
}

/// Copy a verified release from `src` into [`dir`].
fn install(src: &Path) -> Result<Bundle> {
    let b = verify(src)?;
    let dest = dir();
    let tmp = dest.with_extension("part");
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).map_err(|e| format!("{}: {e}", tmp.display()))?;
    for name in std::iter::once("MANIFEST").chain(b.files.iter().map(Entry::asset)) {
        fs::copy(src.join(name), tmp.join(name)).map_err(|e| format!("{name}: {e}"))?;
    }
    let _ = fs::remove_dir_all(&dest);
    fs::rename(&tmp, &dest).map_err(|e| format!("{}: {e}", dest.display()))?;
    verify(&dest)
}

/// The pinned release, verified; fetched first if it is not here yet.
pub fn fetch() -> Result<Bundle> {
    if let Ok(b) = verify(&dir()) {
        return Ok(b);
    }
    let mut tried = Vec::new();
    let local = std::env::var_os("SOVEREIGN_BROWSER_DIST").map(PathBuf::from).into_iter().chain(cache_dir());
    for src in local {
        if src.join("MANIFEST").exists() {
            match install(&src) {
                Ok(b) => {
                    println!("xtask: sovereign-browser {TAG} from {} (verified)", src.display());
                    return Ok(b);
                }
                Err(e) => tried.push(e),
            }
        } else {
            tried.push(format!("{}: no release there", src.display()));
        }
    }
    // The GitHub release (a private repository: gh's own credentials).
    let dl = root().join("target").join("sovereign-browser").join(format!("{TAG}.download"));
    let _ = fs::remove_dir_all(&dl);
    fs::create_dir_all(&dl).map_err(|e| format!("{}: {e}", dl.display()))?;
    let ok = Command::new("gh")
        .args(["release", "download", TAG, "--repo", REPO, "--dir"])
        .arg(&dl)
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if ok {
        let b = install(&dl);
        let _ = fs::remove_dir_all(&dl);
        if let Ok(b) = b {
            println!("xtask: sovereign-browser {TAG} from the {REPO} release (verified)");
            return Ok(b);
        }
        tried.push(format!("{REPO} release {TAG}: {}", b.err().unwrap_or_default()));
    } else {
        tried.push(format!("{REPO} release {TAG}: `gh release download` failed"));
    }
    Err(format!(
        "Sovereign Browser {TAG} (MANIFEST {MANIFEST_SHA256}) is not available:\n  {}\n\
         Build it in {REPO} (tools/build.sh, tools/release.sh fills ~/.cache/sovereign-browser) or publish its release.",
        tried.join("\n  ")
    ))
}

/// The licence check of the bundle's SBOM: every component's licence is
/// satisfiable by [`crate::deps::ALLOWED`] plus [`BROWSER_ONLY`], the SBOM
/// describes this binary, and the bundle ships its licence texts.
pub fn check_licences(b: &Bundle) -> Result<usize> {
    let sbom_entry = b.files.iter().find(|e| e.asset() == "sbom.spdx.json").ok_or("the release has no SBOM")?;
    if !b.files.iter().any(|e| e.asset() == "LICENSES.txt") {
        return Err("the release has no LICENSES.txt".into());
    }
    let sbom: Value =
        serde_json::from_slice(&read(&b.dir.join(sbom_entry.asset()))?).map_err(|e| format!("SBOM: {e}"))?;
    if sbom["spdxVersion"] != "SPDX-2.3" {
        return Err("SBOM: not SPDX 2.3".into());
    }
    let packages = sbom["packages"].as_array().ok_or("SBOM: no packages")?;
    let binary = b.files.iter().find(|e| e.path == BINARY).ok_or("no binary")?;
    let mut described = false;
    let mut bad = Vec::new();
    for p in packages {
        let name = p["name"].as_str().unwrap_or("?");
        let lic = p["licenseConcluded"].as_str().unwrap_or("");
        if name == "sovereign-browser" {
            described |= p["checksums"]
                .as_array()
                .is_some_and(|c| c.iter().any(|c| c["checksumValue"].as_str() == Some(binary.sha256.as_str())));
        }
        match crate::deps::licence_ok_with(lic, BROWSER_ONLY) {
            Ok(true) => {}
            Ok(false) => bad.push(format!("{name}: {lic}")),
            Err(e) => bad.push(format!("{name}: {e}")),
        }
    }
    if !described {
        return Err("SBOM: it does not describe this binary (SHA-256)".into());
    }
    if !bad.is_empty() {
        return Err(format!("Sovereign Browser: licences outside the browser exception:\n  {}", bad.join("\n  ")));
    }
    Ok(packages.len())
}

/// The bundle's files for the root volume: `(absolute path, contents)`.
pub fn rootfs_files(b: &Bundle) -> Result<Vec<(String, Vec<u8>)>> {
    b.files.iter().map(|e| Ok((format!("/{}", e.path), read(&b.dir.join(e.asset()))?))).collect()
}

/// `cargo xtask fetch-browser`.
pub fn fetch_cmd() -> Result {
    let b = fetch()?;
    let n = check_licences(&b)?;
    let size: u64 = b.files.iter().map(|e| e.size).sum();
    println!(
        "xtask: sovereign-browser {TAG} in {}: {} files, {} MiB, MANIFEST {MANIFEST_SHA256}, SBOM {n} components within the browser licence exception",
        b.dir.display(),
        b.files.len(),
        size >> 20
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const LINE: &str = "0000000000000000000000000000000000000000000000000000000000000000  5";

    #[test]
    fn manifest_paths_are_confined() {
        let ok = format!("# c\n{LINE}  bin/sovereign-browser\n{LINE}  usr/share/sovereign-browser/fonts/A.ttf\n");
        let m = parse_manifest(&ok).expect("ok");
        assert_eq!(m.len(), 2);
        assert_eq!(m[1].asset(), "A.ttf");
        for bad in [
            format!("{LINE}  bin/sh\n{LINE}  bin/sovereign-browser"),
            format!("{LINE}  bin/sovereign-browser\n{LINE}  usr/share/sovereign-browser/../../etc/passwd"),
            format!("{LINE}  bin/sovereign-browser\n{LINE}  /usr/share/sovereign-browser/x"),
            format!("{LINE}  usr/share/sovereign-browser/x"),
            format!(
                "{LINE}  bin/sovereign-browser\n{LINE}  usr/share/sovereign-browser/a/x\n{LINE}  usr/share/sovereign-browser/b/x"
            ),
            "ABC  5  bin/sovereign-browser".to_string(),
        ] {
            assert!(parse_manifest(&bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn browser_licences() {
        assert_eq!(crate::deps::licence_ok_with("MPL-2.0", BROWSER_ONLY), Ok(true));
        assert_eq!(crate::deps::licence_ok_with("MPL-2.0 AND BSD-3-Clause", BROWSER_ONLY), Ok(true));
        assert_eq!(crate::deps::licence_ok_with("Apache-2.0 WITH LLVM-exception", BROWSER_ONLY), Ok(true));
        assert_eq!(crate::deps::licence_ok_with("GPL-2.0-or-later", BROWSER_ONLY), Ok(false));
        assert_eq!(crate::deps::licence_ok_with("MPL-2.0 AND LGPL-2.1", BROWSER_ONLY), Ok(false));
        // The core gate is unchanged: no MPL for crates/*.
        assert_eq!(crate::deps::licence_ok("MPL-2.0"), Ok(false));
    }
}
