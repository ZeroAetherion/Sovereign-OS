// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: GPL-2.0-only
//! `--dev-probe`: the dev-only bare-metal flight recorder, never on a
//! release image.
//!
//! `cargo xtask usb-image --dev-probe` (and `cargo xtask qemu --dev-probe`)
//! adds to the root volume Raphael's flight recorder
//! (`/bin/raphael-flight-angel`, `sovereign_ai::flight`), its manifest
//! (`/etc/angels/raphael-flight.angel`, from `xtask/dev-probe/`, never
//! `rootfs/`) and the marker `/etc/sovereign/dev-probe`; `usb-image` also
//! gives the stick a second GPT partition, `SOVLOGS` (FAT32, Microsoft
//! basic data, so Windows mounts it), holding the record's files
//! preallocated at a fixed size.
//!
//! Release images stay clean: [`check_root`] refuses a root volume that
//! holds any dev file without the marker (or the marker without them), the
//! Choir guard refuses the recorder's manifest in `rootfs/`, `cargo xtask
//! ci` and `build` refuse `--dev-probe`, and a dev image has its own file
//! name ([`DEV_IMAGE_NAME`]).
//!
//! The recorder writes `boot-latest.{json,md}` and, beside them, the boot's
//! hardware-probe bundle `hw-probe-<UTC>-aetherion/` (Aetherion's
//! `aetherion-hw-probe/1`, the layout its Windows and Linux collectors
//! use). It writes them on the RAM root today: Aetherion does not let Ring 3
//! write USB storage, so SOVLOGS carries placeholders (the two record files
//! and [`PENDING_BUNDLE`]'s `MANIFEST.txt`) until it does (TODO(PUI-26)).
//! Nothing is ever sent off the machine.

use std::fs;
use std::path::Path;

use crate::esp::{self, SECTOR, crc32, guid_bytes};
use crate::{Result, root};

/// The dev image's default file name (a release image is `sovereign-usb.img`).
pub const DEV_IMAGE_NAME: &str = "sovereign-usb-dev-probe.img";
/// The recorder on the image.
pub const BIN: &str = "/bin/raphael-flight-angel";
/// Its manifest on the image.
pub const MANIFEST: &str = "/etc/angels/raphael-flight.angel";
/// The dev image's marker (`sovereign_ai::flight::DEV_MARKER`).
pub const MARKER: &str = "/etc/sovereign/dev-probe";
/// Every path only a dev image may hold.
pub const DEV_PATHS: [&str; 3] = [BIN, MANIFEST, MARKER];
/// Where the manifests of dev-only Angels live in the repository.
pub const MANIFEST_DIR: &str = "xtask/dev-probe";
/// The log partition's name and label.
pub const PARTITION: &str = "SOVLOGS";
/// Microsoft basic data: Windows mounts it.
const BASIC_DATA: &str = "EBD0A0A2-B9E5-4433-87C0-68B6B72699C7";
/// Size of each preallocated record file.
pub const RECORD_FILE_BYTES: usize = 256 * 1024;
/// The partition's files that the recorder will rewrite in place.
pub const RECORD_FILES: [&str; 2] = ["boot-latest.json", "boot-latest.md"];

const MARKER_TEXT: &str = "Sovereign OS dev-probe image (not a release)\n\
    Built by `cargo xtask usb-image --dev-probe`: Raphael's flight recorder (/bin/raphael-flight-angel)\n\
    records the network bring-up into /var/log/sovereign/flight/boot-latest.json and .md.\n\
    It records locally only and sends nothing anywhere.\n";

/// The dev files for the root volume.
pub fn root_files(recorder: &Path) -> Result<Vec<(String, Vec<u8>)>> {
    let read = |p: &Path| fs::read(p).map_err(|e| format!("{}: {e}", p.display()));
    let manifest = root().join(MANIFEST_DIR).join("raphael-flight.angel");
    Ok(vec![
        (BIN.into(), read(recorder)?),
        (MANIFEST.into(), read(&manifest)?),
        (MARKER.into(), MARKER_TEXT.as_bytes().to_vec()),
    ])
}

/// A root volume holds either every dev file (with the marker) or none.
pub fn check_root(paths: &[&str]) -> Result {
    let held: Vec<&str> = DEV_PATHS.iter().copied().filter(|d| paths.contains(d)).collect();
    if held.is_empty() || held.len() == DEV_PATHS.len() {
        return Ok(());
    }
    Err(format!(
        "the root volume holds {held:?} but not every dev-probe file {DEV_PATHS:?}: \
         dev-only files reach an image only through --dev-probe"
    ))
}

