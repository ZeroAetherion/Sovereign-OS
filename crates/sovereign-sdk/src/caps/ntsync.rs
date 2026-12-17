// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MIT OR Apache-2.0
//! NT synchronization (`/dev/ntsync`, capability kind 3) only on the line
//! from init to `virtue-compat`.
//!
//! Aetherion gives every process its NT-sync capability by default, READ |
//! WRITE like the volume (open the device, create and use objects; the
//! kernel checks it on every call). Wine 11 needs it in every process it
//! starts (`wineserver` opens the device and creates the objects, each
//! client waits on and signals the descriptors it is passed), and those
//! all descend from `virtue-compat run`, which keeps it ([`LINE`]'s last
//! stop). No native program needs it, and a capability only narrows down a
//! process tree, so each program on the line closes it in its child scope
//! at start ([`close`]) and opens it again only around the fork of the next
//! program on the line ([`spawn`]): the session (`sovereign-compositor`,
//! or `sovereign-sh` on the console), `sovereign-shell`,
//! `sovereign-terminal`, `sovereign-sh`, and `virtue-compat` (directly or
//! through `/bin/claude`). Every other program they start holds none.

use std::io;

use super::{Kind, READ, WRITE};

/// The programs that may hold the NT-sync capability, by the path they are
/// started from: the line from init's session down to `virtue-compat`.
pub const LINE: [&str; 6] = [
    "/bin/sovereign-compositor",
    "/bin/sovereign-shell",
    "/bin/sovereign-terminal",
    "/bin/sovereign-sh",
    "/bin/virtue-compat",
    "/bin/claude",
];

/// The NT-sync rights a child started from `program` may hold: READ |
/// WRITE on the [`LINE`], nothing anywhere else.
pub fn rights(program: &str) -> u8 {
    if LINE.contains(&program) { READ | WRITE } else { 0 }
}

/// Give no child of this process the NT-sync capability until [`spawn`]
/// opens it for one. Nothing to do on a kernel without capability scopes.
pub fn close() -> io::Result<()> {
    if !super::supported() {
        return Ok(());
    }
    super::set_child_scope(Some(Kind::Ntsync), 0)
}

/// Run `start`, the fork of `program`, with the NT-sync capability open to
/// [`rights`]`(program)` in this process's child scope, and close it again
/// after. Only for a process whose other threads do not fork meanwhile (the
/// scope is the process's). Returns `start`'s result and whether the scope
/// could be opened and closed; a program off the [`LINE`] changes nothing.
pub fn spawn<T>(program: &str, start: impl FnOnce() -> T) -> (T, io::Result<()>) {
    let r = rights(program);
    if r == 0 || !super::supported() {
        return (start(), Ok(()));
    }
    let opened = super::set_child_scope(Some(Kind::Ntsync), r);
    let started = start();
    let closed = super::set_child_scope(Some(Kind::Ntsync), 0);
    (started, opened.and(closed))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_line_to_virtue_compat() {
        for p in LINE {
            assert_eq!(rights(p), READ | WRITE, "{p}");
        }
        for p in [
            "/bin/sovereign-ai",
            "/bin/sovereign-monitor",
            "/bin/sovereign-files",
            "/bin/sovereign-browser",
            "/bin/gabriel-net-angel",
            "/bin/uriel-index-angel",
            "/bin/raphael-flight-angel",
            "/usr/lib/virtue-compat/bin/bash",
            "/usr/lib/virtue-compat/bin/cat",
            "/usr/lib/virtue-compat/bin/xdg-open",
            "/bin/nettest",
            "virtue-compat",
            "/bin/virtue-compat2",
            "",
        ] {
            assert_eq!(rights(p), 0, "{p}");
        }
    }

    #[test]
    fn off_the_line_nothing_is_opened() {
        // A program off the line runs with the scope untouched (on this
        // host the kernel has no scopes at all: nothing to report).
        let (v, r) = spawn("/bin/sovereign-monitor", || 7);
        assert_eq!(v, 7);
        assert!(r.is_ok());
    }
}
