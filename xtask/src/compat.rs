// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: GPL-2.0-only
//! The `virtue-compat` tree on every image (Phase 5 M1, workstream A): what
//! a foreign Linux program run by `/bin/virtue-compat` finds around it.
//!
//! - musl's `libc.so` from a pinned Alpine package (decision D7), as
//!   `/lib/ld-musl-x86_64.so.1`, with `/lib/libc.musl-x86_64.so.1` a
//!   symbolic link to it, as on Alpine (AetherionFS has links since
//!   Aetherion v4.2.0, PUI-34);
//! - brush (MIT) as `/usr/lib/virtue-compat/bin/bash` (no GNU bash on any
//!   image), from its pinned release;
//! - uutils coreutils (MIT, decision D5): its multicall binary under every
//!   name its musl release build has (symbolic links to the one file, see
//!   [`Tree::links`]), from its pinned release. findutils and diffutils are
//!   left out of M1 (the user's decision, 2026-12-15). findutils: its 0.11.0
//!   musl release compiles the Oniguruma C it bundles for AVX2 with no
//!   runtime check, so `find` dies of an invalid opcode wherever AVX2 is
//!   not usable, Aetherion's Ring 3 included (FXSAVE state only).
//!   diffutils: it publishes no musl build;
//! - `/etc/ssl/certs/ca-certificates.crt`: Mozilla's roots as PEM, from the
//!   `webpki-root-certs` crate (CDLA-Permissive-2.0, data);
//! - `/usr/share/licenses/virtue-compat/`: each component's licence, and for
//!   the Rust prebuilts a `THIRD_PARTY_LICENSES.txt` generated from the
//!   pinned source crate of the release (its `Cargo.lock`, the release's
//!   features, `cargo tree` for musl), with every licence satisfiable by
//!   [`crate::deps::ALLOWED`] plus [`COMPAT_ONLY`] (decision D4: WTFPL, for
//!   these prebuilts only). The crates whose source paths the binary embeds
//!   must all be in that set, so the notices describe the binary shipped.
//!
//! Every download is pinned by size and SHA-256 and kept in
//! `target/compat/dl`; nothing downloaded is ever run on the host. The
//! `/etc` files the programs read (`hosts`, `passwd`, `group`,
//! `resolv.conf`) are in the repository's `rootfs/`.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

use crate::browser::sha256;
use crate::{Result, cargo, root, status, third_party, user};

/// Licences allowed for the compat prebuilts beyond [`crate::deps::ALLOWED`]:
/// WTFPL (decision D4: brush bundles `terminfo`) and CC0-1.0, a
/// public-domain dedication (coreutils' `tail -f` links `notify`; approved
/// under D4 on 2026-12-15). The core gate (`deps::ALLOWED`) is unchanged.
pub const COMPAT_ONLY: &[&str] = &["WTFPL", "CC0-1.0"];
/// The tree's commands.
pub const BIN: &str = "/usr/lib/virtue-compat/bin";
/// The tree's licence texts.
pub const LICENCES: &str = "/usr/share/licenses/virtue-compat";
/// musl's loader and `libc.so`, under both names.
pub const MUSL_NAMES: [&str; 2] = ["/lib/ld-musl-x86_64.so.1", "/lib/libc.musl-x86_64.so.1"];
/// The CA bundle.
pub const CA_BUNDLE: &str = "/etc/ssl/certs/ca-certificates.crt";

/// One pinned download.
#[derive(Clone, Copy, Debug)]
struct Pin {
    file: &'static str,
    url: &'static str,
    size: u64,
    sha256: &'static str,
}

