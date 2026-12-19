// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! The Wine profile of `run` (Phase 5 M2, `docs/phase5-m2-sovereign-wine-spec.md`
//! section 6): `virtue-compat run wine [--prefix NAME] [--file PATH | ARGS..]`.
//! `wine` is a built-in profile, not an installed program: Wine itself is
//! the pinned `ZeroAetherion/sovereign-wine` prebuilt under [`TREE`], on
//! images built with `cargo xtask usb-image --wine` only.
//!
//! **Prefixes.** Each program gets a prefix of its own, so one program's
//! registry, `drive_c` and settings never touch another's:
//! - a program inside a prefix's `drive_c` runs in that prefix (an
//!   installer's program runs where it was installed);
//! - any other program gets `NAME-HASH`, its file name's stem and the
//!   first 8 hex digits of the SHA-256 of its absolute path ([`prefix_for`]);
//! - `--prefix NAME` chooses one, and `run wine` alone uses `default`.
//!
//! A new prefix goes on the encrypted data volume, `/data/virtue-compat/wine`,
//! when `/data` is mounted (PID 1 unlocks it at boot) with at least
//! [`DATA_MIN_FREE`] free, and otherwise on the RAM root under the home
//! (decision D3: gone at power-off); one that exists stays where it is
//! ([`place`]). A missing prefix is created first (`wineboot --init`) and its
//! graphics driver set ([`graphics`]).
//!
//! **Scope.** `run`'s capability scope (Volume, Net and Ntsync READ|WRITE)
//! plus the data volume (READ|WRITE, for prefixes on `/data`) and the W^X
//! opt-in (kind 15, EXECUTE; Aetherion v4.3.0, PUI-42, decision D-W1):
//! [`crate::scope::WINE_KEEP`]. The opt-in is passed on to Wine and every
//! process it starts; Wine turns it on in its own processes
//! (`prctl(PR_AETHERION_WX, ENABLE)`), since it ends at `execve`. Landlock
//! adds [`TREE`] read-execute, the prefixes' directory read-write-execute
//! and, for a double-clicked program, that one file read-execute
//! ([`landlock_rules`]).

use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::layout::Layout;
use crate::scope::Access;

/// The Wine prebuilt's tree.
pub const TREE: &str = "/usr/lib/sovereign-wine";
/// Its programs.
pub const BIN: &str = "/usr/lib/sovereign-wine/bin";
/// `wine`.
pub const WINE: &str = "/usr/lib/sovereign-wine/bin/wine";
/// `wineserver`.
pub const WINESERVER: &str = "/usr/lib/sovereign-wine/bin/wineserver";
/// The Sovereign OS display driver (M2b); without it, `Graphics=null`.
pub const DRIVER: &str = "/usr/lib/sovereign-wine/lib/wine/x86_64-unix/winesovereign.so";
/// The prefixes on the data volume.
pub const DATA_PREFIXES: &str = "/data/virtue-compat/wine";
/// The prefix `run wine` uses without a program or `--prefix`.
pub const DEFAULT: &str = "default";
/// The file whose absence means a prefix must be created.
pub const SYSTEM_REG: &str = "system.reg";
/// The program name of the profile.
pub const NAME: &str = "wine";
/// The environment variable the desktop programs set: a session can show
/// Wine's windows.
pub const DESKTOP_VARS: [&str; 2] = ["SOVEREIGN_DESKTOP", "SOVEREIGN_TERMINAL"];

/// Why Wine cannot run on this image.
pub fn missing() -> String {
    format!(
        "Wine is not on this image: {WINE} is missing (an image built with `cargo xtask usb-image --wine` carries it)"
    )
}

/// Whether `/proc/mounts` text `mounts` has a file system mounted at `at`.
pub fn mounted(mounts: &str, at: &str) -> bool {
    mounts.lines().any(|l| l.split_whitespace().nth(1) == Some(at))
}

/// The least free space `/data` must have for a new prefix there: a Wine
/// 11 prefix is about 150 MiB once `wineboot` has filled it, and the
/// program needs room beside it.
pub const DATA_MIN_FREE: u64 = 256 << 20;

