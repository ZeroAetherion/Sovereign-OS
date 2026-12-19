// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MIT OR Apache-2.0
//! The W^X compatibility opt-in (Aetherion v4.3.0, PUI-42, capability kind
//! 15, `docs/abi/aetherion-compat.md` section 2) only on the line from init
//! to `virtue-compat run wine`.
//!
//! Aetherion's user memory is W^X. Wine's pure WoW64 needs a few writable
//! code pages, so a process holding kind 15 with EXECUTE may call
//! `prctl(PR_AETHERION_WX, ENABLE)` ([`enable`]) and then map private memory
//! writable and executable. The opt-in belongs to the process's memory and
//! ends at `execve`, so the program that needs it turns it on itself (Wine,
//! in its own process); what Sovereign OS decides is who holds the
//! capability.
//!
//! The kernel hands kind 15 to the processes it starts (init), and never
//! puts it in a default child scope: a child holds it only when its
//! parent's scope names it (`SET_CHILD_SCOPE(15, EXECUTE)`;
//! `SET_CHILD_SCOPE(0, ..)` leaves it alone), and a child inherits its
//! parent's child scope. So each program on [`LINE`] closes it at start
//! ([`close`], undoing what its parent's scope passed on) and opens it only
//! around the fork of the next program on the line ([`spawn`]), exactly as
//! NT sync ([`super::ntsync`]). The line is NT sync's without `/bin/claude`:
//! no Linux CLI ever needs it. At its end `virtue-compat` keeps it only for
//! `run wine`, which passes it on to Wine and what Wine starts; plain `run`
//! drops it for good.

use std::io;

use super::{EXECUTE, Kind};
use crate::sys::aetherion as sys;

/// The programs that may hold the W^X opt-in capability, by the path they
/// are started from: init's session down to `virtue-compat`.
pub const LINE: [&str; 5] = [
    "/bin/sovereign-compositor",
    "/bin/sovereign-shell",
    "/bin/sovereign-terminal",
    "/bin/sovereign-sh",
    "/bin/virtue-compat",
];

/// The kind-15 rights a child started from `program` may hold: EXECUTE on
/// the [`LINE`], nothing anywhere else.
pub fn rights(program: &str) -> u8 {
    if LINE.contains(&program) { EXECUTE } else { 0 }
}

/// Give no child of this process the W^X opt-in until [`spawn`] opens it
/// for one. Nothing to do on a kernel without capability scopes.
pub fn close() -> io::Result<()> {
    if !super::supported() {
        return Ok(());
    }
    super::set_child_scope(Some(Kind::WxCompat), 0)
}

/// Run `start`, the fork of `program`, with the W^X opt-in open to
/// [`rights`]`(program)` in this process's child scope, and close it again
/// after (the same rules as [`super::ntsync::spawn`]).
pub fn spawn<T>(program: &str, start: impl FnOnce() -> T) -> (T, io::Result<()>) {
    let r = rights(program);
    if r == 0 || !super::supported() {
        return (start(), Ok(()));
    }
    let opened = super::set_child_scope(Some(Kind::WxCompat), r);
    let started = start();
    let closed = super::set_child_scope(Some(Kind::WxCompat), 0);
    (started, opened.and(closed))
}

/// Whether this process holds kind 15 with EXECUTE (it may [`enable`]).
pub fn held() -> io::Result<bool> {
    Ok(super::list()?.iter().any(|c| c.kind == Some(Kind::WxCompat) && c.rights & EXECUTE != 0))
}

/// Turn the opt-in on for this process's memory (`ENABLE`): `EPERM`
/// without the capability or under `PR_SET_MDWE`'s `REFUSE_EXEC_GAIN`. It
/// lasts until the next `execve`.
pub fn enable() -> io::Result<()> {
    sys::wx_enable()
}

/// Whether this process's memory is opted in (`GET`).
pub fn enabled() -> io::Result<bool> {
    sys::wx_enabled()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_line_to_virtue_compat_and_never_claude() {
        for p in LINE {
            assert_eq!(rights(p), EXECUTE, "{p}");
            assert!(super::super::ntsync::LINE.contains(&p), "{p} is on NT sync's line too");
        }
        for p in [
            "/bin/claude",
            "/bin/sovereign-ai",
            "/bin/sovereign-monitor",
            "/bin/sovereign-files",
            "/bin/sovereign-browser",
            "/bin/gabriel-net-angel",
            "/bin/uriel-index-angel",
            "/bin/raphael-flight-angel",
            "/usr/lib/virtue-compat/bin/bash",
            "/usr/lib/virtue-compat/bin/xdg-open",
            "/bin/compat-probe",
            "virtue-compat",
            "",
        ] {
            assert_eq!(rights(p), 0, "{p}");
        }
    }

    #[test]
    fn off_the_line_nothing_is_opened_and_linux_has_no_opt_in() {
        let (v, r) = spawn("/bin/sovereign-monitor", || 7);
        assert_eq!(v, 7);
        assert!(r.is_ok());
        // Linux has no PR_AETHERION_WX (EINVAL) and no capability list.
        assert!(enable().is_err());
        assert!(enabled().is_err());
        assert!(held().is_err());
    }
}
