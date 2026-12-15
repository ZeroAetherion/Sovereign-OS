// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: GPL-2.0-only
//! `cargo xtask fonts`: bakes the Spleen bitmap fonts into `sovereign-gfx`.
//!
//! Spleen (Frederic Cambus, BSD-2-Clause) is fetched at a pinned commit into
//! `target/spleen` (never vendored as source), each BDF is checked against
//! a pinned BLAKE3 digest and converted to
//! `crates/sovereign-gfx/src/font/spleen_WxH.{rs,bin}`: a codepoint range
//! table plus the packed glyph rows, so the runtime parses nothing. The
//! generated files are committed; this command only reruns when the pin
//! moves. The licence travels as `crates/sovereign-gfx/LICENSE-SPLEEN`.

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

use crate::{Result, root, status};

const REPO: &str = "https://github.com/fcambus/spleen.git";
/// Spleen release.
pub const VERSION: &str = "2.3.0";
/// Its commit.
pub const COMMIT: &str = "b2d04a6180d44f47396dc530f3b2ca46b87e618b";
/// The sizes baked in, with the BLAKE3 of each pinned BDF.
const SOURCES: &[(&str, &str)] = &[
    ("8x16", "d8b6030f6f987b09c59de10352f68755ef556e42e056461178910692a965c1ab"),
    ("12x24", "14ce2aeb6a906bacdeed961ae9df48c0dc3912e9055cf06dc98ab91e6a7b1fe6"),
    ("16x32", "d4d5eb37c502e4800a9fe5ce7f99e53f71cb29c9a3434f2ba667ee6430611616"),
];
/// BLAKE3 of the pinned LICENSE.
const LICENSE_BLAKE3: &str = "c4d38a69d3e5b3dcc57e5e63970ab4e198e936ac3089a1ebfa15601735618080";

fn dir() -> PathBuf {
    root().join("target").join("spleen")
}

fn out_dir() -> PathBuf {
    root().join("crates").join("sovereign-gfx").join("src").join("font")
}

fn digest(data: &[u8]) -> String {
    cherub_fs::blake3::hash(data).as_bytes().iter().map(|b| format!("{b:02x}")).collect()
}

fn fetch() -> Result<PathBuf> {
    let d = dir();
    if d.join("LICENSE").exists() {
        return Ok(d);
    }
    fs::create_dir_all(&d).map_err(|e| format!("{}: {e}", d.display()))?;
    let git = |args: &[&str]| {
        let mut c = Command::new("git");
        c.arg("-C").arg(&d).args(args);
        status(&mut c)
    };
    git(&["init", "--quiet"])?;
    git(&["fetch", "--quiet", "--depth=1", REPO, COMMIT])?;
    git(&["-c", "advice.detachedHead=false", "checkout", "--quiet", "FETCH_HEAD"])?;
    Ok(d)
}

/// A parsed monospace BDF font.
#[derive(Debug, PartialEq, Eq)]
pub struct Bdf {
    /// Cell width.
    pub width: u32,
    /// Cell height.
    pub height: u32,
    /// Glyph rows (`row_bytes` each, MSB = leftmost pixel) by codepoint.
    pub glyphs: BTreeMap<u32, Vec<u8>>,
}

/// Parse a BDF whose glyphs all fill the font bounding box (Spleen's do).
pub fn parse_bdf(text: &str) -> Result<Bdf> {
    let mut lines = text.lines().map(str::trim);
    let mut cell = None;
    let mut glyphs = BTreeMap::new();
    let nums = |rest: &str| -> Vec<i64> { rest.split_whitespace().filter_map(|t| t.parse().ok()).collect() };
    while let Some(l) = lines.next() {
        if let Some(rest) = l.strip_prefix("FONTBOUNDINGBOX ") {
            cell = Some(nums(rest));
        }
        if !l.starts_with("STARTCHAR") {
            continue;
        }
        let bbox = cell.clone().ok_or("bdf: glyph before FONTBOUNDINGBOX")?;
        let (mut code, mut bbx) = (None, None);
        let mut rows = Vec::new();
        for l in lines.by_ref() {
            if let Some(rest) = l.strip_prefix("ENCODING ") {
                code = nums(rest).first().copied();
            } else if let Some(rest) = l.strip_prefix("BBX ") {
                bbx = Some(nums(rest));
            } else if l == "BITMAP" {
                for row in lines.by_ref() {
                    if row == "ENDCHAR" {
                        break;
                    }
                    let bytes = (0..row.len() / 2)
                        .map(|i| u8::from_str_radix(&row[2 * i..2 * i + 2], 16))
                        .collect::<std::result::Result<Vec<u8>, _>>()
                        .map_err(|e| format!("bdf: bad bitmap row {row:?}: {e}"))?;
                    rows.push(bytes);
                }
                break;
            }
        }
        let code = code.ok_or("bdf: glyph without ENCODING")?;
        if bbx.as_deref() != Some(&bbox[..]) {
            return Err(format!("bdf: glyph {code} has BBX {bbx:?}, not the cell {bbox:?}"));
        }
        let (w, h) = (bbox[0] as u32, bbox[1] as u32);
        let row_bytes = w.div_ceil(8) as usize;
        if rows.len() != h as usize || rows.iter().any(|r| r.len() != row_bytes) {
            return Err(format!("bdf: glyph {code}: {} rows, expected {h} of {row_bytes} bytes", rows.len()));
        }
        if code >= 0 {
            glyphs.insert(code as u32, rows.concat());
        }
    }
    let bbox = cell.ok_or("bdf: no FONTBOUNDINGBOX")?;
    Ok(Bdf { width: bbox[0] as u32, height: bbox[1] as u32, glyphs })
}

