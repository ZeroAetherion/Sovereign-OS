// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: GPL-2.0-only
//! Guardrails (`cargo xtask check`, run before every build):
//!
//! 1. `kernel/aetherion` is pinned to `v4.3.3` (`d8df290`) and pristine: no
//!    modified, untracked or ignored files (build output included).
//! 2. Every crate under `crates/` except `sovereign-sdk` inherits the
//!    workspace lints (`unsafe_code = "forbid"`), declares
//!    `#![forbid(unsafe_code)]` in each crate root and contains no `unsafe`.
//! 3. `sovereign-sdk` is `#![deny(unsafe_code)]`; `unsafe` appears only in
//!    `src/sys.rs` / `src/sys/`, each use under a `// SAFETY:` comment.
//! 4. Licences (`licence`, LICENSING.md): `LICENSE` is the verbatim MPL-2.0;
//!    the core crates are `MPL-2.0`, `sovereign-sdk`, `sovereign-net` and
//!    `cherub-blake3` `MIT OR Apache-2.0`, `sovereign-gfx` adds
//!    `BSD-2-Clause` for the Spleen glyphs it bakes in (with
//!    `LICENSE-SPLEEN` beside it), xtask `GPL-2.0-only`; every Rust file
//!    starts with its copyright line and SPDX tag.
//! 5. Dependencies (`deps`): the workspace crates carry exactly those
//!    licences, the SDK crates depend on no `MPL-2.0` crate, and every
//!    third-party package user space is built from has a permissive licence
//!    (no GPL, LGPL or AGPL) and compiles no C.
//! 6. Secrets (`secrets`): nothing git would commit is a secrets file or
//!    holds a real-looking API key.
//! 7. The Nine-Choir Kingdom (`choir`): the `*.angel` manifests are valid and
//!    match the binaries, and the retired Unix naming does not come back.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::{Result, aetherion_dir, root};

/// The Aetherion revision Sovereign OS builds on: (as now) a release tag,
/// or a branch of `ZeroAetherion/Aetherion`, whose commit is pinned below.
/// The version the kernel prints is its own `Cargo.toml`'s
/// ([`crate::kernel::version`]).
pub const AETHERION_PIN: &str = "v4.3.3";
/// Its commit.
pub const AETHERION_COMMIT: &str = "d8df2905896f99ce2c0ae49e48492cf914e70ef4";
/// The one crate allowed controlled `unsafe`.
const SDK: &str = "sovereign-sdk";

