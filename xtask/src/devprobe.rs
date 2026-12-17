// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: GPL-2.0-only
//! `--dev-probe`: the dev-only bare-metal flight recorder, never on a
//! release image; `--logs`: the boot stick's `SOVLOGS` partition.
//!
//! `cargo xtask usb-image --dev-probe` (and `cargo xtask qemu --dev-probe`)
//! adds to the root volume Raphael's flight recorder
//! (`/bin/raphael-flight-angel`, `sovereign_ai::flight`), its manifest
//! (`/etc/angels/raphael-flight.angel`, from `xtask/dev-probe/`, never
//! `rootfs/`) and the marker `/etc/sovereign/dev-probe`, and implies
//! `--logs`.
//!
//! `--logs` gives the stick Aetherion's log partition ([`log_spec`], the
//! layout of Aetherion's own `xtask --logs`, `docs/abi/aetherion-logs.md`):
//! after the ESP, a 40 MiB GPT partition named `SOVLOGS` (Microsoft basic
//! data, so Windows mounts it), FAT32 with 512-byte clusters, holding
//! `RECORD00.LOG` .. `RECORD07.LOG`, 256 KiB each, zero-filled and
//! preallocated. Aetherion v4.1 serves them as `/dev/aetherion-logs/<name>`
//! and writes only inside their clusters; the GPT, the ESP and the FAT
//! metadata are never written. Init gives the `Logs` capability to the
//! recorder alone, which keeps one boot per record file
//! (`sovereign-flight-slot/1`, `sovereign_ai::flight::slot`): the last eight
//! boots survive power-off. [`decode_slot`] is this side's own reader, and
//! `cargo xtask flight-logs` unpacks a stick image or the copied
//! `RECORDnn.LOG` files into the recorder's tree.
//!
//! Release images stay clean: [`check_root`] refuses a root volume that
//! holds any dev file without the marker (or the marker without them), the
//! Choir guard refuses the recorder's manifest in `rootfs/`, `cargo xtask
//! build` and the release smoke test refuse `--dev-probe`, and a dev image
//! has its own file name ([`DEV_IMAGE_NAME`]). `cargo xtask ci` builds a dev
//! image of its own for the `[logs]` stage alone.
//! Nothing is ever sent off the machine.

use std::fs;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::esp::{self, LogSpec};
use crate::{Result, out_dir, root};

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
/// The log partition's size (Aetherion's `xtask --logs`).
pub const LOGS_MIB: u64 = 40;
/// Its record files.
pub const RECORDS: usize = 8;
/// Size of each preallocated record file.
pub const RECORD_FILE_BYTES: u64 = 256 * 1024;

const MARKER_TEXT: &str = "Sovereign OS dev-probe image (not a release)\n\
    Built by `cargo xtask usb-image --dev-probe`: Raphael's flight recorder (/bin/raphael-flight-angel)\n\
    records the network bring-up into /var/log/sovereign/flight/boot-latest.json and .md, and each boot\n\
    into a record file of the stick's SOVLOGS partition. It records locally only and sends nothing anywhere.\n";

/// The `SOVLOGS` partition of `--logs`: Aetherion's layout, record files
/// `RECORD00.LOG` .. `RECORD07.LOG`.
pub fn log_spec() -> LogSpec {
    LogSpec::records(LOGS_MIB, RECORDS, RECORD_FILE_BYTES)
}

/// The marker's text for an image whose kernel measures to `pcr8`: the
/// fixed text, then the [`sovereign_ai::flight::MARKER_PCR8`] line the
/// recorder checks the kernel's logged PCR 8 against.
pub fn marker_text(pcr8: &str) -> String {
    let what = if pcr8 == crate::kernel::RELEASE_PCR8 {
        format!("the published Aetherion {} release kernel", crate::guard::AETHERION_PIN)
    } else {
        format!(
            "a local build of Aetherion {} ({}), not the published release kernel",
            crate::guard::AETHERION_PIN,
            crate::kernel::commit_stamp()
        )
    };
    format!("{MARKER_TEXT}{}{pcr8} ({what})\n", sovereign_ai::flight::MARKER_PCR8)
}

