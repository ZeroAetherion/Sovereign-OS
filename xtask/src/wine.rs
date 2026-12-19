// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: GPL-2.0-only
//! Sovereign Wine: a pinned, prebuilt release, never compiled here
//! (`docs/phase5-m2-sovereign-wine-spec.md` sections 4 and 5).
//!
//! Wine 11.0 (pure WoW64, `--enable-archs=x86_64,i386`, no GnuTLS) is built
//! in its own repository, [`REPO`], under its own licence (LGPL-2.1-or-later).
//! No Wine binary and no LGPL code is ever committed here: this module only
//! pins a release by its `MANIFEST`'s SHA-256 ([`PIN`]) and checks every
//! other file against that MANIFEST, as [`crate::browser`] does for Sovereign
//! Browser. Until the first release exists, [`PIN`] is `None`: `cargo xtask
//! check` says so and passes, and `fetch-wine` and `--wine` images are
//! refused.
//!
//! ## MANIFEST
//!
//! The browser's format, `sha256  size  path` per file, sorted by path (byte
//! order, refused otherwise), with *absolute* image paths, only under
//! [`LIB`] and [`LICENSES`] (no `/bin` entry: Wine starts through
//! `virtue-compat run`, never as a native program). It must hold [`WINE`],
//! [`WINESERVER`] and [`LICENSES_TXT`]. A file's release asset is its path's
//! basename where that is unique in the MANIFEST, else the path without its
//! leading `/` and with every `/` replaced by `__` (spec 4.1).
//!
//! This scaffold adds two required comment lines to the spec's format, for
//! the two release assets that never go on the image:
//!
//! ```text
//! # source  <sha256>  <size>  sovereign-wine-<TAG>-source.tar.zst
//! # sbom  <sha256>  <size>  sbom.spdx.json
//! ```
//!
//! The first is the corresponding source LGPL-2.1 section 4 asks for, shipped
//! beside the binaries; the second the SPDX 2.3 SBOM. Both are checked by
//! size and SHA-256 like every file, so pinning the MANIFEST pins them too.
//!
//! ## Licence exception
//!
//! The SBOM must describe this `wine` (a package carrying its SHA-256), and
//! every package's `licenseConcluded` must be satisfiable by
//! [`crate::deps::ALLOWED`] plus [`WINE_ONLY`]. Independently of that, an
//! expression naming `GPL-*`, `AGPL-*` or `LGPL-3.0*` anywhere (even as an
//! unused `OR` side) is refused: the SBOM records the licence concluded, and
//! W-S1 keeps GnuTLS, Nettle and GMP out. The core gate on `crates/*` is
//! unchanged.
//!
//! Where a release comes from, in order: `target/sovereign-wine/TAG`
//! (already verified), `$SOVEREIGN_WINE_DIST`, `$SOVEREIGN_WINE_CACHE/TAG`
//! or `~/.cache/sovereign-wine/TAG` (what the Wine repository's
//! `tools/release.sh` writes), and the GitHub release `TAG` of [`REPO`]
//! (`gh release download`).

use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::{Result, root};

/// The Wine build's repository.
pub const REPO: &str = "ZeroAetherion/sovereign-wine";

/// A pinned release.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pin {
    /// The release tag (`vMAJOR.MINOR.PATCH` of the Sovereign build).
    pub tag: &'static str,
    /// SHA-256 of its `MANIFEST`, lowercase hex.
    pub manifest_sha256: &'static str,
}

/// The pinned release: none yet (Phase 5 M2a builds [`REPO`] next).
pub const PIN: Option<Pin> = None;

/// Wine's tree on the image.
pub const LIB: &str = "/usr/lib/sovereign-wine/";
/// Its licence texts on the image.
pub const LICENSES: &str = "/usr/share/licenses/sovereign-wine/";
/// The loader.
pub const WINE: &str = "/usr/lib/sovereign-wine/bin/wine";
/// The server.
pub const WINESERVER: &str = "/usr/lib/sovereign-wine/bin/wineserver";
/// Every licence text of the tree.
pub const LICENSES_TXT: &str = "/usr/share/licenses/sovereign-wine/LICENSES.txt";
/// The default `--wine` image (`target/sovereign/`).
pub const IMAGE_NAME: &str = "sovereign-usb-wine.img";
/// The SBOM's asset name.
pub const SBOM: &str = "sbom.spdx.json";

