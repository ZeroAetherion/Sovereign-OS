// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! A program's `PT_INTERP`, read from its ELF64 header: which loader it
//! needs, checked against the ones the tree holds.

use crate::layout::MUSL_LOADER;

/// Loaders the tree holds.
pub const LOADERS: [&str; 1] = [MUSL_LOADER];

/// What a program file is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Program {
    /// Statically linked: run as it is.
    Static,
    /// Needs this loader.
    Dynamic(String),
}

/// Bytes of the file to read: the header and the program headers fit in
/// the first page of every program we run.
pub const HEAD: usize = 64 << 10;

fn u16_at(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?))
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

fn u64_at(b: &[u8], at: usize) -> Option<usize> {
    usize::try_from(u64::from_le_bytes(b.get(at..at + 8)?.try_into().ok()?)).ok()
}

/// Read `head` (the start of the file, at most [`HEAD`] bytes): an x86-64
/// ELF64 executable, statically linked or naming its loader.
pub fn program(head: &[u8]) -> Result<Program, String> {
    if head.get(..4) != Some(b"\x7fELF".as_slice()) {
        return Err("not an ELF file".into());
    }
    if head.get(4) != Some(&2) || head.get(5) != Some(&1) {
        return Err("not a little-endian ELF64 file".into());
    }
    let short = || "ELF header cut short".to_string();
    let kind = u16_at(head, 16).ok_or_else(short)?;
    if kind != 2 && kind != 3 {
        return Err(format!("ELF type {kind}, not an executable"));
    }
    if u16_at(head, 18).ok_or_else(short)? != 62 {
        return Err("not an x86-64 program".into());
    }
    let (phoff, phentsize, phnum) =
        (u64_at(head, 32).ok_or_else(short)?, u16_at(head, 54).ok_or_else(short)?, u16_at(head, 56).ok_or_else(short)?);
    if phentsize < 56 {
        return Err("program header entries too small".into());
    }
    for i in 0..usize::from(phnum) {
        let at = phoff.checked_add(i * usize::from(phentsize)).ok_or_else(short)?;
        if u32_at(head, at).ok_or("program headers past the part read")? != 3 {
            continue;
        }
        let (off, size) = (u64_at(head, at + 8).ok_or_else(short)?, u64_at(head, at + 32).ok_or_else(short)?);
        let raw = head.get(off..off.checked_add(size).ok_or_else(short)?).ok_or("PT_INTERP past the part read")?;
        let path = raw.strip_suffix(b"\0").ok_or("PT_INTERP is not NUL-terminated")?;
        let path = std::str::from_utf8(path).map_err(|_| "PT_INTERP is not UTF-8")?;
        return Ok(Program::Dynamic(path.to_string()));
    }
    Ok(Program::Static)
}

/// The loader to run `head`'s program with (`None`: run it directly), if
/// the tree holds it.
pub fn loader(head: &[u8]) -> Result<Option<&'static str>, String> {
    match program(head)? {
        Program::Static => Ok(None),
        Program::Dynamic(p) => LOADERS
            .iter()
            .copied()
            .find(|l| *l == p)
            .map(Some)
            .ok_or_else(|| format!("needs the loader {p}, which the virtue-compat tree does not hold")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An ELF64 header with one `PT_LOAD` and, if given, a `PT_INTERP`.
    fn elf(interp: Option<&str>) -> Vec<u8> {
        let mut b = vec![0u8; 64];
        b[..4].copy_from_slice(b"\x7fELF");
        (b[4], b[5], b[6]) = (2, 1, 1);
        b[16..18].copy_from_slice(&2u16.to_le_bytes());
        b[18..20].copy_from_slice(&62u16.to_le_bytes());
        b[32..40].copy_from_slice(&64u64.to_le_bytes());
        b[54..56].copy_from_slice(&56u16.to_le_bytes());
        let n: u16 = if interp.is_some() { 2 } else { 1 };
        b[56..58].copy_from_slice(&n.to_le_bytes());
        let mut load = vec![0u8; 56];
        load[..4].copy_from_slice(&1u32.to_le_bytes());
        b.extend(load);
        if let Some(p) = interp {
            let off = 64 + 2 * 56;
            let mut ph = vec![0u8; 56];
            ph[..4].copy_from_slice(&3u32.to_le_bytes());
            ph[8..16].copy_from_slice(&(off as u64).to_le_bytes());
            ph[32..40].copy_from_slice(&(p.len() as u64 + 1).to_le_bytes());
            b.extend(ph);
            b.extend(p.as_bytes());
            b.push(0);
        }
        b
    }

    #[test]
    fn reads_the_loader() {
        assert_eq!(program(&elf(None)), Ok(Program::Static));
        assert_eq!(loader(&elf(None)), Ok(None));
        assert_eq!(program(&elf(Some(MUSL_LOADER))), Ok(Program::Dynamic(MUSL_LOADER.into())));
        assert_eq!(loader(&elf(Some(MUSL_LOADER))), Ok(Some(MUSL_LOADER)));
        let glibc = elf(Some("/lib64/ld-linux-x86-64.so.2"));
        assert!(loader(&glibc).is_err_and(|e| e.contains("/lib64/ld-linux-x86-64.so.2")));
    }

    #[test]
    fn refuses_what_is_not_an_x86_64_program() {
        assert!(program(b"#!/bin/sh\n").is_err());
        let mut b = elf(None);
        b[4] = 1;
        assert!(program(&b).is_err(), "ELF32");
        let mut b = elf(None);
        b[18] = 183; // aarch64
        assert!(program(&b).is_err());
        let mut b = elf(None);
        b[16] = 1; // relocatable
        assert!(program(&b).is_err());
        let mut b = elf(Some(MUSL_LOADER));
        b.pop(); // no NUL
        assert!(program(&b).is_err());
        let b = elf(Some(MUSL_LOADER));
        assert!(program(&b[..64 + 56 + 20]).is_err(), "cut short");
    }
}