/// Alpine v3.25's `musl-1.2.6-r7` (MIT).
const MUSL: Pin = Pin {
    file: "musl-1.2.6-r7.apk",
    url: "https://dl-cdn.alpinelinux.org/alpine/v3.25/main/x86_64/musl-1.2.6-r7.apk",
    size: 415_472,
    sha256: "0edad905e671af26699520066eef10cb49d07345fe4d9752c16aa1219f9cd664",
};
/// musl's member in the package.
const MUSL_MEMBER: &str = "lib/ld-musl-x86_64.so.1";
/// musl 1.2.6's `COPYRIGHT` (the package carries none).
const MUSL_COPYRIGHT: Pin = Pin {
    file: "musl-1.2.6-COPYRIGHT",
    url: "https://git.musl-libc.org/cgit/musl/plain/COPYRIGHT?h=v1.2.6",
    size: 6196,
    sha256: "b870108ec5e7790e9f9919064f1b9421d62d5f9b0e6c230c6adf7ea2da62e97b",
};

/// The licence files of crates that publish none in their package, from
/// their repository at the release's tag: `(crate, version, pin)`.
const UPSTREAM_LICENCES: &[(&str, &str, Pin)] = &[
    ("base64-simd", "0.8.0", SIMD_LICENSE),
    ("vsimd", "0.8.0", SIMD_LICENSE),
    (
        "blake2b_simd",
        "1.0.5",
        Pin {
            file: "blake2_simd-1.0.5-LICENSE",
            url: "https://raw.githubusercontent.com/oconnor663/blake2_simd/1.0.5/LICENSE",
            size: 1070,
            sha256: "27e0387973d6b8507cb15f825f6f26e0278d4d5857082c1f56b49a7b39a90183",
        },
    ),
];
const SIMD_LICENSE: Pin = Pin {
    file: "Nugine-simd-v0.8.0-LICENSE",
    url: "https://raw.githubusercontent.com/Nugine/simd/v0.8.0/LICENSE",
    size: 1062,
    sha256: "71674605ec4c087fe9eb534e3e4f9e26eb2e4aabcd76a29fd156c6a844d44b3d",
};

/// A prebuilt Rust program from its project's release, with the source crate
/// it was built from.
#[derive(Debug)]
struct Tool {
    /// Its directory under [`LICENCES`].
    name: &'static str,
    version: &'static str,
    archive: Pin,
    /// The crate on crates.io (its `Cargo.lock` is the release's).
    source: Pin,
    /// The features the release build enables beside the defaults.
    features: &'static [&'static str],
    /// `(member of the archive, names in [`BIN`])`; the first name is the
    /// file, the others symbolic links to it.
    programs: &'static [(&'static str, &'static [&'static str])],
    /// The multicall member whose names come from the release's features.
    multicall: Option<&'static str>,
    /// Licence files of the archive, kept under [`LICENCES`]`/NAME/`.
    licences: &'static [&'static str],
}

const TOOLS: &[Tool] = &[
    Tool {
        name: "brush",
        version: "0.5.0",
        archive: Pin {
            file: "brush-x86_64-unknown-linux-musl.tar.gz",
            url: "https://github.com/reubeno/brush/releases/download/brush-shell-v0.5.0/brush-x86_64-unknown-linux-musl.tar.gz",
            size: 3_391_798,
            sha256: "541a5d12c7e6a62e341bd7705ac018993b6ba36261e126d77682d6bb052b2103",
        },
        source: Pin {
            file: "brush-shell-0.5.0.crate",
            url: "https://static.crates.io/crates/brush-shell/brush-shell-0.5.0.crate",
            size: 302_537,
            sha256: "b9ca9b2081f3eacbb8c4b47e546f5f22e3f02ca618b37080942531156d453a13",
        },
        features: &[],
        programs: &[("brush", &["bash"])],
        multicall: None,
        licences: &["LICENSE", "THIRD_PARTY_LICENSES.html"],
    },
    Tool {
        name: "uutils-coreutils",
        version: "0.13.0",
        archive: Pin {
            file: "coreutils-0.13.0-x86_64-unknown-linux-musl.tar.gz",
            url: "https://github.com/uutils/coreutils/releases/download/0.13.0/coreutils-0.13.0-x86_64-unknown-linux-musl.tar.gz",
            size: 5_828_369,
            sha256: "2f457e5cc3d29bf7b75de5bb2ef60dd6276d1df8b90694bd52b5ec818c738fa6",
        },
        source: Pin {
            file: "coreutils-0.13.0.crate",
            url: "https://static.crates.io/crates/coreutils/coreutils-0.13.0.crate",
            size: 1_549_079,
            sha256: "0c36f1cd46a6a46d40ccfa4fdcabd0beb3097c5abc1c4357d4bbb5a92bb6224e",
        },
        // The release workflow's musl build (CICD.yml at 0.13.0).
        features: &["feat_os_unix_musl"],
        programs: &[],
        multicall: Some("coreutils-0.13.0-x86_64-unknown-linux-musl/coreutils"),
        licences: &["coreutils-0.13.0-x86_64-unknown-linux-musl/LICENSE"],
    },
];

