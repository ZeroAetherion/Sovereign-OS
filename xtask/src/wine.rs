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
//! Browser. [`PIN`] is `v0.1.0-m2b` (Phase 5 M2b); were it `None`, `cargo
//! xtask check` would say so and pass, and `fetch-wine` and `--wine` images
//! would be refused.
//!
//! ## MANIFEST
//!
//! The browser's format, `sha256  size  path` per file, sorted by path (byte
//! order, refused otherwise), with *absolute* image paths, only under
//! [`LIB`] and [`LICENSES`] (no `/bin` entry: Wine starts through
//! `virtue-compat run`, never as a native program). It must hold [`WINE`],
//! [`WINESERVER`] and [`LICENSES_TXT`].
//!
//! Three required comment lines name the release's other assets:
//!
//! ```text
//! # source  <sha256>  <size>  sovereign-wine-<TAG>-source.tar.zst
//! # sbom  <sha256>  <size>  sbom.spdx.json
//! # tree  <sha256>  <size>  sovereign-wine-<TAG>-x86_64.tar.zst
//! ```
//!
//! The first is the corresponding source LGPL-2.1 section 4 asks for, shipped
//! beside the binaries; the second the SPDX 2.3 SBOM; the third the image
//! tree itself, so a release is four assets (GitHub allows 1000 a release;
//! the tree has about 1750 files; the user's decision of 2026-12-19, which
//! replaced the spec's one asset per file). Each is checked by size and
//! SHA-256, so pinning the MANIFEST pins them too.
//!
//! ## The tree archive
//!
//! Read by [`read_tree`] with its own strict USTAR reader (no tar crate),
//! after zstd ([`ruzstd`], pure Rust) and within a size bound the MANIFEST
//! gives: every header's checksum and `ustar` magic checked; regular files
//! only (a link, a directory, a PAX or GNU header or any other member type is
//! refused), mode 0644 or 0755; its members exactly the MANIFEST's files, in
//! the MANIFEST's byte order, named by their image path without the leading
//! `/`, each matching its line by size and SHA-256; nothing after the end
//! of the archive but zeros. A member the MANIFEST does not list, one it
//! lists twice or out of order, and a MANIFEST file the archive lacks are all
//! refused.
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

/// The pinned release: Sovereign Wine `v0.1.0-m2b` (Phase 5 M2b: M2a's
/// pure-WoW64 Wine 11.0 for musl plus `winesovereign.drv`, the native display
/// driver over `sovereign-wire` v5: `winesovereign.so` and the 64- and 32-bit
/// `winesovereign.drv`, 1,745 files), as its `tools/release.sh` wrote it
/// (built from `ZeroAetherion/sovereign-wine` `8420a54`). Its other assets,
/// by the MANIFEST's lines: the tree `dfc00470…5593` (52,342,222 bytes), the
/// source `76d086bf…c060` (35,901,710 bytes), the SBOM `d928274f…07fc`
/// (833,143 bytes).
pub const PIN: Option<Pin> = Some(Pin {
    tag: "v0.1.0-m2b",
    manifest_sha256: "359aaa86a7f001a46639d2f9e58536e869befbbbc86b74a5a0f23abedaf6ba18",
});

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
/// (spec 4.3, and the five permissive licences of libraries Wine 11.0
/// bundles, approved by the user on 2026-12-19). `Apache-2.0 WITH
/// LLVM-exception` (libunwind, compiler-rt) already passes: an exception
/// only adds permissions to `Apache-2.0`.
pub const WINE_ONLY: &[&str] = &[
    // Wine, mpg123, vkd3d, ...
    "LGPL-2.1-or-later",
    "LGPL-2.1-only",
    // FreeType (FTL of FTL OR GPL-2.0-or-later, concluded in the SBOM).
    "FTL",
    // libpng, libjpeg.
    "libpng-2.0",
    "IJG",
    // Capstone (dbghelp, winedbg): BSD-3-Clause AND NCSA.
    "NCSA",
    // GSM 06.10 (msgsm32.acm).
    "TU-Berlin-1.0",
    // OpenLDAP's libldap (wldap32).
    "OLDAP-2.8",
    // libtiff (windowscodecs).
    "libtiff",
    // LibTomCrypt (rsaenh): Unlicense OR WTFPL.
    "Unlicense",
];