/// The dev files for the root volume of an image booting `kernel`.
pub fn root_files(recorder: &Path, kernel: &Path) -> Result<Vec<(String, Vec<u8>)>> {
    let read = |p: &Path| fs::read(p).map_err(|e| format!("{}: {e}", p.display()));
    let manifest = root().join(MANIFEST_DIR).join("raphael-flight.angel");
    let pcr8 = crate::kernel::measure(kernel)?.pcr8;
    Ok(vec![
        (BIN.into(), read(recorder)?),
        (MANIFEST.into(), read(&manifest)?),
        (MARKER.into(), marker_text(&pcr8).into_bytes()),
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

/// One decoded slot of a record file (`sovereign-flight-slot/1`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Slot {
    /// Boot number on the stick.
    pub seq: u64,
    /// Rewrite of that boot's record.
    pub rev: u64,
    /// When it was written.
    pub utc: String,
    /// `(path, bytes)` of the files stored whole, in slot order.
    pub files: Vec<(String, Vec<u8>)>,
    /// `(path, size)` of the files left out for room.
    pub omitted: Vec<(String, u64)>,
}

fn sha256_hex(b: &[u8]) -> String {
    Sha256::digest(b).iter().map(|x| format!("{x:02x}")).collect()
}

/// A relative path with nothing that leaves the unpack directory.
fn safe_path(p: &str) -> bool {
    !p.is_empty()
        && !p.starts_with('/')
        && !p.contains('\\')
        && !p.chars().any(char::is_control)
        && p.split('/').all(|c| !c.is_empty() && c != "." && c != "..")
}

/// Decode one record file, independently of the recorder's encoder:
/// `Ok(None)` for a slot no boot wrote (zeros), an error for one that is
/// torn or malformed.
pub fn decode_slot(bytes: &[u8]) -> Result<Option<Slot>> {
    const MAGIC: &[u8] = b"SOVEREIGN-FLIGHT-SLOT/1\n";
    if bytes.iter().all(|&b| b == 0) {
        return Ok(None);
    }
    if !bytes.starts_with(MAGIC) {
        return Err("no sovereign-flight-slot/1 header".into());
    }
    let blank = bytes.windows(2).take(1024).position(|w| w == b"\n\n").ok_or("the header has no end")?;
    let header = std::str::from_utf8(&bytes[MAGIC.len()..blank + 1]).map_err(|_| "the header is not UTF-8")?;
    let mut fields = std::collections::BTreeMap::new();
    for l in header.lines() {
        let (k, v) = l.split_once(" = ").ok_or_else(|| format!("header line {l:?}"))?;
        if fields.insert(k, v).is_some() {
            return Err(format!("header key {k} twice"));
        }
    }
    let num = |k: &str| -> Result<u64> {
        fields
            .get(k)
            .ok_or_else(|| format!("header lacks {k}"))?
            .parse()
            .map_err(|_| format!("header {k} is not a number"))
    };
    let (seq, rev, payload_len) = (num("seq")?, num("rev")?, num("payload")?);
    let (n_files, n_omitted) = (num("files")?, num("omitted")?);
    let want = *fields.get("sha256").ok_or("header lacks sha256")?;
    let utc = fields.get("utc").ok_or("header lacks utc")?.to_string();
    let at = blank + 2;
    let payload = usize::try_from(payload_len)
        .ok()
        .and_then(|n| bytes.get(at..at + n))
        .ok_or("torn: the payload runs past the record file")?;
    if sha256_hex(payload) != want {
        return Err(format!("torn: boot {seq} rev {rev}: the payload's SHA-256 does not match"));
    }
    let end = format!("END SOVEREIGN-FLIGHT-SLOT/1 seq {seq} rev {rev}\n");
    let tail = &bytes[at + payload.len()..];
    if !tail.starts_with(end.as_bytes()) {
        return Err(format!("torn: boot {seq} rev {rev}: no end line"));
    }
    if tail[end.len()..].iter().any(|&b| b != 0) {
        return Err(format!("boot {seq} rev {rev}: older bytes after the end line"));
    }
    let mut slot = Slot { seq, rev, utc, files: Vec::new(), omitted: Vec::new() };
    let mut p = payload;
    while !p.is_empty() {
        let nl = p.iter().position(|&b| b == b'\n').ok_or("an entry without a newline")?;
        let l = std::str::from_utf8(&p[..nl]).map_err(|_| "an entry line is not UTF-8")?;
        p = &p[nl + 1..];
        let mut parts = l.splitn(3, ' ');
        let (kind, size, path) = (parts.next(), parts.next(), parts.next());
        let (Some(kind), Some(size), Some(path)) = (kind, size, path) else {
            return Err(format!("entry line {l:?}"));
        };
        let size: u64 = size.parse().map_err(|_| format!("entry line {l:?}"))?;
        match kind {
            "file" => {
                let n = usize::try_from(size).map_err(|e| e.to_string())?;
                if !safe_path(path) || p.len() <= n || p[n] != b'\n' {
                    return Err(format!("entry {path:?}: malformed"));
                }
                slot.files.push((path.to_string(), p[..n].to_vec()));
                p = &p[n + 1..];
            }
            "omit" => slot.omitted.push((path.to_string(), size)),
            _ => return Err(format!("entry line {l:?}")),
        }
    }
    if (slot.files.len() as u64, slot.omitted.len() as u64) != (n_files, n_omitted) {
        return Err(format!("boot {seq}: the entries do not match the header's counts"));
    }
    Ok(Some(slot))
}

/// Check a slot's bundle against its own `MANIFEST.txt`: every
/// `file = <sha256> <bytes> <path>` stored in the slot has those bytes,
/// and every listed file is stored or omitted. Returns the bundle folder.
pub fn check_bundle(slot: &Slot) -> Result<String> {
    let (path, manifest) = slot
        .files
        .iter()
        .find(|(p, _)| p.ends_with("-aetherion/MANIFEST.txt"))
        .ok_or_else(|| format!("boot {}: no hw-probe bundle MANIFEST.txt", slot.seq))?;
    let folder = path.trim_end_matches("/MANIFEST.txt").to_string();
    let text = std::str::from_utf8(manifest).map_err(|_| "MANIFEST.txt is not UTF-8")?;
    if !text.starts_with("schema = aetherion-hw-probe/1\ncollector = aetherion\n") {
        return Err(format!("boot {}: {path} is not an aetherion-hw-probe/1 manifest", slot.seq));
    }
    for l in text.lines().filter_map(|l| l.strip_prefix("file = ")) {
        let mut it = l.splitn(3, ' ');
        let (Some(sum), Some(len), Some(rel)) = (it.next(), it.next(), it.next()) else {
            return Err(format!("{path}: line {l:?}"));
        };
        let full = format!("{folder}/{rel}");
        match slot.files.iter().find(|(p, _)| *p == full) {
            Some((_, b)) if sha256_hex(b) == sum && b.len().to_string() == len => {}
            Some(_) => return Err(format!("boot {}: {full} does not match its MANIFEST.txt line", slot.seq)),
            None if slot.omitted.iter().any(|(p, _)| *p == full) => {}
            None => return Err(format!("boot {}: {full} is listed in MANIFEST.txt but not in the slot", slot.seq)),
        }
    }
    Ok(folder)
}

/// The record files of `input`: a stick image (its `SOVLOGS` partition,
/// read with [`esp::log_records`]) or a directory holding the
/// `RECORDnn.LOG` files copied off the stick.
pub fn read_records(input: &Path) -> Result<Vec<(String, Vec<u8>)>> {
    if input.is_dir() {
        let mut out = Vec::new();
        for e in fs::read_dir(input).map_err(|e| format!("{}: {e}", input.display()))? {
            let e = e.map_err(|e| e.to_string())?;
            let name = e.file_name().to_string_lossy().into_owned();
            if name.to_ascii_uppercase().starts_with("RECORD") && name.to_ascii_uppercase().ends_with(".LOG") {
                out.push((name, fs::read(e.path()).map_err(|err| format!("{}: {err}", e.path().display()))?));
            }
        }
        out.sort();
        if out.is_empty() {
            return Err(format!("{} holds no RECORDnn.LOG file", input.display()));
        }
        return Ok(out);
    }
    let img = fs::read(input).map_err(|e| format!("{}: {e}", input.display()))?;
    Ok(esp::log_records(&img)?.into_iter().map(|r| (r.name.clone(), r.read(&img))).collect())
}

/// What `flight-logs` found in one record file.
#[derive(Debug)]
pub struct Unpacked {
    /// The record file.
    pub record: String,
    /// Its slot, if a boot wrote it.
    pub slot: Option<Slot>,
    /// Where it was unpacked.
    pub dir: Option<PathBuf>,
}

/// Unpack every written slot of `records` into `out/boot-<seq>/` (the
/// recorder's tree: `boot-latest.md`, `boot-latest.json`,
/// `hw-probe-<UTC>-aetherion/...`), each bundle checked against its
/// manifest. A torn or malformed slot is an error naming its file.
pub fn unpack(records: &[(String, Vec<u8>)], out: &Path) -> Result<Vec<Unpacked>> {
    let mut found = Vec::new();
    for (name, bytes) in records {
        let slot = decode_slot(bytes).map_err(|e| format!("{name}: {e}"))?;
        let dir = match &slot {
            Some(s) => {
                check_bundle(s).map_err(|e| format!("{name}: {e}"))?;
                let dir = out.join(format!("boot-{:04}", s.seq));
                let _ = fs::remove_dir_all(&dir);
                for (rel, b) in &s.files {
                    let p = dir.join(rel);
                    if let Some(parent) = p.parent() {
                        fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
                    }
                    fs::write(&p, b).map_err(|e| format!("{}: {e}", p.display()))?;
                }
                Some(dir)
            }
            None => None,
        };
        found.push(Unpacked { record: name.clone(), slot, dir });
    }
    Ok(found)
}

/// `cargo xtask flight-logs PATH [--out DIR]`.
pub fn flight_logs(input: &Path, out: Option<&Path>) -> Result {
    let out = out.map_or_else(|| out_dir().join("flight-logs"), Path::to_path_buf);
    let found = unpack(&read_records(input)?, &out)?;
    for u in &found {
        match (&u.slot, &u.dir) {
            (Some(s), Some(d)) => println!(
                "xtask: {}: boot {} (rev {}, written {}): {} files{} -> {}",
                u.record,
                s.seq,
                s.rev,
                s.utc,
                s.files.len(),
                if s.omitted.is_empty() { String::new() } else { format!(", {} omitted for room", s.omitted.len()) },
                d.display()
            ),
            _ => println!("xtask: {}: empty (no boot wrote it)", u.record),
        }
    }
    if found.iter().all(|u| u.slot.is_none()) {
        println!("xtask: no boot has written a record yet");
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn release_roots_hold_no_dev_file() {
        assert!(check_root(&["/sbin/init", "/bin/sh"]).is_ok());
        assert!(check_root(&["/sbin/init", BIN, MANIFEST, MARKER]).is_ok());
        // The recorder reads the expected PCR 8 back from the marker.
        let release = marker_text(crate::kernel::RELEASE_PCR8);
        let (hex, what) = sovereign_ai::flight::marker_pcr8(&release).expect("a PCR 8 line");
        assert_eq!(hex, crate::kernel::RELEASE_PCR8);
        assert!(what.starts_with("the published Aetherion v") && what.ends_with(" release kernel"), "{what}");
        let local = marker_text(&"ab".repeat(32));
        let (_, what) = sovereign_ai::flight::marker_pcr8(&local).expect("a PCR 8 line");
        assert!(what.contains("not the published release kernel"), "{what}");
        assert!(check_root(&["/sbin/init", BIN]).is_err(), "the recorder without the marker");
        assert!(check_root(&["/sbin/init", MANIFEST, MARKER]).is_err(), "a manifest without its program");
    }

    #[test]
    fn sovlogs_is_aetherions_layout_after_the_untouched_esp() -> Result {
        let files = [("EFI/BOOT/BOOTX64.EFI", vec![7u8; 4096])];
        let plain = esp::build_image(&files, 64, None)?;
        let img = esp::build_image(&files, 64, Some(&log_spec()))?;
        assert_eq!(img.len() - plain.len(), (LOGS_MIB << 20) as usize, "the stick grows by the 40 MiB partition");
        let records = esp::log_records(&img)?;
        let names: Vec<&str> = records.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names, (0..8).map(|i| format!("RECORD{i:02}.LOG")).collect::<Vec<_>>());
        for r in &records {
            let b = r.read(&img);
            assert_eq!(b.len() as u64, RECORD_FILE_BYTES);
            assert!(b.iter().all(|&x| x == 0), "{} is zero-filled", r.name);
            assert_eq!(decode_slot(&b)?, None);
        }
        // The ESP keeps its place and size (GPT entry 0's first and last
        // LBA); SOVLOGS is entry 1, named exactly, after it.
        let entry = |d: &[u8], i: usize| d[1024 + i * 128..1024 + (i + 1) * 128].to_vec();
        assert_eq!(entry(&img, 0)[32..48], entry(&plain, 0)[32..48]);
        let name: Vec<u8> = "SOVLOGS".encode_utf16().flat_map(u16::to_le_bytes).collect();
        assert_eq!(entry(&img, 1)[56..56 + name.len()], name[..]);
        assert!(read_records(Path::new("/nonexistent")).is_err());
        Ok(())
    }

    /// What the recorder writes ([`sovereign_ai::flight::slot::encode`])
    /// reads back here, bundle checked; damage is refused.
    #[test]
    fn the_recorders_slots_unpack_and_check() -> Result {
        let body = b"system.txt-bytes\n".to_vec();
        let folder = "hw-probe-20261215T120005Z-aetherion";
        let manifest = format!(
            "schema = aetherion-hw-probe/1\ncollector = aetherion\nnote = Sovereign OS policy: no MAC address in this \
             bundle\nfile = {} {} system.txt\nfile = {} 9 acpi/X.bin\n",
            sha256_hex(&body),
            body.len(),
            sha256_hex(b"123456789")
        );
        let docs = vec![
            ("boot-latest.md".to_string(), b"# record\n".to_vec()),
            (format!("{folder}/MANIFEST.txt"), manifest.into_bytes()),
            (format!("{folder}/system.txt"), body),
            (format!("{folder}/acpi/X.bin"), vec![1; 9000]),
            ("boot-latest.json".to_string(), b"{}\n".to_vec()),
        ];
        let size = 8192;
        let mut b = sovereign_ai::flight::slot::encode(2, 5, "2026-12-15T12:00:05Z", 9, &docs, size)?;
        b.resize(size, 0);
        let s = decode_slot(&b)?.ok_or("a written slot")?;
        assert_eq!((s.seq, s.rev, s.utc.as_str()), (2, 5, "2026-12-15T12:00:05Z"));
        assert_eq!(s.omitted, [(format!("{folder}/acpi/X.bin"), 9000)]);
        assert_eq!(check_bundle(&s)?, folder);
        let out = out_dir().join("test-flight-logs");
        let found = unpack(&[("RECORD01.LOG".into(), b.clone()), ("RECORD02.LOG".into(), vec![0; size])], &out)?;
        assert!(found[1].slot.is_none());
        let dir = found[0].dir.clone().ok_or("unpacked")?;
        assert_eq!(fs::read(dir.join("boot-latest.md")).map_err(|e| e.to_string())?, b"# record\n");
        assert!(dir.join(folder).join("MANIFEST.txt").is_file());
        let _ = fs::remove_dir_all(&out);
        // Torn, stale, or a bundle file that does not match its manifest.
        let mut torn = b.clone();
        torn[600] ^= 0x20;
        assert!(decode_slot(&torn).is_err());
        let mut stale = b.clone();
        stale[size - 1] = 1;
        assert!(decode_slot(&stale).err().unwrap_or_default().contains("older bytes"));
        let mut lying = s.clone();
        lying.files[2].1.push(b'!');
        assert!(check_bundle(&lying).err().unwrap_or_default().contains("does not match"));
        assert!(decode_slot(b"garbage").is_err());
        Ok(())
    }
}
