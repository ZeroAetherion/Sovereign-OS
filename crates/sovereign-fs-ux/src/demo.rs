// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! The demo home directory every image ships (`/home/user`): the file
//! manager opens there, and the smoke test's reference frames list the same
//! files from a [`crate::fs::MemFs`] built from [`FILES`].

use crate::fs::MemFs;

/// The demo home.
pub const HOME: &str = "/home/user";

/// Files under [`HOME`]: relative path, contents.
pub const FILES: &[(&str, &str)] = &[
    (
        "Documents/welcome.txt",
        "Welcome to Sovereign OS.\nFiles are indexed with BLAKE3: try /find in the Quick Box (Ctrl+Space).\n",
    ),
    ("Documents/recipes.md", "# Breakfast\n\nToast with orange marmalade and a strong coffee.\n"),
    ("Projects/plan.md", "# Plan\n\n1. Boot the USB stick.\n2. Open Files and take a snapshot.\n"),
    ("notes.txt", "Shopping: bread, butter, marmalade, coffee.\nCall the bike shop.\n"),
    ("todo.txt", "- Back up the photos\n- Try the snapshot rollback\n"),
];

/// [`FILES`] as a [`MemFs`] (with `/home/user` and its folders).
pub fn memfs() -> MemFs {
    let mut fs = MemFs::new();
    fs.dirs(HOME);
    for (rel, text) in FILES {
        fs.file(&format!("{HOME}/{rel}"), text.len() as u64);
    }
    fs
}
