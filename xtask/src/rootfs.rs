// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: GPL-2.0-only
//! The AetherionFS root volume, written on the host with Aetherion's own
//! `cherub-fs` (the same copy-on-write tree the kernel mounts from NVMe
//! namespace 1).
//!
//! Layout:
//! * `/sbin/init`          dominion-init
//! * `/bin/sovereign-sh`   the shell; `/bin/sh` is the same bytes
//!   (AetherionFS deduplicates the extents)
//! * `/bin/sovereign-compositor`  the desktop session
//! * `/bin/sovereign-shell`  the desktop shell (the compositor's first client)
//! * `/bin/sovereign-terminal`, `/bin/sovereign-monitor`  the Terminal and
//!   Monitor apps (clients the desktop shell starts)
//! * `/bin/gabriel-net-angel`  Gabriel's network Angel (init keeps it running,
//!   `/etc/angels/gabriel-net.angel`; a raw lane of `/dev/aetherion-net`,
//!   offline without a NIC)
//! * `/bin/nettest`        drives the net angel on the running system (smoke test)
//! * `/bin/uriel-index-angel`  Uriel's file index Angel
//!   (`/etc/angels/uriel-index.angel`)
//! * `/bin/angelctl`       the Nine-Choir Kingdom: `choir`, `list`, `status`, `inspect`
//! * `/bin/baremetal-probe`  the bare-metal probe's report (read-only)
//! * `/bin/sovereign-ai`    the assistant behind the Quick Box (the desktop
//!   session runs it)
//! * `/bin/sovereign-files`, `/bin/fstest`  the file manager and its test tool
//! * `/bin/drmtest`        display and input bring-up tool
//! * `/bin/wiretest`       checks the kernel's memfd seals and descriptor
//!   passing the way the compositor relies on them
//! * `/bin/virtue-compat`, `/bin/claude`, `/usr/lib/virtue-compat/bin/xdg-open`
//!   the Virtues' launcher for foreign Linux programs, the `claude` front and
//!   the open-URL helper (the vendor's programs are never shipped)
//! * the `virtue-compat` tree (`compat::tree`): musl's `libc.so` as
//!   `/lib/ld-musl-x86_64.so.1` (`/lib/libc.musl-x86_64.so.1` a symbolic
//!   link to it), brush as `/usr/lib/virtue-compat/bin/bash`, the uutils in
//!   the same directory (coreutils' multicall binary once, its other names
//!   symbolic links to it), `/etc/ssl/certs/ca-certificates.crt`
//! * `/usr/share/licenses/{sovereign-os,aetherion,limine,spleen,rust,virtue-compat}/`
//!   the licence texts of what the image contains (`licence::image_files`)
//! * everything under the repository's `rootfs/` (except `README.md`)
//! * empty `/root`, `/tmp`, `/var`, `/var/log`, `/run` (init's Angel record)

use std::fs::{self, File};
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};

use cherub_fs::{AetherionFs, BLOCK_SIZE, BlockDevice, IoError};

use crate::user::Binaries;
use crate::{Result, root};

/// Smallest volume size. AetherionFS needs room for copy-on-write commits.
pub const MIN_SIZE_MIB: u64 = 64;
/// Free space kept on the volume beyond its files (the root is writable:
/// the assistant's state, the user's files, snapshots).
pub const FREE_MIB: u64 = 64;

/// The volume size for files of `bytes` in all (identical contents counted
/// once: the volume deduplicates extents): the files with an eighth
/// more for metadata and block rounding, plus [`FREE_MIB`], rounded up to
/// 16 MiB, at least [`MIN_SIZE_MIB`]. Deterministic for the same files.
pub fn size_mib(bytes: u64) -> u64 {
    let need = (bytes + bytes / 8).div_ceil(1 << 20) + FREE_MIB;
    need.div_ceil(16).saturating_mul(16).max(MIN_SIZE_MIB)
}

const DIRS: &[&str] = &["/bin", "/sbin", "/etc", "/root", "/tmp", "/var", "/var/log", "/run"];

/// A raw image file as an AetherionFS block device.
struct FileDisk {
    file: File,
    blocks: u64,
}

fn io_err(e: std::io::Error) -> IoError {
    IoError::Device(e.raw_os_error().unwrap_or(0x1_0000) as u32)
}