/// The refusal message while [`PIN`] is `None`.
pub const NO_PIN: &str = "no sovereign-wine release is pinned yet (xtask/src/wine.rs `PIN` is None; \
     Phase 5 M2a: ZeroAetherion/sovereign-wine is built next), so fetch-wine and --wine images are refused";

/// The source tarball's asset name for `tag`.
pub fn source_name(tag: &str) -> String {
    format!("sovereign-wine-{tag}-source.tar.zst")
}

/// The tree archive's asset name for `tag`.
pub fn tree_name(tag: &str) -> String {
    format!("sovereign-wine-{tag}-x86_64.tar.zst")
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
}

/// A release asset named by a `#` line (source, SBOM, tree).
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
    /// The image tree's archive.
    pub tree: Extra,
}

impl Manifest {
    /// Every asset but the MANIFEST: source, SBOM, tree.
    fn extras(&self) -> [&Extra; 3] {
        [&self.source, &self.sbom, &self.tree]
    }
}

/// A verified release in a directory.
#[derive(Debug)]
pub struct Bundle {
    /// Its directory (the four assets).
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
    let tree_asset = tree_name(tag);
    let (mut source, mut sbom, mut tree) = (None, None, None);
    let mut files: Vec<(String, u64, String)> = Vec::new();
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        let f: Vec<&str> = line.split_whitespace().collect();
        if line.starts_with('#') {
            let (slot, want) = match f.get(..2) {
                Some(["#", "source"]) => (&mut source, source_asset.as_str()),
                Some(["#", "sbom"]) => (&mut sbom, SBOM),
                Some(["#", "tree"]) => (&mut tree, tree_asset.as_str()),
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
    let tree = tree.ok_or_else(|| format!("MANIFEST: no `# tree  SHA256  SIZE  {tree_asset}` line"))?;
    let files = files.into_iter().map(|(sha256, size, path)| Entry { sha256, size, path }).collect();
    Ok(Manifest { files, source, sbom, tree })
}

/// Check `dir` holds release `pin`: its MANIFEST, the source tarball, the
/// SBOM and the tree archive, and every file of the tree ([`read_tree`]).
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
    for x in manifest.extras() {
        let p = dir.join(&x.asset);
        let (got_size, got_sha) = hash_file(&p)?;
        if got_size != x.size || got_sha != x.sha256 {
            return Err(format!("{}: does not match the MANIFEST", p.display()));
        }
    }
    let b = Bundle { dir: dir.to_path_buf(), tag: pin.tag.into(), manifest };
    read_tree(&b)?;
    Ok(b)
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
    let names = ["MANIFEST"].into_iter().chain(m.extras().map(|x| x.asset.as_str()));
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

/// The image tree for the root volume: `(absolute path, contents)`, read
/// from the tree archive and checked again ([`read_tree`]); never the source
/// tarball or the SBOM.
pub fn rootfs_files(b: &Bundle) -> Result<Vec<(String, Vec<u8>)>> {
    read_tree(b)
}

/// A USTAR block.
const BLOCK: usize = 512;

/// The tree archive of `b`, decompressed and read strictly (see the module
/// docs): `(absolute path, contents)` in the MANIFEST's order, each matching
/// its line.
pub fn read_tree(b: &Bundle) -> Result<Vec<(String, Vec<u8>)>> {
    let m = &b.manifest;
    let p = b.dir.join(&m.tree.asset);
    let zst = read(&p)?;
    if zst.len() as u64 != m.tree.size || sha256(&zst) != m.tree.sha256 {
        return Err(format!("{}: does not match the MANIFEST", p.display()));
    }
    // A header and whole blocks per file, and the two zero blocks at the end
    // (writers may pad further, to a 10240-byte record).
    let bound = m.files.iter().map(|e| BLOCK as u64 + e.size.div_ceil(BLOCK as u64) * BLOCK as u64).sum::<u64>()
        + 20 * BLOCK as u64;
    let raw = unzstd(&zst, bound).map_err(|e| format!("{}: {e}", p.display()))?;
    untar(&raw, &m.files).map_err(|e| format!("{}: {e}", p.display()))
}

/// Every zstd frame of `zst`, at most `bound` bytes in all.
fn unzstd(zst: &[u8], bound: u64) -> Result<Vec<u8>> {
    use ruzstd::decoding::StreamingDecoder;
    let mut input = zst;
    let mut out = Vec::new();
    while !input.is_empty() {
        let mut d = StreamingDecoder::new(&mut input).map_err(|e| format!("zstd: {e}"))?;
        let room = bound + 1 - out.len() as u64;
        (&mut d).take(room).read_to_end(&mut out).map_err(|e| format!("zstd: {e}"))?;
        if out.len() as u64 > bound {
            return Err(format!("more than the {bound} bytes the MANIFEST allows for the archive"));
        }
    }
    Ok(out)
}

/// An octal header field (digits, then NUL or space padding).
fn octal(field: &[u8], what: &str) -> Result<u64> {
    let digits: &[u8] = field.split(|&c| c == 0 || c == b' ').find(|s| !s.is_empty()).unwrap_or(&[]);
    if digits.is_empty() || !digits.iter().all(|c| (b'0'..=b'7').contains(c)) {
        return Err(format!("bad {what} field"));
    }
    let text = std::str::from_utf8(digits).map_err(|_| format!("bad {what} field"))?;
    u64::from_str_radix(text, 8).map_err(|_| format!("bad {what} field"))
}

/// A NUL-terminated header string.
fn cstr(field: &[u8]) -> Result<&str> {
    let end = field.iter().position(|&c| c == 0).unwrap_or(field.len());
    std::str::from_utf8(&field[..end]).map_err(|_| "a member name is not UTF-8".to_string())
}

/// The members of a USTAR archive, checked against `files` (see the module
/// docs).
fn untar(raw: &[u8], files: &[Entry]) -> Result<Vec<(String, Vec<u8>)>> {
    let mut out: Vec<(String, Vec<u8>)> = Vec::with_capacity(files.len());
    let mut at = 0usize;
    loop {
        let h = raw.get(at..at + BLOCK).ok_or("the archive ends without its end-of-archive blocks")?;
        if h.iter().all(|&c| c == 0) {
            if raw[at..].iter().any(|&c| c != 0) {
                return Err("data after the end of the archive".into());
            }
            if raw.len() - at < 2 * BLOCK {
                return Err("the archive ends with one zero block, not two".into());
            }
            break;
        }
        let sum: u64 =
            h.iter().enumerate().map(|(i, &c)| if (148..156).contains(&i) { 32 } else { u64::from(c) }).sum();
        if octal(&h[148..156], "checksum")? != sum {
            return Err(format!("a header's checksum is wrong (member {} of the archive)", out.len() + 1));
        }
        if &h[257..263] != b"ustar\0" || &h[263..265] != b"00" {
            return Err("not a POSIX USTAR archive (a GNU or old-style header)".into());
        }
        let (prefix, name) = (cstr(&h[345..500])?, cstr(&h[0..100])?);
        let name = if prefix.is_empty() { name.to_string() } else { format!("{prefix}/{name}") };
        let path = format!("/{name}");
        match h[156] {
            b'0' | 0 => {}
            b'1' => return Err(format!("{path} is a hard link (the tree holds regular files only)")),
            b'2' => return Err(format!("{path} is a symbolic link (the tree holds regular files only)")),
            b'5' => return Err(format!("{path} is a directory entry (the tree holds regular files only)")),
            t => return Err(format!("{path}: member type {:?} refused (regular files only)", t as char)),
        }
        let mode = octal(&h[100..108], "mode")?;
        if mode != 0o644 && mode != 0o755 {
            return Err(format!("{path}: mode {mode:o} (0644 or 0755 only)"));
        }
        let size = octal(&h[124..136], "size")?;
        let start = at + BLOCK;
        let len = usize::try_from(size).map_err(|_| format!("{path}: too large"))?;
        let data = raw.get(start..start + len).ok_or_else(|| format!("{path}: the archive ends inside it"))?;
        let Some(e) = files.get(out.len()) else {
            return Err(format!("{path} is in the archive but not in the MANIFEST"));
        };
        if e.path != path {
            return Err(match files.iter().position(|f| f.path == path) {
                // Listed further on: the one expected here is missing, or
                // later in the archive (the two look the same here).
                Some(k) if k > out.len() => format!(
                    "{} is not where the MANIFEST's order puts it in the archive ({path} is): missing or out of order",
                    e.path
                ),
                Some(_) => format!("{path} is out of the MANIFEST's order (or twice) in the archive"),
                None => format!("{path} is in the archive but not in the MANIFEST"),
            });
        }
        if size != e.size || sha256(data) != e.sha256 {
            return Err(format!("{path} in the archive does not match its MANIFEST line"));
        }
        out.push((path, data.to_vec()));
        at = start + len.div_ceil(BLOCK) * BLOCK;
    }
    if let Some(e) = files.get(out.len()) {
        return Err(format!("{} is in the MANIFEST but not in the archive", e.path));
    }
    Ok(out)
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
        format!(
            "# source  {Z}  9  sovereign-wine-{TAG}-source.tar.zst\n# sbom  {Z}  9  sbom.spdx.json\n\
             # tree  {Z}  9  sovereign-wine-{TAG}-x86_64.tar.zst\n"
        )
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
        assert_eq!(m.files[0].path, WINE);
        assert_eq!(m.source.asset, "sovereign-wine-v0.1.0-source.tar.zst");
        assert_eq!(m.sbom.asset, "sbom.spdx.json");
        assert_eq!(m.tree.asset, "sovereign-wine-v0.1.0-x86_64.tar.zst");
        let with = |extra: &str| {
            let mut v = BASE.to_vec();
            v.push(extra);
            v.sort_unstable();
            lines(&v)
        };
        assert!(parse_manifest(&with("/usr/lib/sovereign-wine/lib/libc++.so.1"), TAG).is_ok());
        // Files of the same name in different directories: one archive, no
        // asset names, so nothing collides.
        assert!(parse_manifest(&with("/usr/lib/sovereign-wine/MANIFEST"), TAG).is_ok());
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
        ] {
            assert!(parse_manifest(&bad, TAG).is_err(), "{bad}");
        }
        let upper = lines(BASE).replacen(&format!("{Z}  5  {WINE}"), &format!("{}  5  {WINE}", "A".repeat(64)), 1);
        assert!(parse_manifest(&upper, TAG).is_err());
        let bad_size = lines(BASE).replacen(&format!("{Z}  5  {WINE}"), &format!("{Z}  x  {WINE}"), 1);
        assert!(parse_manifest(&bad_size, TAG).is_err());
    }