/// Licences the Wine bundle may use besides [`crate::deps::ALLOWED`]
/// (spec 4.3). `Apache-2.0 WITH LLVM-exception` (libunwind, compiler-rt)
/// already passes: an exception only adds permissions to `Apache-2.0`.
pub const WINE_ONLY: &[&str] = &[
    // Wine, mpg123, vkd3d, ...
    "LGPL-2.1-or-later",
    "LGPL-2.1-only",
    // FreeType (FTL of FTL OR GPL-2.0-or-later, concluded in the SBOM).
    "FTL",
    // libpng, libjpeg.
    "libpng-2.0",
    "IJG",
];

/// The refusal message while [`PIN`] is `None`.
pub const NO_PIN: &str = "no sovereign-wine release is pinned yet (xtask/src/wine.rs `PIN` is None; \
     Phase 5 M2a: ZeroAetherion/sovereign-wine is built next), so fetch-wine and --wine images are refused";

/// The source tarball's asset name for `tag`.
pub fn source_name(tag: &str) -> String {
    format!("sovereign-wine-{tag}-source.tar.zst")
}

/// One file of the image tree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    /// SHA-256, hex.
    pub sha256: String,
    /// Bytes.
    pub size: u64,
    /// Absolute path on the image.
    pub path: String,
    /// Its release asset's name.
    pub asset: String,
}

/// A release asset that never goes on the image (source, SBOM).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Extra {
    /// SHA-256, hex.
    pub sha256: String,
    /// Bytes.
    pub size: u64,
    /// Asset name.
    pub asset: String,
}

/// A parsed MANIFEST.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Manifest {
    /// The image tree, sorted by path.
    pub files: Vec<Entry>,
    /// The corresponding source tarball.
    pub source: Extra,
    /// The SBOM.
    pub sbom: Extra,
}

