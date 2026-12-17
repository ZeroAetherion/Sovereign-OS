// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: GPL-2.0-only
//
// `make` and `read_file` are adapted from Aetherion v4.2.0 (`0562f48`),
// `xtask/src/disk.rs` (`make_data_volume`, `read_volume_file`),
// Copyright (C) 2026 Bobby "Zero" Spicer and The Aetherion Project Developers.
//
//! The boot stick's encrypted `/data` volume (`--data`, Aetherion v4.2.0's
//! `SOVDATA`, `docs/abi/aetherion-data.md`): a fresh AetherionFS volume,
//! format 3 (encrypted at rest under a passphrase), holding only
//! [`README_PATH`]. Sovereign OS makes it encrypted only: the volume is
//! meant for sign-ins and installed programs (decision D3).
//!
//! The kernel mounts it as `/data` once PID 1 unlocks it with the
//! passphrase typed on the console (`dominion_init::data`). The volume key
//! and the salt are random, so an image with `--data` is never
//! reproducible (and must not be).

use std::fs;
use std::io::Read as _;
use std::path::Path;

use cherub_fs::{AetherionFs, BLOCK_SIZE, BlockDevice as _};

use crate::Result;

/// The partition's size.
pub const MIB: u64 = 32;
/// TEST-ONLY: the passphrase of ci's `[logs]` stick (typed on the guest's
/// console by the smoke test; never a real secret).
pub const SMOKE_PASSPHRASE: &[u8] = b"TEST-ONLY sovereign smoke passphrase";
/// The `[logs]` stick's Argon2id cost: small, for QEMU (8 MiB, 2 passes).
pub const SMOKE_PARAMS: cherub_fs::crypt::Params = cherub_fs::crypt::Params { m_kib: 8 * 1024, t: 2, p: 1 };
/// The one file of a fresh volume.
pub const README_PATH: &str = "/README";
/// Its text.
pub const README: &str = "Sovereign OS /data: the encrypted persistent volume of this stick (SOVDATA).\n";

/// How the volume is locked: the passphrase and the Argon2id cost.
#[derive(Clone)]
pub struct Lock {
    pub passphrase: Vec<u8>,
    pub params: cherub_fs::crypt::Params,
}

impl std::fmt::Debug for Lock {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Lock({} bytes, {:?})", self.passphrase.len(), self.params)
    }
}

impl Drop for Lock {
    fn drop(&mut self) {
        self.passphrase.fill(0);
    }
}

impl Lock {
    /// A lock for `passphrase` at `params`, both checked against what the
    /// kernel accepts.
    pub fn new(passphrase: Vec<u8>, params: cherub_fs::crypt::Params) -> Result<Self> {
        let lock = Self { passphrase, params };
        if lock.passphrase.is_empty() || lock.passphrase.len() > cherub_fs::crypt::MAX_PASSPHRASE {
            return Err(format!(
                "a passphrase of 1..={} bytes, not {}",
                cherub_fs::crypt::MAX_PASSPHRASE,
                lock.passphrase.len()
            ));
        }
        let p = params;
        if p.m_kib > cherub_fs::crypt::MAX_M_KIB || p.t > cherub_fs::crypt::MAX_T || p.p > cherub_fs::crypt::MAX_P {
            return Err(format!("Argon2id {p:?} is beyond what the kernel accepts"));
        }
        Ok(lock)
    }

    /// Read the passphrase from `path` (one trailing newline dropped). A
    /// file inside the repository must be git-ignored, as for `--secrets`.
    pub fn from_file(path: &Path, params: cherub_fs::crypt::Params) -> Result<Self> {
        crate::secrets::check_kept_out_of_git(path, "--passphrase-file")?;
        let mut passphrase = fs::read(path).map_err(|e| format!("--passphrase-file {}: {e}", path.display()))?;
        if passphrase.last() == Some(&b'\n') {
            passphrase.pop();
            if passphrase.last() == Some(&b'\r') {
                passphrase.pop();
            }
        }
        Self::new(passphrase, params).map_err(|e| format!("--passphrase-file {}: {e}", path.display()))
    }
}