/// The tree for the root volume.
#[derive(Debug, Default)]
pub struct Tree {
    /// `(absolute path, contents)`: programs, musl, the CA bundle.
    pub files: Vec<(String, Vec<u8>)>,
    /// `(absolute path, target)`: symbolic links, each to a file of
    /// [`Tree::files`] in the same directory, named by its file name (a
    /// relative target, as Alpine and the release archives have them).
    pub links: Vec<(String, String)>,
    /// `(absolute path, contents)` under [`LICENCES`].
    pub licences: Vec<(String, Vec<u8>)>,
    /// What the licence gate checked: `(component, crates)`.
    pub checked: Vec<(String, usize)>,
}

fn dir() -> PathBuf {
    root().join("target").join("compat")
}

fn read(p: &Path) -> Result<Vec<u8>> {
    fs::read(p).map_err(|e| format!("{}: {e}", p.display()))
}

fn matches(pin: &Pin, data: &[u8]) -> bool {
    data.len() as u64 == pin.size && sha256(data) == pin.sha256
}

/// The pinned file, downloaded into `target/compat/dl` if it is not there.
fn fetch(pin: &Pin) -> Result<PathBuf> {
    let dl = dir().join("dl");
    let path = dl.join(pin.file);
    if fs::read(&path).is_ok_and(|d| matches(pin, &d)) {
        return Ok(path);
    }
    fs::create_dir_all(&dl).map_err(|e| format!("{}: {e}", dl.display()))?;
    let part = dl.join(format!("{}.part", pin.file));
    let _ = fs::remove_file(&part);
    println!("xtask: compat: fetching {}", pin.url);
    status(
        Command::new("curl")
            .args(["--proto", "=https", "--tlsv1.2", "-fsSL", "--retry", "3", "-A", "sovereign-os-xtask", "-o"])
            .arg(&part)
            .arg(pin.url),
    )?;
    let data = read(&part)?;
    if !matches(pin, &data) {
        let _ = fs::remove_file(&part);
        return Err(format!(
            "{}: {} bytes, SHA-256 {} is not the pinned {} bytes, {}",
            pin.url,
            data.len(),
            sha256(&data),
            pin.size,
            pin.sha256
        ));
    }
    fs::rename(&part, &path).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(path)
}

/// Unpack a verified archive (tar, gzip or xz; GNU tar) into a fresh
/// `target/compat/x/TAG`. Nothing in it is run.
fn unpack(archive: &Path, tag: &str) -> Result<PathBuf> {
    let out = dir().join("x").join(tag);
    let _ = fs::remove_dir_all(&out);
    fs::create_dir_all(&out).map_err(|e| format!("{}: {e}", out.display()))?;
    status(
        Command::new("tar")
            .args(["--no-same-owner", "--no-same-permissions", "--warning=no-unknown-keyword", "-xf"])
            .arg(archive)
            .arg("-C")
            .arg(&out),
    )?;
    Ok(out)
}