/// A verified release in a directory.
#[derive(Debug)]
pub struct Bundle {
    /// Its directory (asset names).
    pub dir: PathBuf,
    /// Its tag.
    pub tag: String,
    /// Its MANIFEST.
    pub manifest: Manifest,
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// SHA-256 of `data`, hex.
pub fn sha256(data: &[u8]) -> String {
    hex(&Sha256::digest(data))
}

/// Size and SHA-256 of a file, streamed (the source tarball is large).
fn hash_file(p: &Path) -> Result<(u64, String)> {
    let mut f = File::open(p).map_err(|e| format!("{}: {e}", p.display()))?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    let mut size = 0u64;
    loop {
        let n = f.read(&mut buf).map_err(|e| format!("{}: {e}", p.display()))?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
        size += n as u64;
    }
    Ok((size, hex(&h.finalize())))
}

fn read(p: &Path) -> Result<Vec<u8>> {
    fs::read(p).map_err(|e| format!("{}: {e}", p.display()))
}

fn sha_ok(sha: &str) -> bool {
    sha.len() == 64 && sha.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

fn parse_extra(line: &str, f: &[&str], want: &str) -> Result<Extra> {
    let [_, _, sha, size, name] = f[..] else { return Err(format!("MANIFEST: bad line {line:?}")) };
    if !sha_ok(sha) {
        return Err(format!("MANIFEST: bad SHA-256 in {line:?}"));
    }
    let size = size.parse::<u64>().map_err(|_| format!("MANIFEST: bad size in {line:?}"))?;
    if name != want {
        return Err(format!("MANIFEST: {line:?} must name {want}"));
    }
    Ok(Extra { sha256: sha.into(), size, asset: name.into() })
}

/// Parse the MANIFEST of release `tag` (see the module docs).
pub fn parse_manifest(text: &str, tag: &str) -> Result<Manifest> {
    let source_asset = source_name(tag);
    let (mut source, mut sbom) = (None, None);
    let mut files: Vec<(String, u64, String)> = Vec::new();
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        let f: Vec<&str> = line.split_whitespace().collect();
        if line.starts_with('#') {
            let (slot, want) = match f.get(..2) {
                Some(["#", "source"]) => (&mut source, source_asset.as_str()),
                Some(["#", "sbom"]) => (&mut sbom, SBOM),
                _ => continue,
            };
            if slot.is_some() {
                return Err(format!("MANIFEST: two `# {}` lines", f[1]));
            }
            *slot = Some(parse_extra(line, &f, want)?);
            continue;
        }
        let [sha, size, path] = f[..] else { return Err(format!("MANIFEST: bad line {line:?}")) };
        if !sha_ok(sha) {
            return Err(format!("MANIFEST: bad SHA-256 in {line:?}"));
        }
        let size = size.parse::<u64>().map_err(|_| format!("MANIFEST: bad size in {line:?}"))?;
        let clean =
            path.strip_prefix('/').is_some_and(|r| r.split('/').all(|c| !c.is_empty() && c != "." && c != ".."))
                && path.bytes().all(|b| b.is_ascii_alphanumeric() || b"._+-/".contains(&b));
        let placed = (path.starts_with(LIB) && path.len() > LIB.len())
            || (path.starts_with(LICENSES) && path.len() > LICENSES.len());
        if !clean || !placed {
            return Err(format!("MANIFEST: {path} is outside {LIB} and {LICENSES}"));
        }
        if let Some((_, _, last)) = files.last() {
            if last.as_str() == path {
                return Err(format!("MANIFEST: {path} is listed twice"));
            }
            if last.as_str() > path {
                return Err(format!("MANIFEST: not sorted by path ({last} before {path})"));
            }
        }
        files.push((sha.into(), size, path.into()));
    }
    for need in [WINE, WINESERVER, LICENSES_TXT] {
        if !files.iter().any(|(_, _, p)| p == need) {
            return Err(format!("MANIFEST: no {need}"));
        }
    }
    let source = source.ok_or_else(|| format!("MANIFEST: no `# source  SHA256  SIZE  {source_asset}` line"))?;
    let sbom = sbom.ok_or_else(|| format!("MANIFEST: no `# sbom  SHA256  SIZE  {SBOM}` line"))?;
    let base = |p: &str| p.rsplit('/').next().unwrap_or(p).to_string();
    let files: Vec<Entry> = files
        .iter()
        .map(|(sha, size, path)| {
            let b = base(path);
            let unique = files.iter().filter(|(_, _, o)| base(o) == b).count() == 1;
            let asset = if unique { b } else { path.trim_start_matches('/').replace('/', "__") };
            Entry { sha256: sha.clone(), size: *size, path: path.clone(), asset }
        })
        .collect();
    let mut names: Vec<&str> = files.iter().map(|e| e.asset.as_str()).collect();
    names.extend(["MANIFEST", SBOM, source_asset.as_str()]);
    names.sort_unstable();
    if let Some(w) = names.windows(2).find(|w| w[0] == w[1]) {
        return Err(format!("MANIFEST: two release assets named {}", w[0]));
    }
    Ok(Manifest { files, source, sbom })
}

/// Check `dir` holds release `pin`: its MANIFEST and every asset in it (the
/// image tree, the source tarball and the SBOM).
pub fn verify(dir: &Path, pin: &Pin) -> Result<Bundle> {
    let manifest = read(&dir.join("MANIFEST"))?;
    let got = sha256(&manifest);
    if got != pin.manifest_sha256 {
        return Err(format!(
            "{}: MANIFEST SHA-256 {got} is not the pinned {} ({REPO} {})",
            dir.display(),
            pin.manifest_sha256,
            pin.tag
        ));
    }
    let manifest = parse_manifest(&String::from_utf8(manifest).map_err(|_| "MANIFEST is not UTF-8")?, pin.tag)?;
    let assets = manifest.files.iter().map(|e| (e.asset.as_str(), e.size, e.sha256.as_str()));
    let extras = [&manifest.source, &manifest.sbom].map(|x| (x.asset.as_str(), x.size, x.sha256.as_str()));
    for (asset, size, sha) in assets.chain(extras) {
        let p = dir.join(asset);
        let (got_size, got_sha) = hash_file(&p)?;
        if got_size != size || got_sha != sha {
            return Err(format!("{}: does not match the MANIFEST", p.display()));
        }
    }
    Ok(Bundle { dir: dir.to_path_buf(), tag: pin.tag.into(), manifest })
}

/// Where verified release `pin` is kept.
pub fn dir(pin: &Pin) -> PathBuf {
    root().join("target").join("sovereign-wine").join(pin.tag)
}

fn cache_dir(pin: &Pin) -> Option<PathBuf> {
    let base = std::env::var_os("SOVEREIGN_WINE_CACHE")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache").join("sovereign-wine")))?;
    Some(base.join(pin.tag))
}

/// Copy a verified release from `src` into `dest` (through `dest.part`).
fn install(src: &Path, dest: &Path, pin: &Pin) -> Result<Bundle> {
    let b = verify(src, pin)?;
    let tmp = dest.with_extension("part");
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).map_err(|e| format!("{}: {e}", tmp.display()))?;
    let m = &b.manifest;
    let names = ["MANIFEST", m.source.asset.as_str(), m.sbom.asset.as_str()]
        .into_iter()
        .chain(m.files.iter().map(|e| e.asset.as_str()));
    for name in names {
        fs::copy(src.join(name), tmp.join(name)).map_err(|e| format!("{name}: {e}"))?;
    }
    let _ = fs::remove_dir_all(dest);
    fs::rename(&tmp, dest).map_err(|e| format!("{}: {e}", dest.display()))?;
    verify(dest, pin)
}

