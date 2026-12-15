// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MIT OR Apache-2.0
//! The kernel capabilities this process holds (Aetherion v3.2.0+,
//! `prctl(PR_AETHERION_CAPS)`): list them, drop rights for good, and choose
//! what processes forked from here may hold. Kind 11, [`Kind::Logs`] (the
//! boot stick's record files, `docs/abi/aetherion-logs.md`), is Aetherion
//! v4.1's.
//!
//! On any other kernel every call fails (`EINVAL`): [`supported`] says
//! whether the scopes exist.

use std::fmt;
use std::io;

use crate::sys::aetherion as sys;

/// READ right.
pub const READ: u8 = 1;
/// WRITE right.
pub const WRITE: u8 = 2;
/// EXECUTE right.
pub const EXECUTE: u8 = 4;

/// A capability kind (`docs/abi/aetherion-bus.md`, section 2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    /// Files; EXECUTE: directory snapshots.
    Volume,
    /// `/dev/dri/*`.
    Gpu,
    /// `/dev/ntsync`.
    Ntsync,
    /// `/dev/nvme-lane`.
    BlockLane,
    /// `/dev/aetherion-attest`.
    Attest,
    /// `/dev/input/event*`.
    Input,
    /// `reboot`.
    Power,
    /// `/dev/aetherion-net`.
    Net,
    /// `/dev/aetherion-net` policy ioctls.
    NetPolicy,
    /// Registering `app.*` bus intents.
    AppNamespace,
    /// The boot stick's record files (`/dev/aetherion-logs/<name>`): READ
    /// to read them, READ | WRITE to overwrite them in place.
    Logs,
    /// Calling one bus intent.
    Intent,
}

impl Kind {
    /// Every kind `RESTRICT` takes (all but [`Kind::Intent`]).
    pub const RESTRICTABLE: [Self; 11] = [
        Self::Volume,
        Self::Gpu,
        Self::Ntsync,
        Self::BlockLane,
        Self::Attest,
        Self::Input,
        Self::Power,
        Self::Net,
        Self::NetPolicy,
        Self::AppNamespace,
        Self::Logs,
    ];

    /// The ABI's number.
    pub const fn code(self) -> u32 {
        match self {
            Self::Volume => 1,
            Self::Gpu => 2,
            Self::Ntsync => 3,
            Self::BlockLane => 4,
            Self::Attest => 5,
            Self::Input => 6,
            Self::Power => 7,
            Self::Net => 8,
            Self::NetPolicy => 9,
            Self::AppNamespace => 10,
            Self::Logs => 11,
            Self::Intent => 16,
        }
    }

    /// By number.
    pub fn from_code(c: u32) -> Option<Self> {
        Self::RESTRICTABLE.into_iter().chain([Self::Intent]).find(|k| k.code() == c)
    }

    /// Its name in log lines.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Volume => "volume",
            Self::Gpu => "gpu",
            Self::Ntsync => "ntsync",
            Self::BlockLane => "block-lane",
            Self::Attest => "attest",
            Self::Input => "input",
            Self::Power => "power",
            Self::Net => "net",
            Self::NetPolicy => "net-policy",
            Self::AppNamespace => "app-namespace",
            Self::Logs => "logs",
            Self::Intent => "intent",
        }
    }
}

/// `rwx`-style text of a rights mask.
pub fn rights_text(r: u8) -> String {
    [(READ, 'r'), (WRITE, 'w'), (EXECUTE, 'x')].iter().map(|(b, c)| if r & b != 0 { *c } else { '-' }).collect()
}

/// One capability held.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cap {
    /// Its kind (`None`: a kind this SDK does not know).
    pub kind: Option<Kind>,
    /// The raw kind number.
    pub code: u32,
    /// READ | WRITE | EXECUTE.
    pub rights: u8,
    /// Its handle in the process's table.
    pub handle: u64,
}

impl fmt::Display for Cap {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.kind {
            Some(k) => write!(f, "{} {}", k.name(), rights_text(self.rights)),
            None => write!(f, "kind {} {}", self.code, rights_text(self.rights)),
        }
    }
}

fn decode(e: &[u8; sys::CAP_ENTRY]) -> Cap {
    let code = u32::from_le_bytes([e[0], e[1], e[2], e[3]]);
    let rights = u32::from_le_bytes([e[4], e[5], e[6], e[7]]);
    let mut h = [0u8; 8];
    h.copy_from_slice(&e[8..16]);
    Cap { kind: Kind::from_code(code), code, rights: (rights & 7) as u8, handle: u64::from_le_bytes(h) }
}

/// The capabilities this process holds (`LIST`).
pub fn list() -> io::Result<Vec<Cap>> {
    let (entries, _) = sys::caps_list()?;
    Ok(entries.iter().map(decode).collect())
}

/// Whether the kernel has capability scopes.
pub fn supported() -> bool {
    list().is_ok()
}

/// Keep only `keep` of this process's `kind` capability, irreversibly
/// (`keep` 0 drops it). A kind not held is `ENOENT`.
pub fn restrict(kind: Kind, keep: u8) -> io::Result<()> {
    if kind == Kind::Intent {
        return Err(io::Error::from(io::ErrorKind::InvalidInput));
    }
    sys::caps_restrict(kind.code(), u32::from(keep & 7))
}

/// The most processes forked from now on may hold of `kind` (`None`: of
/// every kind).
pub fn set_child_scope(kind: Option<Kind>, mask: u8) -> io::Result<()> {
    sys::caps_set_child_scope(kind.map_or(0, Kind::code), u32::from(mask & 7))
}

/// The child scope of `kind`.
pub fn child_scope(kind: Kind) -> io::Result<u8> {
    sys::caps_child_scope(kind.code()).map(|m| (m & 7) as u8)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_and_entries() {
        for k in Kind::RESTRICTABLE.into_iter().chain([Kind::Intent]) {
            assert_eq!(Kind::from_code(k.code()), Some(k));
        }
        assert_eq!(Kind::from_code(11), Some(Kind::Logs));
        assert_eq!(Kind::from_code(12), None);
        let mut e = [0u8; 16];
        e[0] = 8;
        e[4] = 5;
        e[8] = 0x2a;
        let c = decode(&e);
        assert_eq!((c.kind, c.rights, c.handle), (Some(Kind::Net), READ | EXECUTE, 42));
        assert_eq!(c.to_string(), "net r-x");
        assert_eq!(rights_text(7), "rwx");
        assert!(restrict(Kind::Intent, 0).is_err());
    }
}
