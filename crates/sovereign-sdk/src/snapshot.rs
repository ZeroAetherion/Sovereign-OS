// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MIT OR Apache-2.0
//! AetherionFS directory snapshots (Aetherion v3.2.0+): the `'P'` ioctls on a
//! directory of the root volume.
//!
//! A snapshot belongs to the directory it was taken of (its *scope*):
//! rolling back rewinds that directory's whole subtree, and nothing outside
//! it, to the snapshot, then checks the subtree's BLAKE3 content digest.
//! Creating needs the volume's EXECUTE right; rolling back and dropping
//! WRITE + EXECUTE. Rollback is refused (`EBUSY`) while any `MAP_SHARED`
//! file mapping exists. At most 64 Ring-3 snapshots exist per volume
//! (`ENOSPC`). On any other file system the calls fail with `ENOTTY`.

use std::fmt;
use std::io;
use std::os::fd::{AsFd, OwnedFd};

use rustix::fs::{Mode, OFlags, open};

use crate::sys::aetherion as sys;

/// A snapshot just taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Snap {
    /// Its id.
    pub id: u64,
    /// BLAKE3 content digest of the directory at that moment.
    pub digest: [u8; 32],
}

/// A snapshot of the directory, as listed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Entry {
    /// Its id.
    pub id: u64,
    /// The volume generation it captured.
    pub generation: u64,
    /// The directory's content digest then.
    pub digest: [u8; 32],
}

/// Lower-case hex of a digest.
pub fn hex(d: &[u8]) -> String {
    d.iter().map(|b| format!("{b:02x}")).collect()
}

/// A directory whose snapshots are managed.
#[derive(Debug)]
pub struct Dir {
    fd: OwnedFd,
    path: String,
}

impl fmt::Display for Dir {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.path)
    }
}

fn u64_at(b: &[u8], at: usize) -> u64 {
    let mut v = [0u8; 8];
    v.copy_from_slice(&b[at..at + 8]);
    u64::from_le_bytes(v)
}

impl Dir {
    /// Open directory `path`.
    pub fn open(path: &str) -> io::Result<Self> {
        let fd = open(path, OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC, Mode::empty())?;
        Ok(Self { fd, path: path.to_string() })
    }

    /// Its path.
    pub fn path(&self) -> &str {
        &self.path
    }

    /// Take a snapshot (`SNAP_CREATE`).
    pub fn create(&self) -> io::Result<Snap> {
        let rec = sys::snap_create(self.fd.as_fd())?;
        let mut digest = [0u8; 32];
        digest.copy_from_slice(&rec[8..40]);
        Ok(Snap { id: u64_at(&rec, 0), digest })
    }

    /// Rewind the directory to snapshot `id` (`SNAP_ROLLBACK`); the kernel
    /// checks the digest afterwards (`EBADMSG` if it differs).
    pub fn rollback(&self, id: u64) -> io::Result<()> {
        sys::snap_rollback(self.fd.as_fd(), id)
    }

    /// Delete snapshot `id` (`SNAP_DROP`).
    pub fn drop_snapshot(&self, id: u64) -> io::Result<()> {
        sys::snap_drop(self.fd.as_fd(), id)
    }

    /// The directory's snapshots (`SNAP_LIST`, at most 64).
    pub fn list(&self) -> io::Result<Vec<Entry>> {
        let (entries, _) = sys::snap_list(self.fd.as_fd())?;
        Ok(entries
            .iter()
            .map(|e| {
                let mut digest = [0u8; 32];
                digest.copy_from_slice(&e[16..48]);
                Entry { id: u64_at(e, 0), generation: u64_at(e, 8), digest }
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn not_on_other_file_systems() {
        // A host directory is not AetherionFS: ENOTTY (or another refusal).
        if std::fs::read_to_string("/proc/version").is_ok_and(|v| !v.contains("aetherion")) {
            let d = Dir::open("/tmp").expect("open /tmp");
            assert!(d.create().is_err());
            assert_eq!(d.path(), "/tmp");
        }
        assert!(Dir::open("/nonexistent-sovereign-dir").is_err());
        assert_eq!(hex(&[0xab, 0x01]), "ab01");
    }
}
