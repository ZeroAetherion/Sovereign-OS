// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! The vendor's release manifest (`<version>/manifest.json` beside each
//! `claude` release): the version and, per platform, the binary's name,
//! SHA-256 and size. A binary is installed only when it matches the
//! manifest's `linux-x64-musl` entry exactly.

use std::collections::BTreeMap;
use std::io::Read;

use serde::Deserialize;
use sha2::{Digest, Sha256};

/// The platform Sovereign OS runs (musl's loader is the tree's).
pub const PLATFORM: &str = "linux-x64-musl";
/// Largest manifest read.
pub const MAX_MANIFEST: usize = 64 << 10;
/// Largest binary installed (the 2.1.347 build is 290 MiB).
pub const MAX_BINARY: u64 = 1 << 30;

/// One platform's entry.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct Entry {
    /// File name (`claude`).
    pub binary: String,
    /// SHA-256, lowercase hex.
    pub checksum: String,
    /// Bytes.
    pub size: u64,
}

#[derive(Deserialize)]
struct Raw {
    version: String,
    platforms: BTreeMap<String, Entry>,
}

/// A release, checked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Release {
    /// Its version (`2.1.347`).
    pub version: String,
    /// The [`PLATFORM`] build.
    pub entry: Entry,
}

/// Parse a manifest for program `name`: its version must be a plain
/// version string (it names a directory) and its [`PLATFORM`] entry a
/// binary `name` with a SHA-256 and a size.
pub fn parse(json: &[u8], name: &str) -> Result<Release, String> {
    if json.len() > MAX_MANIFEST {
        return Err(format!("manifest over {MAX_MANIFEST} bytes"));
    }
    let raw: Raw = serde_json::from_slice(json).map_err(|e| format!("manifest: {e}"))?;
    let v = &raw.version;
    let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '+');
    if v.is_empty() || v.len() > 64 || !v.chars().all(plain) || v.starts_with('.') {
        return Err(format!("manifest: version {v:?} is not a plain version"));
    }
    let entry = raw.platforms.get(PLATFORM).ok_or_else(|| format!("manifest has no {PLATFORM} build"))?.clone();
    if entry.binary != name {
        return Err(format!("manifest's {PLATFORM} binary is {:?}, not {name:?}", entry.binary));
    }
    if entry.checksum.len() != 64 || !entry.checksum.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()) {
        return Err("manifest: checksum is not a lowercase SHA-256".into());
    }
    if entry.size == 0 || entry.size > MAX_BINARY {
        return Err(format!("manifest: size {} out of range", entry.size));
    }
    Ok(Release { version: raw.version, entry })
}

/// SHA-256 (lowercase hex) and length of everything `r` gives.
pub fn sha256(mut r: impl Read) -> std::io::Result<(String, u64)> {
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    let mut n = 0u64;
    loop {
        let got = r.read(&mut buf)?;
        if got == 0 {
            break;
        }
        h.update(&buf[..got]);
        n += got as u64;
        if n > MAX_BINARY {
            return Err(std::io::Error::other(format!("over {MAX_BINARY} bytes")));
        }
    }
    Ok((h.finalize().iter().map(|b| format!("{b:02x}")).collect(), n))
}

/// Whether a binary of `size` bytes with SHA-256 `checksum` is `release`'s.
pub fn verify(release: &Release, checksum: &str, size: u64) -> Result<(), String> {
    if size != release.entry.size {
        return Err(format!("{size} bytes, the manifest says {}", release.entry.size));
    }
    if !checksum.eq_ignore_ascii_case(&release.entry.checksum) {
        return Err(format!("SHA-256 {checksum}, the manifest says {}", release.entry.checksum));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const MANIFEST: &str = r#"{
        "version": "2.1.347",
        "manifestSignatureEnforcement": "flag",
        "commit": "e75e57a3b8cb34ede2e5d10fdf37139a7a05b283",
        "platforms": {
            "linux-x64": {"binary": "claude", "checksum": "4e4eea994ca6eb684ac161b897e1871aa286d900b57cd7a0a813c96cdc394fb9", "size": 313025280},
            "linux-x64-musl": {"binary": "claude", "checksum": "057f1f090033f2840b79e92b2807d01e02f2adaf585e7a99a6fc4b23b5d8a7af", "size": 303703176},
            "win32-x64": {"binary": "claude.exe", "checksum": "b5a0a64845ce97f00069a31c10278ac5eb66dab56f186e53cd33a12ff66ea7d6", "size": 315126432}
        },
        "sdkCompat": {"harnessSchema": 1}
    }"#;

    #[test]
    fn parses_the_musl_entry() {
        let r = parse(MANIFEST.as_bytes(), "claude").expect("parses");
        assert_eq!(r.version, "2.1.347");
        assert_eq!(r.entry.size, 303_703_176);
        assert!(verify(&r, &r.entry.checksum.to_uppercase(), 303_703_176).is_ok());
        assert!(verify(&r, &r.entry.checksum, 1).is_err());
        assert!(verify(&r, &"0".repeat(64), 303_703_176).is_err());
        assert!(parse(MANIFEST.as_bytes(), "gemini").is_err(), "another program");
    }

    #[test]
    fn refuses_odd_manifests() {
        for (from, to) in [
            ("2.1.347", "../../etc"),
            ("2.1.347", ""),
            ("2.1.347", ".hidden"),
            ("linux-x64-musl", "linux-x64-glibc"),
            ("057f1f090033f2840b79e92b2807d01e02f2adaf585e7a99a6fc4b23b5d8a7af", "057F1F"),
            ("303703176", "0"),
            ("303703176", "2000000000"),
        ] {
            let m = MANIFEST.replacen(from, to, 1);
            assert!(parse(m.as_bytes(), "claude").is_err(), "{from} -> {to}");
        }
        assert!(parse(b"not json", "claude").is_err());
        assert!(parse(&vec![b' '; MAX_MANIFEST + 1], "claude").is_err());
    }

    #[test]
    fn hashes_a_stream() {
        let (h, n) = sha256(&b"abc"[..]).expect("hash");
        assert_eq!(h, "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        assert_eq!(n, 3);
    }
}
