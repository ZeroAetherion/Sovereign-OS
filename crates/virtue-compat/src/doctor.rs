// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! `virtue-compat doctor`: what a program needs and whether this machine
//! has it. Kernel gaps are named by their upstream issue, so the report
//! says what to wait for rather than what to work around.

use std::io;
use std::path::Path;

use crate::layout::{BASH, CA_BUNDLE, DATA, Layout, MUSL_LIBC, MUSL_LOADER};

/// What the checks ask of the machine (the real one or a test's).
pub trait Machine {
    /// Whether `path` exists.
    fn exists(&self, path: &Path) -> bool;
    /// Bind and drop an `AF_INET` socket on `127.0.0.1` (PUI-27).
    fn inet_loopback(&self) -> io::Result<()>;
    /// Make and remove a symbolic link in a scratch directory (PUI-34).
    fn symlink(&self) -> io::Result<()>;
    /// Set a scratch file's modification time (`utimensat`, PUI-29).
    fn set_times(&self) -> io::Result<()>;
    /// The kernel's Landlock ABI version (PUI-35; `no_new_privs`, which
    /// `run` sets before it, works since v4.2.1, PUI-39).
    fn landlock(&self) -> io::Result<u32>;
    /// Open `/dev/ntsync` read-only and close it: this process holds the
    /// NT-sync capability, which `run` keeps for the program (Wine).
    fn ntsync(&self) -> io::Result<()>;
    /// Whether this process holds the W^X opt-in (kind 15 with EXECUTE,
    /// Aetherion v4.3.0, PUI-42), which `run wine` passes on to Wine.
    fn wx_compat(&self) -> io::Result<bool>;
}

/// One check's outcome.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Check {
    /// What was checked.
    pub what: &'static str,
    /// Whether it is there.
    pub ok: bool,
    /// What it found or what is missing (and why).
    pub detail: String,
}

fn check(what: &'static str, ok: bool, yes: impl Into<String>, no: impl Into<String>) -> Check {
    Check { what, ok, detail: if ok { yes.into() } else { no.into() } }
}

fn kernel(what: &'static str, r: io::Result<()>, gap: &str) -> Check {
    match r {
        Ok(()) => check(what, true, "works", ""),
        Err(e) => check(what, false, "", format!("{e} ({gap})")),
    }
}

/// Every check for running `name` under `layout`.
pub fn checks(m: &impl Machine, layout: &Layout, name: &str) -> Vec<Check> {
    let tree = "the virtue-compat tree is not on this image yet";
    let installed = if name == crate::wine::NAME {
        Some(std::path::PathBuf::from(crate::wine::WINE)).filter(|p| m.exists(p))
    } else {
        layout.find(name, |p| m.exists(p))
    };
    let not_installed = if name == crate::wine::NAME {
        crate::wine::missing()
    } else {
        format!("{name} is not installed (virtue-compat install {name} --from FILE --manifest MANIFEST)")
    };
    vec![
        check(
            "musl loader",
            m.exists(Path::new(MUSL_LOADER)) && m.exists(Path::new(MUSL_LIBC)),
            format!("{MUSL_LOADER}, {MUSL_LIBC}"),
            format!("{MUSL_LOADER} or {MUSL_LIBC} missing: {tree}"),
        ),
        check("bash (brush)", m.exists(Path::new(BASH)), BASH, format!("{BASH} missing: {tree}")),
        check("CA certificates", m.exists(Path::new(CA_BUNDLE)), CA_BUNDLE, format!("{CA_BUNDLE} missing: {tree}")),
        check(
            "program",
            installed.is_some(),
            installed.map(|p| p.display().to_string()).unwrap_or_default(),
            not_installed,
        ),
        check(
            "home",
            layout.persistent,
            format!("{} (kept across boots)", layout.home.display()),
            format!(
                "{} is on the RAM root: installs and sign-ins are gone at power-off ({})",
                layout.home.display(),
                if m.exists(Path::new(DATA)) {
                    "decision D3: no tokens on the stick until #27c's encryption is settled"
                } else {
                    "no data volume yet, #27c"
                }
            ),
        ),
        kernel("AF_INET loopback", m.inet_loopback(), "PUI-27, ZeroAetherion/Aetherion#29"),
        kernel("symbolic links", m.symlink(), "PUI-34, ZeroAetherion/Aetherion#30"),
        kernel("file times", m.set_times(), "PUI-29, ZeroAetherion/Aetherion#33"),
        match m.ntsync() {
            Ok(()) => check("NT sync", true, "/dev/ntsync opens: run keeps it for the program (Wine's waits)", ""),
            Err(e) => check(
                "NT sync",
                false,
                "",
                format!(
                    "/dev/ntsync: {e} (start virtue-compat from sovereign-sh, the line that carries it; \
                     Wine then waits through wineserver)"
                ),
            ),
        },
        match m.wx_compat() {
            Ok(true) => check(
                "W^X opt-in",
                true,
                "kind 15 held: run wine passes it on to Wine (PUI-42); every other program drops it",
                "",
            ),
            Ok(false) => check(
                "W^X opt-in",
                false,
                "",
                "kind 15 not held (start virtue-compat from sovereign-sh, the line that carries it): \
                 Wine's code pages are refused",
            ),
            Err(e) => check("W^X opt-in", false, "", format!("{e} (PUI-42, Aetherion v4.3.0)")),
        },
        match m.landlock() {
            Ok(abi) if abi > 0 => {
                check("Landlock", true, format!("ABI {abi}: run confines {name} to its home, the tree and /tmp"), "")
            }
            Ok(_) => check("Landlock", false, "", "ABI 0 (PUI-35, ZeroAetherion/Aetherion#32): run needs --unconfined"),
            Err(e) => check(
                "Landlock",
                false,
                "",
                format!("{e} (PUI-35, ZeroAetherion/Aetherion#32): run needs --unconfined"),
            ),
        },
    ]
}