/// Release `pin`, verified; fetched first if it is not here yet.
pub fn fetch(pin: &Pin) -> Result<Bundle> {
    let dest = dir(pin);
    if let Ok(b) = verify(&dest, pin) {
        return Ok(b);
    }
    let tag = pin.tag;
    let mut tried = Vec::new();
    let local = std::env::var_os("SOVEREIGN_WINE_DIST").map(PathBuf::from).into_iter().chain(cache_dir(pin));
    for src in local {
        if src.join("MANIFEST").exists() {
            match install(&src, &dest, pin) {
                Ok(b) => {
                    println!("xtask: sovereign-wine {tag} from {} (verified)", src.display());
                    return Ok(b);
                }
                Err(e) => tried.push(e),
            }
        } else {
            tried.push(format!("{}: no release there", src.display()));
        }
    }
    let dl = root().join("target").join("sovereign-wine").join(format!("{tag}.download"));
    let _ = fs::remove_dir_all(&dl);
    fs::create_dir_all(&dl).map_err(|e| format!("{}: {e}", dl.display()))?;
    let ok = Command::new("gh")
        .args(["release", "download", tag, "--repo", REPO, "--dir"])
        .arg(&dl)
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if ok {
        let b = install(&dl, &dest, pin);
        let _ = fs::remove_dir_all(&dl);
        match b {
            Ok(b) => {
                println!("xtask: sovereign-wine {tag} from the {REPO} release (verified)");
                return Ok(b);
            }
            Err(e) => tried.push(format!("{REPO} release {tag}: {e}")),
        }
    } else {
        let _ = fs::remove_dir_all(&dl);
        tried.push(format!("{REPO} release {tag}: `gh release download` failed"));
    }
    Err(format!(
        "Sovereign Wine {tag} (MANIFEST {}) is not available:\n  {}\n\
         Build it in {REPO} (tools/release.sh fills ~/.cache/sovereign-wine) or publish its release.",
        pin.manifest_sha256,
        tried.join("\n  ")
    ))
}

/// [`PIN`]'s release, verified and within the licence exception; refused
/// while nothing is pinned. `--wine` images call it before the long build.
pub fn fetch_pinned() -> Result<Bundle> {
    let pin = PIN.ok_or(NO_PIN)?;
    let b = fetch(&pin)?;
    check_licences(&b)?;
    Ok(b)
}

/// Licence tokens refused whatever the rest of the expression says:
/// `GPL-*`, `AGPL-*`, `LGPL-3.0*` (anything GPL-family but LGPL-2.1).
fn banned_tokens(expr: &str) -> Vec<String> {
    expr.replace(['(', ')', '/'], " ")
        .split_whitespace()
        .map(|t| t.trim_end_matches('+').to_ascii_uppercase())
        .filter(|t| t.contains("GPL") && !t.starts_with("LGPL-2.1"))
        .collect()
}

