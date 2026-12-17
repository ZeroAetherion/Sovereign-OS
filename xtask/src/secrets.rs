// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: GPL-2.0-only
//! AI provider keys: the opt-in `cargo xtask usb-image --secrets FILE`, and
//! the guard that keeps keys out of the repository.
//!
//! `--secrets FILE` puts FILE on the image's RAM root as
//! `/etc/sovereign-ai/keys` (the `sovereign-ai` keys-file format, checked
//! with its own parser). It is accepted by `usb-image` only (never by
//! `build`, `qemu` or `ci`). A FILE inside the repository must be
//! git-ignored and untracked. Nothing here prints a value: errors name a
//! line and a setting, the summary the providers.
//!
//! `cargo xtask check` refuses any file git would commit (tracked, or
//! untracked and not ignored) whose name marks it as a secrets file or whose
//! text holds something shaped like a real provider key.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use sovereign_ai::config::Config;
use sovereign_ai::provider::ProviderId;

use crate::{Result, root};

/// Where the keys go on the image.
pub const IMAGE_PATH: &str = "/etc/sovereign-ai/keys";
/// Largest keys file.
const MAX_SIZE: u64 = 16 << 10;

fn git(args: &[&str]) -> Result<std::process::Output> {
    Command::new("git").current_dir(root()).args(args).output().map_err(|e| format!("cannot run git: {e}"))
}

/// A secret file given as `flag`: a regular file of at most 16 KiB which,
/// inside the repository, is git-ignored and untracked. Its canonical path.
pub fn check_kept_out_of_git(path: &Path, flag: &str) -> Result<PathBuf> {
    let shown = path.display();
    let meta = fs::symlink_metadata(path).map_err(|e| format!("{flag} {shown}: {e}"))?;
    if !meta.is_file() {
        return Err(format!("{flag} {shown}: not a regular file"));
    }
    if meta.len() > MAX_SIZE {
        return Err(format!("{flag} {shown}: larger than {MAX_SIZE} bytes"));
    }
    let abs = fs::canonicalize(path).map_err(|e| format!("{flag} {shown}: {e}"))?;
    let repo = fs::canonicalize(root()).unwrap_or_else(|_| root());
    if let Ok(rel) = abs.strip_prefix(&repo) {
        let rel = rel.to_string_lossy();
        let tracked = git(&["ls-files", "--error-unmatch", "--", &rel])?.status.success();
        let ignored = git(&["check-ignore", "-q", "--", &rel])?.status.success();
        if tracked || !ignored {
            return Err(format!(
                "{flag} {shown}: inside the repository but {}; keep it outside, or in a git-ignored \
                 file such as secrets/keys or local.secrets",
                if tracked { "tracked by git" } else { "not git-ignored" }
            ));
        }
    }
    Ok(abs)
}

/// Read and check a secrets file; the bytes to install.
pub fn load(path: &Path) -> Result<Vec<u8>> {
    let shown = path.display();
    let abs = check_kept_out_of_git(path, "--secrets")?;
    let bytes = fs::read(&abs).map_err(|e| format!("--secrets {shown}: {e}"))?;
    let text = std::str::from_utf8(&bytes).map_err(|_| format!("--secrets {shown}: not UTF-8 text"))?;
    let config = Config::parse(text).map_err(|e| format!("--secrets {shown}: {e}"))?;
    let with_keys: Vec<&str> = ProviderId::ALL
        .iter()
        .filter(|p| config.get(**p).key.as_ref().is_some_and(|k| !k.is_empty()) || config.usable(**p))
        .map(|p| p.name())
        .collect();
    if with_keys.is_empty() {
        return Err(format!("--secrets {shown}: no provider configured"));
    }
    println!(
        "xtask: secrets {IMAGE_PATH} on the image's RAM root for {} (default {}); the image now holds API keys: \
         keep it to yourself",
        with_keys.join(", "),
        config.current
    );
    Ok(bytes)
}

/// Names that mark a secrets file (the patterns `.gitignore` lists).
fn secret_name(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    path.starts_with("secrets/")
        || path.contains("/secrets/")
        || name.ends_with(".secrets")
        || name.ends_with(".secrets.toml")
        || name.starts_with("sovereign-secrets")
        || name == ".env"
        || name.starts_with(".env.")
}