    #[test]
    fn source_sbom_and_tree_lines_are_required() {
        let body: String = BASE.iter().map(|p| format!("{Z}  5  {p}\n")).collect();
        let src = format!("# source  {Z}  9  sovereign-wine-{TAG}-source.tar.zst\n");
        let sbom = format!("# sbom  {Z}  9  sbom.spdx.json\n");
        let tree = format!("# tree  {Z}  9  sovereign-wine-{TAG}-x86_64.tar.zst\n");
        assert!(parse_manifest(&format!("{src}{sbom}{tree}{body}"), TAG).is_ok());
        assert!(parse_manifest(&format!("{sbom}{tree}{body}"), TAG).is_err(), "no source");
        assert!(parse_manifest(&format!("{src}{tree}{body}"), TAG).is_err(), "no sbom");
        assert!(parse_manifest(&format!("{src}{sbom}{body}"), TAG).is_err(), "no tree");
        assert!(parse_manifest(&format!("{src}{src}{sbom}{tree}{body}"), TAG).is_err(), "two");
        assert!(parse_manifest(&format!("{src}{sbom}{tree}{tree}{body}"), TAG).is_err(), "two trees");
        assert!(parse_manifest(&format!("{src}{sbom}{tree}{body}"), "v0.2.0").is_err(), "other tag's");
        let short = format!("# source  {Z}  sovereign-wine-{TAG}-source.tar.zst\n");
        assert!(parse_manifest(&format!("{short}{sbom}{tree}{body}"), TAG).is_err());
        let other = format!("# tree  {Z}  9  sovereign-wine-{TAG}-aarch64.tar.zst\n");
        assert!(parse_manifest(&format!("{src}{sbom}{other}{body}"), TAG).is_err(), "another tree name");
    }