/// A fresh encrypted `MIB`-MiB volume holding [`README_PATH`].
pub fn make(lock: &Lock) -> Result<Vec<u8>> {
    let blocks = (MIB << 20) / BLOCK_SIZE as u64;
    let mut disk = cherub_fs::MemDisk::new(blocks);
    let uuid: [u8; 16] =
        *cherub_fs::blake3::hash(b"sovereign-os data volume").as_bytes().first_chunk().ok_or("short digest")?;
    let mut secret = [0u8; 48];
    fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut secret))
        .map_err(|e| format!("/dev/urandom: {e}"))?;
    let vk: [u8; 32] = *secret.first_chunk().ok_or("short secret")?;
    let salt: [u8; 16] = *secret.last_chunk().ok_or("short secret")?;
    secret.fill(0);
    AetherionFs::format_encrypted(&mut disk, uuid, &vk, &lock.passphrase, lock.params, salt, &mut || {})
        .map_err(|e| format!("format (encrypted): {e:?}"))?;
    let vk = cherub_fs::crypt::Key32::new(vk);
    let mut fs = AetherionFs::mount_unlocked(disk, &vk).map_err(|e| format!("mount: {e:?}"))?;
    fs.write_file(README_PATH, README.as_bytes()).map_err(|e| format!("{README_PATH}: {e:?}"))?;
    fs.commit().map_err(|e| format!("commit: {e:?}"))?;
    let mut disk = fs.unmount().map_err(|e| format!("unmount: {e:?}"))?;
    // One read of the whole disk (`MemDisk::block` copies the disk per block).
    let mut img = vec![0u8; (blocks as usize) * BLOCK_SIZE];
    disk.read_blocks(0, &mut img).map_err(|e| format!("read back: {e:?}"))?;
    Ok(img)
}

/// Read `path` from the encrypted volume image `img`, unlocking it with
/// `passphrase` (the smoke test's host side).
pub fn read_file(img: &[u8], path: &str, passphrase: &[u8]) -> Result<Vec<u8>> {
    let blocks = img.len() as u64 / BLOCK_SIZE as u64;
    let mut disk = cherub_fs::MemDisk::new(blocks);
    disk.write_blocks(0, &img[..(blocks as usize) * BLOCK_SIZE]).map_err(|e| format!("{e:?}"))?;
    let vk = AetherionFs::unlock(&mut disk, passphrase, &mut || {}).map_err(|e| format!("unlock: {e:?}"))?;
    let mut fs = AetherionFs::mount_unlocked(disk, &vk).map_err(|e| format!("mount: {e:?}"))?;
    fs.read_file(path).map_err(|e| format!("{path}: {e:?}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_encrypted_volume_opens_with_its_passphrase_only() {
        let lock = Lock::new(b"TEST-ONLY passphrase".to_vec(), cherub_fs::crypt::Params { m_kib: 64, t: 1, p: 1 })
            .expect("a valid lock");
        let img = make(&lock).expect("a volume");
        assert_eq!(img.len() as u64, MIB << 20);
        assert_eq!(read_file(&img, README_PATH, b"TEST-ONLY passphrase").expect("readable"), README.as_bytes());
        assert!(read_file(&img, README_PATH, b"wrong").is_err());
        // Encrypted at rest: the README's text is nowhere in the image.
        assert!(!img.windows(README.len()).any(|w| w == README.as_bytes()));
        // A random key and salt: never the same image twice.
        assert_ne!(make(&lock).expect("a volume"), img);
        assert!(Lock::new(Vec::new(), cherub_fs::crypt::DEFAULT_PARAMS).is_err());
        assert!(Lock::new(b"x".to_vec(), cherub_fs::crypt::Params { m_kib: 1 << 30, t: 1, p: 1 }).is_err());
    }
}
