// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: GPL-2.0-only
//! The licence guard (part of `cargo xtask check`): `LICENSING.md`, enforced.
//!
//! 1. The repository's licence files: `LICENSE` is the verbatim MPL-2.0
//!    (pinned by SHA-256, so GitHub detects `MPL-2.0`), `licenses/` holds the
//!    verbatim Apache-2.0 and the MIT text with the project's notice, and
//!    `LICENSING.md`, `NOTICE`, `TRADEMARKS.md`, `CONTRIBUTING.md`, `DCO` and
//!    `SECURITY.md` exist.
//! 2. Manifests: the workspace declares `MPL-2.0` and every crate under
//!    `crates/` the licence [`expected`] gives it: the core inherits the
//!    workspace's, the SDK crates ([`PERMISSIVE`]) spell `MIT OR Apache-2.0`,
//!    and [`FONT_CRATE`] declares `MPL-2.0 AND BSD-2-Clause` with
//!    `LICENSE-SPLEEN` beside it. xtask is `GPL-2.0-only` (it links
//!    `cherub-fs`).
//! 3. Headers: every Rust file git would commit under `crates/` and `xtask/`
//!    starts with a copyright line and the SPDX tag of its crate. The
//!    generated Spleen glyph files keep their own `BSD-2-Clause` header.
//!
//! Images carry the licence texts of what they contain under [`IMAGE_DIR`]
//! ([`image_files`]); the QEMU smoke test checks them on the guest.
//!
//! The dependency gate (`deps`) checks the same licences in Cargo's metadata,
//! keeps GPL, LGPL, AGPL and every other copyleft licence out of user space,
//! and keeps the SDK crates' dependency graph free of `MPL-2.0` crates.

use std::fs;
use std::process::Command;

use crate::{Result, root};

/// The licence of the Sovereign OS core (the workspace's).
pub const CORE: &str = "MPL-2.0";
/// The licence of the SDK crates.
pub const SDK: &str = "MIT OR Apache-2.0";
/// The crates any program may link without copyleft: the SDK and the shared
/// libraries.
pub const PERMISSIVE: &[&str] = &["sovereign-sdk", "sovereign-net", "cherub-blake3"];
/// The crate that embeds the Spleen fonts, and its licence.
pub const FONT_CRATE: (&str, &str) = ("sovereign-gfx", "MPL-2.0 AND BSD-2-Clause");
/// The host build tool's licence.
pub const XTASK: &str = "GPL-2.0-only";

/// SHA-256 of the verbatim MPL-2.0 text (`https://www.mozilla.org/media/MPL/2.0/index.txt`).
const MPL_SHA256: &str = "3f3d9e0024b1921b067d6f7f88deb4a60cbe7a78e76c64e3f1d7fc3b779b9d04";
/// SHA-256 of the verbatim Apache-2.0 text (`https://www.apache.org/licenses/LICENSE-2.0.txt`).
const APACHE_SHA256: &str = "cfc7749b96f63bd31c3c42b5c471bf756814053e847c10f3eb003417bc523d30";
/// The MIT text's copyright line.
const MIT_NOTICE: &str = "Copyright (c) 2026 Bobby \"Zero\" Spicer and The Sovereign OS Project Developers";
/// Documents the repository must carry.
const DOCUMENTS: &[&str] = &["LICENSING.md", "NOTICE", "TRADEMARKS.md", "CONTRIBUTING.md", "DCO", "SECURITY.md"];

/// Where an image keeps the licence texts of what it contains, one
/// directory per component.
pub const IMAGE_DIR: &str = "/usr/share/licenses";
/// Sovereign OS's own texts on an image (`IMAGE_DIR/sovereign-os/`): the
/// MPL-2.0, the project's notices, and the MIT and Apache-2.0 texts of the
/// SDK crates compiled into its programs.
const IMAGE_OWN: &[&str] =
    &["LICENSE", "NOTICE", "LICENSING.md", "TRADEMARKS.md", "licenses/LICENSE-MIT", "licenses/LICENSE-APACHE"];