/// The licence check of the bundle's SBOM: SPDX 2.3, it describes this
/// `wine` (a package with its SHA-256), every package within
/// [`crate::deps::ALLOWED`] plus [`WINE_ONLY`], and none naming GPL, AGPL
/// or LGPL-3.0. Returns the number of packages.
pub fn check_licences(b: &Bundle) -> Result<usize> {
    let m = &b.manifest;
    if !m.files.iter().any(|e| e.path == LICENSES_TXT) {
        return Err(format!("the release has no {LICENSES_TXT}"));
    }
    let sbom: Value = serde_json::from_slice(&read(&b.dir.join(&m.sbom.asset))?).map_err(|e| format!("SBOM: {e}"))?;
    if sbom["spdxVersion"] != "SPDX-2.3" {
        return Err("SBOM: not SPDX 2.3".into());
    }
    let packages = sbom["packages"].as_array().ok_or("SBOM: no packages")?;
    let wine = m.files.iter().find(|e| e.path == WINE).ok_or("no wine")?;
    let mut described = false;
    let mut bad = Vec::new();
    for p in packages {
        let name = p["name"].as_str().unwrap_or("?");
        let lic = p["licenseConcluded"].as_str().unwrap_or("");
        described |= p["checksums"]
            .as_array()
            .is_some_and(|c| c.iter().any(|c| c["checksumValue"].as_str() == Some(wine.sha256.as_str())));
        let banned = banned_tokens(lic);
        if !banned.is_empty() {
            bad.push(format!(
                "{name}: {lic} (never allowed: {}; GPL, AGPL and LGPL-3.0 stay out, W-S1)",
                banned.join(", ")
            ));
            continue;
        }
        match crate::deps::licence_ok_with(lic, WINE_ONLY) {
            Ok(true) => {}
            Ok(false) => bad.push(format!("{name}: {lic}")),
            Err(e) => bad.push(format!("{name}: {e}")),
        }
    }
    if !described {
        return Err(format!("SBOM: it does not describe this wine ({WINE}, SHA-256)"));
    }
    if !bad.is_empty() {
        return Err(format!("Sovereign Wine: licences outside the Wine exception:\n  {}", bad.join("\n  ")));
    }
    Ok(packages.len())
}

/// The image tree for the root volume: `(absolute path, contents)`; never
/// the source tarball or the SBOM.
pub fn rootfs_files(b: &Bundle) -> Result<Vec<(String, Vec<u8>)>> {
    b.manifest.files.iter().map(|e| Ok((e.path.clone(), read(&b.dir.join(&e.asset))?))).collect()
}

/// `cargo xtask check`'s part: the pinned release verified and within its
/// exception, or (no pin yet) one line saying so. Returns the summary.
pub fn check() -> Result<String> {
    let Some(pin) = PIN else {
        println!(
            "xtask: sovereign-wine: no release pinned yet (Phase 5 M2a: {REPO} is built next); --wine images refused"
        );
        return Ok("Sovereign Wine not pinned yet (--wine refused)".into());
    };
    let b = fetch(&pin)?;
    let n = check_licences(&b)?;
    Ok(format!("Sovereign Wine {} pinned and verified ({n} SBOM components within its LGPL-2.1 exception)", pin.tag))
}