impl FileDisk {
    fn offset(&self, start: u64, len: usize) -> std::result::Result<u64, IoError> {
        let n = (len / BLOCK_SIZE) as u64;
        if len == 0 || !len.is_multiple_of(BLOCK_SIZE) || start.checked_add(n).is_none_or(|e| e > self.blocks) {
            return Err(IoError::OutOfRange);
        }
        Ok(start * BLOCK_SIZE as u64)
    }
}

impl BlockDevice for FileDisk {
    fn block_count(&self) -> u64 {
        self.blocks
    }

    fn read_blocks(&mut self, start: u64, buf: &mut [u8]) -> std::result::Result<(), IoError> {
        let at = self.offset(start, buf.len())?;
        self.file.read_exact_at(buf, at).map_err(io_err)
    }

    fn write_blocks(&mut self, start: u64, data: &[u8]) -> std::result::Result<(), IoError> {
        let at = self.offset(start, data.len())?;
        self.file.write_all_at(data, at).map_err(io_err)
    }

    fn flush(&mut self) -> std::result::Result<(), IoError> {
        self.file.sync_data().map_err(io_err)
    }
}

/// Sovereign OS's release, as `/etc/os-release` and the console banner
/// (`/etc/motd`) name it. Change it here when a phase moves on: both files
/// are written from it, beside the kernel's version, which comes from the
/// pinned submodule (`kernel::version`), so neither can go stale.
pub const OS_VERSION: &str = "0.5.0";
/// The phase the release belongs to (see `OS_VERSION`).
pub const OS_PHASE: &str = "Phase 5";

/// `"0.5.0 (Phase 5)"`.
pub fn os_release_name() -> String {
    format!("{OS_VERSION} ({OS_PHASE})")
}

/// `/etc/os-release` and `/etc/motd`, written from `OS_VERSION`, `OS_PHASE`
/// and the pinned kernel's version.
pub fn release_files() -> Vec<(String, Vec<u8>)> {
    let name = os_release_name();
    let os_release = format!(
        "NAME=\"Sovereign OS\"\nID=sovereign\nVERSION_ID={OS_VERSION}\nVERSION=\"{name}\"\n\
         PRETTY_NAME=\"Sovereign OS {name}\"\nHOME_URL=\"https://github.com/ZeroAetherion/Sovereign-OS\"\n"
    );
    let motd = format!(
        "\n  Sovereign OS {name}\n  Aetherion {} framekernel, pure Rust user space (dominion-init, sovereign-sh)\n\n",
        crate::kernel::version()
    );
    vec![("/etc/os-release".into(), os_release.into_bytes()), ("/etc/motd".into(), motd.into_bytes())]
}

/// Files from the repository's `rootfs/` directory: `(volume path, contents)`.
fn static_files() -> Result<Vec<(String, Vec<u8>)>> {
    fn walk(dir: &Path, base: &Path, out: &mut Vec<(String, Vec<u8>)>) -> Result {
        let mut entries: Vec<PathBuf> = fs::read_dir(dir)
            .map_err(|e| format!("{}: {e}", dir.display()))?
            .filter_map(|e| e.ok().map(|e| e.path()))
            .collect();
        entries.sort();
        for p in entries {
            if p.is_dir() {
                walk(&p, base, out)?;
            } else if p.is_file() {
                let rel = p.strip_prefix(base).map_err(|e| e.to_string())?;
                if rel == Path::new("README.md") {
                    continue;
                }
                let data = fs::read(&p).map_err(|e| format!("{}: {e}", p.display()))?;
                out.push((format!("/{}", rel.display()), data));
            }
        }
        Ok(())
    }
    let base = root().join("rootfs");
    let mut out = Vec::new();
    walk(&base, &base, &mut out)?;
    Ok(out)
}