/// The prefixes' directory on the RAM root, under the home.
pub fn ram_prefixes(layout: &Layout) -> PathBuf {
    layout.home.join(".local/share/virtue-compat/wine")
}

/// What `/data` offers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Data {
    /// Not mounted (no `SOVDATA`, or left locked this boot).
    Absent,
    /// Mounted, but its free space is unknown (Aetherion's `statfs`, through v4.3.0,
    /// reports no blocks: draft PUI-47).
    Unknown,
    /// Mounted with this many bytes free.
    Free(u64),
}

/// Where a prefix lives.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    /// The prefixes' directory.
    pub root: PathBuf,
    /// Whether it outlasts the boot.
    pub persistent: bool,
    /// Why it is not on `/data` although `/data` is mounted.
    pub note: Option<String>,
}

/// Where prefix `name` lives. A prefix that exists stays where it is
/// (`exists` asks whether `root/name/system.reg` is there): on `/data`, or
/// on the RAM root for the rest of this boot. A new one goes on `/data`
/// when it is mounted with at least [`DATA_MIN_FREE`] free, else on the
/// RAM root (so a small data volume never fills up with a prefix).
pub fn place(layout: &Layout, name: &str, data: Data, exists: impl Fn(&Path) -> bool) -> Place {
    let (on_data, on_ram) = (PathBuf::from(DATA_PREFIXES), ram_prefixes(layout));
    let at_data = Place { root: on_data.clone(), persistent: true, note: None };
    let at_ram = |note: Option<String>| Place { root: on_ram.clone(), persistent: layout.persistent, note };
    if data != Data::Absent && exists(&on_data.join(name).join(SYSTEM_REG)) {
        return at_data;
    }
    if exists(&on_ram.join(name).join(SYSTEM_REG)) {
        return at_ram(
            (data != Data::Absent).then(|| format!("prefix {name} already exists on the RAM root this boot")),
        );
    }
    match data {
        Data::Absent => at_ram(None),
        Data::Free(free) if free >= DATA_MIN_FREE => at_data,
        Data::Free(free) => at_ram(Some(format!(
            "/data has {} MiB free, a new prefix wants at least {} MiB",
            free >> 20,
            DATA_MIN_FREE >> 20
        ))),
        Data::Unknown => at_ram(Some("/data does not report its free space (draft PUI-47)".into())),
    }
}

/// Whether `name` may name a prefix: 1 to 64 of `a-z 0-9 . _ -`, not
/// starting with a dot.
pub fn prefix_name_ok(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && !name.starts_with('.')
        && name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"._-".contains(&b))
}

/// The prefix program `exe` (an absolute path) runs in, with the
/// prefixes' directories `roots`.
pub fn prefix_for(exe: &Path, roots: &[&Path]) -> String {
    // Installed into a prefix: that one.
    for root in roots {
        let Ok(rest) = exe.strip_prefix(root) else { continue };
        let mut parts = rest.components().map(|c| c.as_os_str().to_string_lossy().into_owned());
        if let (Some(name), Some(drive)) = (parts.next(), parts.next())
            && drive == "drive_c"
            && prefix_name_ok(&name)
        {
            return name;
        }
    }
    let stem = exe.file_stem().map(|s| s.to_string_lossy().to_lowercase()).unwrap_or_default();
    let mut clean = String::new();
    for c in stem.chars() {
        let c = if c.is_ascii_lowercase() || c.is_ascii_digit() { c } else { '-' };
        if !(c == '-' && (clean.is_empty() || clean.ends_with('-'))) {
            clean.push(c);
        }
        if clean.len() >= 40 {
            break;
        }
    }
    let clean = clean.trim_end_matches('-');
    let hash = Sha256::digest(exe.as_os_str().as_encoded_bytes());
    let short: String = hash.iter().take(4).map(|b| format!("{b:02x}")).collect();
    if clean.is_empty() { format!("program-{short}") } else { format!("{clean}-{short}") }
}

/// The graphics driver a new prefix gets: `sovereign` when the driver is
/// on the image and a desktop session started Wine, else `null`.
pub fn graphics(driver_present: bool, inherited: &[(String, String)]) -> &'static str {
    let desktop = inherited.iter().any(|(k, v)| DESKTOP_VARS.contains(&k.as_str()) && v == "1");
    if driver_present && desktop { "sovereign" } else { "null" }
}