/// A regular file of an unpacked archive (never through a link).
fn member(dir: &Path, rel: &str) -> Result<Vec<u8>> {
    let p = dir.join(rel);
    let meta = fs::symlink_metadata(&p).map_err(|e| format!("{}: {e}", p.display()))?;
    if !meta.is_file() {
        return Err(format!("{}: not a regular file", p.display()));
    }
    read(&p)
}

/// Whether `s` starts with `MAJOR.MINOR.PATCH`.
fn semver_start(s: &str) -> bool {
    let mut parts = s.splitn(3, '.');
    let num = |p: Option<&str>| p.is_some_and(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()));
    let (a, b) = (parts.next(), parts.next());
    num(a) && num(b) && parts.next().is_some_and(|c| c.bytes().next().is_some_and(|b| b.is_ascii_digit()))
}

/// `(name, version)` of the crates whose registry source paths `binary`
/// embeds (panic locations): `.../index.crates.io-HASH/NAME-VERSION/...`.
pub fn embedded_crates(binary: &[u8]) -> BTreeSet<(String, String)> {
    const MARK: &[u8] = b"index.crates.io-";
    let mut out = BTreeSet::new();
    let mut at = 0;
    while let Some(i) = binary[at..].windows(MARK.len()).position(|w| w == MARK) {
        let start = at + i + MARK.len();
        at = start;
        let Some(slash) = binary[start..].iter().take(64).position(|&b| b == b'/') else { continue };
        let rest = &binary[start + slash + 1..];
        let end = rest.iter().take(128).position(|&b| b == b'/').unwrap_or(0);
        let Ok(dir) = std::str::from_utf8(&rest[..end]) else { continue };
        // NAME-VERSION: the version is the first part after a '-' that reads
        // MAJOR.MINOR.PATCH (names may hold "-5", versions "+spec-1.1.0").
        let split =
            dir.char_indices().filter(|&(_, c)| c == '-').map(|(i, _)| i).find(|&i| semver_start(&dir[i + 1..]));
        if let Some(i) = split {
            out.insert((dir[..i].to_string(), dir[i + 1..].to_string()));
        }
    }
    out
}

/// `(name, version)` of every package `cargo tree` says the release build of
/// `manifest` links for musl.
fn linked(manifest: &Path, tool: &Tool) -> Result<BTreeSet<(String, String)>> {
    let mut c = cargo();
    c.current_dir(dir()).args(["tree", "--locked", "--target", user::TARGET, "-e", "normal,no-proc-macro"]);
    c.args(["--prefix", "none", "--format", "{p}", "--manifest-path"]).arg(manifest);
    if !tool.features.is_empty() {
        c.args(["--features", &tool.features.join(",")]);
    }
    let mut set = BTreeSet::new();
    for line in crate::deps::run(&mut c)?.lines() {
        let mut words = line.split_whitespace();
        if let (Some(name), Some(v)) = (words.next(), words.next())
            && let Some(version) = v.strip_prefix('v')
        {
            set.insert((name.to_string(), version.to_string()));
        }
    }
    Ok(set)
}