/// The Aetherion kernel's texts, from the pinned submodule: the GPL-2.0 and
/// `LICENSING.md`, which holds its Syscall, User-Space & Firmware Boundary
/// Exception.
const IMAGE_AETHERION: &[&str] = &["LICENSE", "LICENSING.md"];

/// The licence texts an image carries, `(path on the image, contents)`:
/// Sovereign OS's own with `THIRD_PARTY_LICENSES.txt` (`third_party`), the
/// Aetherion kernel's, Limine's (its `BOOTX64.EFI` boots the image),
/// Spleen's (its glyphs are in every program that draws text) and the Rust
/// standard library's notices from the pinned toolchain. Limine's and Spleen's are checked against their pinned
/// BLAKE3; the submodule is pinned and pristine (`guard`).
pub fn image_files() -> Result<Vec<(String, Vec<u8>)>> {
    let read = |rel: &str| fs::read(root().join(rel)).map_err(|e| format!("{rel}: {e}"));
    let mut out = Vec::new();
    for rel in IMAGE_OWN {
        let name = rel.rsplit('/').next().unwrap_or(rel);
        out.push((format!("{IMAGE_DIR}/sovereign-os/{name}"), read(rel)?));
    }
    out.push((format!("{IMAGE_DIR}/sovereign-os/THIRD_PARTY_LICENSES.txt"), crate::third_party::generate()?));
    for name in IMAGE_AETHERION {
        out.push((format!("{IMAGE_DIR}/aetherion/{name}"), read(&format!("kernel/aetherion/{name}"))?));
    }
    out.push((format!("{IMAGE_DIR}/limine/LICENSE"), crate::limine::licence()?));
    out.push((format!("{IMAGE_DIR}/spleen/LICENSE"), crate::fonts::licence()?));
    out.push((crate::third_party::RUST_NOTICES.to_string(), crate::third_party::rust_notices()?));
    // The virtue-compat tree's components (`compat::LICENCES`).
    out.extend(crate::compat::tree()?.licences.iter().cloned());
    Ok(out)
}

/// The licence crate `krate` (a directory under `crates/`) must declare.
pub fn expected(krate: &str) -> &'static str {
    if PERMISSIVE.contains(&krate) {
        SDK
    } else if krate == FONT_CRATE.0 {
        FONT_CRATE.1
    } else {
        CORE
    }
}

/// Whether `path` (relative to the repository) is a generated Spleen glyph
/// file, which carries Spleen's own licence.
fn is_glyph_file(path: &str) -> bool {
    path.strip_prefix("crates/sovereign-gfx/src/font/spleen_").is_some_and(|r| r.ends_with(".rs"))
}

/// The SPDX tag a Rust file at `path` (relative to the repository) must
/// carry, or `None` when the guard does not cover it.
fn header_licence(path: &str) -> Option<&'static str> {
    if path.starts_with("xtask/") {
        return Some(XTASK);
    }
    let krate = path.strip_prefix("crates/")?.split('/').next()?;
    Some(if is_glyph_file(path) {
        "BSD-2-Clause"
    } else if krate == FONT_CRATE.0 {
        CORE
    } else {
        expected(krate)
    })
}

/// Whether `line` is `// Copyright (c) YEAR[-YEAR] HOLDER`.
fn copyright_line(line: &str) -> bool {
    let Some(rest) = line.strip_prefix("// Copyright (c) ") else { return false };
    let (years, holder) = rest.split_once(' ').unwrap_or((rest, ""));
    let year = |y: &str| y.len() == 4 && y.bytes().all(|b| b.is_ascii_digit());
    let years_ok = match years.split_once('-') {
        Some((a, b)) => year(a) && year(b),
        None => year(years),
    };
    years_ok && !holder.trim().is_empty()
}

