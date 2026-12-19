// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MIT OR Apache-2.0
//! The line from init's session to `virtue-compat`: the capabilities only
//! Wine needs, NT sync ([`super::ntsync`], kind 3) and the W^X opt-in
//! ([`super::wx`], kind 15), closed together at a carrier's start and
//! opened together around the fork of the next program on the line. Every
//! carrier (the compositor, `sovereign-shell`, `sovereign-terminal`,
//! `sovereign-sh`) goes through here, so the two kinds cannot drift apart.

use std::io;

use super::{ntsync, wx};

/// Close both kinds in this process's child scope ([`ntsync::close`],
/// [`wx::close`]).
pub fn close() -> io::Result<()> {
    let n = ntsync::close();
    let w = wx::close();
    n.and(w)
}

/// Run `start`, the fork of `program`, with each kind open as far as its
/// line allows `program` ([`ntsync::spawn`], [`wx::spawn`]). Returns
/// `start`'s result and whether every scope could be opened and closed.
pub fn spawn<T>(program: &str, start: impl FnOnce() -> T) -> (T, io::Result<()>) {
    let ((started, w), n) = ntsync::spawn(program, || wx::spawn(program, start));
    (started, n.and(w))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::caps::{EXECUTE, READ, WRITE};

    #[test]
    fn what_each_program_may_be_given() {
        let both = |p: &str| (ntsync::rights(p), wx::rights(p));
        assert_eq!(both("/bin/sovereign-shell"), (READ | WRITE, EXECUTE));
        assert_eq!(both("/bin/virtue-compat"), (READ | WRITE, EXECUTE));
        // `claude` waits on NT sync through `run` but never maps W+X.
        assert_eq!(both("/bin/claude"), (READ | WRITE, 0));
        assert_eq!(both("/bin/sovereign-browser"), (0, 0));
        let (v, r) = spawn("/bin/sovereign-monitor", || "started");
        assert_eq!(v, "started");
        assert!(r.is_ok());
        assert!(close().is_ok(), "no scopes on this host: nothing to close");
    }
}
