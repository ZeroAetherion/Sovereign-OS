// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! What a program may touch: the kernel capabilities it keeps (cut before
//! the exec, for it and every process it starts) and the Landlock rules
//! it will run under.
//!
//! Landlock is Linux's ABI for unprivileged sandboxing; on Aetherion it is
//! backed by the Cherubim's directory-scoped volume capabilities (PUI-35,
//! ZeroAetherion/Aetherion#32, v4.2.0), and since v4.2.1
//! `prctl(PR_SET_NO_NEW_PRIVS)` answers as on Linux (PUI-39,
//! ZeroAetherion/Aetherion#39), so `virtue-compat run` confines every
//! program to [`landlock_rules`] before the exec ([`confine`]). Only the
//! person can start one unconfined, by `--unconfined`, each time.

use std::path::Path;

use sovereign_sdk::caps::{EXECUTE, Kind, READ, WRITE};
use sovereign_sdk::landlock::{self, access};

/// The rights a program keeps of each restrictable kind; every kind not
/// listed is dropped to nothing.
pub const KEEP: [(Kind, u8); 3] = [
    // Its files: Landlock narrows them to the directories below.
    (Kind::Volume, READ | WRITE),
    // The network, through gabriel-net-angel (PUI-27 puts AF_INET on it).
    (Kind::Net, READ | WRITE),
    // NT synchronization (`/dev/ntsync`, Aetherion's NT-sync engine with
    // Linux's ioctls): Wine 11 uses it in every process it starts, so waits
    // stay in the kernel instead of round trips to `wineserver`. Only the
    // line from init to here carries it (`sovereign_sdk::caps::ntsync`);
    // no native program holds it.
    (Kind::Ntsync, READ | WRITE),
];

/// What `run wine` keeps: [`KEEP`], the data volume and the W^X opt-in.
///
/// * On Aetherion a file under `/data` is reached through the data
///   volume's capability (kind 14, `DataVolume`), not the root's `Volume`,
///   so a Wine prefix on `/data` needs it; Landlock
///   ([`crate::wine::landlock_rules`]) narrows it to the prefixes. No other
///   program keeps it: no sign-in token reaches the stick (decision D3).
/// * Kind 15 (`WxCompat`, EXECUTE; Aetherion v4.3.0, PUI-42, decision
///   D-W1) lets Wine's processes map private memory writable and
///   executable (`prctl(PR_AETHERION_WX, ENABLE)`): its WoW64 thunks and
///   the JITs of the programs it runs. `narrow` names it in the child
///   scope too (no default scope carries it), so Wine and everything it
///   starts hold it; plain `run` (`claude`) drops it for good.
pub const WINE_KEEP: [(Kind, u8); 5] =
    [KEEP[0], KEEP[1], KEEP[2], (Kind::DataVolume, READ | WRITE), (Kind::WxCompat, EXECUTE)];

/// The rights a program keeps of `kind` (0: none).
pub fn keep(kind: Kind) -> u8 {
    keep_in(&KEEP, kind)
}

/// The rights `list` keeps of `kind` (0: none).
pub fn keep_in(list: &[(Kind, u8)], kind: Kind) -> u8 {
    list.iter().find(|(k, _)| *k == kind).map_or(0, |(_, r)| *r)
}

/// Whether Aetherion confines a program with Landlock: true since v4.2.1
/// (PUI-39, ZeroAetherion/Aetherion#39). `run` still asks the kernel
/// ([`sovereign_sdk::landlock::abi`]) and refuses a kernel without it.
pub const LANDLOCK: bool = true;

/// What is said when `NAME` cannot be confined because the kernel offers no
/// Landlock (`why`): and the one command that starts it anyway.
pub fn unconfined_notice(name: &str, why: &str) -> String {
    format!(
        "Landlock cannot confine {name} here ({why}), so it cannot be kept to its tree and home.\n\
         To start it with its capability scope only (files and network kept, every other kernel capability dropped), run:\n\
         \n    virtue-compat run --unconfined {name}\n"
    )
}

