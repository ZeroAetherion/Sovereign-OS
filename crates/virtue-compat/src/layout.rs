// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! Where things live.
//!
//! The tree on the image (read-only, from xtask): musl's loader in `/lib`
//! (its second name a symbolic link to it), the shell and commands in
//! [`LIB_BIN`] (coreutils' names symbolic links to its one binary), the CA
//! bundle. What the user installs and their sign-ins live under the home,
//! `~/.local/bin/NAME` a symbolic link to the version installed.

use std::path::{Path, PathBuf};

/// The tree's commands: `bash` (brush), the uutils, `xdg-open`.
pub const LIB_BIN: &str = "/usr/lib/virtue-compat/bin";
/// musl's loader, as programs name it in `PT_INTERP`.
pub const MUSL_LOADER: &str = "/lib/ld-musl-x86_64.so.1";
/// musl's `libc.so` under the name programs list as `NEEDED` (and the
/// vendor's installer looks for to pick its musl build).
pub const MUSL_LIBC: &str = "/lib/libc.musl-x86_64.so.1";
/// The shell programs get (`SHELL`, `CLAUDE_CODE_SHELL`): brush, MIT.
pub const BASH: &str = "/usr/lib/virtue-compat/bin/bash";
/// Mozilla's roots as PEM.
pub const CA_BUNDLE: &str = "/etc/ssl/certs/ca-certificates.crt";
/// The persistent data volume (#27c), once it exists.
pub const DATA: &str = "/data";

/// The directories a program runs in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Layout {
    /// `HOME`: installed programs (`.local`), their settings and sign-ins.
    pub home: PathBuf,
    /// `XDG_RUNTIME_DIR`, always in RAM.
    pub runtime: PathBuf,
    /// Whether the home outlives a power-off.
    pub persistent: bool,
}

impl Layout {
    /// On the RAM root: everything is gone at power-off (decision D3, until
    /// #27c's encryption at rest is settled).
    pub fn ram() -> Self {
        Self {
            home: PathBuf::from("/var/lib/virtue-compat/home"),
            runtime: PathBuf::from("/run/virtue-compat"),
            persistent: false,
        }
    }

    /// Where a program's installed copies go: `~/.local/bin`.
    pub fn local_bin(&self) -> PathBuf {
        self.home.join(".local/bin")
    }

    /// Where `install --from` keeps each version:
    /// `~/.local/share/virtue-compat/NAME/VERSION/NAME`.
    pub fn version_path(&self, name: &str, version: &str) -> PathBuf {
        self.home.join(".local/share/virtue-compat").join(name).join(version).join(name)
    }

    /// The program `name` as `PATH` finds it: the tree first, then
    /// `~/.local/bin`. `exists` says whether a path is a file.
    pub fn find(&self, name: &str, exists: impl Fn(&Path) -> bool) -> Option<PathBuf> {
        if name.is_empty() || name.contains('/') || name == "." || name == ".." {
            return None;
        }
        [PathBuf::from(LIB_BIN), self.local_bin()].into_iter().map(|d| d.join(name)).find(|p| exists(p))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ram_layout_and_lookups() {
        let l = Layout::ram();
        assert!(!l.persistent);
        assert_eq!(l.local_bin(), Path::new("/var/lib/virtue-compat/home/.local/bin"));
        assert_eq!(
            l.version_path("claude", "2.1.347"),
            Path::new("/var/lib/virtue-compat/home/.local/share/virtue-compat/claude/2.1.347/claude")
        );
        let installed = |p: &Path| p == Path::new("/var/lib/virtue-compat/home/.local/bin/claude");
        assert_eq!(l.find("claude", installed), Some(l.local_bin().join("claude")));
        // The tree comes first.
        assert_eq!(l.find("bash", |_| true), Some(PathBuf::from(BASH)));
        for bad in ["", ".", "..", "../claude", "/bin/claude", "a/b"] {
            assert_eq!(l.find(bad, |_| true), None, "{bad}");
        }
    }
}