fn key_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'-' || b == b'_'
}

/// Whether `text` holds something shaped like a real key: an Anthropic
/// `sk-ant-` key, a Google `AIza` key, an xAI `xai-` key, an OpenRouter
/// `sk-or-v1-` key or a GitHub `gho_`/`ghp_`/`github_pat_` token at full length
/// (test fixtures are deliberately short).
pub fn holds_key(text: &[u8]) -> bool {
    const SHAPES: &[(&[u8], usize)] = &[
        (b"sk-ant-", 80),
        (b"AIza", 35),
        (b"xai-", 70),
        (b"sk-or-v1-", 64),
        (b"gho_", 36),
        (b"ghp_", 36),
        (b"github_pat_", 82),
    ];
    for (prefix, min) in SHAPES {
        let mut at = 0;
        while let Some(i) = text[at..].windows(prefix.len()).position(|w| w == *prefix) {
            let start = at + i;
            let run = text[start + prefix.len()..].iter().take_while(|b| key_char(**b)).count();
            let fresh = start == 0 || !key_char(text[start - 1]);
            if fresh && run >= *min {
                return true;
            }
            at = start + prefix.len();
        }
    }
    false
}

/// The guard: nothing git would commit is a secrets file or holds a key.
pub fn check_repo() -> Result {
    let mut files: Vec<String> = Vec::new();
    for args in [&["ls-files", "-z"][..], &["ls-files", "-z", "--others", "--exclude-standard"]] {
        let out = git(args)?;
        if !out.status.success() {
            return Err(format!("git {}: {}", args.join(" "), String::from_utf8_lossy(&out.stderr)));
        }
        files.extend(
            out.stdout.split(|b| *b == 0).filter(|s| !s.is_empty()).map(|s| String::from_utf8_lossy(s).into_owned()),
        );
    }
    let mut problems = Vec::new();
    for f in &files {
        if secret_name(f) {
            problems.push(format!("{f}: a secrets file must never be committed (git rm --cached it)"));
            continue;
        }
        let p: PathBuf = root().join(f);
        let Ok(meta) = fs::metadata(&p) else { continue };
        if !meta.is_file() || meta.len() > (4 << 20) {
            continue;
        }
        if let Ok(bytes) = fs::read(&p)
            && holds_key(&bytes)
        {
            problems.push(format!("{f}: holds what looks like a real API key"));
        }
    }
    if problems.is_empty() { Ok(()) } else { Err(format!("secrets guard:\n  {}", problems.join("\n  "))) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        for yes in [
            "secrets/keys",
            "crates/x/secrets/a",
            "my.secrets",
            "ai.secrets.toml",
            "sovereign-secrets.txt",
            ".env",
            "a/.env.local",
        ] {
            assert!(secret_name(yes), "{yes}");
        }
        for no in ["crates/sovereign-ai/src/secret.rs", "xtask/src/secrets.rs", "docs/secrets.md", "environment.md"] {
            assert!(!secret_name(no), "{no}");
        }
    }

    #[test]
    fn key_shapes() {
        let long = |p: &str, n: usize| format!("x = {p}{}\n", "A1b2_".repeat(n / 5 + 1));
        assert!(holds_key(long("sk-ant-api03-", 90).as_bytes()));
        assert!(holds_key(long("AIza", 35).as_bytes()));
        assert!(holds_key(long("xai-", 80).as_bytes()));
        assert!(holds_key(long("sk-or-v1-", 64).as_bytes()));
        assert!(holds_key(long("gho_", 36).as_bytes()));
        assert!(holds_key(long("github_pat_", 82).as_bytes()));
        assert!(!holds_key(b"openrouter = sk-or-v1-selftest-0123456789abcdef, gho_selftest0123456789abcdef"));
        // The fixtures the tests use are short; prose mentions prefixes.
        assert!(!holds_key(b"claude = sk-ant-selftest-0123456789abcdef"));
        assert!(!holds_key(b"keys look like sk-ant-..., AIza... or xai-..."));
        assert!(!holds_key(b"gemini=AIzaBBBBBBBB"));
        assert!(!holds_key(format!("noAIza{}", "x".repeat(40)).as_bytes()), "inside a word");
    }
}
