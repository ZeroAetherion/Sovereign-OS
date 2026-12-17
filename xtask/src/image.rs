// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: GPL-2.0-only
//! The read-only Limine UEFI USB image.
//!
//! A raw GPT disk *file* with one FAT32 EFI System Partition:
//! `/EFI/BOOT/BOOTX64.EFI` (Limine), `/boot/limine/limine.conf`,
//! `/boot/aetherion-kernel` and `/boot/rootfs.img`, the AetherionFS root volume
//! that Limine loads as a module (`module_path:`). With no AetherionFS volume
//! on any NVMe drive, Aetherion v3.1.1 copies the module into RAM and mounts
//! the copy as the root: writable, volatile, and the module bytes are never
//! written. Nothing on the stick is written at run time, except with
//! `--logs` (or `--dev-probe`): then Aetherion v4.1 overwrites the record
//! files of its `SOVLOGS` partition in place ([`crate::devprobe`]), and
//! with `--data`: then Aetherion v4.2 writes inside its `SOVDATA` partition,
//! the encrypted `/data` volume ([`crate::datavol`]); nothing else. QEMU
//! attaches a release image `readonly=on`.
//!
//! Disk safety (guardrail 4): this module only ever creates a regular file.
//! It refuses device nodes, `/dev`, `/proc`, `/sys`, and any path on a
//! Windows-host filesystem (WSL `drvfs`/`9p`, e.g. `/mnt/c`). It never runs
//! `dd`, `mount`, `losetup` or anything that opens a disk; flashing a stick
//! is left to the user (Rufus "DD image" mode, or `dd`).

use std::fs;
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::path::{Path, PathBuf};

use crate::{Result, esp, limine, out_dir, root};

/// Default file name under `target/sovereign`.
pub const DEFAULT_NAME: &str = "sovereign-usb.img";
/// Where the root volume goes on the ESP (Limine `module_path: boot():/boot/rootfs.img`).
pub const ROOTFS_MODULE: &str = "boot/rootfs.img";
/// Minimum image size; grows in 64 MiB steps if needed.
const MIN_MIB: u64 = 64;

/// Filesystem types that are the Windows host's disks under WSL.
const HOST_FS: &[&str] = &["drvfs", "9p", "v9fs", "virtiofs"];

/// The mount (point, fstype) holding `path`, from `/proc/mounts` text.
fn mount_of<'a>(mounts: &'a str, path: &Path) -> Option<(&'a str, &'a str)> {
    mounts
        .lines()
        .filter_map(|l| {
            let mut f = l.split_whitespace();
            let (_, point, fstype) = (f.next()?, f.next()?, f.next()?);
            Some((point, fstype))
        })
        .filter(|(point, _)| path.starts_with(point))
        .max_by_key(|(point, _)| point.len())
}

