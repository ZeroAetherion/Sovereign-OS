// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: GPL-2.0-only
//! `--compat-dev DIR`: a local development image for Phase 5's
//! `virtue-compat` measurements (Step 0's guest run, then the vendor run on
//! QEMU). Never a release, never CI, never `usb-image`.
//!
//! `cargo xtask qemu --compat-dev DIR` adds what the user put in `DIR`:
//! - `DIR/ld-musl-x86_64.so.1` (musl's `libc.so`, required) as
//!   `/lib/ld-musl-x86_64.so.1` and again as `/lib/libc.musl-x86_64.so.1`.
//!   Both are regular copies, because AetherionFS has no links (PUI-34). The
//!   second name is also how the vendor's installer recognises musl.
//! - every other regular file `DIR/NAME` as `/var/lib/virtue-compat/dev/NAME`
//!   (the vendor's `claude`, for example), installed by the user and never
//!   shipped or redistributed.
//!
//! The image is `target/sovereign/sovereign-usb-compat-dev.img`. It holds
//! third-party programs: keep it to yourself.

use std::path::Path;

use crate::Result;

/// The loader's file name in `DIR` and on the image.
pub const LOADER: &str = "ld-musl-x86_64.so.1";
/// Where the vendor's installer looks for musl.
pub const LIBC_ALIAS: &str = "libc.musl-x86_64.so.1";
/// Where every other file of `DIR` goes.
pub const DEV_DIR: &str = "/var/lib/virtue-compat/dev";
/// The image's file name under `target/sovereign/`.
pub const IMAGE_NAME: &str = "sovereign-usb-compat-dev.img";
/// Files larger than this are refused (the personality runs programs up to
/// 1 GiB; the root volume is copied into RAM).
const MAX_FILE: u64 = 1 << 30;

/// The root-volume files for `dir`: `(absolute path, contents)`.
pub fn root_files(dir: &Path) -> Result<Vec<(String, Vec<u8>)>> {
    let entries = std::fs::read_dir(dir).map_err(|e| format!("--compat-dev {}: {e}", dir.display()))?;
    let mut names = Vec::new();
    for e in entries {
        let e = e.map_err(|e| format!("--compat-dev {}: {e}", dir.display()))?;
        let kind = e.file_type().map_err(|e| e.to_string())?;
        let name = e.file_name().into_string().map_err(|n| format!("--compat-dev: {n:?} is not UTF-8"))?;
        if !kind.is_file() {
            return Err(format!("--compat-dev: {name} is not a regular file (no links, no directories)"));
        }
        if name.starts_with('.') || name.contains('/') {
            return Err(format!("--compat-dev: refusing the file name {name:?}"));
        }
        names.push(name);
    }
    names.sort();
    if !names.iter().any(|n| n == LOADER) {
        return Err(format!("--compat-dev: {} has no {LOADER} (musl's libc.so)", dir.display()));
    }
    let mut files = Vec::new();
    for name in names {
        let path = dir.join(&name);
        let size = std::fs::metadata(&path).map_err(|e| format!("{}: {e}", path.display()))?.len();
        if size > MAX_FILE {
            return Err(format!("--compat-dev: {name} is {size} bytes (at most {MAX_FILE})"));
        }
        let data = std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        println!("xtask: compat-dev  {name} ({size} bytes, sha256 {})", &crate::browser::sha256(&data)[..16]);
        if name == LOADER {
            files.push((format!("/lib/{LOADER}"), data.clone()));
            files.push((format!("/lib/{LIBC_ALIAS}"), data));
        } else {
            files.push((format!("{DEV_DIR}/{name}"), data));
        }
    }
    Ok(files)
}

#[cfg(test)]
mod tests {
    use super::*;

    type R = std::result::Result<(), Box<dyn std::error::Error>>;

    fn dir(tag: &str) -> std::io::Result<std::path::PathBuf> {
        let d = std::env::temp_dir().join(format!("xtask-compat-dev-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d)?;
        Ok(d)
    }

    #[test]
    fn loader_twice_and_programs_under_dev() -> R {
        let d = dir("ok")?;
        std::fs::write(d.join(LOADER), b"ld")?;
        std::fs::write(d.join("claude"), b"elf")?;
        let f = root_files(&d)?;
        let paths: Vec<_> = f.iter().map(|(p, _)| p.as_str()).collect();
        assert_eq!(
            paths,
            ["/var/lib/virtue-compat/dev/claude", "/lib/ld-musl-x86_64.so.1", "/lib/libc.musl-x86_64.so.1"]
        );
        assert!(f.iter().filter(|(p, _)| p.starts_with("/lib/")).all(|(_, d)| d == b"ld"));
        let _ = std::fs::remove_dir_all(&d);
        Ok(())
    }

    #[test]
    fn refuses_a_dir_without_the_loader_or_with_a_subdirectory() -> R {
        let d = dir("bad")?;
        std::fs::write(d.join("claude"), b"elf")?;
        assert!(root_files(&d).is_err_and(|e| e.contains("no ld-musl")));
        std::fs::write(d.join(LOADER), b"ld")?;
        std::fs::create_dir(d.join("sub"))?;
        assert!(root_files(&d).is_err_and(|e| e.contains("not a regular file")));
        let _ = std::fs::remove_dir_all(&d);
        Ok(())
    }
}