/// The problem with the header of the Rust file at `path`, if any.
pub fn header_problem(path: &str, text: &str) -> Option<String> {
    let want = header_licence(path)?;
    let spdx = format!("// SPDX-License-Identifier: {want}");
    let mut lines = text.lines();
    let (first, second) = (lines.next().unwrap_or(""), lines.next().unwrap_or(""));
    if is_glyph_file(path) {
        // Generated by `cargo xtask fonts`: the tag, then Spleen's copyright.
        return (first != spdx || !second.contains("Copyright (c) 2018-2026, Frederic Cambus"))
            .then(|| format!("{path}: must start with `{spdx}` and Spleen's copyright (rerun `cargo xtask fonts`)"));
    }
    (!copyright_line(first) || second != spdx).then(|| {
        format!("{path}: must start with `// Copyright (c) 2026 Bobby \"Zero\" Spicer` and `{spdx}` (LICENSING.md)")
    })
}

fn read(rel: &str) -> Result<String> {
    fs::read_to_string(root().join(rel)).map_err(|e| format!("{rel}: {e}"))
}

/// Rule 1.
fn check_files(problems: &mut Vec<String>) -> Result {
    for (rel, want) in [("LICENSE", MPL_SHA256), ("licenses/LICENSE-APACHE", APACHE_SHA256)] {
        let bytes = fs::read(root().join(rel)).map_err(|e| format!("{rel}: {e}"))?;
        let got = crate::browser::sha256(&bytes);
        if got != want {
            problems.push(format!("{rel}: not the verbatim licence text (SHA-256 {got}, want {want})"));
        }
    }
    let mit = read("licenses/LICENSE-MIT")?;
    if !mit.starts_with("MIT License\n") || !mit.contains(MIT_NOTICE) {
        problems.push(format!("licenses/LICENSE-MIT: must be the MIT License with `{MIT_NOTICE}`"));
    }
    for doc in DOCUMENTS {
        if !root().join(doc).is_file() {
            problems.push(format!("{doc}: missing (LICENSING.md)"));
        }
    }
    Ok(())
}

/// The value of `key = "..."` in the `[section]` of a manifest.
fn value(manifest: &str, section: &str, key: &str) -> Option<String> {
    let mut current = "";
    for line in manifest.lines().map(str::trim) {
        if line.starts_with('[') {
            current = line;
        } else if current == section
            && let Some((k, v)) = line.split_once('=')
            && k.trim() == key
        {
            let v = v.trim();
            return Some(v.strip_prefix('"').and_then(|v| v.strip_suffix('"')).unwrap_or(v).replace("\\\"", "\""));
        }
    }
    None
}

/// Rule 2.
fn check_manifests(problems: &mut Vec<String>) -> Result {
    let workspace = read("Cargo.toml")?;
    if value(&workspace, "[workspace.package]", "license").as_deref() != Some(CORE) {
        problems.push(format!("Cargo.toml: [workspace.package] license must be {CORE}"));
    }
    let mut dirs: Vec<_> = fs::read_dir(root().join("crates"))
        .map_err(|e| e.to_string())?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.join("Cargo.toml").is_file())
        .collect();
    dirs.sort();
    for dir in dirs {
        let name = dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let manifest = read(&format!("crates/{name}/Cargo.toml"))?;
        let want = expected(&name);
        let ok = if want == CORE {
            value(&manifest, "[package]", "license.workspace").as_deref() == Some("true")
        } else {
            value(&manifest, "[package]", "license").as_deref() == Some(want)
        };
        if !ok {
            let how =
                if want == CORE { "license.workspace = true".to_string() } else { format!("license = \"{want}\"") };
            problems.push(format!("crates/{name}/Cargo.toml: must declare `{how}` (LICENSING.md)"));
        }
        if name == FONT_CRATE.0 && !dir.join("LICENSE-SPLEEN").is_file() {
            problems.push(format!("crates/{name}: LICENSE-SPLEEN must stay beside the Spleen glyphs"));
        }
    }
    if value(&read("xtask/Cargo.toml")?, "[package]", "license").as_deref() != Some(XTASK) {
        problems.push(format!("xtask/Cargo.toml: licence must be {XTASK} (it links cherub-fs)"));
    }
    Ok(())
}

