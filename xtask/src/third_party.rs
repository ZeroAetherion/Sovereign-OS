// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: GPL-2.0-only
//! `THIRD_PARTY_LICENSES.txt`: what the programs on an image contain besides
//! Sovereign OS's own crates, with every component's licence texts, the way
//! Sovereign Browser's `LICENSES.txt` lists its components. Images carry it
//! as `/usr/share/licenses/sovereign-os/THIRD_PARTY_LICENSES.txt`
//! (`licence::image_files`).
//!
//! * The Rust packages: what `cargo tree` says the image's packages
//!   ([`user::PACKAGES`]) link for the musl target (normal dependencies
//!   without proc-macros, which run in the compiler and end up in no
//!   program), each with its licence from `cargo metadata` and every
//!   licence file in its source. A package without a licence file stops the
//!   build.
//! * The runtime every static program links: the Rust standard library and
//!   musl libc (their notices are the pinned toolchain's
//!   `COPYRIGHT-library.html`, which images carry in
//!   `/usr/share/licenses/rust/`), and LLVM's libunwind from Rust's
//!   self-contained musl target.
//!
//! The same sources and toolchain give the same bytes: no time, no paths.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;

use crate::{Result, cargo, deps, root, user};

/// Where the image keeps the Rust standard library's notices.
pub const RUST_NOTICES: &str = "/usr/share/licenses/rust/COPYRIGHT-library.html";
/// File names (upper-cased prefixes) that hold a package's licence texts.
const LICENCE_FILES: &[&str] = &["LICENSE", "LICENCE", "COPYING", "COPYRIGHT", "NOTICE", "UNLICENSE", "AUTHORS"];

/// One package from `cargo metadata`.
pub struct Package {
    /// Its SPDX licence expression.
    pub licence: Option<String>,
    licence_file: Option<String>,
    /// Its source directory.
    pub dir: PathBuf,
    /// A member of the workspace `cargo metadata` ran in.
    pub member: bool,
}

fn rustc(args: &[&str]) -> Result<String> {
    // The toolchain rust-toolchain.toml pins, as cargo uses it.
    deps::run(Command::new("rustc").current_dir(root()).args(args)).map(|s| s.trim().to_string())
}

/// The pinned toolchain's Rust documentation directory.
pub fn rust_doc() -> Result<PathBuf> {
    Ok(PathBuf::from(rustc(&["--print", "sysroot"])?).join("share").join("doc").join("rust"))
}

fn read(path: &Path) -> Result<Vec<u8>> {
    fs::read(path).map_err(|e| format!("{}: {e}", path.display()))
}

/// The Rust standard library's copyright notices, from the pinned toolchain.
pub fn rust_notices() -> Result<Vec<u8>> {
    read(&rust_doc()?.join("COPYRIGHT-library.html"))
}

fn packages() -> Result<BTreeMap<(String, String), Package>> {
    packages_of(cargo().current_dir(root()).args(["metadata", "--locked", "--format-version", "1"]))
}

/// The packages `cmd` (a `cargo metadata --format-version 1` command)
/// lists, by `(name, version)`.
pub fn packages_of(cmd: &mut Command) -> Result<BTreeMap<(String, String), Package>> {
    let text = deps::run(cmd)?;
    let v: Value = serde_json::from_str(&text).map_err(|e| format!("cargo metadata: {e}"))?;
    let members: BTreeSet<&str> = v["workspace_members"]
        .as_array()
        .ok_or("cargo metadata: no workspace members")?
        .iter()
        .filter_map(Value::as_str)
        .collect();
    let mut map = BTreeMap::new();
    for p in v["packages"].as_array().ok_or("cargo metadata: no packages")? {
        let s = |k: &str| p[k].as_str().map(str::to_string);
        let (Some(name), Some(version), Some(manifest)) = (s("name"), s("version"), s("manifest_path")) else {
            continue;
        };
        let dir = Path::new(&manifest).parent().map(Path::to_path_buf).unwrap_or_default();
        let member = p["id"].as_str().is_some_and(|id| members.contains(id));
        map.insert((name, version), Package { licence: s("license"), licence_file: s("license_file"), dir, member });
    }
    Ok(map)
}