/// Write a fresh root volume to `img`, with `extra` files (absolute path,
/// contents) besides the programs and `rootfs/`.
pub fn make(img: &Path, bins: &Binaries, extra: &[(String, Vec<u8>)]) -> Result {
    let read = |p: &Path| fs::read(p).map_err(|e| format!("{}: {e}", p.display()));
    let init = read(&bins.init)?;
    let sh = read(&bins.sh)?;
    let mut files: Vec<(String, Vec<u8>)> = vec![
        ("/sbin/init".into(), init),
        ("/bin/sovereign-sh".into(), sh.clone()),
        ("/bin/sh".into(), sh),
        ("/bin/sovereign-compositor".into(), read(&bins.compositor)?),
        ("/bin/sovereign-shell".into(), read(&bins.shell)?),
        ("/bin/drmtest".into(), read(&bins.drmtest)?),
        ("/bin/wiretest".into(), read(&bins.wiretest)?),
        ("/bin/sovereign-terminal".into(), read(&bins.terminal)?),
        ("/bin/sovereign-monitor".into(), read(&bins.monitor)?),
        ("/bin/gabriel-net-angel".into(), read(&bins.net_angel)?),
        ("/bin/nettest".into(), read(&bins.nettest)?),
        ("/bin/sovereign-ai".into(), read(&bins.ai)?),
        ("/bin/uriel-index-angel".into(), read(&bins.index_angel)?),
        ("/bin/angelctl".into(), read(&bins.angelctl)?),
        ("/bin/baremetal-probe".into(), read(&bins.probe)?),
        ("/bin/sovereign-files".into(), read(&bins.files)?),
        ("/bin/fstest".into(), read(&bins.fstest)?),
        ("/bin/virtue-compat".into(), read(&bins.compat)?),
        ("/bin/claude".into(), read(&bins.claude)?),
        ("/bin/compat-probe".into(), read(&bins.compat_probe)?),
        // The only program the shell's `app.session.open_url` answers.
        (sovereign_bridge::session::OPEN_URL_CALLER.into(), read(&bins.xdg_open)?),
    ];
    files.extend(static_files()?);
    files.extend(release_files());
    files.extend(crate::licence::image_files()?);
    // The demo home the file manager opens (`/home/user`).
    for (rel, bytes) in sovereign_fs_ux::demo::all_files() {
        files.push((format!("{}/{rel}", sovereign_fs_ux::demo::HOME), bytes));
    }
    files.extend(extra.iter().cloned());
    let compat = crate::compat::tree()?;
    files.extend(compat.files.iter().cloned());
    // Symbolic links (coreutils' other names, musl's second name): each to
    // a file of the volume in its own directory, by file name.
    let mut links: Vec<(&str, &str)> = Vec::new();
    for (path, target) in &compat.links {
        let dir = path.rsplit_once('/').map_or("", |(d, _)| d);
        if target.is_empty() || target.contains('/') {
            return Err(format!("{path}: link target {target:?} is not a file name in its directory"));
        }
        let to = format!("{dir}/{target}");
        if !files.iter().any(|(p, _)| *p == to) {
            return Err(format!("{path}: a link to {to}, which is not a file of the volume"));
        }
        links.push((path.as_str(), target.as_str()));
    }
    let mut paths: Vec<&str> = files.iter().map(|(p, _)| p.as_str()).chain(links.iter().map(|&(p, _)| p)).collect();
    // Dev-only files reach an image only through `--dev-probe`, all together.
    crate::devprobe::check_root(&paths)?;
    paths.sort_unstable();
    if let Some(w) = paths.windows(2).find(|w| w[0] == w[1]) {
        return Err(format!("{}: two files of the root volume have this path", w[0]));
    }
    let all = || files.iter().map(|(p, d)| (p.as_str(), d.as_slice()));

    if let Some(parent) = img.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    }
    // A brand-new file every time (never an old image modified in place).
    let _ = fs::remove_file(img);
    let file = File::options()
        .read(true)
        .write(true)
        .create_new(true)
        .open(img)
        .map_err(|e| format!("{}: {e}", img.display()))?;
    let mut unique = std::collections::BTreeMap::new();
    for (_, d) in &files {
        unique.insert(*cherub_fs::blake3::hash(d).as_bytes(), d.len() as u64);
    }
    let size_mib = size_mib(unique.values().sum());
    file.set_len(size_mib << 20).map_err(|e| e.to_string())?;
    let mut disk = FileDisk { file, blocks: (size_mib << 20) / BLOCK_SIZE as u64 };

    // Deterministic volume UUID from the contents.
    let mut seed = b"sovereign-os rootfs\0".to_vec();
    for (p, d) in all() {
        seed.extend_from_slice(p.as_bytes());
        seed.extend_from_slice(cherub_fs::blake3::hash(d).as_bytes());
    }
    for &(p, target) in &links {
        seed.extend_from_slice(p.as_bytes());
        seed.extend_from_slice(b"\0->");
        seed.extend_from_slice(target.as_bytes());
    }
    let uuid: [u8; 16] =
        *cherub_fs::blake3::hash(&seed).as_bytes().first_chunk().ok_or("blake3 digest shorter than 16 bytes")?;

    AetherionFs::format(&mut disk, uuid).map_err(|e| format!("format: {e:?}"))?;
    // The MAC key only authenticates extended attributes; none are written.
    let mut fs = AetherionFs::mount(disk, [0; 32]).map_err(|e| format!("mount: {e:?}"))?;
    let fail = |what: &str, e: cherub_fs::FsError| format!("{what}: {e:?}");
    for d in DIRS {
        fs.mkdir(d).map_err(|e| fail(d, e))?;
    }
    for (path, data) in all() {
        // Parent directories of rootfs/ files (e.g. /etc/sovereign).
        let mut parent = String::new();
        for comp in path.trim_start_matches('/').split('/').collect::<Vec<_>>().split_last().map_or(&[][..], |(_, d)| d)
        {
            parent.push('/');
            parent.push_str(comp);
            if !DIRS.contains(&parent.as_str()) {
                let _ = fs.mkdir(&parent);
            }
        }
        fs.write_file(path, data).map_err(|e| fail(path, e))?;
    }
    for &(path, target) in &links {
        fs.symlink(path, target).map_err(|e| fail(path, e))?;
    }
    fs.commit().map_err(|e| fail("commit", e))?;
    let info = fs.info();
    let disk = fs.unmount().map_err(|e| fail("unmount", e))?;

    // Read it back through a fresh mount: every file must match.
    let mut fs = AetherionFs::mount(disk, [0; 32]).map_err(|e| format!("re-mount: {e:?}"))?;
    for (path, data) in all() {
        let back = fs.read_file(path).map_err(|e| fail(path, e))?;
        if back != data {
            return Err(format!("{path}: read back differs from what was written"));
        }
    }
    for &(path, target) in &links {
        if fs.readlink(path).map_err(|e| fail(path, e))? != target {
            return Err(format!("{path}: read back a link target other than {target}"));
        }
    }
    fs.unmount().map_err(|e| fail("unmount", e))?;

    println!(
        "xtask: rootfs {} ({size_mib} MiB AetherionFS, {} of {} blocks used, {} files and {} symbolic links verified)",
        img.display(),
        info.used_blocks,
        info.total_blocks,
        files.len(),
        links.len()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_banner_names_this_release_and_the_pinned_kernel() {
        let files = super::release_files();
        let get = |p: &str| {
            let (_, data) = files.iter().find(|(q, _)| q == p).expect("a generated file");
            String::from_utf8(data.clone()).expect("UTF-8")
        };
        let motd = get("/etc/motd");
        let kernel = crate::kernel::version();
        assert!(kernel.starts_with("v4.") && kernel != "v?", "{kernel}");
        assert!(motd.contains(&format!("Sovereign OS {}\n", super::os_release_name())), "{motd}");
        assert!(motd.contains(&format!("Aetherion {kernel} framekernel")), "{motd}");
        let os = get("/etc/os-release");
        assert!(os.contains(&format!("PRETTY_NAME=\"Sovereign OS {}\"\n", super::os_release_name())), "{os}");
        assert!(os.contains(&format!("VERSION_ID={}\n", super::OS_VERSION)), "{os}");
        // Written by xtask alone: a static copy under rootfs/ would go stale.
        for p in ["etc/motd", "etc/os-release"] {
            assert!(!crate::root().join("rootfs").join(p).exists(), "rootfs/{p} is generated");
        }
    }

    use super::*;

    #[test]
    fn volume_size() {
        assert_eq!(size_mib(0), MIN_SIZE_MIB);
        assert_eq!(size_mib(1 << 20), 80);
        // The browser's 112 MiB: 126 MiB with metadata + 64 free -> 192.
        assert_eq!(size_mib(112 << 20), 192);
        assert_eq!(size_mib(112 << 20) % 16, 0);
    }
}
