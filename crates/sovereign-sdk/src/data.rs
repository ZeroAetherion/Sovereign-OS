// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MIT OR Apache-2.0
//! `/dev/aetherion-data`: unlocking the boot stick's encrypted `/data`
//! volume (`SOVDATA`, Aetherion v4.2.0), written from
//! `docs/abi/aetherion-data.md`.
//!
//! The device answers a 16-byte status to every read ([`Status`]) and takes
//! one `UNLOCK` command per write: `u32` 1, `u32` n, then the n-byte
//! passphrase. Opening it needs EXECUTE on the caller's kind-14 capability,
//! which only a process the kernel starts holds (PID 1): a forked child is
//! refused with `EACCES` whatever its parent's child scope says.
//!
//! The command buffer holding the passphrase is zeroed once written; the
//! caller owns (and should zero) its own copy.

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::time::Duration;

/// The device.
pub const PATH: &str = "/dev/aetherion-data";
/// The longest passphrase the kernel takes.
pub const MAX_PASSPHRASE: usize = 1024;
/// The only command.
const UNLOCK: u32 = 1;
/// The status's size.
const STATUS_LEN: usize = 16;

/// `EKEYREJECTED`: not the volume's passphrase.
const EKEYREJECTED: i32 = 129;
/// `EALREADY`: already unlocked.
const EALREADY: i32 = 114;
/// `ENODEV`: no `SOVDATA` volume served, or not an encrypted one.
const ENODEV: i32 = 19;
/// `EAGAIN`: the back-off after a wrong passphrase has not passed.
const EAGAIN: i32 = 11;

/// What the kernel serves on `SOVDATA`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    /// No data volume.
    None,
    /// An encrypted volume, not unlocked yet: `/data` does not exist.
    Locked,
    /// An encrypted volume, unlocked and mounted as `/data`.
    Unlocked,
    /// An unencrypted volume, mounted as `/data`.
    Plain,
}

/// The device's status.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Status {
    /// What is served.
    pub state: State,
    /// Wrong passphrases since the last unlock (or boot).
    pub failures: u32,
    /// How long before the next attempt is taken.
    pub retry: Duration,
}

impl Status {
    /// Decode the kernel's 16 bytes.
    pub fn decode(b: &[u8]) -> io::Result<Status> {
        let bad = || io::Error::new(io::ErrorKind::InvalidData, "aetherion-data: malformed status");
        let u32_at = |o: usize| b.get(o..o + 4).and_then(|s| s.try_into().ok()).map(u32::from_le_bytes);
        let state = match u32_at(0).ok_or_else(bad)? {
            0 => State::None,
            1 => State::Locked,
            2 => State::Unlocked,
            3 => State::Plain,
            _ => return Err(bad()),
        };
        let failures = u32_at(4).ok_or_else(bad)?;
        let ms = b.get(8..16).and_then(|s| s.try_into().ok()).map(u64::from_le_bytes).ok_or_else(bad)?;
        Ok(Status { state, failures, retry: Duration::from_millis(ms) })
    }
}

/// What an `UNLOCK` came to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unlock {
    /// `/data` is mounted for every process now.
    Unlocked,
    /// Not the volume's passphrase (`EKEYREJECTED`); the next attempt waits.
    Rejected,
    /// The back-off has not passed (`EAGAIN`); nothing was tried.
    Wait,
    /// Already unlocked (`EALREADY`).
    Already,
    /// No encrypted volume (`ENODEV`).
    NoVolume,
}

/// The `UNLOCK` command for `passphrase` (1..=1024 bytes).
pub fn command(passphrase: &[u8]) -> io::Result<Vec<u8>> {
    if passphrase.is_empty() || passphrase.len() > MAX_PASSPHRASE {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("a passphrase of 1..={MAX_PASSPHRASE} bytes, not {}", passphrase.len()),
        ));
    }
    let n = u32::try_from(passphrase.len()).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
    let mut c = Vec::with_capacity(8 + passphrase.len());
    c.extend_from_slice(&UNLOCK.to_le_bytes());
    c.extend_from_slice(&n.to_le_bytes());
    c.extend_from_slice(passphrase);
    Ok(c)
}