/// `run`'s environment `base` (sorted) with Wine's added: the prefix, no
/// debug output, no Mono or Gecko prompt, Wine's programs first on `PATH`.
pub fn environment(mut base: Vec<(String, String)>, prefix: &Path) -> Vec<(String, String)> {
    let path = base.iter().find(|(k, _)| k == "PATH").map(|(_, v)| v.clone()).unwrap_or_default();
    base.retain(|(k, _)| !matches!(k.as_str(), "PATH" | "WINEPREFIX" | "WINEDEBUG" | "WINEDLLOVERRIDES"));
    base.extend([
        ("PATH".to_string(), if path.is_empty() { BIN.to_string() } else { format!("{BIN}:{path}") }),
        ("WINEPREFIX".to_string(), prefix.display().to_string()),
        ("WINEDEBUG".to_string(), "-all".to_string()),
        ("WINEDLLOVERRIDES".to_string(), "mscoree,mshtml=".to_string()),
    ]);
    base.sort();
    base
}

/// `run`'s Landlock rules `base` with Wine's added.
pub fn landlock_rules(mut base: Vec<(String, Access)>, prefixes: &Path, exe: Option<&Path>) -> Vec<(String, Access)> {
    base.push((TREE.to_string(), Access::ReadExec));
    base.push((prefixes.display().to_string(), Access::ReadWrite));
    if let Some(exe) = exe {
        base.push((exe.display().to_string(), Access::ReadExec));
    }
    base
}

/// The program's arguments to `wine`: a double-clicked program is started
/// as Windows' `start` does, by its Unix path.
pub fn arguments(exe: Option<&Path>, rest: &[String]) -> Vec<String> {
    match exe {
        Some(p) => {
            let mut a = vec!["start".to_string(), "/unix".to_string(), p.display().to_string()];
            a.extend(rest.iter().cloned());
            a
        }
        None => rest.to_vec(),
    }
}