fn git(dir: &Path, args: &[&str]) -> Result<String> {
    let out = Command::new("git").arg("-C").arg(dir).args(args).output().map_err(|e| format!("cannot run git: {e}"))?;
    if !out.status.success() {
        return Err(format!("git {} failed: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim()));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// Guardrail 1: the pinned submodule, untouched.
pub fn check_submodule() -> Result {
    let dir = aetherion_dir();
    if !dir.join("Cargo.toml").exists() {
        return Err("kernel/aetherion is empty: run `git submodule update --init`".into());
    }
    let head = git(&dir, &["rev-parse", "HEAD"])?;
    if head != AETHERION_COMMIT {
        return Err(format!(
            "kernel/aetherion is at {head}, not Aetherion {AETHERION_PIN} ({AETHERION_COMMIT}); \
             run `git submodule update` (never move the pin outside a reviewed commit)"
        ));
    }
    let dirty = git(&dir, &["status", "--porcelain", "--ignored", "--untracked-files=all"])?;
    if !dirty.is_empty() {
        let first: Vec<&str> = dirty.lines().take(5).collect();
        return Err(format!(
            "kernel/aetherion is read-only but has changes or stray files:\n  {}\n\
             Restore it (`git -C kernel/aetherion checkout . && git -C kernel/aetherion clean -fdx`) and file \
             kernel issues in docs/aetherion-upstream-issues.md instead.",
            first.join("\n  ")
        ));
    }
    Ok(())
}

/// The text of a Rust line without its `//` comment (approximate: ignores
/// `//` inside string literals, which is fine for this scan).
fn code_part(line: &str) -> &str {
    line.find("//").map_or(line, |i| &line[..i])
}

/// Whether `code` uses the `unsafe` keyword (not `unsafe_code` etc.).
fn has_unsafe_keyword(code: &str) -> bool {
    let b = code.as_bytes();
    let word = |c: u8| c == b'_' || c.is_ascii_alphanumeric();
    code.match_indices("unsafe").any(|(i, _)| {
        let before = i == 0 || !word(b[i - 1]);
        let after = b.get(i + 6).is_none_or(|&c| !word(c));
        before && after
    })
}

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            rust_files(&p, out);
        } else if p.extension().is_some_and(|x| x == "rs") {
            out.push(p);
        }
    }
}

/// Problems in one source file. `sdk`: the SDK's rules apply.
fn scan(path: &Path, text: &str, sdk: bool) -> Vec<String> {
    let mut problems = Vec::new();
    let in_sys = path.components().any(|c| c.as_os_str() == "sys") || path.file_name().is_some_and(|n| n == "sys.rs");
    let lines: Vec<&str> = text.lines().collect();
    for (i, line) in lines.iter().enumerate() {
        if !has_unsafe_keyword(code_part(line)) {
            continue;
        }
        let at = format!("{}:{}", path.display(), i + 1);
        if !sdk {
            problems.push(format!("{at}: `unsafe` outside crates/{SDK}"));
            continue;
        }
        if !in_sys {
            problems.push(format!("{at}: `unsafe` in {SDK} outside its `sys` module"));
            continue;
        }
        // The comment block (and attributes) right above must hold `SAFETY:`.
        let documented = lines[..i]
            .iter()
            .rev()
            .take_while(|l| {
                let t = l.trim_start();
                t.starts_with("//") || t.starts_with("#[")
            })
            .any(|l| l.contains("SAFETY:"))
            || line.contains("// SAFETY:");
        if !documented {
            problems.push(format!("{at}: `unsafe` without a `// SAFETY:` comment"));
        }
    }
    problems
}

/// Guardrails 2-3 (4 is `licence`).
fn check_crates() -> Result {
    let crates_dir = root().join("crates");
    let mut problems = Vec::new();
    let mut names: Vec<PathBuf> = fs::read_dir(&crates_dir)
        .map_err(|e| e.to_string())?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    names.sort();
    for dir in names {
        let name = dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let sdk = name == SDK;
        let manifest = fs::read_to_string(dir.join("Cargo.toml")).map_err(|e| format!("{name}/Cargo.toml: {e}"))?;
        if !sdk && !manifest.contains("[lints]\nworkspace = true") {
            problems.push(format!("crates/{name}: must inherit the workspace lints (`[lints] workspace = true`)"));
        }
        if sdk && !manifest.contains("unsafe_code = \"deny\"") {
            problems.push(format!("crates/{name}: must set `unsafe_code = \"deny\"`"));
        }
        for root_file in ["src/lib.rs", "src/main.rs"] {
            let p = dir.join(root_file);
            let Ok(text) = fs::read_to_string(&p) else { continue };
            let want = if sdk { "#![deny(unsafe_code)]" } else { "#![forbid(unsafe_code)]" };
            if !text.contains(want) {
                problems.push(format!("crates/{name}/{root_file}: missing {want}"));
            }
        }
        let mut files = Vec::new();
        rust_files(&dir.join("src"), &mut files);
        for f in files {
            let text = fs::read_to_string(&f).map_err(|e| format!("{}: {e}", f.display()))?;
            let rel = f.strip_prefix(&dir).unwrap_or(&f).to_path_buf();
            problems.extend(scan(&rel, &text, sdk).into_iter().map(|p| format!("crates/{name}/{p}")));
        }
    }
    if problems.is_empty() { Ok(()) } else { Err(format!("guardrail violations:\n  {}", problems.join("\n  "))) }
}

/// The programs on the line to `virtue-compat` (`sovereign_sdk::caps::line`:
/// NT sync, `caps::ntsync::LINE`, and the W^X opt-in, `caps::wx::LINE`)
/// that start others, by the file that must close both kinds in their
/// child scope at start (`caps::line::close`): without it every program
/// they start would hold `/dev/ntsync` and, through a parent's scope that
/// named it, kind 15.
const NTSYNC_CARRIERS: [&str; 5] = [
    "dominion-init/src/main.rs",
    "sovereign-compositor/src/main.rs",
    "sovereign-shell/src/main.rs",
    "sovereign-terminal/src/main.rs",
    "sovereign-sh/src/main.rs",
];

/// Where the NT-sync child scope may be set by hand: the SDK's
/// mechanism alone (`virtue-compat` narrows every kind in one loop).
const NTSYNC_SCOPE_FILE: &str = "sovereign-sdk/src/caps/ntsync.rs";

/// Where the W^X opt-in's child scope may be set by hand.
const WX_SCOPE_FILE: &str = "sovereign-sdk/src/caps/wx.rs";

/// The only files that may name the W^X opt-in's kind (Aetherion v4.3.0's
/// kind 15, PUI-42) in code: the SDK's kind and its mechanism, init's gate
/// (`dominion_init::GATED`, `wx_scope`: the session alone) and
/// `virtue-compat`'s scope (`scope::WINE_KEEP`: `run wine` alone). Every
/// other program reaches kind 15 only through the generic loops that drop
/// it.
const WX_NAMED: [&str; 4] =
    ["sovereign-sdk/src/caps.rs", WX_SCOPE_FILE, "dominion-init/src/lib.rs", "virtue-compat/src/scope.rs"];

/// NT sync (`/dev/ntsync`) and the W^X opt-in (kind 15) reach only
/// `virtue-compat` (D-W1 of `docs/phase5-m2-wine-preflight.md`), and the
/// opt-in only its `run wine`: every carrier closes both at start, no file
/// but the SDK's opens either in a child scope, and only [`WX_NAMED`] name
/// kind 15. `files` = (path under `crates/`, text).
fn ntsync_problems(files: &[(String, String)]) -> Vec<String> {
    let mut problems = Vec::new();
    for carrier in NTSYNC_CARRIERS {
        match files.iter().find(|(p, _)| p == carrier) {
            Some((_, text)) if text.lines().any(|l| code_part(l).contains("line::close()")) => {}
            Some(_) => problems.push(format!("crates/{carrier}: must call `caps::line::close()` at start")),
            None => problems.push(format!("crates/{carrier}: missing (a carrier of the line to virtue-compat)")),
        }
    }
    for (path, text) in files {
        let code = || text.lines().map(code_part);
        if path != NTSYNC_SCOPE_FILE && code().any(|l| l.contains("set_child_scope(Some(Kind::Ntsync)")) {
            problems.push(format!("crates/{path}: sets the NT-sync child scope by hand (use `caps::line::spawn`)"));
        }
        if path != WX_SCOPE_FILE && code().any(|l| l.contains("set_child_scope(Some(Kind::WxCompat)")) {
            problems
                .push(format!("crates/{path}: sets the W^X opt-in's child scope by hand (use `caps::line::spawn`)"));
        }
        if !WX_NAMED.contains(&path.as_str()) && code().any(|l| l.contains("Kind::WxCompat")) {
            problems.push(format!(
                "crates/{path}: names the W^X opt-in (kind 15), which only init's gate and `run wine` may grant"
            ));
        }
        if !path.starts_with("sovereign-sdk/") && code().any(|l| l.contains("wx::enable(")) {
            problems.push(format!("crates/{path}: turns the W^X opt-in on (only Wine, in its own processes, does)"));
        }
    }
    problems
}

fn check_ntsync() -> Result {
    let crates_dir = root().join("crates");
    let mut paths = Vec::new();
    rust_files(&crates_dir, &mut paths);
    let mut files = Vec::new();
    for f in paths {
        let text = fs::read_to_string(&f).map_err(|e| format!("{}: {e}", f.display()))?;
        let rel = f.strip_prefix(&crates_dir).unwrap_or(&f).to_string_lossy().into_owned();
        files.push((rel, text));
    }
    let problems = ntsync_problems(&files);
    if problems.is_empty() {
        Ok(())
    } else {
        Err(format!("NT sync and W^X opt-in scope:\n  {}", problems.join("\n  ")))
    }
}

/// All guardrails.
pub fn check() -> Result {
    check_submodule()?;
    check_crates()?;
    check_ntsync()?;
    let headers = crate::licence::check()?;
    let packages = crate::deps::check()?;
    crate::secrets::check_repo()?;
    let (manifests, scanned) = crate::choir::check()?;
    let browser = crate::browser::fetch()?;
    let components = crate::browser::check_licences(&browser)?;
    let wine = crate::wine::check()?;
    let compat = crate::compat::check()?;
    println!(
        "xtask: check  kernel/aetherion pinned at {AETHERION_PIN} ({}) and pristine; unsafe guardrails ok; NT sync and the W^X opt-in only on the line to virtue-compat (kind 15 for run wine alone); \
         licences per LICENSING.md (MPL-2.0 core, MIT OR Apache-2.0 SDK, {headers} source headers); \
         {packages} user-space packages: workspace licences exact, third-party permissive, no C; no secrets in the repository; \
         {manifests} Angel manifests valid (choir and archangel), Nine-Choir Kingdom naming kept in {scanned} files; \
         Sovereign Browser {} pinned and verified ({components} SBOM components within its MPL-2.0/C++ exception); \
         {wine}; {compat}",
        &AETHERION_COMMIT[..7],
        crate::browser::TAG
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ntsync_carriers_close_it_and_nobody_opens_it_by_hand() {
        let ok: Vec<(String, String)> = NTSYNC_CARRIERS
            .iter()
            .map(|p| (p.to_string(), "caps::line::close();".to_string()))
            .chain([
                (NTSYNC_SCOPE_FILE.to_string(), "set_child_scope(Some(Kind::Ntsync), r)".to_string()),
                (WX_SCOPE_FILE.to_string(), "set_child_scope(Some(Kind::WxCompat), r)".to_string()),
                ("virtue-compat/src/scope.rs".to_string(), "(Kind::WxCompat, EXECUTE)".to_string()),
                ("dominion-init/src/lib.rs".to_string(), "Kind::WxCompat => wx_scope(angel),".to_string()),
            ])
            .collect();
        assert!(ntsync_problems(&ok).is_empty());
        let mut forgot = ok.clone();
        forgot[1].1 = "fn main() {}".into();
        assert_eq!(
            ntsync_problems(&forgot),
            ["crates/sovereign-compositor/src/main.rs: must call `caps::line::close()` at start"]
        );
        // NT sync's close alone no longer covers a carrier: kind 15 would
        // pass on.
        let mut half = ok.clone();
        half[2].1 = "caps::ntsync::close();".into();
        assert_eq!(
            ntsync_problems(&half),
            ["crates/sovereign-shell/src/main.rs: must call `caps::line::close()` at start"]
        );
        // Kind 15: never by hand, never named by a native program, never
        // turned on outside the SDK.
        // Setting the scope by hand also names the kind: two problems.
        for (path, text, problems) in [
            ("sovereign-shell/src/main.rs", "caps::set_child_scope(Some(Kind::WxCompat), 4)", 2),
            ("sovereign-browser/src/main.rs", "let k = Kind::WxCompat;", 1),
            ("virtue-compat/src/main.rs", "caps::wx::enable()?;", 1),
        ] {
            let mut bad = ok.clone();
            bad.push((path.to_string(), text.to_string()));
            assert_eq!(ntsync_problems(&bad).len(), problems, "{path}: {text}");
        }
        // virtue-compat's main naming it (beside its scope) is refused too:
        // the scope's list is the one place `run wine` grants it.
        let mut main = ok.clone();
        main.push(("virtue-compat/src/main.rs".into(), "narrow(&[(Kind::WxCompat, 4)])".into()));
        assert_eq!(ntsync_problems(&main).len(), 1);
        let mut by_hand = ok.clone();
        by_hand.push(("sovereign-monitor/src/main.rs".into(), "caps::set_child_scope(Some(Kind::Ntsync), 3)".into()));
        assert_eq!(ntsync_problems(&by_hand).len(), 1);
        // A comment saying so is not a call.
        let mut commented = ok;
        commented.push(("x/src/lib.rs".into(), "// set_child_scope(Some(Kind::Ntsync), 3)".into()));
        assert!(ntsync_problems(&commented).is_empty());
    }

    #[test]
    fn unsafe_keyword_detection() {
        assert!(has_unsafe_keyword("unsafe { x }"));
        assert!(has_unsafe_keyword("pub unsafe fn f()"));
        assert!(has_unsafe_keyword("let a = unsafe{b};"));
        assert!(!has_unsafe_keyword("#![forbid(unsafe_code)]"));
        assert!(!has_unsafe_keyword("let not_unsafe = 1;"));
        assert!(!has_unsafe_keyword(code_part("let x = 1; // unsafe in a comment")));
        assert!(!has_unsafe_keyword(code_part("//! docs mention unsafe")));
    }

    #[test]
    fn scan_rules() {
        let body = "fn f() {\n    unsafe { g() }\n}\n";
        assert_eq!(scan(Path::new("src/lib.rs"), body, false).len(), 1);
        assert_eq!(scan(Path::new("src/lib.rs"), body, true).len(), 1, "sdk outside sys");
        assert_eq!(scan(Path::new("src/sys.rs"), body, true).len(), 1, "no SAFETY comment");
        let ok = "fn f() {\n    // SAFETY: g has no preconditions.\n    #[allow(unsafe_code)]\n    unsafe { g() }\n}\n";
        assert!(scan(Path::new("src/sys.rs"), ok, true).is_empty());
        assert!(scan(Path::new("src/sys/drm.rs"), ok, true).is_empty());
        assert!(scan(Path::new("src/lib.rs"), "#![forbid(unsafe_code)]\n// no unsafe here\n", false).is_empty());
    }
}