/// Refuse anything but a regular file on a Linux filesystem.
/// `mounts`: `/proc/mounts` text. `force`: allow replacing an existing file
/// outside `target/`.
pub fn check_output(path: &Path, mounts: &str, target_dir: &Path, force: bool) -> Result<PathBuf> {
    let name = path.file_name().ok_or_else(|| format!("{}: not a file path", path.display()))?;
    let parent = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
        _ => PathBuf::from("."),
    };
    let parent = fs::canonicalize(&parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    let full = parent.join(name);
    for bad in ["/dev", "/proc", "/sys", "/run/udev"] {
        if full.starts_with(bad) {
            return Err(format!("refusing to write {}: images go to regular files only", full.display()));
        }
    }
    let mut comps = full.components().skip(1);
    if comps.next().is_some_and(|c| c.as_os_str() == "mnt") && comps.next().is_some_and(|c| c.as_os_str().len() == 1) {
        return Err(format!("refusing to write {}: /mnt/<drive> is a Windows host disk", full.display()));
    }
    if let Some((point, fstype)) = mount_of(mounts, &full)
        && HOST_FS.contains(&fstype)
    {
        return Err(format!("refusing to write {}: {point} is a host filesystem ({fstype})", full.display()));
    }
    match fs::symlink_metadata(&full) {
        Ok(m) => {
            let ft = m.file_type();
            if ft.is_block_device() || ft.is_char_device() {
                return Err(format!("refusing to write {}: it is a device", full.display()));
            }
            if !ft.is_file() {
                return Err(format!("refusing to replace {}: not a regular file", full.display()));
            }
            if !full.starts_with(target_dir) && !force {
                return Err(format!("{} exists outside target/; pass --force to replace it", full.display()));
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(format!("{}: {e}", full.display())),
    }
    Ok(full)
}

/// Check that `conf` (boot/limine.conf) boots the kernel with the root
/// volume module, inside one entry.
pub fn check_conf(conf: &str) -> Result {
    let kernel = "path: boot():/boot/aetherion-kernel";
    let module = format!("module_path: boot():/{ROOTFS_MODULE}");
    let mut in_entry_with_kernel = false;
    for line in conf.lines().map(str::trim) {
        if line.starts_with('/') {
            in_entry_with_kernel = false;
        } else if line == kernel {
            in_entry_with_kernel = true;
        } else if line == module && in_entry_with_kernel {
            return Ok(());
        }
    }
    Err(format!("boot/limine.conf: the entry with `{kernel}` must also have `{module}` (the RAM root)"))
}

/// The image's digest, hex.
pub fn blake3_hex(bytes: &[u8]) -> String {
    cherub_fs::blake3::hash(bytes).as_bytes().iter().map(|b| format!("{b:02x}")).collect()
}

/// Assemble the image for `kernel` + `rootfs` and write it to `out`
/// (read-only file). Returns the output path.
/// With `logs` (`--logs`, `--dev-probe`), the disk also gets the
/// `SOVLOGS` partition after the ESP ([`crate::devprobe::log_spec`]); with
/// `data` (`--data`), the `SOVDATA` partition after those, holding that
/// volume byte for byte.
pub fn write(
    kernel: &Path,
    rootfs: &Path,
    out: &Path,
    force: bool,
    logs: Option<&esp::LogSpec>,
    data: Option<&[u8]>,
) -> Result<PathBuf> {
    let read = |p: &Path| fs::read(p).map_err(|e| format!("{}: {e}", p.display()));
    let mounts = fs::read_to_string("/proc/mounts").unwrap_or_default();
    let target_dir = fs::canonicalize(root().join("target")).unwrap_or_else(|_| root().join("target"));
    if let Some(p) = out.parent()
        && out.starts_with(out_dir())
    {
        fs::create_dir_all(p).map_err(|e| format!("{}: {e}", p.display()))?;
    }
    let out = check_output(out, &mounts, &target_dir, force)?;
    let conf = read(&root().join("boot").join("limine.conf"))?;
    check_conf(&String::from_utf8_lossy(&conf))?;
    let files = [
        ("EFI/BOOT/BOOTX64.EFI", limine::bootx64()?),
        ("boot/limine/limine.conf", conf),
        ("boot/aetherion-kernel", read(kernel)?),
        (ROOTFS_MODULE, read(rootfs)?),
    ];
    let bytes = esp::build_image_with(&files, MIN_MIB, logs, data)?;
    // Write a temporary file next to it, then rename: never a partial image.
    let tmp = out.with_extension("img.partial");
    let _ = fs::remove_file(&tmp);
    fs::write(&tmp, &bytes).map_err(|e| format!("{}: {e}", tmp.display()))?;
    fs::set_permissions(&tmp, fs::Permissions::from_mode(0o444)).map_err(|e| e.to_string())?;
    if out.exists() {
        fs::remove_file(&out).map_err(|e| format!("{}: {e}", out.display()))?;
    }
    fs::rename(&tmp, &out).map_err(|e| format!("{}: {e}", out.display()))?;
    println!(
        "xtask: image  {} ({} MiB, GPT + FAT32 ESP{}{}, UEFI only, root volume /{ROOTFS_MODULE}, read-only file)\n\
         \x20             BLAKE3 {}",
        out.display(),
        bytes.len() >> 20,
        logs.map_or_else(String::new, |l| format!(
            " + FAT32 SOVLOGS ({} MiB, {} record files of {} KiB)",
            l.mib,
            l.files.len(),
            l.files.first().map_or(0, |f| f.1 / 1024)
        )),
        data.map_or_else(String::new, |d| format!(" + SOVDATA ({} MiB AetherionFS, encrypted)", d.len() >> 20)),
        blake3_hex(&bytes)
    );
    Ok(out)
}

/// How to put the image on a stick (done by the user, never by xtask);
/// `logs`: the image has a `SOVLOGS` partition, `data` a `SOVDATA` one.
pub fn print_flash_instructions(out: &Path, logs: bool, data: bool) {
    let shown = fs::canonicalize(out).unwrap_or_else(|_| out.to_path_buf());
    let mut written = match (logs, data) {
        (false, false) => {
            "the stick and any NVMe drive without AetherionFS (e.g. Windows) are never written.".to_string()
        }
        _ => "the NVMe drives are never written, and on the stick only".to_string(),
    };
    if logs {
        written += " the record files RECORD00.LOG..RECORD07.LOG of\n\
                    its SOVLOGS partition are (in place; mount SOVLOGS on Windows, copy them, then\n\
                    `cargo xtask flight-logs DIR` unpacks them; the image file itself works too)";
    }
    if data {
        written += if logs { "\nand" } else { "" };
        written += " the SOVDATA partition: /data, encrypted at rest; PID 1 asks for its passphrase\n\
                    on the console at every boot (Enter alone leaves it locked)";
    }
    if logs || data {
        written.push('.');
    }
    println!(
        "\nTo boot it on real hardware (Secure Boot off, IOMMU/AMD-Vi on, a USB keyboard):\n\
         \x20 Windows: Rufus -> select the stick -> \"DD Image\" mode -> open\n\
         \x20          \\\\wsl.localhost\\<distro>{}\n\
         \x20 Linux:   sudo dd if={} of=/dev/<the USB stick> bs=4M conv=fsync   (double-check the device!)\n\
         The root volume runs from RAM (volatile: /tmp and /var start empty at every boot); {written}",
        shown.display().to_string().replace('/', "\\"),
        shown.display()
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    const MOUNTS: &str = "\
/dev/sdc / ext4 rw 0 0
none /mnt/wsl tmpfs rw 0 0
C:\\134 /mnt/c 9p rw 0 0
D:\\134 /media/win drvfs rw 0 0
proc /proc proc rw 0 0
";

    #[test]
    fn refuses_devices_and_host_disks() {
        let t = Path::new("/nonexistent-target");
        assert!(check_output(Path::new("/dev/sda"), MOUNTS, t, true).is_err());
        assert!(check_output(Path::new("/dev/null"), MOUNTS, t, true).is_err());
        assert!(check_output(Path::new("/proc/x.img"), MOUNTS, t, true).is_err());
        assert_eq!(mount_of(MOUNTS, Path::new("/media/win/a/b.img")), Some(("/media/win", "drvfs")));
        assert_eq!(mount_of(MOUNTS, Path::new("/home/u/x.img")), Some(("/", "ext4")));
        assert_eq!(mount_of(MOUNTS, Path::new("/mnt/c/Users/x.img")), Some(("/mnt/c", "9p")));
        if Path::new("/mnt/c").is_dir() {
            assert!(check_output(Path::new("/mnt/c/sovereign.img"), MOUNTS, t, true).is_err());
        }
    }

    #[test]
    fn limine_conf_ships_the_root_module() {
        let conf = fs::read_to_string(root().join("boot").join("limine.conf")).expect("boot/limine.conf");
        assert_eq!(check_conf(&conf), Ok(()));
        let no_module = "/A\n    protocol: limine\n    path: boot():/boot/aetherion-kernel\n";
        assert!(check_conf(no_module).is_err());
        let other_entry = "/A\n    path: boot():/boot/aetherion-kernel\n/B\n    module_path: boot():/boot/rootfs.img\n";
        assert!(check_conf(other_entry).is_err());
    }

    #[test]
    fn regular_files_only() {
        let dir = std::env::temp_dir().join(format!("xtask-image-{}", std::process::id()));
        fs::create_dir_all(&dir).expect("temp dir");
        let dir = fs::canonicalize(&dir).expect("canonical");
        let mounts = "/dev/sdc / ext4 rw 0 0\n";
        // New file: fine.
        assert_eq!(check_output(&dir.join("a.img"), mounts, &dir, false), Ok(dir.join("a.img")));
        // Existing file outside target: needs --force.
        fs::write(dir.join("b.img"), b"x").expect("write");
        let elsewhere = Path::new("/nonexistent-target");
        assert!(check_output(&dir.join("b.img"), mounts, elsewhere, false).is_err());
        assert!(check_output(&dir.join("b.img"), mounts, elsewhere, true).is_ok());
        assert!(check_output(&dir.join("b.img"), mounts, &dir, false).is_ok());
        // A directory is not replaced.
        fs::create_dir_all(dir.join("c.img")).expect("dir");
        assert!(check_output(&dir.join("c.img"), mounts, &dir, true).is_err());
        let _ = fs::remove_dir_all(&dir);
    }
}
