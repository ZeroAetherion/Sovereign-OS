// SPDX-License-Identifier: GPL-2.0-only
//! The Angels & Archangels guard (`cargo xtask check`).
//!
//! 1. Every manifest in `rootfs/etc/angels` parses with init's own parser
//!    (`sovereign_angels`), and its program (`/bin/<name>-angel`) is a
//!    binary of a workspace crate; every binary named `*-angel` has a
//!    manifest.
//! 2. No crate or program is named in the Unix `*d` style: a crate or binary
//!    name ending in `d` must be an ordinary word listed in [`WORDS_ENDING_IN_D`].
//! 3. Nothing git would commit (outside `kernel/popcorn`, which is
//!    Popcorn's) uses the retired vocabulary: [`RETIRED_WORD`] in any case,
//!    or one of [`RETIRED_NAMES`] as a word of its own.
//!
//! This file is the one place that spells the retired terms.

use std::fs;
use std::path::Path;
use std::process::Command;

use crate::{Result, root};

/// The retired word for a long-running background program (any case).
const RETIRED_WORD: &str = "daemon";
/// Retired program names, matched as whole words (between characters that
/// are not ASCII letters or digits): the old `*d` names and their constants.
const RETIRED_NAMES: &[&str] = &["netd", "fsd", "NETD", "FSD", "sovereign-netd", "sovereign-fsd"];
/// Crate or program names that end in `d` because they are ordinary words,
/// not the Unix suffix (the planned `sovereign-void`).
const WORDS_ENDING_IN_D: &[&str] = &["sovereign-void"];

/// The crates' packages and binaries: `(crate dir, name)`.
fn programs() -> Result<Vec<(String, String)>> {
    let mut out = Vec::new();
    let dir = root().join("crates");
    let mut dirs: Vec<_> = fs::read_dir(&dir).map_err(|e| e.to_string())?.flatten().map(|e| e.path()).collect();
    dirs.sort();
    for d in dirs.into_iter().filter(|d| d.join("Cargo.toml").is_file()) {
        let krate = d.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let manifest = fs::read_to_string(d.join("Cargo.toml")).map_err(|e| format!("{krate}/Cargo.toml: {e}"))?;
        // `name = "..."` of [package] and of each [[bin]].
        let mut section = String::new();
        for line in manifest.lines().map(str::trim) {
            if line.starts_with('[') {
                section = line.to_string();
            } else if (section == "[package]" || section == "[[bin]]")
                && let Some(v) = line.strip_prefix("name").map(str::trim).and_then(|r| r.strip_prefix('='))
            {
                out.push((krate.clone(), v.trim().trim_matches('"').to_string()));
            }
        }
    }
    Ok(out)
}

/// Rules 1 and 2.
fn check_names(problems: &mut Vec<String>) -> Result<usize> {
    let programs = programs()?;
    for (krate, name) in &programs {
        if name.ends_with('d') && !WORDS_ENDING_IN_D.contains(&name.as_str()) {
            problems.push(format!(
                "crates/{krate}: `{name}` ends in `d` like a Unix background program; name it for its Archangel \
                 (`<archangel>-<role>-angel`) or add a real word to WORDS_ENDING_IN_D"
            ));
        }
    }
    let (specs, refused) = sovereign_angels::load_dir(&root().join("rootfs/etc/angels"));
    problems.extend(refused.iter().map(|e| format!("rootfs/etc/angels/{e}")));
    for s in &specs {
        if !programs.iter().any(|(_, n)| n == s.binary()) {
            problems.push(format!("rootfs/etc/angels/{}.angel: no crate builds `{}`", s.name, s.binary()));
        }
    }
    for (krate, name) in &programs {
        if name.ends_with(sovereign_angels::BINARY_SUFFIX) && !specs.iter().any(|s| s.binary() == name) {
            problems.push(format!("crates/{krate}: `{name}` has no manifest in rootfs/etc/angels"));
        }
    }
    Ok(specs.len())
}

fn word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric()
}

/// The retired terms in `text`: `(line, term)`.
pub fn retired_terms(text: &str) -> Vec<(usize, &'static str)> {
    let mut out = Vec::new();
    for (i, line) in text.lines().enumerate() {
        if line.to_ascii_lowercase().contains(RETIRED_WORD) {
            out.push((i + 1, RETIRED_WORD));
        }
        let bytes = line.as_bytes();
        for name in RETIRED_NAMES {
            let mut at = 0;
            while let Some(pos) = line[at..].find(name) {
                let start = at + pos;
                let end = start + name.len();
                let before = start == 0 || !word_byte(bytes[start - 1]);
                let after = end == bytes.len() || !word_byte(bytes[end]);
                // `sovereign-netd` also contains `netd`: report the longest.
                let inside_longer =
                    bytes.get(start.wrapping_sub(1)) == Some(&b'-') && line[..start].ends_with("sovereign-");
                if before && after && !inside_longer {
                    out.push((i + 1, *name));
                    break;
                }
                at = end;
            }
        }
    }
    out
}

/// Rule 3 over the files git would commit.
fn check_vocabulary(problems: &mut Vec<String>) -> Result<usize> {
    let mut files: Vec<String> = Vec::new();
    for args in [&["ls-files", "-z"][..], &["ls-files", "-z", "--others", "--exclude-standard"]] {
        let out = Command::new("git").current_dir(root()).args(args).output().map_err(|e| format!("git: {e}"))?;
        if !out.status.success() {
            return Err(format!("git {}: {}", args.join(" "), String::from_utf8_lossy(&out.stderr)));
        }
        files.extend(
            out.stdout.split(|b| *b == 0).filter(|s| !s.is_empty()).map(|s| String::from_utf8_lossy(s).into_owned()),
        );
    }
    let this = "xtask/src/angels.rs";
    let mut scanned = 0;
    for f in files.iter().filter(|f| f.as_str() != this && !f.starts_with("kernel/popcorn")) {
        let p = root().join(f);
        if !Path::new(&p).is_file() {
            continue;
        }
        // Text only (fonts and other binary data are not prose).
        let Ok(text) = fs::read_to_string(&p) else { continue };
        scanned += 1;
        for (line, term) in retired_terms(&text) {
            problems.push(format!("{f}:{line}: retired name `{term}` (Angels & Archangels convention, CLAUDE.md)"));
        }
    }
    Ok(scanned)
}

/// The guard; the number of manifests and of files scanned.
pub fn check() -> Result<(usize, usize)> {
    let mut problems = Vec::new();
    let manifests = check_names(&mut problems)?;
    let scanned = check_vocabulary(&mut problems)?;
    if problems.is_empty() {
        Ok((manifests, scanned))
    } else {
        Err(format!("Angels & Archangels guard:\n  {}", problems.join("\n  ")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retired_terms_are_found_as_words() {
        let hit = |t: &str| retired_terms(t).into_iter().map(|(_, w)| w).collect::<Vec<_>>();
        assert_eq!(hit("the network Daemon"), [RETIRED_WORD]);
        assert_eq!(hit("restarts netd."), ["netd"]);
        assert_eq!(hit("fake_netd()"), ["netd"]);
        assert_eq!(hit("pub const FSD: Program"), ["FSD"]);
        assert_eq!(hit("/bin/sovereign-netd"), ["sovereign-netd"]);
        assert_eq!(hit("bins.fsd"), ["fsd"]);
        // Not words of their own.
        assert!(hit("-netdev user,id=net0").is_empty());
        assert!(hit("gabriel-net-angel and uriel-index-angel").is_empty());
        assert!(hit("fsdata netdisk").is_empty());
    }
}