/// The intent handles it may call. A process cannot drop intent handles it
/// already holds (PUI-16), so `virtue-compat` acquires none but these
/// before the exec.
pub const INTENTS: [&str; 1] = ["app.session.open_url"];

/// Landlock access groups (mapped onto `LANDLOCK_ACCESS_FS_*` bits by
/// [`Access::rights`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    /// Read files and list directories.
    Read,
    /// Read and execute.
    ReadExec,
    /// Read, write, make and remove.
    ReadWrite,
}

impl Access {
    /// The `LANDLOCK_ACCESS_FS_*` rights of the group (a file rule keeps
    /// only the file rights, `sovereign_sdk::landlock::rule_rights`). A
    /// read-write tree may also run what it holds: the vendors' installers
    /// and updaters put their programs in the home.
    pub fn rights(self) -> u64 {
        match self {
            Access::Read => access::READ,
            Access::ReadExec => access::READ_EXEC,
            Access::ReadWrite => access::READ_WRITE,
        }
    }
}

/// How a program was confined: the ABI and the rules the kernel took.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Confined {
    /// The kernel's Landlock ABI version.
    pub abi: u32,
    /// Rules added (paths that do not exist add none).
    pub rules: usize,
}

/// Confine this process, and so the program it execs and everything that
/// starts, to `rules`, for good: a ruleset handling every right the
/// kernel's ABI knows, one rule per path that exists, `no_new_privs`, then
/// `landlock_restrict_self`. An error leaves nothing to run: the caller
/// stops.
pub fn confine(rules: &[(String, Access)]) -> Result<Confined, String> {
    let abi = landlock::abi().map_err(|e| format!("no Landlock in this kernel: {e}"))?;
    if abi == 0 {
        return Err("no Landlock in this kernel".into());
    }
    let mut set =
        landlock::Ruleset::new(landlock::handled(abi)).map_err(|e| format!("landlock_create_ruleset: {e}"))?;
    for (path, a) in rules {
        set.allow(Path::new(path), a.rights()).map_err(|e| format!("Landlock rule for {path}: {e}"))?;
    }
    let n = set.rules();
    set.restrict_self().map_err(|e| format!("landlock_restrict_self: {e}"))?;
    Ok(Confined { abi, rules: n })
}

/// The Landlock rules for a program whose home is `home`: everything not
/// named here is out of reach (`/etc/sovereign-ai` above all).
pub fn landlock_rules(home: &str, runtime: &str) -> Vec<(String, Access)> {
    let mut rules: Vec<(String, Access)> =
        [home, runtime, "/tmp"].iter().map(|p| (p.to_string(), Access::ReadWrite)).collect();
    for p in ["/usr/lib/virtue-compat", "/lib"] {
        rules.push((p.into(), Access::ReadExec));
    }
    for p in [
        "/etc/ssl/certs",
        "/etc/resolv.conf",
        "/etc/hosts",
        "/etc/passwd",
        "/etc/group",
        "/proc/self",
        "/dev/null",
        "/dev/tty",
        "/dev/pts",
        // Wine's `wineserver` opens it read-only; its ioctls are the
        // capability's business (KEEP).
        "/dev/ntsync",
    ] {
        rules.push((p.into(), Access::Read));
    }
    rules
}

/// Whether `path` lies under a rule (a whole component at a time).
pub fn allowed(rules: &[(String, Access)], path: &str) -> Option<Access> {
    rules
        .iter()
        .filter(|(p, _)| path == p || path.strip_prefix(p.as_str()).is_some_and(|rest| rest.starts_with('/')))
        .map(|(_, a)| *a)
        .max_by_key(|a| match a {
            Access::Read => 0,
            Access::ReadExec => 1,
            Access::ReadWrite => 2,
        })
}

