// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: GPL-2.0-only
//! Dependency gate (part of `cargo xtask check`): what user space is built
//! from.
//!
//! Every package compiled for a crate under `crates/` (normal, build and
//! dev dependencies; for the musl target and for the host, where the tests
//! run) must
//!
//! * if it is a crate of this workspace, declare exactly the licence
//!   LICENSING.md gives it ([`crate::licence::expected`]): `MPL-2.0` for the
//!   core, `MIT OR Apache-2.0` for the SDK crates, `MPL-2.0 AND
//!   BSD-2-Clause` for `sovereign-gfx`;
//! * otherwise have a licence whose SPDX expression is satisfied by
//!   permissive, MIT/Apache-2.0-compatible licences ([`ALLOWED`]): no GPL,
//!   LGPL or AGPL in user space (GPL-3.0 and AGPL-3.0 above all; only xtask,
//!   a host tool never shipped, is GPL), and no third-party MPL-2.0 either;
//! * compile no C or C++ and link no system library: none of [`NATIVE`]
//!   (C toolchain drivers and C-backed crypto such as `ring`, `aws-lc-sys`)
//!   and no package declaring `links`.
//!
//! The SDK crates ([`crate::licence::PERMISSIVE`]) stay linkable without
//! copyleft: what they compile (normal and build dependencies, on either
//! target) contains no workspace crate under another licence.
//!
//! The package set comes from `cargo tree` (Cargo's feature resolver: what
//! is really compiled). `cargo metadata`'s resolve also lists optional
//! dependencies no feature enables (`rustls-webpki` -> `ring` without its
//! `ring` feature), so it is used only for each package's licence and
//! `links`.

use std::collections::{BTreeMap, BTreeSet};
use std::process::Command;

use serde_json::Value;

use crate::{Result, cargo, root, user};

/// Licences user space may depend on.
pub const ALLOWED: &[&str] = &[
    "MIT",
    "MIT-0",
    "Apache-2.0",
    "BSD-2-Clause",
    "BSD-3-Clause",
    "ISC",
    "0BSD",
    "Zlib",
    "BSL-1.0",
    "Unicode-3.0",
    "Unicode-DFS-2016",
    // webpki-roots: the Mozilla root certificates as data (permissive).
    "CDLA-Permissive-2.0",
];

/// Crates that compile C/C++/assembly or link system libraries.
pub const NATIVE: &[&str] = &[
    "cc",
    "cmake",
    "bindgen",
    "pkg-config",
    "vcpkg",
    "autocfg-c",
    "nasm-rs",
    "ring",
    "aws-lc-sys",
    "aws-lc-rs",
    "aws-lc-fips-sys",
    "openssl",
    "openssl-sys",
    "openssl-src",
    "native-tls",
    "boring",
    "boring-sys",
    "libz-sys",
    "zstd-sys",
    "libsqlite3-sys",
];

#[derive(Debug, PartialEq)]
enum Tok {
    Id(String),
    And,
    Or,
    With,
    Open,
    Close,
}

fn tokens(expr: &str) -> Vec<Tok> {
    let spaced = expr.replace('(', " ( ").replace(')', " ) ").replace('/', " OR ");
    spaced
        .split_whitespace()
        .map(|t| match t {
            "AND" | "and" => Tok::And,
            "OR" | "or" => Tok::Or,
            "WITH" | "with" => Tok::With,
            "(" => Tok::Open,
            ")" => Tok::Close,
            id => Tok::Id(id.trim_end_matches('+').to_string()),
        })
        .collect()
}

struct Parser {
    toks: Vec<Tok>,
    at: usize,
    /// Licences allowed besides [`ALLOWED`] (the browser bundle's).
    extra: &'static [&'static str],
}

impl Parser {
    fn peek(&self) -> Option<&Tok> {
        self.toks.get(self.at)
    }

    fn or(&mut self) -> Result<bool> {
        let mut ok = self.and()?;
        while self.peek() == Some(&Tok::Or) {
            self.at += 1;
            ok |= self.and()?;
        }
        Ok(ok)
    }

    fn and(&mut self) -> Result<bool> {
        let mut ok = self.atom()?;
        while self.peek() == Some(&Tok::And) {
            self.at += 1;
            ok &= self.atom()?;
        }
        Ok(ok)
    }

    fn atom(&mut self) -> Result<bool> {
        let t = self.toks.get(self.at).ok_or("licence expression ends early")?;
        self.at += 1;
        match t {
            Tok::Open => {
                let ok = self.or()?;
                if self.peek() != Some(&Tok::Close) {
                    return Err("unbalanced parentheses".into());
                }
                self.at += 1;
                Ok(ok)
            }
            Tok::Id(id) => {
                let ok = ALLOWED.contains(&id.as_str()) || self.extra.contains(&id.as_str());
                if self.peek() == Some(&Tok::With) {
                    // An exception only adds permissions to its licence.
                    self.at += 1;
                    match self.toks.get(self.at) {
                        Some(Tok::Id(_)) => self.at += 1,
                        _ => return Err("WITH needs an exception".into()),
                    }
                }
                Ok(ok)
            }
            _ => Err("bad licence expression".into()),
        }
    }
}

