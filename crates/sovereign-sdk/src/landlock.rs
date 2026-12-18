// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MIT OR Apache-2.0
//! Landlock, Linux's unprivileged sandbox (ABI 1-3, filesystem rules): a
//! process confines itself and every program it starts to the paths its
//! rules name, for good.
//!
//! Build a [`Ruleset`] handling every right the kernel's ABI knows
//! ([`handled`]), [`Ruleset::allow`] each path with its rights, then
//! [`Ruleset::restrict_self`], which sets `no_new_privs` first as Linux
//! requires. On Aetherion (v4.2.1: Landlock over directory-scoped volume
//! capabilities, `docs/abi/aetherion-bus.md`) the rights fold into READ
//! (execute, read files, read directories) and WRITE (everything else),
//! `/proc`, `/sys` and `/dev` keep their own capabilities (their rules are
//! accepted and change nothing), and a process holds at most 64 scopes.

use std::io;
use std::os::fd::{AsFd, OwnedFd};
use std::path::Path;

use rustix::fs::{Mode, OFlags};

use crate::sys::probe as sys;

/// `LANDLOCK_ACCESS_FS_*`.
pub mod access {
    /// Execute a file.
    pub const EXECUTE: u64 = 1 << 0;
    /// Open a file for writing.
    pub const WRITE_FILE: u64 = 1 << 1;
    /// Open a file for reading.
    pub const READ_FILE: u64 = 1 << 2;
    /// List a directory.
    pub const READ_DIR: u64 = 1 << 3;
    /// Remove a directory.
    pub const REMOVE_DIR: u64 = 1 << 4;
    /// Remove (unlink) a file.
    pub const REMOVE_FILE: u64 = 1 << 5;
    /// Make a character device.
    pub const MAKE_CHAR: u64 = 1 << 6;
    /// Make a directory.
    pub const MAKE_DIR: u64 = 1 << 7;
    /// Make a regular file.
    pub const MAKE_REG: u64 = 1 << 8;
    /// Make a socket.
    pub const MAKE_SOCK: u64 = 1 << 9;
    /// Make a FIFO.
    pub const MAKE_FIFO: u64 = 1 << 10;
    /// Make a block device.
    pub const MAKE_BLOCK: u64 = 1 << 11;
    /// Make a symbolic link.
    pub const MAKE_SYM: u64 = 1 << 12;
    /// Link or rename a file into another directory (ABI 2).
    pub const REFER: u64 = 1 << 13;
    /// Truncate a file (ABI 3).
    pub const TRUNCATE: u64 = 1 << 14;
    /// Every right of ABI 1.
    pub const ABI1: u64 = (1 << 13) - 1;
    /// Every right of ABI 3.
    pub const ABI3: u64 = (1 << 15) - 1;
    /// What a rule on a file (not a directory) may grant.
    pub const FILE: u64 = EXECUTE | WRITE_FILE | READ_FILE | TRUNCATE;
    /// Read files and list directories.
    pub const READ: u64 = READ_FILE | READ_DIR;
    /// Read and execute.
    pub const READ_EXEC: u64 = READ | EXECUTE;
    /// Every right: read, write, execute, make and remove.
    pub const READ_WRITE: u64 = ABI3;
}

/// The Landlock ABI version the kernel offers (`EOPNOTSUPP`/`ENOSYS`
/// without Landlock).
pub fn abi() -> crate::Result<u32> {
    sys::landlock_abi()
}

/// The rights a ruleset handles under ABI `abi`: every one it knows (0
/// without Landlock).
pub fn handled(abi: u32) -> u64 {
    match abi {
        0 => 0,
        1 => access::ABI1,
        2 => access::ABI1 | access::REFER,
        _ => access::ABI3,
    }
}

/// The rights a rule on a path may name: those `handled`, and on a file
/// only the file rights.
pub fn rule_rights(handled: u64, wanted: u64, dir: bool) -> u64 {
    wanted & handled & if dir { u64::MAX } else { access::FILE }
}

/// A ruleset being built.
#[derive(Debug)]
pub struct Ruleset {
    fd: OwnedFd,
    handled: u64,
    rules: usize,
}

