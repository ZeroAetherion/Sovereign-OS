// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! The flight recorder's record on the boot stick: one boot per *slot*, a
//! preallocated record file of the stick's `SOVLOGS` partition
//! (`/dev/aetherion-logs/RECORD00.LOG` .. `RECORD07.LOG`, 256 KiB each,
//! Aetherion's `docs/abi/aetherion-logs.md`). A record file is overwritten in
//! place only: never created, grown, truncated or mapped.
//!
//! A slot holds `sovereign-flight-slot/1`, readable as text in any editor:
//!
//! ```text
//! SOVEREIGN-FLIGHT-SLOT/1
//! seq = 5                 boot number on this stick (1, 2, ...)
//! rev = 12                rewrite of this boot's record (1, 2, ...)
//! utc = 2026-12-15T12:00:05Z
//! uptime_ms = 61000
//! files = 6               files stored whole
//! omitted = 0             files left out for room (`omit` lines)
//! payload = 23456         bytes between the blank line and the end line
//! sha256 = <64 hex>       of those bytes
//!
//! file 812 boot-latest.md          then exactly 812 bytes and a newline
//! ...
//! omit 900000 hw-probe-.../acpi/DSDT.bin
//! END SOVEREIGN-FLIGHT-SLOT/1 seq 5 rev 12
//! ```
//!
//! and zeros after the end line. Paths are the ones the recorder uses on
//! the RAM root (`boot-latest.md`, `boot-latest.json`,
//! `hw-probe-<UTC>-aetherion/...`), so an unpacked slot is the same tree.
//! Files go in priority order: when the slot is full, later files become
//! `omit` lines.
//!
//! Previous boots never bleed through: the first write of a boot covers the
//! whole slot (header, payload, end line, zeros), and each later write
//! covers at least as far as any write of this boot did. A write is not
//! atomic across blocks (a power cut can leave half of each), which the
//! payload's SHA-256 and the end line detect. The boot takes the first slot
//! without a valid header, else the one with the lowest `seq`, so the stick
//! keeps the last eight boots. `cargo xtask flight-logs` unpacks slots on the
//! host with its own reader.

use sha2::{Digest, Sha256};

/// The first line of a slot.
pub const MAGIC: &str = "SOVEREIGN-FLIGHT-SLOT/1";
/// The format's name.
pub const SCHEMA: &str = "sovereign-flight-slot/1";
/// Where Aetherion serves the record files.
pub const DIR: &str = "/dev/aetherion-logs";
/// The header always fits in this many bytes (read to choose a slot).
pub const HEADER_MAX: usize = 1024;

/// What a slot's header says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Header {
    /// Boot number on this stick.
    pub seq: u64,
    /// Rewrite of this boot's record.
    pub rev: u64,
    /// When the record was written (ISO UTC).
    pub utc: String,
    /// Uptime when it was written.
    pub uptime_ms: u64,
    /// Files stored whole.
    pub files: usize,
    /// Files left out for room.
    pub omitted: usize,
    /// Payload bytes.
    pub payload: usize,
    /// SHA-256 of the payload (hex).
    pub sha256: String,
}

/// One file of a decoded slot (`bytes` is `None` for an omitted file).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    /// Its path (relative, `/`-separated).
    pub path: String,
    /// Its size.
    pub len: usize,
    /// Its contents, or `None` if it was left out.
    pub bytes: Option<Vec<u8>>,
}

fn hex(b: &[u8]) -> String {
    Sha256::digest(b).iter().map(|x| format!("{x:02x}")).collect()
}

fn end_line(seq: u64, rev: u64) -> String {
    format!("END {MAGIC} seq {seq} rev {rev}\n")
}

/// A path the format can hold: relative, no `..`, no control characters.
fn path_ok(p: &str) -> bool {
    !p.is_empty()
        && !p.starts_with('/')
        && !p.chars().any(char::is_control)
        && p.split('/').all(|c| !c.is_empty() && c != "." && c != "..")
}

