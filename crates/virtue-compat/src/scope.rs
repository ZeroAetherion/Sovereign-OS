// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! What a program may touch: the kernel capabilities it keeps (cut before
//! the exec, for it and every process it starts) and the Landlock rules
//! it will run under.
//!
//! Landlock is Linux's ABI for unprivileged sandboxing; on Aetherion it is
//! backed by the Cherubim's directory-scoped volume capabilities (PUI-35,
//! ZeroAetherion/Aetherion#32, v4.2.0). No program can restrict itself with
//! it until `prctl(PR_SET_NO_NEW_PRIVS)` works (PUI-39,
//! ZeroAetherion/Aetherion#39): until then the rule set is data only, and
//! `virtue-compat run` refuses to start a program without it unless told
//! `--unconfined`.

use sovereign_sdk::caps::{EXECUTE, Kind, READ, WRITE};

/// The rights a program keeps of each restrictable kind; every kind not
/// listed is dropped to nothing.
pub const KEEP: [(Kind, u8); 2] = [
    // Its files: Landlock narrows them to the directories below.
    (Kind::Volume, READ | WRITE),
    // The network, through gabriel-net-angel (PUI-27 puts AF_INET on it).
    (Kind::Net, READ | WRITE),
];

/// The rights a program keeps of `kind` (0: none).
pub fn keep(kind: Kind) -> u8 {
    KEEP.iter().find(|(k, _)| *k == kind).map_or(0, |(_, r)| *r)
}

/// Whether Aetherion confines a program with Landlock. Until it does, a
/// program runs only when the person asks for it by `--unconfined`, every
/// time: nothing passes that flag on their behalf.
// TODO(PUI-39): Aetherion v4.2.0 serves Landlock (PUI-35), but
// `prctl(PR_SET_NO_NEW_PRIVS)`, which Linux needs before
// `landlock_restrict_self`, answers EINVAL (ZeroAetherion/Aetherion#39,
// filed for v4.2.1). Once a release has it, probe
// both through the SDK (`set_no_new_privs`, `landlock_abi`) and confine.
pub const LANDLOCK: bool = false;

/// What is said when `NAME` cannot be confined: why, and the one command
/// that starts it anyway.
pub fn unconfined_notice(name: &str) -> String {
    format!(
        "Landlock cannot confine a program yet (PUI-39, ZeroAetherion/Aetherion#39), so {name} cannot be confined to its tree and home.\n\
         To start it with its capability scope only (files and network kept, every other kernel capability dropped), run:\n\
         \n    virtue-compat run --unconfined {name}\n"
    )
}

/// The intent handles it may call. A process cannot drop intent handles it
/// already holds (PUI-16), so `virtue-compat` acquires none but these
/// before the exec.
pub const INTENTS: [&str; 1] = ["app.session.open_url"];

/// Landlock access groups (mapped onto `LANDLOCK_ACCESS_FS_*` bits by the
/// SDK once PUI-39 lands).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    /// Read files and list directories.
    Read,
    /// Read and execute.
    ReadExec,
    /// Read, write, make and remove.
    ReadWrite,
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
    let r = keep(kind);
    [(READ, 'r'), (WRITE, 'w'), (EXECUTE, 'x')].iter().map(|&(b, c)| if r & b != 0 { c } else { '-' }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capabilities_kept_and_dropped() {
        assert_eq!(rights(Kind::Volume), "rw-");
        assert_eq!(rights(Kind::Net), "rw-");
        for k in [
            Kind::Gpu,
            Kind::Ntsync,
            Kind::BlockLane,
            Kind::Attest,
            Kind::Input,
            Kind::Power,
            Kind::NetPolicy,
            Kind::AppNamespace,
            Kind::Logs,
        ] {
            assert_eq!(keep(k), 0, "{k:?}");
            assert!(dropped().contains(&k));
        }
        assert_eq!(dropped().len(), Kind::RESTRICTABLE.len() - KEEP.len());
    }

    #[test]
    fn the_notice_names_the_issue_and_the_explicit_command() {
        const { assert!(!LANDLOCK) };
        let n = unconfined_notice("claude");
        assert!(n.contains("ZeroAetherion/Aetherion#39"));
        assert!(n.contains("virtue-compat run --unconfined claude"));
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