/// The utility names the release's features give a multicall coreutils:
/// every `uu_*` dependency the enabled features (and the defaults) name.
fn multicall_names(manifest: &Path, tool: &Tool) -> Result<Vec<String>> {
    let mut c = cargo();
    c.current_dir(dir()).args(["metadata", "--locked", "--no-deps", "--format-version", "1", "--manifest-path"]);
    c.arg(manifest);
    let v: serde_json::Value =
        serde_json::from_str(&crate::deps::run(&mut c)?).map_err(|e| format!("cargo metadata: {e}"))?;
    let pkg = v["packages"].get(0).ok_or("cargo metadata: no package")?;
    let features = pkg["features"].as_object().ok_or("cargo metadata: no features")?;
    let mut uu = BTreeSet::new();
    for d in pkg["dependencies"].as_array().into_iter().flatten() {
        if d["name"].as_str().is_some_and(|n| n.starts_with("uu_")) && d["kind"].is_null() {
            uu.insert(d["rename"].as_str().or(d["name"].as_str()).unwrap_or_default().to_string());
        }
    }
    let mut seen = BTreeSet::new();
    let mut todo: Vec<String> = tool.features.iter().map(|f| f.to_string()).chain(["default".to_string()]).collect();
    while let Some(f) = todo.pop() {
        if !seen.insert(f.clone()) {
            continue;
        }
        for x in features.get(&f).and_then(|x| x.as_array()).into_iter().flatten().filter_map(|x| x.as_str()) {
            if features.contains_key(x) {
                todo.push(x.to_string());
            }
        }
    }
    let mut names: Vec<String> = seen.into_iter().filter(|f| uu.contains(f)).collect();
    if names.iter().any(|n| n == "test") {
        names.push("[".into());
    }
    names.sort();
    if names.len() < 50 || names.iter().any(|n| n.contains('/') || n.starts_with('.')) {
        return Err(format!("{}: unexpected utility names {names:?}", manifest.display()));
    }
    Ok(names)
}

/// Whether the SPDX expression offers plain Apache-2.0 as one alternative
/// (`A OR B` or the legacy `A/B`, top level, no `AND`/`WITH`).
fn offers_apache(expr: &str) -> bool {
    !expr.contains("AND")
        && !expr.contains('(')
        && expr.split(" OR ").flat_map(|a| a.split('/')).any(|a| a.trim() == "Apache-2.0")
}

/// The tool's `THIRD_PARTY_LICENSES.txt` and how many crates it lists;
/// fails on a licence outside the gate or a crate the binary embeds that the
/// release's dependency tree lacks.
fn notices(tool: &Tool, manifest: &Path, binaries: &[&[u8]]) -> Result<(Vec<u8>, usize)> {
    let set = linked(manifest, tool)?;
    let mut embedded = BTreeSet::new();
    for b in binaries {
        embedded.extend(embedded_crates(b));
    }
    let missing: Vec<String> = embedded.difference(&set).map(|(n, v)| format!("{n} {v}")).collect();
    if !missing.is_empty() {
        return Err(format!(
            "{} {}: the binary embeds crates its release's dependency tree lacks (features?): {}",
            tool.name,
            tool.version,
            missing.join(", ")
        ));
    }
    let mut meta = cargo();
    meta.current_dir(dir()).args(["metadata", "--locked", "--format-version", "1", "--filter-platform", user::TARGET]);
    meta.arg("--manifest-path").arg(manifest);
    if !tool.features.is_empty() {
        meta.args(["--features", &tool.features.join(",")]);
    }
    let all = third_party::packages_of(&mut meta)?;
    let apache = String::from_utf8_lossy(&read(&third_party::rust_doc()?.join("licenses").join("Apache-2.0.txt"))?)
        .trim_end()
        .to_string();
    let mut list = Vec::new();
    let mut texts = Vec::new();
    let mut bad = Vec::new();
    for (name, version) in &set {
        let p = all.get(&(name.clone(), version.clone())).ok_or(format!("{name} {version}: not in cargo metadata"))?;
        if p.member {
            continue;
        }
        let licence = p.licence.clone().ok_or(format!("{name} {version}: declares no SPDX licence"))?;
        match crate::deps::licence_ok_with(&licence, COMPAT_ONLY) {
            Ok(true) => {}
            Ok(false) => bad.push(format!("{name} {version}: {licence}")),
            Err(e) => bad.push(format!("{name} {version}: {e}")),
        }
        let mut t = third_party::licence_texts(p)?;
        if t.is_empty()
            && let Some((_, _, pin)) = UPSTREAM_LICENCES.iter().find(|(n, v, _)| n == name && v == version)
        {
            let text = String::from_utf8_lossy(&read(&fetch(pin)?)?).trim_end().to_string();
            t.push((format!("LICENSE (from {}; the crate publishes none)", pin.url), text));
        }
        if t.is_empty() {
            // A crate without a licence file that offers Apache-2.0: that
            // licence's standard text (it names no copyright holder).
            if !offers_apache(&licence) {
                bad.push(format!("{name} {version} ({licence}): no licence file in its crate"));
                continue;
            }
            t.push((
                "Apache-2.0 (the crate has no licence file; the standard text of the licence it offers)".into(),
                apache.clone(),
            ));
        }
        list.push(format!("{name} {version}: {licence}"));
        texts.push((name, version, t));
    }
    if !bad.is_empty() {
        return Err(format!(
            "{} {}: licences outside the compat gate (ALLOWED + {COMPAT_ONLY:?}):\n  {}",
            tool.name,
            tool.version,
            bad.join("\n  ")
        ));
    }
    let mut out = vec![
        format!("{} {}: third-party licences", tool.name, tool.version),
        String::new(),
        format!("The prebuilt {} release ({}) is a static {} program.", tool.name, tool.archive.url, user::TARGET),
        "It links the Rust packages below, as `cargo tree` lists them for the release's build of".into(),
        format!(
            "{} (its Cargo.lock{}). Each package's licence texts follow the list.",
            tool.source.url,
            if tool.features.is_empty() { String::new() } else { format!(", features {}", tool.features.join(",")) }
        ),
        "The program's own licence is LICENSE beside this file; musl's is ../musl/COPYRIGHT.".into(),
        String::new(),
        "== Rust packages ==".into(),
    ];
    out.extend(list);
    out.extend([String::new(), "== Licence texts ==".into(), String::new()]);
    for (n, v, t) in &texts {
        for (file, text) in t {
            out.extend([format!("---- {n} {v}: {file} ----"), text.clone(), String::new()]);
        }
    }
    let mut text = out.join("\n");
    text.push('\n');
    Ok((text.into_bytes(), texts.len()))
}