/// What a dropped kind is, for the log.
pub fn dropped() -> Vec<Kind> {
    Kind::RESTRICTABLE.into_iter().filter(|k| keep(*k) == 0).collect()
}

/// The rights mask text for a kind kept (`rw-`).
pub fn rights(kind: Kind) -> String {
    rights_in(&KEEP, kind)
}

/// The rights mask text for a kind `list` keeps (`rw-`).
pub fn rights_in(list: &[(Kind, u8)], kind: Kind) -> String {
    let r = keep_in(list, kind);
    [(READ, 'r'), (WRITE, 'w'), (EXECUTE, 'x')].iter().map(|&(b, c)| if r & b != 0 { c } else { '-' }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capabilities_kept_and_dropped() {
        assert_eq!(rights(Kind::Volume), "rw-");
        assert_eq!(rights(Kind::Net), "rw-");
        assert_eq!(rights(Kind::Ntsync), "rw-");
        for k in [
            Kind::Gpu,
            Kind::BlockLane,
            Kind::Attest,
            Kind::Input,
            Kind::Power,
            Kind::NetPolicy,
            Kind::AppNamespace,
            Kind::Logs,
            Kind::InetProvider,
            Kind::KernelLog,
            Kind::DataVolume,
            Kind::WxCompat,
        ] {
            assert_eq!(keep(k), 0, "{k:?}");
            assert!(dropped().contains(&k));
        }
        assert_eq!(dropped().len(), Kind::RESTRICTABLE.len() - KEEP.len());
    }

    /// A foreign program keeps NT sync (Wine), within the rights every
    /// process on the line to `virtue-compat` holds; nothing more.
    #[test]
    fn ntsync_kept_for_foreign_programs_and_nothing_widened() {
        use sovereign_sdk::caps::ntsync;
        assert_eq!(keep(Kind::Ntsync), READ | WRITE);
        assert_eq!(ntsync::rights("/bin/virtue-compat"), READ | WRITE);
        assert_eq!(ntsync::rights("/bin/claude"), READ | WRITE);
        // The kinds kept are exactly these three, never EXECUTE.
        let kept: Vec<Kind> = KEEP.iter().map(|(k, _)| *k).collect();
        assert_eq!(kept, [Kind::Volume, Kind::Net, Kind::Ntsync]);
        assert!(KEEP.iter().all(|(_, r)| r & EXECUTE == 0));
        // Wine keeps the data volume too (its prefixes on /data), read and
        // write only, and the W^X opt-in (EXECUTE); nothing else differs.
        assert_eq!(keep_in(&WINE_KEEP, Kind::DataVolume), READ | WRITE);
        assert_eq!(rights_in(&WINE_KEEP, Kind::DataVolume), "rw-");
        assert_eq!(keep_in(&WINE_KEEP, Kind::WxCompat), EXECUTE);
        assert_eq!(rights_in(&WINE_KEEP, Kind::WxCompat), "--x");
        assert!(
            Kind::RESTRICTABLE
                .into_iter()
                .filter(|k| !matches!(k, Kind::DataVolume | Kind::WxCompat))
                .all(|k| keep_in(&WINE_KEEP, k) == keep(k))
        );
        let rules = landlock_rules("/var/lib/virtue-compat/home", "/run/virtue-compat");
        assert_eq!(allowed(&rules, "/dev/ntsync"), Some(Access::Read));
        assert_eq!(allowed(&rules, "/dev/ntsyncx"), None);
    }

    /// The W^X opt-in (kind 15) reaches `run wine` alone: plain `run`
    /// (every installed CLI, `claude` among them) drops it, and `claude`'s
    /// wrapper is not even on its line.
    #[test]
    fn wx_opt_in_only_for_wine() {
        use sovereign_sdk::caps::wx;
        assert_eq!(keep(Kind::WxCompat), 0);
        assert_eq!(rights(Kind::WxCompat), "---");
        assert!(dropped().contains(&Kind::WxCompat));
        assert_eq!(keep_in(&WINE_KEEP, Kind::WxCompat), EXECUTE);
        assert_eq!(wx::rights("/bin/virtue-compat"), EXECUTE);
        assert_eq!(wx::rights("/bin/claude"), 0);
        // Wine's list is the only one naming it.
        assert!(KEEP.iter().all(|(k, _)| *k != Kind::WxCompat));
    }

    #[test]
    fn the_notice_names_why_and_the_explicit_command() {
        const { assert!(LANDLOCK) };
        let n = unconfined_notice("claude", "no Landlock in this kernel");
        assert!(n.contains("no Landlock in this kernel"));
        assert!(n.contains("virtue-compat run --unconfined claude"));
    }

    #[test]
    fn access_groups_as_landlock_rights() {
        assert_eq!(Access::Read.rights(), access::READ_FILE | access::READ_DIR);
        assert_eq!(Access::ReadExec.rights(), access::READ_FILE | access::READ_DIR | access::EXECUTE);
        assert_eq!(Access::ReadWrite.rights(), access::ABI3);
    }

    /// On the host (Linux restricts the calling thread): a thread confined
    /// to the rules of a scratch home writes there and nowhere else, and a
    /// rule for a path that does not exist adds nothing.
    #[test]
    fn confines_to_the_rules_on_linux() {
        if landlock::abi().map_or(true, |v| v == 0) {
            return;
        }
        let base = std::env::temp_dir().join(format!("virtue-compat-confine-{}", std::process::id()));
        let (home, other) = (base.join("home"), base.join("other"));
        std::fs::create_dir_all(&home).expect("scratch home");
        std::fs::create_dir_all(&other).expect("scratch directory outside");
        std::fs::write(other.join("secret"), b"x").expect("a file outside");
        let rules = vec![
            (home.display().to_string(), Access::ReadWrite),
            (base.join("missing").display().to_string(), Access::Read),
            ("/etc/hosts".to_string(), Access::Read),
        ];
        let (h, o) = (home.clone(), other.clone());
        let (c, wrote, hosts, secret, outside) = std::thread::spawn(move || {
            let c = confine(&rules).expect("confined");
            (
                c,
                std::fs::write(h.join("file"), b"ok").is_ok(),
                std::fs::read("/etc/hosts").is_ok(),
                std::fs::read(o.join("secret")).map_err(|e| e.raw_os_error()),
                std::fs::write(o.join("new"), b"no").map_err(|e| e.raw_os_error()),
            )
        })
        .join()
        .expect("the confined thread");
        assert_eq!(c.rules, 2, "the missing path adds no rule");
        assert!(c.abi >= 1);
        assert!(wrote && hosts);
        assert_eq!(secret, Err(Some(13)));
        assert_eq!(outside, Err(Some(13)));
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn landlock_rules_reach_only_the_tree_and_the_home() {
        let rules = landlock_rules("/var/lib/virtue-compat/home", "/run/virtue-compat");
        let a = |p| allowed(&rules, p);
        assert_eq!(a("/var/lib/virtue-compat/home/.claude/settings.json"), Some(Access::ReadWrite));
        assert_eq!(a("/tmp/x"), Some(Access::ReadWrite));
        assert_eq!(a("/usr/lib/virtue-compat/bin/bash"), Some(Access::ReadExec));
        assert_eq!(a("/lib/ld-musl-x86_64.so.1"), Some(Access::ReadExec));
        assert_eq!(a("/etc/ssl/certs/ca-certificates.crt"), Some(Access::Read));
        assert_eq!(a("/dev/pts/0"), Some(Access::Read));
        for out in [
            "/etc/sovereign-ai/keys",
            "/var/lib/sovereign-ai/audit.jsonl",
            "/var/lib/virtue-compat/homeX",
            "/tmpfile",
            "/proc/1/environ",
            "/bin/sovereign-sh",
            "/home/user",
            "/dev/aetherion-bus",
        ] {
            assert_eq!(a(out), None, "{out}");
        }
    }
}