/// Rule 3 over the Rust files git would commit; the number checked.
fn check_headers(problems: &mut Vec<String>) -> Result<usize> {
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
    let mut checked = 0;
    for f in files.iter().filter(|f| f.ends_with(".rs") && header_licence(f).is_some()) {
        let Ok(text) = fs::read_to_string(root().join(f)) else { continue };
        checked += 1;
        problems.extend(header_problem(f, &text));
    }
    Ok(checked)
}

/// The guard; the number of source headers checked.
pub fn check() -> Result<usize> {
    let mut problems = Vec::new();
    check_files(&mut problems)?;
    check_manifests(&mut problems)?;
    let headers = check_headers(&mut problems)?;
    if problems.is_empty() { Ok(headers) } else { Err(format!("licence guard:\n  {}", problems.join("\n  "))) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crate_licences() {
        for k in PERMISSIVE {
            assert_eq!(expected(k), "MIT OR Apache-2.0");
        }
        assert_eq!(expected("sovereign-gfx"), "MPL-2.0 AND BSD-2-Clause");
        for k in ["dominion-init", "sovereign-wire", "sovereign-ai", "gabriel-net-angel"] {
            assert_eq!(expected(k), "MPL-2.0");
        }
    }

    #[test]
    fn headers() {
        let core = "// Copyright (c) 2026 Bobby \"Zero\" Spicer\n// SPDX-License-Identifier: MPL-2.0\n//! Docs.\n";
        let sdk = "// Copyright (c) 2026 Bobby \"Zero\" Spicer\n// SPDX-License-Identifier: MIT OR Apache-2.0\n";
        let gpl = "// Copyright (c) 2026-2027 Bobby \"Zero\" Spicer\n// SPDX-License-Identifier: GPL-2.0-only\n";
        assert_eq!(header_problem("crates/sovereign-wire/src/lib.rs", core), None);
        assert_eq!(header_problem("crates/sovereign-gfx/src/canvas.rs", core), None);
        assert_eq!(header_problem("crates/sovereign-net/tests/x.rs", sdk), None);
        assert_eq!(header_problem("xtask/src/main.rs", gpl), None);
        // The wrong licence for the crate, or a missing or malformed line.
        assert!(header_problem("crates/sovereign-sdk/src/lib.rs", core).is_some());
        assert!(header_problem("crates/sovereign-wire/src/lib.rs", sdk).is_some());
        assert!(header_problem("xtask/src/main.rs", core).is_some());
        assert!(header_problem("crates/sovereign-wire/src/lib.rs", "// SPDX-License-Identifier: MPL-2.0\n").is_some());
        assert!(
            header_problem("crates/x/src/lib.rs", "// Copyright (c) 26 X\n// SPDX-License-Identifier: MPL-2.0\n")
                .is_some()
        );
        assert!(
            header_problem("crates/x/src/lib.rs", "// Copyright (c) 2026\n// SPDX-License-Identifier: MPL-2.0\n")
                .is_some()
        );
        // Spleen's generated glyphs keep Spleen's licence.
        let glyphs = "// SPDX-License-Identifier: BSD-2-Clause\n// Spleen 8x16 2.3.0: Copyright (c) 2018-2026, Frederic Cambus\n";
        assert_eq!(header_problem("crates/sovereign-gfx/src/font/spleen_8x16.rs", glyphs), None);
        assert!(header_problem("crates/sovereign-gfx/src/font/spleen_8x16.rs", core).is_some());
        // Outside the guard.
        assert_eq!(header_problem("docs/x.rs", ""), None);
    }

    #[test]
    fn manifest_values() {
        let m = "[package]\nname = \"a\"\nlicense = \"MIT OR Apache-2.0\"\n[workspace.package]\nlicense = \"MPL-2.0\"\nauthors = [\"Bobby \\\"Zero\\\" Spicer\"]\n";
        assert_eq!(value(m, "[package]", "license").as_deref(), Some("MIT OR Apache-2.0"));
        assert_eq!(value(m, "[workspace.package]", "license").as_deref(), Some("MPL-2.0"));
        assert_eq!(value(m, "[package]", "license.workspace"), None);
        assert_eq!(
            value("[package]\nlicense.workspace = true\n", "[package]", "license.workspace").as_deref(),
            Some("true")
        );
    }
}