fn tool(t: &Tool, tree: &mut Tree) -> Result {
    let archive = fetch(&t.archive)?;
    let x = unpack(&archive, &format!("{}-{}", t.name, t.version))?;
    let src = unpack(&fetch(&t.source)?, &format!("{}-{}-src", t.name, t.version))?;
    let crate_dir = t.source.file.trim_end_matches(".crate");
    let manifest = src.join(crate_dir).join("Cargo.toml");

    let mut binaries = Vec::new();
    for (rel, names) in t.programs {
        let data = member(&x, rel)?;
        crate::elf::check_user(&data).map_err(|e| format!("{} {rel}: {e}", t.name))?;
        let first = format!("{BIN}/{}", names[0]);
        for n in &names[1..] {
            tree.links.push((format!("{BIN}/{n}"), names[0].to_string()));
        }
        tree.files.push((first, data));
        binaries.push(tree.files.len() - 1);
    }
    if let Some(rel) = t.multicall {
        let data = member(&x, rel)?;
        crate::elf::check_user(&data).map_err(|e| format!("{} {rel}: {e}", t.name))?;
        let names = multicall_names(&manifest, t)?;
        let first = format!("{BIN}/{}", names[0]);
        for n in &names[1..] {
            tree.links.push((format!("{BIN}/{n}"), names[0].to_string()));
        }
        tree.files.push((first, data));
        binaries.push(tree.files.len() - 1);
    }
    let bins: Vec<&[u8]> = binaries.iter().map(|&i| tree.files[i].1.as_slice()).collect();
    let (text, crates) = notices(t, &manifest, &bins)?;
    for rel in t.licences {
        let name = rel.rsplit('/').next().unwrap_or(rel);
        tree.licences.push((format!("{LICENCES}/{}/{name}", t.name), member(&x, rel)?));
    }
    tree.licences.push((format!("{LICENCES}/{}/THIRD_PARTY_LICENSES.txt", t.name), text));
    tree.checked.push((format!("{} {}", t.name, t.version), crates));
    let _ = fs::remove_dir_all(&x);
    Ok(())
}