/// `(name, version)` of every package the image's programs link.
fn linked() -> Result<BTreeSet<(String, String)>> {
    let mut c = cargo();
    c.current_dir(root()).args(["tree", "--locked", "--target", user::TARGET, "-e", "normal,no-proc-macro"]);
    c.args(["--prefix", "none", "--format", "{p}"]);
    for p in user::PACKAGES {
        c.args(["--package", p]);
    }
    let mut set = BTreeSet::new();
    for line in deps::run(&mut c)?.lines() {
        let mut words = line.split_whitespace();
        if let (Some(name), Some(v)) = (words.next(), words.next())
            && let Some(version) = v.strip_prefix('v')
        {
            set.insert((name.to_string(), version.to_string()));
        }
    }
    Ok(set)
}

/// Every licence file of a package: `(file name, text)`, sorted by name.
pub fn licence_texts(p: &Package) -> Result<Vec<(String, String)>> {
    let mut names: Vec<String> = fs::read_dir(&p.dir)
        .map_err(|e| format!("{}: {e}", p.dir.display()))?
        .filter_map(|e| e.ok())
        .filter(|e| e.path().is_file())
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| LICENCE_FILES.iter().any(|l| n.to_ascii_uppercase().starts_with(l)))
        .collect();
    if let Some(lf) = &p.licence_file
        && let Some(name) = Path::new(lf).file_name().and_then(|n| n.to_str())
        && !names.iter().any(|n| n == name)
    {
        names.push(lf.clone());
    }
    names.sort();
    names
        .into_iter()
        .map(|n| {
            let text = read(&p.dir.join(&n))?;
            let name = Path::new(&n).file_name().and_then(|f| f.to_str()).unwrap_or(&n).to_string();
            Ok((name, String::from_utf8_lossy(&text).trim_end().to_string()))
        })
        .collect()
}

/// `THIRD_PARTY_LICENSES.txt`.
pub fn generate() -> Result<Vec<u8>> {
    let all = packages()?;
    let mut pkgs = Vec::new();
    for (name, version) in linked()? {
        let p = all.get(&(name.clone(), version.clone())).ok_or(format!("{name} {version}: not in cargo metadata"))?;
        if p.member {
            continue;
        }
        let licence = p.licence.clone().ok_or(format!("{name} {version}: declares no SPDX licence"))?;
        let texts = licence_texts(p)?;
        if texts.is_empty() {
            return Err(format!(
                "{name} {version} ({licence}): no licence file in {}; THIRD_PARTY_LICENSES.txt needs its text",
                p.dir.display()
            ));
        }
        pkgs.push((name, version, licence, texts));
    }
    let doc = rust_doc()?;
    let llvm =
        [read(&doc.join("licenses").join("Apache-2.0.txt"))?, read(&doc.join("licenses").join("LLVM-exception.txt"))?];

    let mut out = vec![
        "Sovereign OS: third-party licences".to_string(),
        String::new(),
        "The programs on this image (/sbin/init and /bin/*, except /bin/sovereign-browser) are static".into(),
        format!("{} binaries, built with {}.", user::TARGET, rustc(&["-V"])?),
        "Besides Sovereign OS's own crates (MPL-2.0, the SDK crates MIT OR Apache-2.0: see LICENSE,".into(),
        "LICENSE-MIT, LICENSE-APACHE, LICENSING.md and NOTICE beside this file), they contain the Rust".into(),
        "packages and the runtime listed here. Each component's licence texts follow the list.".into(),
        "Sovereign Browser lists its own components in /usr/share/sovereign-browser/LICENSES.txt.".into(),
        String::new(),
        "== Rust packages ==".into(),
    ];
    out.extend(pkgs.iter().map(|(n, v, l, _)| format!("{n} {v}: {l}")));
    out.extend([
        String::new(),
        "== Runtime ==".into(),
        format!("Rust standard library (core, alloc, std): MIT OR Apache-2.0 -- notices in {RUST_NOTICES}"),
        format!("musl libc (Rust's self-contained musl target): MIT -- notice in {RUST_NOTICES}"),
        "LLVM libunwind (Rust's self-contained musl target): Apache-2.0 WITH LLVM-exception".into(),
        String::new(),
        "== Licence texts ==".into(),
        String::new(),
    ]);
    for (n, v, _, texts) in &pkgs {
        for (file, text) in texts {
            out.extend([format!("---- {n} {v}: {file} ----"), text.clone(), String::new()]);
        }
    }
    out.push("---- LLVM libunwind: Apache-2.0 WITH LLVM-exception ----".into());
    for t in &llvm {
        out.extend([String::from_utf8_lossy(t).trim_end().to_string(), String::new()]);
    }
    let mut text = out.join("\n");
    text.push('\n');
    println!("xtask: THIRD_PARTY_LICENSES.txt: {} Rust packages and the runtime, {} bytes", pkgs.len(), text.len());
    Ok(text.into_bytes())
}