/// The slot bytes for `files` (in priority order), at most `capacity`
/// long: files that do not fit become `omit` lines (as do paths the format
/// cannot hold). The caller pads with zeros.
pub fn encode(
    seq: u64,
    rev: u64,
    utc: &str,
    uptime_ms: u64,
    files: &[(String, Vec<u8>)],
    capacity: usize,
) -> Result<Vec<u8>, String> {
    let utc: String = utc.chars().filter(|c| !c.is_control()).take(40).collect();
    let end = end_line(seq, rev);
    // Room for the header (fixed keys, numbers <= 20 digits) and the end line.
    let fixed = HEADER_MAX.min(capacity);
    let room =
        capacity.checked_sub(fixed + end.len()).ok_or_else(|| format!("a slot of {capacity} bytes is too small"))?;
    // Omit lines first (each is needed whatever happens), then whole files.
    let omit = |p: &str, n: usize| format!("omit {n} {}\n", p.replace('\n', " "));
    let mut stored: Vec<&(String, Vec<u8>)> = Vec::new();
    let mut left: Vec<(String, usize)> = Vec::new();
    let mut used = 0usize;
    for (i, f) in files.iter().enumerate() {
        let (path, bytes) = (&f.0, &f.1);
        if !path_ok(path) {
            left.push((path.clone(), bytes.len()));
            continue;
        }
        let need = format!("file {} {path}\n", bytes.len()).len() + bytes.len() + 1;
        // Keep room for the omit lines of everything after this file, and
        // of what was already left out.
        let later: usize = files[i + 1..].iter().map(|g| omit(&g.0, g.1.len()).len()).sum();
        let omitted_so_far: usize = left.iter().map(|(p, n)| omit(p, *n).len()).sum();
        if used + need + later + omitted_so_far <= room {
            stored.push(f);
            used += need;
        } else {
            left.push((path.clone(), bytes.len()));
        }
    }
    let mut payload = Vec::with_capacity(used);
    for (path, bytes) in stored.iter().map(|f| (&f.0, &f.1)) {
        payload.extend_from_slice(format!("file {} {path}\n", bytes.len()).as_bytes());
        payload.extend_from_slice(bytes);
        payload.push(b'\n');
    }
    for (p, n) in &left {
        payload.extend_from_slice(omit(p, *n).as_bytes());
    }
    let header = format!(
        "{MAGIC}\nseq = {seq}\nrev = {rev}\nutc = {utc}\nuptime_ms = {uptime_ms}\nfiles = {}\nomitted = {}\npayload = {}\nsha256 = {}\n\n",
        stored.len(),
        left.len(),
        payload.len(),
        hex(&payload)
    );
    if header.len() > fixed || header.len() + payload.len() + end.len() > capacity {
        return Err(format!("the record does not fit a slot of {capacity} bytes"));
    }
    let mut out = header.into_bytes();
    out.extend_from_slice(&payload);
    out.extend_from_slice(end.as_bytes());
    Ok(out)
}

/// The header at the start of `bytes` (the payload is not checked), or
/// `None` for a slot that holds no record (zeros, a placeholder, a torn
/// header). Also returns the header's length.
pub fn parse_header(bytes: &[u8]) -> Option<(Header, usize)> {
    let head = &bytes[..bytes.len().min(HEADER_MAX)];
    let end = head.windows(2).position(|w| w == b"\n\n")? + 2;
    let text = std::str::from_utf8(&head[..end]).ok()?;
    let mut lines = text.lines();
    if lines.next()? != MAGIC {
        return None;
    }
    let mut kv = |key: &str| -> Option<String> {
        let l = lines.next()?;
        l.strip_prefix(key)?.strip_prefix(" = ").map(str::to_string)
    };
    let h = Header {
        seq: kv("seq")?.parse().ok()?,
        rev: kv("rev")?.parse().ok()?,
        utc: kv("utc")?,
        uptime_ms: kv("uptime_ms")?.parse().ok()?,
        files: kv("files")?.parse().ok()?,
        omitted: kv("omitted")?.parse().ok()?,
        payload: kv("payload")?.parse().ok()?,
        sha256: kv("sha256")?,
    };
    if h.seq == 0 || h.sha256.len() != 64 {
        return None;
    }
    Some((h, end))
}