/// Base64 (RFC 4648, with padding).
pub(crate) fn base64(data: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n =
            (u32::from(c[0]) << 16) | (u32::from(*c.get(1).unwrap_or(&0)) << 8) | u32::from(*c.get(2).unwrap_or(&0));
        for (i, shift) in [18, 12, 6, 0].into_iter().enumerate() {
            out.push(if i <= c.len() { A[(n >> shift) as usize & 63] as char } else { '=' });
        }
    }
    out
}

/// The CA bundle: every root of `webpki-root-certs` as a PEM certificate.
pub fn ca_bundle() -> Vec<u8> {
    let mut out = String::new();
    for cert in webpki_root_certs::TLS_SERVER_ROOT_CERTS {
        out.push_str("-----BEGIN CERTIFICATE-----\n");
        let b = base64(cert.as_ref());
        for line in b.as_bytes().chunks(64) {
            out.push_str(std::str::from_utf8(line).unwrap_or_default());
            out.push('\n');
        }
        out.push_str("-----END CERTIFICATE-----\n");
    }
    out.into_bytes()
}

/// The CA bundle's licence texts (the `webpki-root-certs` crate's).
fn ca_licences() -> Result<Vec<(String, Vec<u8>)>> {
    let all =
        third_party::packages_of(cargo().current_dir(root()).args(["metadata", "--locked", "--format-version", "1"]))?;
    let (key, p) =
        all.iter().find(|((n, _), _)| n == "webpki-root-certs").ok_or("webpki-root-certs is not in cargo metadata")?;
    let texts = third_party::licence_texts(p)?;
    if texts.is_empty() {
        return Err("webpki-root-certs: no licence file".into());
    }
    let mut out: Vec<(String, Vec<u8>)> = texts
        .into_iter()
        .map(|(f, t)| (format!("{LICENCES}/ca-certificates/{f}"), format!("{t}\n").into_bytes()))
        .collect();
    out.push((
        format!("{LICENCES}/ca-certificates/README"),
        format!(
            "{CA_BUNDLE}: the Mozilla root certificates as PEM, from the Rust crate {} {} ({}),\n\
             generated at build time. Its licence is beside this file.\n",
            key.0,
            key.1,
            p.licence.as_deref().unwrap_or("?")
        )
        .into_bytes(),
    ));
    Ok(out)
}

fn build() -> Result<Tree> {
    let mut tree = Tree::default();
    // musl.
    let apk = fetch(&MUSL)?;
    let x = unpack(&apk, "musl")?;
    let loader = member(&x, MUSL_MEMBER)?;
    if crate::elf::parse(&loader)?.kind != 3 {
        return Err(format!("{}: {MUSL_MEMBER} is not a shared object", MUSL.file));
    }
    tree.files.push((MUSL_NAMES[0].into(), loader));
    let loader_name = MUSL_NAMES[0].rsplit('/').next().unwrap_or(MUSL_NAMES[0]);
    tree.links.push((MUSL_NAMES[1].into(), loader_name.into()));
    let _ = fs::remove_dir_all(&x);
    tree.licences.push((format!("{LICENCES}/musl/COPYRIGHT"), read(&fetch(&MUSL_COPYRIGHT)?)?));
    tree.licences.push((
        format!("{LICENCES}/musl/README"),
        format!(
            "{} (and {}, a symbolic link to it): musl 1.2.6's libc.so from Alpine Linux's package {}\n({}, SHA-256 {}).\nmusl is MIT-licensed: COPYRIGHT beside this file.\n",
            MUSL_NAMES[0], MUSL_NAMES[1], MUSL.file, MUSL.url, MUSL.sha256
        )
        .into_bytes(),
    ));
    for t in TOOLS {
        tool(t, &mut tree)?;
    }
    tree.files.push((CA_BUNDLE.into(), ca_bundle()));
    tree.licences.extend(ca_licences()?);
    Ok(tree)
}

