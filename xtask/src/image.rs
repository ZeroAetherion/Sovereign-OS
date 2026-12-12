// SPDX-License-Identifier: GPL-2.0-only
//! The read-only Limine UEFI USB image.
//!
//! A raw GPT disk *file* with one FAT32 EFI System Partition:
//! `/EFI/BOOT/BOOTX64.EFI` (Limine), `/boot/limine/limine.conf`,
//! `/boot/popcorn-kernel`. Nothing on the image is ever written at run
//! time (Popcorn v3.1.0 cannot even read USB storage), and QEMU attaches it
//! `readonly=on`.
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

/// Assemble the image for `kernel` and write it to `out` (read-only file).
pub fn write(kernel: &Path, out: &Path, force: bool) -> Result {
    let read = |p: &Path| fs::read(p).map_err(|e| format!("{}: {e}", p.display()));
    let mounts = fs::read_to_string("/proc/mounts").unwrap_or_default();
    let target_dir = fs::canonicalize(root().join("target")).unwrap_or_else(|_| root().join("target"));
    if let Some(p) = out.parent()
        && out.starts_with(out_dir())
    {
        fs::create_dir_all(p).map_err(|e| format!("{}: {e}", p.display()))?;
    }
    let out = check_output(out, &mounts, &target_dir, force)?;
    let files = [
        ("EFI/BOOT/BOOTX64.EFI", limine::bootx64()?),
        ("boot/limine/limine.conf", read(&root().join("boot").join("limine.conf"))?),
        ("boot/popcorn-kernel", read(kernel)?),
    ];
    let bytes = esp::build_image(&files, MIN_MIB)?;
    // Write a temporary file next to it, then rename: never a partial image.
    let tmp = out.with_extension("img.partial");
    let _ = fs::remove_file(&tmp);
    fs::write(&tmp, &bytes).map_err(|e| format!("{}: {e}", tmp.display()))?;
    fs::set_permissions(&tmp, fs::Permissions::from_mode(0o444)).map_err(|e| e.to_string())?;
    if out.exists() {
        fs::remove_file(&out).map_err(|e| format!("{}: {e}", out.display()))?;
    }
    fs::rename(&tmp, &out).map_err(|e| format!("{}: {e}", out.display()))?;
    let digest: String = popcorn_fs::blake3::hash(&bytes).as_bytes()[..8].iter().map(|b| format!("{b:02x}")).collect();
    println!(
        "xtask: image  {} ({} MiB, GPT + FAT32 ESP, UEFI only, read-only file, BLAKE3 {digest}...)",
        out.display(),
        bytes.len() >> 20
    );
    Ok(())
}

/// How to put the image on a stick (done by the user, never by xtask).
pub fn print_flash_instructions(out: &Path) {
    let shown = fs::canonicalize(out).unwrap_or_else(|_| out.to_path_buf());
    println!(
        "\nTo boot it on real hardware (Secure Boot off, IOMMU/AMD-Vi on, USB keyboard on a rear root port):\n\
         \x20 Windows: Rufus -> select the stick -> \"DD Image\" mode -> open\n\
         \x20          \\\\wsl.localhost\\<distro>{}\n\
         \x20 Linux:   sudo dd if={} of=/dev/<the USB stick> bs=4M conv=fsync   (double-check the device!)\n\
         Note: Popcorn v3.1.0 cannot read the root volume from USB yet (see docs/popcorn-upstream-issues.md),\n\
         so on bare metal it boots to the hardware inventory without /sbin/init until Popcorn v3.1.1.",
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