/// A whole slot, checked: the header, the payload's SHA-256, the end line,
/// zeros after it, and every entry.
pub fn decode(bytes: &[u8]) -> Result<(Header, Vec<Entry>), String> {
    let (h, at) = parse_header(bytes).ok_or("no record (no valid header)")?;
    let payload = bytes.get(at..at + h.payload).ok_or("torn record: the payload runs past the slot")?;
    if hex(payload) != h.sha256 {
        return Err(format!("torn record: seq {} rev {}: the payload's SHA-256 does not match", h.seq, h.rev));
    }
    let end = end_line(h.seq, h.rev);
    let after = at + h.payload;
    if bytes.get(after..after + end.len()) != Some(end.as_bytes()) {
        return Err(format!("torn record: seq {} rev {}: no end line", h.seq, h.rev));
    }
    if bytes[after + end.len()..].iter().any(|&b| b != 0) {
        return Err(format!("seq {} rev {}: bytes after the end line are not zero", h.seq, h.rev));
    }
    let mut entries = Vec::new();
    let mut p = payload;
    while !p.is_empty() {
        let nl = p.iter().position(|&b| b == b'\n').ok_or("an entry line without a newline")?;
        let line = std::str::from_utf8(&p[..nl]).map_err(|_| "an entry line is not UTF-8")?;
        p = &p[nl + 1..];
        let (kind, rest) = line.split_once(' ').ok_or("a malformed entry line")?;
        let (len, path) = rest.split_once(' ').ok_or("a malformed entry line")?;
        let len: usize = len.parse().map_err(|_| "a malformed entry size")?;
        match kind {
            "file" => {
                if !path_ok(path) || p.len() < len + 1 || p[len] != b'\n' {
                    return Err(format!("entry {path}: malformed"));
                }
                entries.push(Entry { path: path.into(), len, bytes: Some(p[..len].to_vec()) });
                p = &p[len + 1..];
            }
            "omit" => entries.push(Entry { path: path.into(), len, bytes: None }),
            other => return Err(format!("unknown entry kind {other:?}")),
        }
    }
    let stored = entries.iter().filter(|e| e.bytes.is_some()).count();
    if (stored, entries.len() - stored) != (h.files, h.omitted) {
        return Err("the entry counts do not match the header".into());
    }
    Ok((h, entries))
}

/// Which slot this boot takes, given each slot's header `seq` (`None`: no
/// valid record): the first without one, else the lowest `seq`. Returns
/// `(index, this boot's seq)`, or `None` with no slot.
pub fn choose(seqs: &[Option<u64>]) -> Option<(usize, u64)> {
    let next = seqs.iter().flatten().max().map_or(1, |m| m.saturating_add(1));
    let i = seqs
        .iter()
        .position(Option::is_none)
        .or_else(|| seqs.iter().enumerate().min_by_key(|(_, s)| s.unwrap_or(0)).map(|(i, _)| i))?;
    Some((i, next))
}