/// Whether the SPDX expression `expr` can be satisfied with [`ALLOWED`]
/// licences (`OR`: any side, `AND`: both, `WITH`: its licence; the legacy
/// `/` means `OR`).
pub fn licence_ok(expr: &str) -> Result<bool> {
    licence_ok_with(expr, &[])
}

/// [`licence_ok`] with `extra` licences allowed too (only the pinned
/// browser bundle has any: `crate::browser::BROWSER_ONLY`).
pub fn licence_ok_with(expr: &str, extra: &'static [&'static str]) -> Result<bool> {
    let mut p = Parser { toks: tokens(expr), at: 0, extra };
    let ok = p.or()?;
    if p.at != p.toks.len() {
        return Err(format!("bad licence expression {expr:?}"));
    }
    Ok(ok)
}

/// Run `cmd` and return its standard output.
pub fn run(cmd: &mut Command) -> Result<String> {
    let out = cmd.output().map_err(|e| format!("cannot run cargo: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "{:?} failed: {}",
            cmd.get_args().collect::<Vec<_>>(),
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    String::from_utf8(out.stdout).map_err(|e| e.to_string())
}

/// `(name, version)` of every package `cargo tree` lists for the user-space
/// crates (`target`: `None` = the host).
fn built(target: Option<&str>) -> Result<BTreeSet<(String, String)>> {
    let mut c = cargo();
    c.current_dir(root()).args(["tree", "--locked", "--workspace", "--exclude", "xtask"]);
    c.args(["-e", "normal,build,dev", "--prefix", "none", "--format", "{p}"]);
    if let Some(t) = target {
        c.args(["--target", t]);
    }
    let text = run(&mut c)?;
    let mut set = BTreeSet::new();
    for line in text.lines() {
        let mut words = line.split_whitespace();
        if let (Some(name), Some(v)) = (words.next(), words.next())
            && let Some(version) = v.strip_prefix('v')
        {
            set.insert((name.to_string(), version.to_string()));
        }
    }
    Ok(set)
}

/// A package's licence expression, its `links`, and whether it is a crate of
/// this workspace.
struct Facts {
    license: Option<String>,
    links: Option<String>,
    member: bool,
}

fn facts() -> Result<BTreeMap<(String, String), Facts>> {
    let text = run(cargo().current_dir(root()).args(["metadata", "--locked", "--format-version", "1"]))?;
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
        let (Some(name), Some(version)) = (s("name"), s("version")) else { continue };
        let member = p["id"].as_str().is_some_and(|id| members.contains(id));
        map.insert((name, version), Facts { license: s("license"), links: s("links"), member });
    }
    Ok(map)
}

/// The problems with one package.
fn judge(name: &str, version: &str, f: Option<&Facts>) -> Vec<String> {
    let mut problems = Vec::new();
    let what = format!("{name} {version}");
    if NATIVE.contains(&name) {
        problems.push(format!("{what}: compiles C/C++ or links a system library (user space is pure Rust)"));
    }
    let Some(f) = f else {
        problems.push(format!("{what}: not in cargo metadata"));
        return problems;
    };
    if let Some(l) = &f.links {
        problems.push(format!("{what}: links native library {l:?} (user space is pure Rust)"));
    }
    match &f.license {
        None => problems.push(format!("{what}: no SPDX licence expression")),
        Some(expr) if f.member => {
            let want = crate::licence::expected(name);
            if expr != want {
                problems.push(format!("{what}: licence {expr:?}, LICENSING.md gives it {want:?}"));
            }
        }
        Some(expr) => match licence_ok(expr) {
            Ok(true) => {}
            Ok(false) if expr.contains("GPL") => {
                problems.push(format!("{what}: licence {expr:?}: GPL, LGPL and AGPL are banned in user space"))
            }
            Ok(false) => problems.push(format!("{what}: licence {expr:?} is not MIT/Apache-2.0 compatible")),
            Err(e) => problems.push(format!("{what}: licence {expr:?}: {e}")),
        },
    }
    problems
}

/// The workspace crates (name, licence) an SDK crate compiles (normal and
/// build dependencies; `target`: `None` = the host), itself excluded.
fn sdk_members(
    sdk: &str,
    target: Option<&str>,
    facts: &BTreeMap<(String, String), Facts>,
) -> Result<Vec<(String, String)>> {
    let mut c = cargo();
    c.current_dir(root()).args(["tree", "--locked", "-p", sdk, "-e", "normal,build", "--prefix", "none"]);
    c.args(["--format", "{p}"]);
    if let Some(t) = target {
        c.args(["--target", t]);
    }
    let mut out = Vec::new();
    for line in run(&mut c)?.lines() {
        let mut words = line.split_whitespace();
        let (Some(name), Some(version)) = (words.next(), words.next().and_then(|v| v.strip_prefix('v'))) else {
            continue;
        };
        if let Some(f) = facts.get(&(name.to_string(), version.to_string()))
            && f.member
            && name != sdk
        {
            out.push((name.to_string(), f.license.clone().unwrap_or_default()));
        }
    }
    Ok(out)
}

/// The problem with a workspace crate `dep` (licence `licence`) in the
/// graph of SDK crate `sdk`, if any.
fn sdk_problem(sdk: &str, dep: &str, licence: &str) -> Option<String> {
    (licence != crate::licence::SDK)
        .then(|| format!("{sdk} depends on {dep} ({licence}): the SDK crates must stay {}", crate::licence::SDK))
}

/// The gate; the number of packages checked.
pub fn check() -> Result<usize> {
    let mut packages = built(Some(user::TARGET))?;
    packages.extend(built(None)?);
    let facts = facts()?;
    let mut problems: Vec<String> =
        packages.iter().flat_map(|(n, v)| judge(n, v, facts.get(&(n.clone(), v.clone())))).collect();
    let mut seen = BTreeSet::new();
    for sdk in crate::licence::PERMISSIVE {
        for target in [Some(user::TARGET), None] {
            for (dep, licence) in sdk_members(sdk, target, &facts)? {
                if seen.insert((sdk.to_string(), dep.clone())) {
                    problems.extend(sdk_problem(sdk, &dep, &licence));
                }
            }
        }
    }
    if problems.is_empty() { Ok(packages.len()) } else { Err(format!("dependency gate:\n  {}", problems.join("\n  "))) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spdx_expressions() {
        for ok in [
            "MIT OR Apache-2.0",
            "MIT/Apache-2.0",
            "Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT",
            "(MIT OR Apache-2.0) AND Unicode-3.0",
            "Apache-2.0 AND ISC",
            "Unlicense OR MIT",
            "GPL-2.0-only OR MIT",
            "CDLA-Permissive-2.0",
            "(MIT OR Apache-2.0) AND BSD-2-Clause",
        ] {
            assert_eq!(licence_ok(ok), Ok(true), "{ok}");
        }
        for bad in [
            "GPL-2.0-only",
            "GPL-3.0-only",
            "GPL-3.0-or-later",
            "MIT AND GPL-3.0-or-later",
            "LGPL-2.1+",
            "AGPL-3.0-only",
            "AGPL-3.0-or-later",
            "Unlicense",
            "MPL-2.0",
            "MPL-2.0 AND MIT",
        ] {
            assert_eq!(licence_ok(bad), Ok(false), "{bad}");
        }
        for broken in ["MIT OR", "(MIT", "MIT Apache-2.0", "MIT WITH", ""] {
            assert!(licence_ok(broken).is_err(), "{broken}");
        }
    }

    #[test]
    fn native_and_links_refused() {
        let ok = Facts { license: Some("MIT".into()), links: None, member: false };
        assert!(judge("serde", "1.0.0", Some(&ok)).is_empty());
        assert_eq!(judge("ring", "0.17.0", Some(&ok)).len(), 1);
        assert_eq!(judge("cc", "1.2.0", Some(&ok)).len(), 1);
        assert_eq!(judge("aws-lc-sys", "0.30.0", Some(&ok)).len(), 1);
        let links = Facts { license: Some("MIT".into()), links: Some("z".into()), member: false };
        assert_eq!(judge("some-sys", "1.0.0", Some(&links)).len(), 1);
        let gpl = Facts { license: Some("GPL-3.0-only".into()), links: None, member: false };
        assert_eq!(judge("x", "1.0.0", Some(&gpl)).len(), 1);
        let agpl = Facts { license: Some("AGPL-3.0-or-later".into()), links: None, member: false };
        assert_eq!(judge("x", "1.0.0", Some(&agpl)).len(), 1);
        let none = Facts { license: None, links: None, member: false };
        assert_eq!(judge("x", "1.0.0", Some(&none)).len(), 1);
    }

    #[test]
    fn workspace_licences() {
        let member = |l: &str| Facts { license: Some(l.into()), links: None, member: true };
        // MPL-2.0 is the core's licence, and only a workspace crate's.
        assert!(judge("sovereign-wire", "0.1.0", Some(&member("MPL-2.0"))).is_empty());
        let third_party = Facts { license: Some("MPL-2.0".into()), links: None, member: false };
        assert_eq!(judge("some-crate", "1.0.0", Some(&third_party)).len(), 1);
        // Each workspace crate carries exactly its own licence.
        assert!(judge("sovereign-sdk", "0.1.0", Some(&member("MIT OR Apache-2.0"))).is_empty());
        assert_eq!(judge("sovereign-sdk", "0.1.0", Some(&member("MPL-2.0"))).len(), 1);
        assert_eq!(judge("sovereign-wire", "0.1.0", Some(&member("MIT OR Apache-2.0"))).len(), 1);
        assert_eq!(judge("sovereign-ai", "0.1.0", Some(&member("GPL-3.0-only"))).len(), 1);
        assert!(judge("sovereign-gfx", "0.1.0", Some(&member("MPL-2.0 AND BSD-2-Clause"))).is_empty());
        // The SDK crates depend on permissive workspace crates only.
        assert_eq!(sdk_problem("sovereign-net", "sovereign-sdk", "MIT OR Apache-2.0"), None);
        assert!(sdk_problem("sovereign-net", "sovereign-wire", "MPL-2.0").is_some());
    }
}
