// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MIT OR Apache-2.0
//! The one step of starting a program on a pseudo-terminal that needs
//! `unsafe`: the hook std runs in the child between `fork` and `exec`
//! (`CommandExt::pre_exec`), which makes the child lead a new session whose
//! controlling terminal is the pty.
//!
//! Everything that allocates or can take a lock happens in the parent,
//! before `fork`: std builds the program path, argv and envp as C strings
//! when the command is set up and spawned, and [`crate::pty::spawn`] opens
//! `/dev/pts/N` (the path from `TIOCGPTN`) and hands std the descriptors
//! it `dup2`s onto 0, 1 and 2. The hook itself only makes two raw system
//! calls through rustix's `linux_raw` backend.

use std::os::fd::OwnedFd;
use std::os::unix::process::CommandExt;
use std::process::Command;

/// Make `cmd`'s child call `setsid()` and then `ioctl(TIOCSCTTY)` on
/// `ctty` (a descriptor of the pty slave, close-on-exec) before it execs,
/// so the slave becomes the new session's controlling terminal. A failure
/// of either call makes `spawn` fail with that error.
pub(crate) fn new_session_on(cmd: &mut Command, ctty: OwnedFd) {
    let hook = move || -> std::io::Result<()> {
        rustix::process::setsid()?;
        rustix::process::ioctl_tiocsctty(&ctty)?;
        Ok(())
    };
    // SAFETY: `pre_exec` is unsafe because the hook runs in the forked
    // child, where only async-signal-safe work is sound (another thread of
    // the parent may have held the allocator's or another lock at the
    // fork). The hook allocates nothing and takes no lock: `setsid` and
    // `ioctl(TIOCSCTTY)` are single raw syscalls (rustix `linux_raw`, no
    // libc), an error becomes `io::Error::from_raw_os_error` (no
    // allocation), and `ctty` is an already-open descriptor captured by
    // move. Everything the child needs (C strings, the opened slave) was
    // built in the parent before `spawn` forks.
    #[allow(unsafe_code)]
    unsafe {
        cmd.pre_exec(hook);
    }
}