/// How many bytes a write must cover: the whole slot the first time in a
/// boot (`high` = 0), else at least as far as any earlier write of this
/// boot (`high`), so nothing older shows after the end line.
pub fn cover(len: usize, high: usize, size: usize) -> usize {
    if high == 0 { size } else { len.max(high).min(size) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files() -> Vec<(String, Vec<u8>)> {
        vec![
            ("boot-latest.md".into(), b"# record\n".to_vec()),
            ("hw-probe-20261215T120005Z-aetherion/MANIFEST.txt".into(), b"schema = aetherion-hw-probe/1\n".to_vec()),
            ("hw-probe-20261215T120005Z-aetherion/acpi/X.bin".into(), vec![0, 10, 255, 10]),
            ("boot-latest.json".into(), b"{}\n".to_vec()),
        ]
    }

    fn slot(bytes: &[u8], size: usize) -> Vec<u8> {
        let mut s = bytes.to_vec();
        s.resize(size, 0);
        s
    }

    /// The error text of `r` ("" if it succeeded).
    fn err<T>(r: Result<T, String>) -> String {
        r.err().unwrap_or_default()
    }

    #[test]
    fn round_trip_keeps_paths_and_bytes() -> Result<(), String> {
        let f = files();
        let b = encode(3, 1, "2026-12-15T12:00:05Z", 61_000, &f, 256 * 1024)?;
        assert!(b.starts_with(b"SOVEREIGN-FLIGHT-SLOT/1\nseq = 3\nrev = 1\n"));
        let (h, entries) = decode(&slot(&b, 256 * 1024))?;
        assert_eq!((h.seq, h.rev, h.files, h.omitted, h.uptime_ms), (3, 1, 4, 0, 61_000));
        assert_eq!(h.utc, "2026-12-15T12:00:05Z");
        assert!(entries.iter().all(|e| e.bytes.is_some()));
        let got: Vec<(String, Vec<u8>)> = entries.into_iter().map(|e| (e.path, e.bytes.unwrap_or_default())).collect();
        assert_eq!(got, f);
        assert_eq!(parse_header(&b).map(|(h, _)| h.seq), Some(3));
        Ok(())
    }

    #[test]
    fn what_does_not_fit_is_omitted_in_order() -> Result<(), String> {
        let mut f = files();
        f.insert(2, ("hw-probe-20261215T120005Z-aetherion/acpi/DSDT.bin".into(), vec![7; 6000]));
        let b = encode(1, 2, "t", 0, &f, 4096)?;
        assert!(b.len() <= 4096);
        let (h, entries) = decode(&slot(&b, 4096))?;
        assert_eq!((h.files, h.omitted), (4, 1));
        let big = entries.iter().find(|e| e.path.ends_with("DSDT.bin")).ok_or("DSDT.bin is listed")?;
        assert_eq!((big.len, big.bytes.is_none()), (6000, true));
        // The others are whole, the summary first.
        assert_eq!(entries[0].path, "boot-latest.md");
        assert!(entries.iter().filter(|e| !e.path.ends_with("DSDT.bin")).all(|e| e.bytes.is_some()));
        // Bad paths are never stored.
        let b = encode(1, 1, "t", 0, &[("../x".into(), vec![1]), ("/abs".into(), vec![1])], 4096)?;
        assert_eq!(decode(&slot(&b, 4096))?.0.omitted, 2);
        assert!(encode(1, 1, "t", 0, &files(), 512).is_err());
        Ok(())
    }

    #[test]
    fn torn_or_stale_slots_are_refused() -> Result<(), String> {
        let b = encode(4, 7, "t", 0, &files(), 8192)?;
        let good = slot(&b, 8192);
        assert!(decode(&good).is_ok());
        // A payload byte from another write.
        let mut torn = good.clone();
        let at = parse_header(&good).ok_or("a header")?.1 + 3;
        torn[at] ^= 1;
        assert!(err(decode(&torn)).contains("SHA-256"));
        // The end line missing (the tail of the write never landed).
        let mut cut = good.clone();
        cut[b.len() - 3..].fill(0);
        assert!(err(decode(&cut)).contains("end line"));
        // An older, longer record's bytes after the end line.
        let mut stale = good.clone();
        stale[b.len() + 10] = b'x';
        assert!(err(decode(&stale)).contains("not zero"));
        // Zeros, placeholders and garbage hold no record.
        assert!(parse_header(&[0; 4096]).is_none());
        assert!(parse_header(b"# Sovereign OS flight record: not written yet\n\n").is_none());
        assert!(parse_header(b"SOVEREIGN-FLIGHT-SLOT/1\nseq = 0\n\n").is_none());
        Ok(())
    }

    #[test]
    fn boots_rotate_through_the_slots() {
        assert_eq!(choose(&[]), None);
        assert_eq!(choose(&[None; 8]), Some((0, 1)));
        assert_eq!(choose(&[Some(1), Some(2), None, None]), Some((2, 3)));
        assert_eq!(choose(&[Some(9), Some(10), Some(7), Some(8)]), Some((2, 11)));
        // A torn slot is reused before the oldest record.
        assert_eq!(choose(&[Some(5), None, Some(6)]), Some((1, 7)));
    }

    #[test]
    fn writes_cover_what_this_boot_wrote() {
        assert_eq!(cover(900, 0, 262_144), 262_144, "the first write zeroes the whole slot");
        assert_eq!(cover(900, 4000, 262_144), 4000, "a shorter record still clears the longer one");
        assert_eq!(cover(5000, 4000, 262_144), 5000);
        assert_eq!(cover(5000, 4000, 4096), 4096);
    }
}