    #[test]
    fn wine_licences() {
        let ok = |e: &str| crate::deps::licence_ok_with(e, WINE_ONLY);
        assert_eq!(ok("LGPL-2.1-or-later"), Ok(true));
        assert_eq!(ok("LGPL-2.1-or-later AND Zlib"), Ok(true));
        assert_eq!(ok("Apache-2.0 WITH LLVM-exception"), Ok(true));
        assert_eq!(ok("FTL"), Ok(true));
        assert_eq!(ok("libpng-2.0 AND IJG"), Ok(true));
        // The five bundled libraries approved on 2026-12-19.
        assert_eq!(ok("BSD-3-Clause AND NCSA"), Ok(true));
        assert_eq!(ok("TU-Berlin-1.0"), Ok(true));
        assert_eq!(ok("OLDAP-2.8"), Ok(true));
        assert_eq!(ok("libtiff"), Ok(true));
        assert_eq!(ok("Unlicense OR WTFPL"), Ok(true));
        // WTFPL alone is still not in the exception (only as Unlicense's
        // alternative), nor are other OpenLDAP versions.
        assert_eq!(ok("WTFPL"), Ok(false));
        assert_eq!(ok("OLDAP-2.7"), Ok(false));
        assert_eq!(ok("LGPL-3.0-or-later"), Ok(false));
        assert_eq!(ok("GPL-2.0-or-later"), Ok(false));
        assert!(banned_tokens("LGPL-2.1-or-later").is_empty());
        assert!(banned_tokens("LGPL-2.1+ AND MIT").is_empty());
        assert!(banned_tokens("BSD-3-Clause AND NCSA").is_empty());
        assert_eq!(banned_tokens("FTL OR GPL-2.0-or-later"), ["GPL-2.0-OR-LATER"]);
        assert_eq!(banned_tokens("(LGPL-3.0-or-later)"), ["LGPL-3.0-OR-LATER"]);
        assert_eq!(banned_tokens("AGPL-3.0-only"), ["AGPL-3.0-ONLY"]);
        // The core gate is unchanged: none of these for crates/*.
        for lic in ["LGPL-2.1-or-later", "FTL", "NCSA", "TU-Berlin-1.0", "OLDAP-2.8", "libtiff", "Unlicense"] {
            assert_eq!(crate::deps::licence_ok(lic), Ok(false), "{lic}");
        }
    }