/// An error of `UNLOCK` as an [`Unlock`], when it is one.
pub fn outcome(e: &io::Error) -> Option<Unlock> {
    match e.raw_os_error()? {
        EKEYREJECTED => Some(Unlock::Rejected),
        EAGAIN => Some(Unlock::Wait),
        EALREADY => Some(Unlock::Already),
        ENODEV => Some(Unlock::NoVolume),
        _ => None,
    }
}

/// An open `/dev/aetherion-data`.
#[derive(Debug)]
pub struct DataDevice {
    file: File,
}

impl DataDevice {
    /// Open the device. `Ok(None)`: there is no data volume (`ENODEV`, or a
    /// kernel without the device). `EACCES`: this process may not unlock.
    pub fn open() -> io::Result<Option<DataDevice>> {
        match OpenOptions::new().read(true).write(true).open(PATH) {
            Ok(file) => Ok(Some(DataDevice { file })),
            Err(e) if e.raw_os_error() == Some(ENODEV) || e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// The current status.
    pub fn status(&mut self) -> io::Result<Status> {
        let mut b = [0u8; STATUS_LEN];
        let n = self.file.read(&mut b)?;
        Status::decode(&b[..n])
    }

    /// Try `passphrase`. Blocks while the kernel derives the key (about a
    /// second at the default cost). Errors other than the [`Unlock`]
    /// outcomes (`EINVAL`, `ENOMEM`, `EIO`, `EACCES`) are returned as such.
    pub fn unlock(&mut self, passphrase: &[u8]) -> io::Result<Unlock> {
        let mut c = command(passphrase)?;
        let r = self.file.write(&c);
        c.fill(0);
        std::hint::black_box(&c);
        match r {
            Ok(n) if n == c.len() => Ok(Unlock::Unlocked),
            Ok(n) => Err(io::Error::other(format!("aetherion-data: short write ({n} of {})", c.len()))),
            Err(e) => outcome(&e).ok_or(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_from_the_abi_layout() {
        let mut b = [0u8; 16];
        b[0] = 1;
        b[4..8].copy_from_slice(&3u32.to_le_bytes());
        b[8..16].copy_from_slice(&4000u64.to_le_bytes());
        assert_eq!(
            Status::decode(&b).expect("a valid status"),
            Status { state: State::Locked, failures: 3, retry: Duration::from_secs(4) }
        );
        b[0] = 4;
        assert!(Status::decode(&b).is_err());
        assert!(Status::decode(&b[..15]).is_err());
    }

    #[test]
    fn the_command_is_exactly_eight_bytes_and_the_passphrase() {
        let c = command(b"correct horse").expect("a valid command");
        assert_eq!(&c[..4], &1u32.to_le_bytes());
        assert_eq!(&c[4..8], &13u32.to_le_bytes());
        assert_eq!(&c[8..], b"correct horse");
        assert!(command(b"").is_err());
        assert!(command(&[b'x'; MAX_PASSPHRASE]).is_ok());
        assert!(command(&[b'x'; MAX_PASSPHRASE + 1]).is_err());
    }

    #[test]
    fn errnos_map_to_outcomes() {
        let e = |n| io::Error::from_raw_os_error(n);
        assert_eq!(outcome(&e(129)), Some(Unlock::Rejected));
        assert_eq!(outcome(&e(11)), Some(Unlock::Wait));
        assert_eq!(outcome(&e(114)), Some(Unlock::Already));
        assert_eq!(outcome(&e(19)), Some(Unlock::NoVolume));
        assert_eq!(outcome(&e(5)), None);
        assert_eq!(outcome(&e(13)), None);
    }
}