/// The record files' placeholder until the recorder can write the stick.
fn placeholder(name: &str) -> Vec<u8> {
    let text = if name.ends_with(".json") {
        format!(
            "{{\"schema\": \"sovereign-flight/1\", \"written\": false, \"why\": \"Aetherion cannot write USB \
             storage from Ring 3 yet (PUI-26); the recorder's copy of this run is \
             /var/log/sovereign/flight/{name} on the RAM root\"}}\n"
        )
    } else {
        format!(
            "# Sovereign OS flight record: not written yet\n\nAetherion cannot write USB storage from Ring 3 yet \
             (PUI-26). The recorder's copy of this run is /var/log/sovereign/flight/{name} on the RAM root.\n"
        )
    };
    let mut b = text.into_bytes();
    // Fixed size: the recorder rewrites the file's clusters in place.
    b.resize(RECORD_FILE_BYTES, b' ');
    if let Some(last) = b.last_mut() {
        *last = b'\n';
    }
    b
}

/// The SOVLOGS FAT32 volume (its partition's bytes).
pub fn sovlogs_volume() -> Result<Vec<u8>> {
    let readme = format!(
        "SOVLOGS: the Sovereign OS dev-probe image's log partition.\r\n\r\n\
         {} and {} are preallocated ({} KiB each) for Raphael's flight recorder,\r\n\
         and each boot's hardware-probe bundle goes in a folder hw-probe-<UTC>-aetherion\r\n\
         (aetherion-hw-probe/1: MANIFEST.txt, system.txt, pci/devices.txt, ...), the\r\n\
         layout of Aetherion's Windows and Linux collectors, so they diff.\r\n\
         Until Aetherion lets Ring 3 write USB storage (PUI-26) these are placeholders\r\n\
         ({}/MANIFEST.txt says so), and the record of a run stays on the RAM root\r\n\
         (/var/log/sovereign/flight). Nothing here is ever sent anywhere.\r\n",
        RECORD_FILES[0],
        RECORD_FILES[1],
        RECORD_FILE_BYTES / 1024,
        PENDING_BUNDLE
    );
    let pending = format!("{PENDING_BUNDLE}/MANIFEST.txt");
    let mut files: Vec<(&str, Vec<u8>)> = RECORD_FILES.iter().map(|n| (*n, placeholder(n))).collect();
    files.push((pending.as_str(), pending_manifest()));
    files.push(("README.txt", readme.into_bytes()));
    // A whole disk from the ESP writer; its one partition is the volume.
    let disk = esp::build_image(&files, 64)?;
    let (first, last) = partition(&disk, 0)?;
    Ok(disk[(first * SECTOR) as usize..((last + 1) * SECTOR) as usize].to_vec())
}

/// The placeholder bundle folder on SOVLOGS (a real bundle is named
/// `hw-probe-<UTC yyyyMMddTHHmmssZ>-aetherion`).
pub const PENDING_BUNDLE: &str = "hw-probe-pending-aetherion";

/// The placeholder bundle's `MANIFEST.txt` (`aetherion-hw-probe/1`
/// `key = value` lines; no files yet).
fn pending_manifest() -> Vec<u8> {
    "schema = aetherion-hw-probe/1\n\
     collector = aetherion\n\
     note = placeholder: Aetherion cannot write USB storage from Ring 3 yet (PUI-26, ZeroAetherion/Aetherion#27); \
     this boot's bundle is /var/log/sovereign/flight/hw-probe-<UTC>-aetherion/ on the RAM root\n"
        .as_bytes()
        .to_vec()
}

fn u64_at(b: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(b[o..o + 8].try_into().unwrap_or([0; 8]))
}

/// `(first LBA, last LBA)` of GPT entry `i` of `disk`.
fn partition(disk: &[u8], i: usize) -> Result<(u64, u64)> {
    let h = &disk[SECTOR as usize..2 * SECTOR as usize];
    if &h[0..8] != b"EFI PART" {
        return Err("no GPT header".into());
    }
    let entries = (u64_at(h, 72) * SECTOR) as usize + i * 128;
    let (first, last) = (u64_at(disk, entries + 32), u64_at(disk, entries + 40));
    if first == 0 || last < first {
        return Err(format!("GPT entry {i} is empty"));
    }
    Ok((first, last))
}