    /// One USTAR member as `release.py` writes it, with `kind` its type flag.
    fn member(name: &str, data: &[u8], mode: u32, kind: u8) -> Vec<u8> {
        let mut h = [0u8; BLOCK];
        let (prefix, base) = if name.len() > 100 {
            let cut = name[..name.len().min(156)].rfind('/').expect("test fixture");
            (&name[..cut], &name[cut + 1..])
        } else {
            ("", name)
        };
        h[..base.len()].copy_from_slice(base.as_bytes());
        h[100..108].copy_from_slice(format!("{mode:07o}\0").as_bytes());
        h[108..116].copy_from_slice(b"0000000\0");
        h[116..124].copy_from_slice(b"0000000\0");
        h[124..136].copy_from_slice(format!("{:011o}\0", data.len()).as_bytes());
        h[136..148].copy_from_slice(format!("{:011o}\0", 1_797_693_711).as_bytes());
        h[156] = kind;
        h[257..263].copy_from_slice(b"ustar\0");
        h[263..265].copy_from_slice(b"00");
        h[345..345 + prefix.len()].copy_from_slice(prefix.as_bytes());
        h[148..156].copy_from_slice(b"        ");
        let sum: u32 = h.iter().map(|&c| u32::from(c)).sum();
        h[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
        let mut v = h.to_vec();
        v.extend_from_slice(data);
        v.resize(v.len().div_ceil(BLOCK) * BLOCK, 0);
        v
    }

    /// A whole archive of regular files (paths without the leading `/`).
    fn tar(members: &[(&str, &[u8])]) -> Vec<u8> {
        let mut v: Vec<u8> = members.iter().flat_map(|(n, d)| member(n, d, 0o644, b'0')).collect();
        v.extend_from_slice(&[0u8; 2 * BLOCK]);
        v
    }

    fn zstd(raw: &[u8]) -> Vec<u8> {
        ruzstd::encoding::compress_to_vec(raw, ruzstd::encoding::CompressionLevel::Fastest)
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

    /// `files`: (path, contents), listed by the MANIFEST; the tree archive
    /// is `raw_tree` (an uncompressed tar) or else those files in order. The
    /// pin is the MANIFEST written, whose `# tree` line names the archive
    /// as written, so a bad archive gets past the hash and reaches the
    /// reader.
    fn release_with(
        name: &str,
        files: &[(&'static str, &'static [u8])],
        sbom_bytes: Option<Vec<u8>>,
        raw_tree: Option<Vec<u8>>,
    ) -> Fixture {
        let dir = std::env::temp_dir().join(format!("xtask-wine-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("test fixture");
        let source = vec![7u8; 3 << 20];
        let wine = files.iter().find(|(p, _)| *p == WINE).expect("test fixture").1;
        let sbom_bytes = sbom_bytes.unwrap_or_else(|| sbom(&sha256(wine), &[("freetype", "FTL")]));
        let mut sorted = files.to_vec();
        sorted.sort_by_key(|(p, _)| *p);
        let raw = raw_tree.unwrap_or_else(|| tar(&sorted.iter().map(|(p, d)| (&p[1..], *d)).collect::<Vec<_>>()));
        let tree = zstd(&raw);
        let (src_name, tree_asset) = (source_name(TAG), tree_name(TAG));
        fs::write(dir.join(&src_name), &source).expect("test fixture");
        fs::write(dir.join(SBOM), &sbom_bytes).expect("test fixture");
        fs::write(dir.join(&tree_asset), &tree).expect("test fixture");
        let mut text = format!(
            "# Sovereign Wine {TAG}\n# source  {}  {}  {src_name}\n# sbom  {}  {}  {SBOM}\n# tree  {}  {}  {tree_asset}\n",
            sha256(&source),
            source.len(),
            sha256(&sbom_bytes),
            sbom_bytes.len(),
            sha256(&tree),
            tree.len()
        );
        for (p, data) in &sorted {
            text += &format!("{}  {}  {p}\n", sha256(data), data.len());
        }
        parse_manifest(&text, TAG).expect("fixture MANIFEST");
        fs::write(dir.join("MANIFEST"), &text).expect("test fixture");
        let pin = Pin { tag: TAG, manifest_sha256: String::leak(sha256(text.as_bytes())) };
        Fixture { dir, pin }
    }

    fn release(name: &str, files: &[(&'static str, &'static [u8])], sbom_bytes: Option<Vec<u8>>) -> Fixture {
        release_with(name, files, sbom_bytes, None)
    }

    /// The tree's path as an archive member names it.
    fn m(p: &str) -> &str {
        &p[1..]
    }

    const K32: &str = "/usr/lib/sovereign-wine/lib/wine/i386-windows/kernel32.dll";
    const K64: &str = "/usr/lib/sovereign-wine/lib/wine/x86_64-windows/kernel32.dll";
    /// Over 100 bytes: the name goes through USTAR's prefix field.
    const LONG: &str =
        "/usr/lib/sovereign-wine/lib/wine/x86_64-windows/windows.security.credentials.ui.userconsentverifier.dll";

    const TREE: &[(&str, &[u8])] = &[
        (WINE, b"wine loader"),
        (WINESERVER, b"wineserver"),
        (K32, b"MZ 32"),
        (K64, b"MZ 64"),
        (LONG, b"MZ long"),
        (LICENSES_TXT, b"GNU LESSER GENERAL PUBLIC LICENSE Version 2.1"),
    ];

    /// TREE in the MANIFEST's order, as archive members.
    fn members() -> Vec<(&'static str, &'static [u8])> {
        let mut v: Vec<_> = TREE.iter().map(|(p, d)| (&p[1..], *d)).collect();
        v.sort_by_key(|(p, _)| *p);
        v
    }

    #[test]
    fn a_fixture_release_verifies() {
        let f = release("ok", TREE, None);
        let b = verify(&f.dir, &f.pin).expect("verified");
        assert_eq!(b.manifest.files.len(), 6);
        assert_eq!(check_licences(&b), Ok(2));
        let files = rootfs_files(&b).expect("files");
        assert_eq!(files.len(), 6);
        assert!(files.iter().all(|(p, _)| p.starts_with(LIB) || p.starts_with(LICENSES)));
        assert!(files.iter().any(|(p, d)| p == WINE && d == b"wine loader"));
        assert!(files.iter().any(|(p, d)| p == LONG && d == b"MZ long"));
        assert!(!files.iter().any(|(p, _)| p.contains("source") || p.ends_with(SBOM)));
        // Four assets, no more.
        assert_eq!(fs::read_dir(&f.dir).expect("test fixture").count(), 4);
        // Installed elsewhere (through `.part`), it verifies there too.
        let dest = f.dir.join("installed");
        let i = install(&f.dir, &dest, &f.pin).expect("installed");
        assert_eq!(i.manifest, b.manifest);
        assert_eq!(fs::read_dir(&dest).expect("test fixture").count(), 4);
        assert!(!dest.with_extension("part").exists());
    }

    #[test]
    fn tampering_and_wrong_pins_are_refused() {
        let f = release("tamper", TREE, None);
        let wrong = Pin { tag: TAG, manifest_sha256: Z };
        assert!(verify(&f.dir, &wrong).expect_err("refused").contains("is not the pinned"));
        let other_tag = Pin { tag: "v0.2.0", ..f.pin };
        assert!(verify(&f.dir, &other_tag).is_err());
        let tree = f.dir.join(tree_name(TAG));
        let mut data = fs::read(&tree).expect("test fixture");
        let mid = data.len() / 2;
        data[mid] ^= 1;
        fs::write(&tree, &data).expect("test fixture");
        assert!(verify(&f.dir, &f.pin).expect_err("refused").contains("does not match"), "tree changed");
        fs::remove_file(&tree).expect("test fixture");
        assert!(verify(&f.dir, &f.pin).is_err(), "tree missing");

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

    /// A release whose archive is `raw`, refused with a message holding `want`.
    fn refused(name: &str, raw: Vec<u8>, want: &str) {
        let f = release_with(name, TREE, None, Some(raw));
        let e = verify(&f.dir, &f.pin).expect_err(name);
        assert!(e.contains(want), "{name}: {e}");
    }

    #[test]
    fn the_tree_archive_is_read_strictly() {
        let good = members();
        // Its own rendering of the fixture verifies (the reader is not
        // simply refusing everything).
        let f = release_with("own-tar", TREE, None, Some(tar(&good)));
        assert!(verify(&f.dir, &f.pin).is_ok());

        // A member the MANIFEST does not list.
        let mut extra = good.clone();
        extra.push(("usr/lib/sovereign-wine/lib/wine/x86_64-unix/evil.so", b"ELF"));
        refused("unlisted", tar(&extra), "not in the MANIFEST");
        // One it lists, missing from the archive.
        refused("missing", tar(&good[1..]), "missing or out of order");
        refused("missing-last", tar(&good[..good.len() - 1]), "not in the archive");
        // Out of order, and twice.
        let mut swapped = good.clone();
        swapped.swap(0, 1);
        refused("order", tar(&swapped), "missing or out of order");
        let mut twice = good.clone();
        twice.insert(1, good[0]);
        refused("twice", tar(&twice), "out of the MANIFEST's order");
        // Contents that differ from the MANIFEST line.
        let mut changed = good.clone();
        let i = changed.iter().position(|(p, _)| *p == m(WINESERVER)).expect("test fixture");
        changed[i].1 = b"wineserveR";
        refused("contents", tar(&changed), "does not match its MANIFEST line");

        // Links, directories and other member types, even when listed.
        let with_member = |extra: Vec<u8>| {
            let mut v: Vec<u8> = good.iter().flat_map(|(n, d)| member(n, d, 0o644, b'0')).collect();
            v.splice(0..0, extra);
            v.extend_from_slice(&[0u8; 2 * BLOCK]);
            v
        };
        refused("symlink", with_member(member(m(WINE), b"", 0o777, b'2')), "symbolic link");
        refused("hardlink", with_member(member(m(WINE), b"", 0o644, b'1')), "hard link");
        refused("dir", with_member(member("usr/lib/sovereign-wine/bin", b"", 0o755, b'5')), "directory");
        refused("pax", with_member(member("PaxHeader", b"30 path=x\n", 0o644, b'x')), "refused");
        refused("gnu-long", with_member(member("././@LongLink", b"x", 0o644, b'L')), "refused");
        // A mode other than 0644 or 0755.
        let mut v: Vec<u8> = good.iter().flat_map(|(n, d)| member(n, d, 0o4755, b'0')).collect();
        v.extend_from_slice(&[0u8; 2 * BLOCK]);
        refused("setuid", v, "mode");

        // A header whose checksum is wrong.
        let mut bad_sum = tar(&good);
        bad_sum[0] ^= 1;
        refused("checksum", bad_sum, "checksum");
        // Not USTAR (an old GNU header's magic).
        let mut gnu = tar(&good);
        gnu[257..265].copy_from_slice(b"ustar  \0");
        let sum: u32 = gnu[..BLOCK]
            .iter()
            .enumerate()
            .map(|(i, &c)| if (148..156).contains(&i) { 32 } else { u32::from(c) })
            .sum();
        gnu[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
        refused("gnu-magic", gnu, "USTAR");
        // Data after the end, a missing end, a truncated member.
        let mut after = tar(&good);
        after.extend_from_slice(b"trailing");
        after.resize(after.len().div_ceil(BLOCK) * BLOCK, 0);
        refused("after-end", after, "after the end");
        let mut no_end = tar(&good);
        no_end.truncate(no_end.len() - 2 * BLOCK);
        refused("no-end", no_end, "end-of-archive");
        let mut cut = tar(&good);
        cut.truncate(BLOCK + 4);
        refused("truncated", cut, "ends inside");
    }

    #[test]
    fn an_archive_beyond_the_manifest_bound_is_refused() {
        // A small MANIFEST with a large archive (a zstd bomb): refused while
        // decompressing, before any member is read.
        let mut big = tar(&members());
        big.extend(std::iter::repeat_n(0u8, 64 * BLOCK));
        refused("bomb", big, "allows for the archive");
    }

    #[test]
    fn licences_outside_the_exception_are_refused() {
        let wine_sha = sha256(b"wine loader");
        for (name, extra) in [
            ("gpl", ("readline", "GPL-3.0-or-later")),
            ("lgpl3", ("gnutls", "LGPL-3.0-or-later")),
            ("or-gpl", ("freetype", "FTL OR GPL-2.0-or-later")),
            ("other", ("cc-licensed", "CC-BY-SA-4.0")),
            ("wtfpl", ("wtfpl-only", "WTFPL")),
        ] {
            let f = release(name, TREE, Some(sbom(&wine_sha, &[extra])));
            let b = verify(&f.dir, &f.pin).expect("verified");
            let e = check_licences(&b).expect_err("refused");
            assert!(e.contains(extra.0), "{e}");
        }
        // The five bundled libraries pass.
        let bundled = [
            ("Capstone", "BSD-3-Clause AND NCSA"),
            ("GSM 06.10", "TU-Berlin-1.0"),
            ("OpenLDAP (libldap)", "OLDAP-2.8"),
            ("libtiff", "libtiff"),
            ("LibTomCrypt", "Unlicense OR WTFPL"),
        ];
        let f = release("bundled", TREE, Some(sbom(&wine_sha, &bundled)));
        assert_eq!(check_licences(&verify(&f.dir, &f.pin).expect("verified")), Ok(6));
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
    fn the_pin_is_v0_1_0_m2b() {
        let pin = PIN.expect("pinned");
        assert_eq!(pin.tag, "v0.1.0-m2b");
        assert!(sha_ok(pin.manifest_sha256));
        assert_eq!(tree_name(pin.tag), "sovereign-wine-v0.1.0-m2b-x86_64.tar.zst");
    }
}