/// The registry change that sets a prefix's graphics driver.
pub fn graphics_command(driver: &str) -> Vec<String> {
    ["reg", "add", r"HKCU\Software\Wine\Drivers", "/v", "Graphics", "/d", driver, "/f"]
        .iter()
        .map(|s| s.to_string())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scope::allowed;

    #[test]
    fn prefixes_on_the_data_volume_when_it_is_there() {
        let l = Layout::ram();
        let ram = ram_prefixes(&l);
        let none = |_: &Path| false;
        let p = place(&l, "a", Data::Free(1 << 30), none);
        assert_eq!((p.root.as_path(), p.persistent, p.note), (Path::new(DATA_PREFIXES), true, None));
        assert_eq!(place(&l, "a", Data::Absent, none), Place { root: ram.clone(), persistent: false, note: None });
        // The 32 MiB test volume, and a kernel that reports no space.
        let small = place(&l, "a", Data::Free(31 << 20), none);
        assert_eq!(small.root, ram);
        assert!(small.note.as_deref().is_some_and(|n| n.contains("31 MiB free")), "{small:?}");
        let unknown = place(&l, "a", Data::Unknown, none);
        assert_eq!(unknown.root, ram);
        assert!(unknown.note.as_deref().is_some_and(|n| n.contains("PUI-47")));
        // A prefix stays where it was made.
        let on_data = Path::new(DATA_PREFIXES).join("a").join(SYSTEM_REG);
        assert_eq!(place(&l, "a", Data::Unknown, |p| p == on_data).root, Path::new(DATA_PREFIXES));
        assert_eq!(place(&l, "a", Data::Absent, |p| p == on_data).root, ram, "/data locked this boot");
        let on_ram = ram.join("a").join(SYSTEM_REG);
        assert_eq!(place(&l, "a", Data::Free(1 << 30), |p| p == on_ram).root, ram);
        let m = "aetherionfs / aetherionfs rw 0 0\nproc /proc proc rw 0 0\naetherionfs /data aetherionfs rw 0 0\n";
        assert!(mounted(m, "/data") && mounted(m, "/"));
        assert!(!mounted(m, "/dat") && !mounted("aetherionfs /data2 x 0 0", "/data"));
    }

    #[test]
    fn a_prefix_per_program() {
        let root: &[&Path] = &[Path::new("/data/virtue-compat/wine")];
        let a = prefix_for(Path::new("/home/user/win-hello.exe"), root);
        let b = prefix_for(Path::new("/home/user/other/win-hello.exe"), root);
        assert!(a.starts_with("win-hello-") && a.len() == "win-hello-".len() + 8, "{a}");
        assert_ne!(a, b, "same name, another file");
        assert_eq!(a, prefix_for(Path::new("/home/user/win-hello.exe"), root), "stable");
        assert!(prefix_name_ok(&a) && prefix_name_ok(&b));
        // An installed program runs in the prefix it was installed into.
        let inst = Path::new("/data/virtue-compat/wine/setup-0a1b2c3d/drive_c/Program Files/App/app.exe");
        assert_eq!(prefix_for(inst, root), "setup-0a1b2c3d");
        // Odd names stay valid.
        for odd in ["/x/My Game (v2)!.EXE", "/x/....exe", "/x/ÄÖ.exe", &format!("/x/{}.exe", "a".repeat(100))] {
            let p = prefix_for(Path::new(odd), root);
            assert!(prefix_name_ok(&p), "{odd}: {p}");
        }
        assert!(prefix_for(Path::new("/x/My Game (v2)!.EXE"), root).starts_with("my-game-v2-"));
        for bad in ["", ".hidden", "UPPER", "a/b", "a b", &"x".repeat(65)] {
            assert!(!prefix_name_ok(bad), "{bad}");
        }
        assert!(prefix_name_ok(DEFAULT));
    }

    #[test]
    fn environment_and_driver() {
        let base =
            vec![("HOME".to_string(), "/h".to_string()), ("PATH".to_string(), "/usr/lib/virtue-compat/bin".into())];
        let env = environment(base, Path::new("/data/virtue-compat/wine/default"));
        let get = |k: &str| env.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
        assert_eq!(get("PATH"), Some("/usr/lib/sovereign-wine/bin:/usr/lib/virtue-compat/bin"));
        assert_eq!(get("WINEPREFIX"), Some("/data/virtue-compat/wine/default"));
        assert_eq!(get("WINEDEBUG"), Some("-all"));
        assert_eq!(get("WINEDLLOVERRIDES"), Some("mscoree,mshtml="));
        assert!(env.windows(2).all(|w| w[0].0 < w[1].0));
        let desk = [("SOVEREIGN_DESKTOP".to_string(), "1".to_string())];
        assert_eq!(graphics(true, &desk), "sovereign");
        assert_eq!(graphics(false, &desk), "null", "no driver yet (M2b)");
        assert_eq!(graphics(true, &[]), "null", "a console");
        assert_eq!(graphics_command("null").join(" "), r"reg add HKCU\Software\Wine\Drivers /v Graphics /d null /f");
        assert_eq!(arguments(Some(Path::new("/home/user/a.exe")), &[]), ["start", "/unix", "/home/user/a.exe"]);
        assert_eq!(arguments(None, &["x.exe".into()]), ["x.exe"]);
        assert!(missing().contains("--wine"));
    }

    #[test]
    fn landlock_reaches_the_tree_the_prefixes_and_the_one_file() {
        let base = crate::scope::landlock_rules("/var/lib/virtue-compat/home", "/run/virtue-compat");
        let rules = landlock_rules(base, Path::new(DATA_PREFIXES), Some(Path::new("/home/user/win-hello.exe")));
        let a = |p| allowed(&rules, p);
        assert_eq!(a("/usr/lib/sovereign-wine/bin/wine"), Some(Access::ReadExec));
        assert_eq!(a("/data/virtue-compat/wine/default/system.reg"), Some(Access::ReadWrite));
        assert_eq!(a("/home/user/win-hello.exe"), Some(Access::ReadExec));
        assert_eq!(a("/home/user/notes.txt"), None, "the file alone, not its directory");
        assert_eq!(a("/data/README"), None, "the prefixes alone, not the volume");
        assert_eq!(a("/dev/ntsync"), Some(Access::Read));
    }
}