/// The report: one line per check, `ok` or `missing`.
pub fn report(checks: &[Check]) -> String {
    checks.iter().map(|c| format!("{:<8} {:<17} {}\n", if c.ok { "ok" } else { "missing" }, c.what, c.detail)).collect()
}

/// The real machine, through std (and the SDK's Landlock ABI query).
#[derive(Debug)]
pub struct Real {
    /// A scratch directory the probes may use (removed after each).
    pub scratch: std::path::PathBuf,
}

impl Real {
    fn scratch(&self, tag: &str) -> io::Result<std::path::PathBuf> {
        let dir = self.scratch.join(format!("virtue-compat-doctor-{}-{tag}", std::process::id()));
        std::fs::create_dir_all(&dir)?;
        Ok(dir)
    }
}

impl Machine for Real {
    fn exists(&self, path: &Path) -> bool {
        path.exists()
    }

    fn inet_loopback(&self) -> io::Result<()> {
        std::net::TcpListener::bind(("127.0.0.1", 0)).map(drop)
    }

    fn symlink(&self) -> io::Result<()> {
        let dir = self.scratch("link")?;
        let r = std::os::unix::fs::symlink("target", dir.join("link"));
        let _ = std::fs::remove_dir_all(&dir);
        r
    }

    fn set_times(&self) -> io::Result<()> {
        let dir = self.scratch("times")?;
        let r = std::fs::File::create(dir.join("f"))
            .and_then(|f| f.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000)));
        let _ = std::fs::remove_dir_all(&dir);
        r
    }

    fn landlock(&self) -> io::Result<u32> {
        sovereign_sdk::landlock::abi()
    }

    fn ntsync(&self) -> io::Result<()> {
        std::fs::File::open("/dev/ntsync").map(drop)
    }

    fn wx_compat(&self) -> io::Result<bool> {
        sovereign_sdk::caps::wx::held()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    struct Fake {
        files: BTreeSet<&'static str>,
        inet: bool,
        landlock: bool,
        ntsync: bool,
        wx: bool,
    }

    impl Machine for Fake {
        fn exists(&self, path: &Path) -> bool {
            path.to_str().is_some_and(|p| self.files.contains(p))
        }
        fn inet_loopback(&self) -> io::Result<()> {
            if self.inet { Ok(()) } else { Err(io::Error::from_raw_os_error(97)) }
        }
        fn symlink(&self) -> io::Result<()> {
            Err(io::Error::from_raw_os_error(38))
        }
        fn set_times(&self) -> io::Result<()> {
            Ok(())
        }
        fn landlock(&self) -> io::Result<u32> {
            if self.landlock { Ok(3) } else { Err(io::Error::from_raw_os_error(95)) }
        }
        fn ntsync(&self) -> io::Result<()> {
            if self.ntsync { Ok(()) } else { Err(io::Error::from_raw_os_error(13)) }
        }
        fn wx_compat(&self) -> io::Result<bool> {
            Ok(self.wx)
        }
    }

    #[test]
    fn todays_guest_and_a_ready_one() {
        let guest = Fake { files: BTreeSet::new(), inet: false, landlock: false, ntsync: false, wx: false };
        let c = checks(&guest, &Layout::ram(), "claude");
        let r = report(&c);
        assert!(r.contains("missing  musl loader"), "{r}");
        assert!(r.contains("claude is not installed"), "{r}");
        assert!(r.contains("PUI-27, ZeroAetherion/Aetherion#29"), "{r}");
        assert!(r.contains("PUI-34, ZeroAetherion/Aetherion#30"), "{r}");
        assert!(r.contains("ok       file times"), "{r}");
        assert!(r.contains("no data volume yet, #27c"), "{r}");
        assert!(r.contains("(PUI-35, ZeroAetherion/Aetherion#32): run needs --unconfined"), "{r}");
        assert!(r.contains("missing  NT sync           /dev/ntsync: Permission denied"), "{r}");
        assert!(r.contains("missing  W^X opt-in        kind 15 not held"), "{r}");
        let ready = Fake {
            files: [MUSL_LOADER, MUSL_LIBC, BASH, CA_BUNDLE, DATA, "/var/lib/virtue-compat/home/.local/bin/claude"]
                .into_iter()
                .collect(),
            inet: true,
            landlock: true,
            ntsync: true,
            wx: true,
        };
        let c = checks(&ready, &Layout::ram(), "claude");
        let missing: Vec<_> = c.iter().filter(|c| !c.ok).map(|c| c.what).collect();
        assert_eq!(missing, ["home", "symbolic links"]);
        let r = report(&c);
        assert!(r.contains("decision D3"));
        assert!(
            r.contains("ok       Landlock          ABI 3: run confines claude to its home, the tree and /tmp"),
            "{r}"
        );
        assert!(r.contains("ok       NT sync           /dev/ntsync opens: run keeps it"), "{r}");
        assert!(r.contains("ok       W^X opt-in        kind 15 held: run wine passes it on to Wine"), "{r}");
        // Wine is a profile: the program row is its tree.
        let r = report(&checks(&guest, &Layout::ram(), "wine"));
        assert!(r.contains("missing  program           Wine is not on this image"), "{r}");
        let mut wine = ready;
        wine.files.insert(crate::wine::WINE);
        let c = checks(&wine, &Layout::ram(), "wine");
        assert!(c.iter().any(|c| c.what == "program" && c.ok && c.detail == crate::wine::WINE));
    }
}