fn gpt_header(my: u64, alternate: u64, entries_lba: u64, last_usable: u64, disk: &[u8], crc: u32) -> [u8; 512] {
    let mut h = [0u8; 512];
    h[0..8].copy_from_slice(b"EFI PART");
    h[8..12].copy_from_slice(&0x0001_0000u32.to_le_bytes());
    h[12..16].copy_from_slice(&92u32.to_le_bytes());
    h[24..32].copy_from_slice(&my.to_le_bytes());
    h[32..40].copy_from_slice(&alternate.to_le_bytes());
    h[40..48].copy_from_slice(&34u64.to_le_bytes());
    h[48..56].copy_from_slice(&last_usable.to_le_bytes());
    h[56..72].copy_from_slice(disk);
    h[72..80].copy_from_slice(&entries_lba.to_le_bytes());
    h[80..84].copy_from_slice(&128u32.to_le_bytes());
    h[84..88].copy_from_slice(&128u32.to_le_bytes());
    h[88..92].copy_from_slice(&crc.to_le_bytes());
    let c = crc32(&h[..92]);
    h[16..20].copy_from_slice(&c.to_le_bytes());
    h
}

/// `boot` (a GPT disk whose entry 0 is the ESP) with `volume` added as
/// partition 2, `SOVLOGS`, after the ESP; the ESP's bytes are unchanged.
pub fn add_partition(boot: &[u8], volume: &[u8]) -> Result<Vec<u8>> {
    let s = SECTOR as usize;
    let (_, esp_last) = partition(boot, 0)?;
    let align = 2048;
    let start = (esp_last + 1).div_ceil(align) * align;
    let sectors = (volume.len() / s) as u64;
    let total = (start + sectors + align).div_ceil(align) * align; // 1 MiB for the backup GPT
    let mut img = vec![0u8; total as usize * s];
    // MBR, primary GPT and the ESP, as written.
    let keep = (esp_last + 1) as usize * s;
    img[..keep].copy_from_slice(&boot[..keep]);
    // The protective MBR covers the whole disk.
    img[446 + 12..446 + 16].copy_from_slice(&u32::try_from(total - 1).unwrap_or(u32::MAX).to_le_bytes());
    // The volume, told where it starts.
    let mut vol = volume.to_vec();
    for bs in [0, 6] {
        let b = &mut vol[bs * s..bs * s + s];
        b[28..32].copy_from_slice(&u32::try_from(start).map_err(|e| e.to_string())?.to_le_bytes());
        b[71..82].copy_from_slice(b"SOVLOGS    ");
    }
    img[start as usize * s..(start + sectors) as usize * s].copy_from_slice(&vol);
    // Partition entries: the ESP's, then SOVLOGS.
    let mut entries = boot[2 * s..34 * s].to_vec();
    let e = &mut entries[128..256];
    e[0..16].copy_from_slice(&guid_bytes(BASIC_DATA).ok_or("basic data GUID")?);
    let id = cherub_fs::blake3::hash(&[b"sovereign-os SOVLOGS\0".as_slice(), &boot[s..2 * s]].concat());
    let mut unique: [u8; 16] = *id.as_bytes().first_chunk().ok_or("digest")?;
    unique[7] = (unique[7] & 0x0f) | 0x40; // version 4 layout, as the ESP's
    unique[8] = (unique[8] & 0x3f) | 0x80;
    e[16..32].copy_from_slice(&unique);
    e[32..40].copy_from_slice(&start.to_le_bytes());
    e[40..48].copy_from_slice(&(start + sectors - 1).to_le_bytes());
    for (i, u) in PARTITION.encode_utf16().enumerate() {
        e[56 + 2 * i..58 + 2 * i].copy_from_slice(&u.to_le_bytes());
    }
    let crc = crc32(&entries);
    let disk_guid = boot[s + 56..s + 72].to_vec();
    let last_usable = total - 2 - 32;
    let backup_entries = total - 1 - 32;
    img[s..2 * s].copy_from_slice(&gpt_header(1, total - 1, 2, last_usable, &disk_guid, crc));
    img[2 * s..34 * s].copy_from_slice(&entries);
    img[backup_entries as usize * s..(total - 1) as usize * s].copy_from_slice(&entries);
    img[(total - 1) as usize * s..].copy_from_slice(&gpt_header(
        total - 1,
        1,
        backup_entries,
        last_usable,
        &disk_guid,
        crc,
    ));
    Ok(img)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pending_bundle_is_a_schema_manifest_naming_the_gap() {
        let m = String::from_utf8(pending_manifest()).unwrap_or_default();
        let mut lines = m.lines();
        assert_eq!(lines.next(), Some("schema = aetherion-hw-probe/1"));
        assert_eq!(lines.next(), Some("collector = aetherion"));
        assert!(lines.next().is_some_and(|l| l.starts_with("note = ") && l.contains("PUI-26")));
        assert!(!m.contains('\r') && !m.contains("file = "));
    }

    fn u32_at(b: &[u8], o: usize) -> u32 {
        u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
    }

    #[test]
    fn release_roots_hold_no_dev_file() {
        assert!(check_root(&["/sbin/init", "/bin/sh"]).is_ok());
        assert!(check_root(&["/sbin/init", BIN, MANIFEST, MARKER]).is_ok());
        assert!(check_root(&["/sbin/init", BIN]).is_err(), "the recorder without the marker");
        assert!(check_root(&["/sbin/init", MANIFEST, MARKER]).is_err(), "a manifest without its program");
    }

    #[test]
    fn placeholders_are_fixed_size_and_name_the_gap() -> Result {
        for n in RECORD_FILES {
            let p = placeholder(n);
            assert_eq!(p.len(), RECORD_FILE_BYTES);
            assert!(String::from_utf8_lossy(&p).contains("PUI-26"));
        }
        let json = String::from_utf8(placeholder("boot-latest.json")).map_err(|e| e.to_string())?;
        assert!(json.trim_end().ends_with('}'), "valid JSON once trailing spaces are ignored");
        Ok(())
    }

    #[test]
    fn sovlogs_follows_the_esp_untouched() -> Result {
        let boot = esp::build_image(&[("EFI/BOOT/BOOTX64.EFI", vec![7u8; 4096])], 64)?;
        let vol = sovlogs_volume()?;
        let img = add_partition(&boot, &vol)?;
        let s = SECTOR as usize;
        let (esp_first, esp_last) = partition(&boot, 0)?;
        assert_eq!(partition(&img, 0)?, (esp_first, esp_last));
        let esp = esp_first as usize * s..(esp_last + 1) as usize * s;
        assert_eq!(img[esp.clone()], boot[esp], "the ESP's bytes are unchanged");
        let (first, last) = partition(&img, 1)?;
        assert_eq!(first % 2048, 0);
        assert!(first > esp_last);
        assert_eq!(((last - first + 1) * SECTOR) as usize, vol.len());
        let fat = &img[first as usize * s..(last + 1) as usize * s];
        assert_eq!(&fat[82..90], b"FAT32   ");
        assert_eq!(&fat[71..82], b"SOVLOGS    ");
        assert_eq!(u32_at(fat, 28), first as u32);
        assert_eq!(fat[510..512], [0x55, 0xAA]);
        // Both GPT headers and the entries check out.
        let total = (img.len() / s) as u64;
        for (lba, other) in [(1, total - 1), (total - 1, 1)] {
            let h = &img[lba as usize * s..lba as usize * s + 92];
            let mut z = h.to_vec();
            z[16..20].fill(0);
            assert_eq!(u32_at(h, 16), crc32(&z), "header CRC at LBA {lba}");
            assert_eq!(u64_at(h, 24), lba);
            assert_eq!(u64_at(h, 32), other);
            let at = (u64_at(h, 72) * SECTOR) as usize;
            assert_eq!(u32_at(h, 88), crc32(&img[at..at + 128 * 128]));
        }
        let name: Vec<u16> = (0..7)
            .map(|i| u16::from_le_bytes([img[2 * s + 128 + 56 + 2 * i], img[2 * s + 128 + 57 + 2 * i]]))
            .collect();
        assert_eq!(String::from_utf16(&name).map_err(|e| e.to_string())?, PARTITION);
        // The placeholders are on it.
        let hay = String::from_utf8_lossy(fat);
        assert!(hay.contains("\"written\": false") && hay.contains("README"), "the record files are on SOVLOGS");
        Ok(())
    }
}