/// `(first, last, index of first)` runs of consecutive codepoints.
pub fn ranges(codes: impl IntoIterator<Item = u32>) -> Vec<(u32, u32, u32)> {
    let mut out: Vec<(u32, u32, u32)> = Vec::new();
    for (i, c) in codes.into_iter().enumerate() {
        match out.last_mut() {
            Some(r) if r.1 + 1 == c => r.1 = c,
            _ => out.push((c, c, i as u32)),
        }
    }
    out
}

fn source(size: &str, bdf: &Bdf, bdf_digest: &str) -> String {
    let ident = format!("SPLEEN_{}", size.to_uppercase());
    let file = format!("spleen_{size}");
    let mut s = format!(
        "// SPDX-License-Identifier: BSD-2-Clause\n\
         // Spleen {size} {VERSION}: Copyright (c) 2018-2026, Frederic Cambus\n\
         // (crates/sovereign-gfx/LICENSE-SPLEEN). Generated by `cargo xtask fonts`\n\
         // from spleen-{size}.bdf at fcambus/spleen {COMMIT}\n\
         // (BLAKE3 {bdf_digest}). Do not edit.\n\n\
         use super::Font;\n\n\
         /// Spleen {size}.\n\
         pub static {ident}: Font = Font {{\n    \
         name: \"Spleen {size}\",\n    \
         width: {},\n    \
         height: {},\n    \
         ranges: &[\n",
        bdf.width, bdf.height
    );
    for (first, last, index) in ranges(bdf.glyphs.keys().copied()) {
        s.push_str(&format!("        ({first:#06x}, {last:#06x}, {index}),\n"));
    }
    s.push_str(&format!("    ],\n    bitmaps: include_bytes!(\"{file}.bin\"),\n}};\n"));
    s
}

/// Spleen's licence as `generate` committed it
/// (`crates/sovereign-gfx/LICENSE-SPLEEN`), checked against the pinned
/// BLAKE3. Images carry it as `/usr/share/licenses/spleen/LICENSE`.
pub fn licence() -> Result<Vec<u8>> {
    let path = root().join("crates").join("sovereign-gfx").join("LICENSE-SPLEEN");
    let data = fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let got = digest(&data);
    if got != LICENSE_BLAKE3 {
        return Err(format!("{}: BLAKE3 {got} is not the pinned Spleen licence's {LICENSE_BLAKE3}", path.display()));
    }
    Ok(data)
}

/// Fetch the pinned Spleen and regenerate the baked fonts.
pub fn generate() -> Result {
    let src = fetch()?;
    let license = fs::read(src.join("LICENSE")).map_err(|e| format!("Spleen LICENSE: {e}"))?;
    let mut problems = Vec::new();
    if digest(&license) != LICENSE_BLAKE3 {
        problems.push(format!("LICENSE: BLAKE3 {}", digest(&license)));
    }
    let mut baked = Vec::new();
    for (size, want) in SOURCES {
        let path = src.join(format!("spleen-{size}.bdf"));
        let data = fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        let got = digest(&data);
        if got != *want {
            problems.push(format!("spleen-{size}.bdf: BLAKE3 {got}"));
        }
        baked.push((size, data, got));
    }
    if !problems.is_empty() {
        return Err(format!(
            "Spleen at {COMMIT} does not match the pinned digests:\n  {}\n(delete target/spleen to refetch)",
            problems.join("\n  ")
        ));
    }
    let out = out_dir();
    fs::create_dir_all(&out).map_err(|e| format!("{}: {e}", out.display()))?;
    for (size, data, got) in baked {
        let bdf = parse_bdf(&String::from_utf8_lossy(&data))?;
        let bitmaps: Vec<u8> = bdf.glyphs.values().flatten().copied().collect();
        let base = out.join(format!("spleen_{size}"));
        fs::write(base.with_extension("bin"), &bitmaps).map_err(|e| e.to_string())?;
        fs::write(base.with_extension("rs"), source(size, &bdf, &got)).map_err(|e| e.to_string())?;
        println!(
            "xtask: fonts  spleen-{size}: {} glyphs, {} bytes -> {}.{{rs,bin}}",
            bdf.glyphs.len(),
            bitmaps.len(),
            base.display()
        );
    }
    let lic = root().join("crates").join("sovereign-gfx").join("LICENSE-SPLEEN");
    fs::write(&lic, &license).map_err(|e| format!("{}: {e}", lic.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const TINY: &str = "STARTFONT 2.1\nFONTBOUNDINGBOX 8 2 0 0\nCHARS 2\n\
        STARTCHAR A\nENCODING 65\nBBX 8 2 0 0\nBITMAP\n7C\nC6\nENDCHAR\n\
        STARTCHAR B\nENCODING 66\nBBX 8 2 0 0\nBITMAP\nFF\n01\nENDCHAR\nENDFONT\n";

    #[test]
    fn parses_cells() {
        let f = parse_bdf(TINY).expect("parse");
        assert_eq!((f.width, f.height), (8, 2));
        assert_eq!(f.glyphs[&65], vec![0x7c, 0xc6]);
        assert_eq!(f.glyphs[&66], vec![0xff, 0x01]);
        assert!(parse_bdf(&TINY.replace("BBX 8 2 0 0\nBITMAP\nFF", "BBX 7 2 0 0\nBITMAP\nFF")).is_err());
    }

    #[test]
    fn range_runs() {
        assert_eq!(ranges([32, 33, 34, 160, 161, 9472]), vec![(32, 34, 0), (160, 161, 3), (9472, 9472, 5)]);
    }
}