/// The tree, built once per run.
pub fn tree() -> Result<&'static Tree> {
    static TREE: OnceLock<std::result::Result<Tree, String>> = OnceLock::new();
    TREE.get_or_init(build).as_ref().map_err(Clone::clone)
}

/// `cargo xtask check`'s part: every pin verified, every licence in the gate.
pub fn check() -> Result<String> {
    let t = tree()?;
    let crates: Vec<String> = t.checked.iter().map(|(c, n)| format!("{c} ({n} crates)")).collect();
    Ok(format!(
        "virtue-compat tree: {} files and {} symbolic links, licences within ALLOWED + {COMPAT_ONLY:?}: {}",
        t.files.len(),
        t.links.len(),
        crates.join(", ")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apache_offered() {
        assert!(offers_apache("Apache-2.0 OR MIT"));
        assert!(offers_apache("MIT OR Apache-2.0"));
        assert!(offers_apache("Apache-2.0/MIT"));
        assert!(!offers_apache("MIT"));
        assert!(!offers_apache("Apache-2.0 WITH LLVM-exception OR MIT"));
        assert!(!offers_apache("(MIT OR Apache-2.0) AND Unicode-3.0"));
    }

    #[test]
    fn base64_matches_rfc4648() {
        for (i, o) in
            [("", ""), ("f", "Zg=="), ("fo", "Zm8="), ("foo", "Zm9v"), ("foob", "Zm9vYg=="), ("foobar", "Zm9vYmFy")]
        {
            assert_eq!(base64(i.as_bytes()), o);
        }
    }

    #[test]
    fn embedded_crate_paths() {
        let bin = b"\0/home/runner/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f/onig-6.5.3/src/lib.rs\0\
                    x/index.crates.io-1949cf8c6b5b557f/regex-automata-0.4.19/src/a.rs\0index.crates.io-zz\0\
                    index.crates.io-1949cf8c6b5b557f/md-5-0.10.6/src/l.rs\0\
                    index.crates.io-1949cf8c6b5b557f/toml-1.2.2+spec-1.1.0/src/l.rs\0";
        let got: Vec<_> = embedded_crates(bin).into_iter().collect();
        assert_eq!(
            got,
            [
                ("md-5".to_string(), "0.10.6".to_string()),
                ("onig".to_string(), "6.5.3".to_string()),
                ("regex-automata".to_string(), "0.4.19".to_string()),
                ("toml".to_string(), "1.2.2+spec-1.1.0".to_string()),
            ]
        );
    }

    #[test]
    fn ca_bundle_is_pem() {
        let pem = String::from_utf8(ca_bundle()).unwrap_or_default();
        let n = pem.matches("-----BEGIN CERTIFICATE-----").count();
        assert!(n > 100, "{n} roots");
        assert_eq!(n, pem.matches("-----END CERTIFICATE-----").count());
        assert!(pem.lines().all(|l| l.len() <= 64 || l.starts_with("-----")));
    }

    #[test]
    fn pins_are_well_formed() {
        let pins = [MUSL, MUSL_COPYRIGHT]
            .into_iter()
            .chain(TOOLS.iter().flat_map(|t| [t.archive, t.source]))
            .chain(UPSTREAM_LICENCES.iter().map(|(_, _, p)| *p));
        for p in pins {
            assert!(p.url.starts_with("https://"), "{}", p.url);
            assert_eq!(p.sha256.len(), 64);
            assert!(p.sha256.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()));
            assert!(!p.file.contains('/'));
        }
    }
}