impl Ruleset {
    /// A ruleset handling `handled` (see [`handled`]): every right it
    /// handles is denied wherever no rule grants it.
    pub fn new(handled: u64) -> crate::Result<Self> {
        Ok(Self { fd: sys::landlock_ruleset(handled)?, handled, rules: 0 })
    }

    /// Grant `wanted` beneath `path` (a directory and everything under it,
    /// or one file), cut to what the ruleset handles and the path's kind
    /// allows. `Ok(false)` when there is nothing to grant there: the path
    /// does not exist (or, a terminal, is not this process's), or none of
    /// `wanted` applies.
    pub fn allow(&mut self, path: &Path, wanted: u64) -> crate::Result<bool> {
        let fd = match rustix::fs::open(path, OFlags::PATH | OFlags::CLOEXEC, Mode::empty()) {
            Ok(fd) => fd,
            Err(e) if e == rustix::io::Errno::NOENT || e == rustix::io::Errno::NXIO => return Ok(false),
            Err(e) => return Err(io::Error::from(e)),
        };
        let dir = rustix::fs::fstat(&fd)
            .map(|st| rustix::fs::FileType::from_raw_mode(st.st_mode) == rustix::fs::FileType::Directory)
            .or_else(|_| std::fs::metadata(path).map(|m| m.is_dir()))?;
        let rights = rule_rights(self.handled, wanted, dir);
        if rights == 0 {
            return Ok(false);
        }
        sys::landlock_add_beneath(self.fd.as_fd(), fd.as_fd(), rights)?;
        self.rules += 1;
        Ok(true)
    }

    /// The rules added.
    pub fn rules(&self) -> usize {
        self.rules
    }

    /// Set `no_new_privs`, then confine this process and every process it
    /// starts to the rules, for good.
    pub fn restrict_self(self) -> crate::Result<()> {
        sys::prctl(38, 1, 0, 0, 0)?; // PR_SET_NO_NEW_PRIVS
        sys::landlock_restrict_self(self.fd.as_fd())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rights_by_abi_and_kind() {
        assert_eq!(handled(0), 0);
        assert_eq!(handled(1), 0x1fff);
        assert_eq!(handled(2), 0x3fff);
        assert_eq!(handled(3), 0x7fff);
        assert_eq!(handled(6), 0x7fff, "a later ABI: the rights this one knows");
        assert_eq!(rule_rights(handled(3), access::READ_WRITE, true), 0x7fff);
        assert_eq!(rule_rights(handled(3), access::READ_WRITE, false), access::FILE);
        assert_eq!(rule_rights(handled(1), access::READ_WRITE, false), access::FILE & !access::TRUNCATE);
        assert_eq!(rule_rights(handled(3), access::READ, false), access::READ_FILE);
        assert_eq!(rule_rights(handled(3), access::READ_EXEC, true), 1 | 4 | 8);
    }

    /// On the host (Linux): a thread confined beneath one directory writes
    /// there and is refused everywhere else; a missing path adds nothing.
    #[test]
    fn confines_a_thread_on_linux() {
        let Ok(abi) = abi() else { return }; // a kernel without Landlock
        if abi == 0 {
            return;
        }
        let dir = std::env::temp_dir().join(format!("sdk-landlock-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("scratch directory");
        let outside = std::env::temp_dir().join(format!("sdk-landlock-out-{}", std::process::id()));
        std::fs::write(&outside, b"x").expect("a file outside");
        let mut rs = Ruleset::new(handled(abi)).expect("a ruleset");
        assert!(rs.allow(&dir, access::READ_WRITE).expect("a rule"));
        assert!(!rs.allow(&dir.join("missing"), access::READ).expect("no rule"));
        assert_eq!(rs.rules(), 1);
        let (inside, out) = (dir.join("inside"), outside.clone());
        let status = std::thread::spawn(move || {
            // Linux restricts the calling thread (Aetherion the whole
            // process): a thread of its own keeps the test process free.
            rs.restrict_self().expect("confined");
            let wrote = std::fs::write(&inside, b"ok").is_ok();
            let read_out = std::fs::read(&out).map_err(|e| e.raw_os_error());
            (wrote, read_out)
        })
        .join()
        .expect("the confined thread");
        assert!(status.0, "a write beneath the rule");
        assert_eq!(status.1, Err(Some(13)), "EACCES outside");
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_file(&outside);
    }
}