/// `cargo xtask fetch-wine`.
pub fn fetch_cmd() -> Result {
    let b = fetch_pinned()?;
    let n = check_licences(&b)?;
    let size: u64 = b.manifest.files.iter().map(|e| e.size).sum();
    println!(
        "xtask: sovereign-wine {} in {}: {} files, {} MiB on the image, source {} MiB, MANIFEST verified, \
         SBOM {n} components within the Wine licence exception",
        b.tag,
        b.dir.display(),
        b.manifest.files.len(),
        size >> 20,
        b.manifest.source.size >> 20
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const Z: &str = "0000000000000000000000000000000000000000000000000000000000000000";
    const TAG: &str = "v0.1.0";

    fn extras() -> String {
        format!("# source  {Z}  9  sovereign-wine-{TAG}-source.tar.zst\n# sbom  {Z}  9  sbom.spdx.json\n")
    }

    fn lines(paths: &[&str]) -> String {
        let mut s = format!("# Sovereign Wine {TAG}\n{}", extras());
        for p in paths {
            s += &format!("{Z}  5  {p}\n");
        }
        s
    }

    const BASE: &[&str] = &[WINE, WINESERVER, LICENSES_TXT];

    #[test]
    fn manifest_paths_are_confined() {
        let m = parse_manifest(&lines(BASE), TAG).expect("ok");
        assert_eq!(m.files.len(), 3);
        assert_eq!(m.files[0].asset, "wine");
        assert_eq!(m.source.asset, "sovereign-wine-v0.1.0-source.tar.zst");
        assert_eq!(m.sbom.asset, "sbom.spdx.json");
        let with = |extra: &str| {
            let mut v = BASE.to_vec();
            v.push(extra);
            v.sort_unstable();
            lines(&v)
        };
        assert!(parse_manifest(&with("/usr/lib/sovereign-wine/lib/libc++.so.1"), TAG).is_ok());
        for bad in [
            // Outside the two directories (no /bin entry at all).
            with("/bin/wine"),
            with("/usr/lib/sovereign-winex/a"),
            with("/usr/lib/sovereign-wine/"),
            // Relative, unclean.
            lines(&["usr/lib/sovereign-wine/bin/wine", WINESERVER, LICENSES_TXT]),
            with("/usr/lib/sovereign-wine/../../etc/passwd"),
            with("/usr/lib/sovereign-wine/./x"),
            with("/usr/lib/sovereign-wine//x"),
            with("/usr/lib/sovereign-wine/a b"),
            // Missing required files.
            lines(&[WINESERVER, LICENSES_TXT]),
            lines(&[WINE, LICENSES_TXT]),
            lines(&[WINE, WINESERVER]),
            // Duplicates, unsorted.
            lines(&[WINE, WINE, WINESERVER, LICENSES_TXT]),
            lines(&[WINESERVER, WINE, LICENSES_TXT]),
            // An asset name the release already uses.
            with("/usr/lib/sovereign-wine/MANIFEST"),
            with("/usr/lib/sovereign-wine/sbom.spdx.json"),
        ] {
            assert!(parse_manifest(&bad, TAG).is_err(), "{bad}");
        }
        let upper = lines(BASE).replacen(&format!("{Z}  5  {WINE}"), &format!("{}  5  {WINE}", "A".repeat(64)), 1);
        assert!(parse_manifest(&upper, TAG).is_err());
        let bad_size = lines(BASE).replacen(&format!("{Z}  5  {WINE}"), &format!("{Z}  x  {WINE}"), 1);
        assert!(parse_manifest(&bad_size, TAG).is_err());
    }

    #[test]
    fn source_and_sbom_lines_are_required() {
        let body: String = BASE.iter().map(|p| format!("{Z}  5  {p}\n")).collect();
        let src = format!("# source  {Z}  9  sovereign-wine-{TAG}-source.tar.zst\n");
        let sbom = format!("# sbom  {Z}  9  sbom.spdx.json\n");
        assert!(parse_manifest(&format!("{src}{sbom}{body}"), TAG).is_ok());
        assert!(parse_manifest(&format!("{sbom}{body}"), TAG).is_err(), "no source");
        assert!(parse_manifest(&format!("{src}{body}"), TAG).is_err(), "no sbom");
        assert!(parse_manifest(&format!("{src}{src}{sbom}{body}"), TAG).is_err(), "two");
        assert!(parse_manifest(&format!("{src}{sbom}{body}"), "v0.2.0").is_err(), "other tag's source");
        let short = format!("# source  {Z}  sovereign-wine-{TAG}-source.tar.zst\n");
        assert!(parse_manifest(&format!("{short}{sbom}{body}"), TAG).is_err());
    }

    #[test]
    fn asset_names() {
        let v = [
            WINE,
            WINESERVER,
            "/usr/lib/sovereign-wine/lib/wine/i386-windows/kernel32.dll",
            "/usr/lib/sovereign-wine/lib/wine/x86_64-unix/ntdll.so",
            "/usr/lib/sovereign-wine/lib/wine/x86_64-windows/kernel32.dll",
            LICENSES_TXT,
        ];
        let m = parse_manifest(&lines(&v), TAG).expect("ok");
        let names: Vec<&str> = m.files.iter().map(|e| e.asset.as_str()).collect();
        assert_eq!(
            names,
            [
                "wine",
                "wineserver",
                "usr__lib__sovereign-wine__lib__wine__i386-windows__kernel32.dll",
                "ntdll.so",
                "usr__lib__sovereign-wine__lib__wine__x86_64-windows__kernel32.dll",
                "LICENSES.txt",
            ]
        );
    }

    #[test]
    fn wine_licences() {
        let ok = |e: &str| crate::deps::licence_ok_with(e, WINE_ONLY);
        assert_eq!(ok("LGPL-2.1-or-later"), Ok(true));
        assert_eq!(ok("LGPL-2.1-or-later AND Zlib"), Ok(true));
        assert_eq!(ok("Apache-2.0 WITH LLVM-exception"), Ok(true));
        assert_eq!(ok("FTL"), Ok(true));
        assert_eq!(ok("libpng-2.0 AND IJG"), Ok(true));
        assert_eq!(ok("LGPL-3.0-or-later"), Ok(false));
        assert_eq!(ok("GPL-2.0-or-later"), Ok(false));
        assert!(banned_tokens("LGPL-2.1-or-later").is_empty());
        assert!(banned_tokens("LGPL-2.1+ AND MIT").is_empty());
        assert_eq!(banned_tokens("FTL OR GPL-2.0-or-later"), ["GPL-2.0-OR-LATER"]);
        assert_eq!(banned_tokens("(LGPL-3.0-or-later)"), ["LGPL-3.0-OR-LATER"]);
        assert_eq!(banned_tokens("AGPL-3.0-only"), ["AGPL-3.0-ONLY"]);
        // The core gate is unchanged: no LGPL (or FTL) for crates/*.
        assert_eq!(crate::deps::licence_ok("LGPL-2.1-or-later"), Ok(false));
        assert_eq!(crate::deps::licence_ok("FTL"), Ok(false));
    }

    /// A release written into a fresh temporary directory, removed on drop.
    struct Fixture {
        dir: PathBuf,
        pin: Pin,
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    fn sbom(wine_sha: &str, extra: &[(&str, &str)]) -> Vec<u8> {
        let mut packages = vec![serde_json::json!({
            "name": "wine",
            "licenseConcluded": "LGPL-2.1-or-later",
            "checksums": [{ "algorithm": "SHA256", "checksumValue": wine_sha }],
        })];
        for (name, lic) in extra {
            packages.push(serde_json::json!({ "name": name, "licenseConcluded": lic }));
        }
        serde_json::to_vec(&serde_json::json!({ "spdxVersion": "SPDX-2.3", "packages": packages }))
            .expect("test fixture")
    }

    /// `files`: (path, contents); the pin is the MANIFEST written.
    fn release(name: &str, files: &[(&'static str, &'static [u8])], sbom_bytes: Option<Vec<u8>>) -> Fixture {
        let dir = std::env::temp_dir().join(format!("xtask-wine-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("test fixture");
        let source = vec![7u8; 3 << 20];
        let wine = files.iter().find(|(p, _)| *p == WINE).expect("test fixture").1;
        let sbom_bytes = sbom_bytes.unwrap_or_else(|| sbom(&sha256(wine), &[("freetype", "FTL")]));
        let src_name = source_name(TAG);
        fs::write(dir.join(&src_name), &source).expect("test fixture");
        fs::write(dir.join(SBOM), &sbom_bytes).expect("test fixture");
        let mut text = format!(
            "# Sovereign Wine {TAG}\n# source  {}  {}  {src_name}\n# sbom  {}  {}  {SBOM}\n",
            sha256(&source),
            source.len(),
            sha256(&sbom_bytes),
            sbom_bytes.len()
        );
        let mut sorted = files.to_vec();
        sorted.sort_by_key(|(p, _)| *p);
        for (p, data) in &sorted {
            text += &format!("{}  {}  {p}\n", sha256(data), data.len());
        }
        let m = parse_manifest(&text, TAG).expect("fixture MANIFEST");
        for e in &m.files {
            let data = sorted.iter().find(|(p, _)| *p == e.path).expect("test fixture").1;
            fs::write(dir.join(&e.asset), data).expect("test fixture");
        }
        fs::write(dir.join("MANIFEST"), &text).expect("test fixture");
        let pin = Pin { tag: TAG, manifest_sha256: String::leak(sha256(text.as_bytes())) };
        Fixture { dir, pin }
    }

    const TREE: &[(&str, &[u8])] = &[
        (WINE, b"wine loader"),
        (WINESERVER, b"wineserver"),
        ("/usr/lib/sovereign-wine/lib/wine/i386-windows/kernel32.dll", b"MZ 32"),
        ("/usr/lib/sovereign-wine/lib/wine/x86_64-windows/kernel32.dll", b"MZ 64"),
        (LICENSES_TXT, b"GNU LESSER GENERAL PUBLIC LICENSE Version 2.1"),
    ];

    #[test]
    fn a_fixture_release_verifies() {
        let f = release("ok", TREE, None);
        let b = verify(&f.dir, &f.pin).expect("verified");
        assert_eq!(b.manifest.files.len(), 5);
        assert_eq!(check_licences(&b), Ok(2));
        let files = rootfs_files(&b).expect("files");
        assert_eq!(files.len(), 5);
        assert!(files.iter().all(|(p, _)| p.starts_with(LIB) || p.starts_with(LICENSES)));
        assert!(files.iter().any(|(p, d)| p == WINE && d == b"wine loader"));
        assert!(!files.iter().any(|(p, _)| p.contains("source") || p.ends_with(SBOM)));
        // Installed elsewhere (through `.part`), it verifies there too.
        let dest = f.dir.join("installed");
        let i = install(&f.dir, &dest, &f.pin).expect("installed");
        assert_eq!(i.manifest, b.manifest);
        assert!(!dest.with_extension("part").exists());
    }

    #[test]
    fn tampering_and_wrong_pins_are_refused() {
        let f = release("tamper", TREE, None);
        let wrong = Pin { tag: TAG, manifest_sha256: Z };
        assert!(verify(&f.dir, &wrong).expect_err("refused").contains("is not the pinned"));
        let other_tag = Pin { tag: "v0.2.0", ..f.pin };
        assert!(verify(&f.dir, &other_tag).is_err());
        fs::write(f.dir.join("wineserver"), b"wineserveR").expect("test fixture");
        assert!(verify(&f.dir, &f.pin).expect_err("refused").contains("does not match"));

        let f = release("tamper-src", TREE, None);
        let src = f.dir.join(source_name(TAG));
        let mut data = fs::read(&src).expect("test fixture");
        data[1 << 20] ^= 1;
        fs::write(&src, &data).expect("test fixture");
        assert!(verify(&f.dir, &f.pin).is_err(), "source tarball changed");
        fs::remove_file(&src).expect("test fixture");
        assert!(verify(&f.dir, &f.pin).is_err(), "source tarball missing");

        let f = release("tamper-sbom", TREE, None);
        fs::write(f.dir.join(SBOM), b"{}").expect("test fixture");
        assert!(verify(&f.dir, &f.pin).is_err(), "SBOM changed");
    }

    #[test]
    fn licences_outside_the_exception_are_refused() {
        let wine_sha = sha256(b"wine loader");
        for (name, extra) in [
            ("gpl", ("readline", "GPL-3.0-or-later")),
            ("lgpl3", ("gnutls", "LGPL-3.0-or-later")),
            ("or-gpl", ("freetype", "FTL OR GPL-2.0-or-later")),
            ("other", ("cc-licensed", "CC-BY-SA-4.0")),
        ] {
            let f = release(name, TREE, Some(sbom(&wine_sha, &[extra])));
            let b = verify(&f.dir, &f.pin).expect("verified");
            let e = check_licences(&b).expect_err("refused");
            assert!(e.contains(extra.0), "{e}");
        }
        let f = release("lgpl3-msg", TREE, Some(sbom(&wine_sha, &[("gmp", "LGPL-3.0-only")])));
        assert!(
            check_licences(&verify(&f.dir, &f.pin).expect("test fixture"))
                .expect_err("refused")
                .contains("never allowed")
        );
        // An SBOM of another wine.
        let f = release("other-wine", TREE, Some(sbom(Z, &[])));
        assert!(
            check_licences(&verify(&f.dir, &f.pin).expect("test fixture"))
                .expect_err("refused")
                .contains("does not describe")
        );
        // Not SPDX 2.3.
        let f = release("spdx", TREE, Some(br#"{"spdxVersion":"SPDX-2.2","packages":[]}"#.to_vec()));
        assert!(check_licences(&verify(&f.dir, &f.pin).expect("test fixture")).is_err());
    }

    #[test]
    fn nothing_pinned_refuses_wine_images() {
        if PIN.is_none() {
            assert!(fetch_pinned().expect_err("refused").contains("xtask/src/wine.rs"));
        }
    }
}
