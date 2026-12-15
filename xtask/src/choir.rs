// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: GPL-2.0-only
//! The Nine-Choir Kingdom guard (`cargo xtask check`).
//!
//! 1. Every manifest in `rootfs/etc/angels` parses with init's own parser
//!    (`sovereign_choir`): its Choir is one init supervises (the Angels, or
//!    the Powers under Michael), its name starts with its Archangel (or
//!    `power-`), and its program (`/bin/<name>-angel`) is a binary of a
//!    workspace crate; every binary named `*-angel` has a manifest. The
//!    dev-only Angels' manifests live in `xtask/dev-probe` (put on an image
//!    only by `--dev-probe`) and never in `rootfs/etc/angels`.
//! 2. No crate or program is named in the Unix `*d` style: a crate or binary
//!    name ending in `d` must be an ordinary word listed in [`WORDS_ENDING_IN_D`].
//! 3. Nothing git would commit (outside `kernel/aetherion`, which is
//!    Aetherion's) uses the retired vocabulary: one of [`RETIRED_WORDS`] in
//!    any case, or one of [`RETIRED_NAMES`] as a word of its own (the old
//!    `*d` names and the crates the Kingdom renamed).
//!
//! This file is the one place that spells the retired terms.

use std::fs;
use std::path::Path;
use std::process::Command;

use crate::{Result, root};

/// Retired words, matched anywhere in any case: the Unix word for a
/// long-running background program, and the kernel's name before Aetherion
/// v4.0.0 (the same repository, now `ZeroAetherion/Aetherion`, renamed with its
/// crates, devices and formats; its v3.x tags and issues #1-#22 predate the
/// rename).
const RETIRED_WORDS: &[&str] = &["daemon", "popcorn"];
/// Retired names, matched as whole words (between characters that are not
/// ASCII letters or digits): the old `*d` programs and their constants, and
/// the crates renamed into the Kingdom (now `dominion-init`, `cherub-blake3`,
/// `sovereign-choir`).
const RETIRED_NAMES: &[&str] = &[
    "netd",
    "fsd",
    "NETD",
    "FSD",
    "sovereign-netd",
    "sovereign-fsd",
    "sovereign-init",
    "sovereign_init",
    "sovereign-blake3",
    "sovereign_blake3",
    "sovereign-angels",
    "sovereign_angels",
];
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
    let mut specs = Vec::new();
    for dir in ["rootfs/etc/angels", crate::devprobe::MANIFEST_DIR] {
        let (found, refused) = sovereign_choir::load_dir(&root().join(dir));
        problems.extend(refused.iter().map(|e| format!("{dir}/{e}")));
        for s in &found {
            if !programs.iter().any(|(_, n)| n == s.binary()) {
                problems.push(format!("{dir}/{}.angel: no crate builds `{}`", s.name, s.binary()));
            }
            if specs.iter().any(|(_, o): &(&str, sovereign_choir::AngelSpec)| o.name == s.name) {
                problems.push(format!(
                    "{dir}/{}.angel: declared twice (a dev-only Angel never goes into rootfs/etc/angels)",
                    s.name
                ));
            }
        }
        specs.extend(found.into_iter().map(|s| (dir, s)));
    }
    let dev_manifest = crate::devprobe::MANIFEST.rsplit('/').next().unwrap_or_default();
    if root().join("rootfs/etc/angels").join(dev_manifest).exists() {
        problems.push(format!(
            "rootfs/etc/angels/{dev_manifest}: dev-only, it belongs in {}",
            crate::devprobe::MANIFEST_DIR
        ));
    }
    for (krate, name) in &programs {
        if name.ends_with(sovereign_choir::BINARY_SUFFIX) && !specs.iter().any(|(_, s)| s.binary() == name) {
            problems.push(format!(
                "crates/{krate}: `{name}` has no manifest in rootfs/etc/angels or {}",
                crate::devprobe::MANIFEST_DIR
            ));
        }
    }
    Ok(specs.len())
}

fn word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric()
}

/// The retired terms in `text`: `(line, term)`. A name found inside a
/// longer retired name (`netd` in `sovereign-netd`) is reported once, as
/// the longer one.
pub fn retired_terms(text: &str) -> Vec<(usize, &'static str)> {
    let mut out = Vec::new();
    for (i, line) in text.lines().enumerate() {
        let lower = line.to_ascii_lowercase();
        for word in RETIRED_WORDS.iter().filter(|w| lower.contains(*w)) {
            out.push((i + 1, *word));
        }
        let bytes = line.as_bytes();
        let mut found: Vec<(usize, usize, &'static str)> = Vec::new();
        for name in RETIRED_NAMES {
            let mut at = 0;
            while let Some(pos) = line[at..].find(name) {
                let start = at + pos;
                let end = start + name.len();
                let before = start == 0 || !word_byte(bytes[start - 1]);
                let after = end == bytes.len() || !word_byte(bytes[end]);
                if before && after {
                    found.push((start, end, name));
                }
                at = end;
            }
        }
        let mut reported: Vec<&'static str> = Vec::new();
        for &(s, e, name) in &found {
            let inside = found.iter().any(|&(s2, e2, _)| s2 <= s && e <= e2 && e2 - s2 > e - s);
            if !inside && !reported.contains(&name) {
                reported.push(name);
                out.push((i + 1, name));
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
    let this = "xtask/src/choir.rs";
    let mut scanned = 0;
    for f in files.iter().filter(|f| f.as_str() != this && !f.starts_with("kernel/aetherion")) {
        let p = root().join(f);
        if !Path::new(&p).is_file() {
            continue;
        }
        // Text only (fonts and other binary data are not prose).
        let Ok(text) = fs::read_to_string(&p) else { continue };
        scanned += 1;
        for (line, term) in retired_terms(&text) {
            problems.push(format!("{f}:{line}: retired name `{term}` (Nine-Choir Kingdom convention, CLAUDE.md)"));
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
        Err(format!("Nine-Choir Kingdom guard:\n  {}", problems.join("\n  ")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retired_terms_are_found_as_words() {
        let hit = |t: &str| retired_terms(t).into_iter().map(|(_, w)| w).collect::<Vec<_>>();
        assert_eq!(hit("the network Daemon"), ["daemon"]);
        assert_eq!(hit("mounted PopcornFS on /dev/popcorn-net"), ["popcorn"]);
        assert!(hit("Aetherion v4.0.0, AetherionFS, /dev/aetherion-net").is_empty());
        assert_eq!(hit("restarts netd."), ["netd"]);
        assert_eq!(hit("fake_netd()"), ["netd"]);
        assert_eq!(hit("pub const FSD: Program"), ["FSD"]);
        assert_eq!(hit("/bin/sovereign-netd"), ["sovereign-netd"]);
        assert_eq!(hit("bins.fsd"), ["fsd"]);
        assert_eq!(hit("use sovereign_init::Angel; /bin/sovereign-init"), ["sovereign-init", "sovereign_init"]);
        assert_eq!(hit("sovereign-blake3 = { path }"), ["sovereign-blake3"]);
        // Not words of their own.
        assert!(hit("-netdev user,id=net0").is_empty());
        assert!(hit("gabriel-net-angel and uriel-index-angel").is_empty());
        assert!(hit("dominion-init, cherub-blake3, sovereign-choir, sovereign-initramfs").is_empty());
        assert!(hit("fsdata netdisk").is_empty());
    }
}
