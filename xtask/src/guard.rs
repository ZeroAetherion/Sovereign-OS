// SPDX-License-Identifier: GPL-2.0-only
//! Guardrails (`cargo xtask check`, run before every build):
//!
//! 1. `kernel/aetherion` is pinned to v4.0.1 (`6824f58`) and pristine: no
//!    modified, untracked or ignored files (build output included).
//! 2. Every crate under `crates/` except `sovereign-sdk` inherits the
//!    workspace lints (`unsafe_code = "forbid"`), declares
//!    `#![forbid(unsafe_code)]` in each crate root and contains no `unsafe`.
//! 3. `sovereign-sdk` is `#![deny(unsafe_code)]`; `unsafe` appears only in
//!    `src/sys.rs` / `src/sys/`, each use under a `// SAFETY:` comment.
//! 4. Licences: crates are `MIT OR Apache-2.0`, xtask `GPL-2.0-only`;
//!    `sovereign-gfx` adds `BSD-2-Clause` for the Spleen glyphs it bakes in
//!    (with `LICENSE-SPLEEN` beside it).
//! 5. Dependencies (`deps`): everything user space is built from has a
//!    permissive, MIT/Apache-2.0-compatible licence and compiles no C.
//! 6. Secrets (`secrets`): nothing git would commit is a secrets file or
//!    holds a real-looking API key.
//! 7. The Nine-Choir Kingdom (`choir`): the `*.angel` manifests are valid and
//!    match the binaries, and the retired Unix naming does not come back.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::{Result, aetherion_dir, root};

/// The Aetherion release Sovereign OS builds on.
pub const AETHERION_TAG: &str = "v4.0.1";
/// Its commit.
pub const AETHERION_COMMIT: &str = "6824f5888b758065971610d5fb9b316f0ad32e27";
/// The one crate allowed controlled `unsafe`.
const SDK: &str = "sovereign-sdk";
/// The crate that embeds the Spleen fonts, and its licence expression.
const FONT_CRATE: (&str, &str) = ("sovereign-gfx", "license = \"(MIT OR Apache-2.0) AND BSD-2-Clause\"");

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
            "kernel/aetherion is at {head}, not Aetherion {AETHERION_TAG} ({AETHERION_COMMIT}); \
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

/// Guardrails 2-4.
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
        if name == FONT_CRATE.0 {
            if !manifest.contains(FONT_CRATE.1) || !dir.join("LICENSE-SPLEEN").is_file() {
                problems.push(format!(
                    "crates/{name}: licence must be (MIT OR Apache-2.0) AND BSD-2-Clause, with LICENSE-SPLEEN"
                ));
            }
        } else if !(manifest.contains("license.workspace = true")
            || manifest.contains("license = \"MIT OR Apache-2.0\""))
        {
            problems.push(format!("crates/{name}: licence must be MIT OR Apache-2.0"));
        }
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
    let xtask = fs::read_to_string(root().join("xtask/Cargo.toml")).map_err(|e| e.to_string())?;
    if !xtask.contains("license = \"GPL-2.0-only\"") {
        problems.push("xtask: licence must be GPL-2.0-only (it links cherub-fs)".into());
    }
    if problems.is_empty() { Ok(()) } else { Err(format!("guardrail violations:\n  {}", problems.join("\n  "))) }
}

/// All guardrails.
pub fn check() -> Result {
    check_submodule()?;
    check_crates()?;
    let packages = crate::deps::check()?;
    crate::secrets::check_repo()?;
    let (manifests, scanned) = crate::choir::check()?;
    let browser = crate::browser::fetch()?;
    let components = crate::browser::check_licences(&browser)?;
    println!(
        "xtask: check  kernel/aetherion pinned at {AETHERION_TAG} and pristine; unsafe/licence guardrails ok; \
         {packages} user-space packages: permissive licences, no C; no secrets in the repository; \
         {manifests} Angel manifests valid (choir and archangel), Nine-Choir Kingdom naming kept in {scanned} files; \
         Sovereign Browser {} pinned and verified ({components} SBOM components within its MPL-2.0/C++ exception)",
        crate::browser::TAG
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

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
