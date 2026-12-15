// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: GPL-2.0-only
//! ELF64 sanity checks for the kernel and the user programs.

use crate::Result;

const PT_LOAD: u32 = 1;
const PT_INTERP: u32 = 3;
const PF_X: u32 = 1;
const PF_W: u32 = 2;
const ET_EXEC: u16 = 2;
const ET_DYN: u16 = 3;
const EM_X86_64: u16 = 62;
/// Aetherion's higher-half kernel base.
pub const KERNEL_BASE: u64 = 0xffff_ffff_8000_0000;

/// The fields checked here.
#[derive(Debug, PartialEq, Eq)]
pub struct Info {
    pub kind: u16,
    pub entry: u64,
    pub interp: bool,
    pub wx_segment: bool,
}

fn u16_at(d: &[u8], o: usize) -> Option<u16> {
    Some(u16::from_le_bytes(d.get(o..o + 2)?.try_into().ok()?))
}

fn u32_at(d: &[u8], o: usize) -> Option<u32> {
    Some(u32::from_le_bytes(d.get(o..o + 4)?.try_into().ok()?))
}

fn u64_at(d: &[u8], o: usize) -> Option<u64> {
    Some(u64::from_le_bytes(d.get(o..o + 8)?.try_into().ok()?))
}

/// Parse an x86-64 ELF64 little-endian image.
pub fn parse(d: &[u8]) -> Result<Info> {
    let bad = |why: &str| Err(format!("not a valid x86_64 ELF64 image: {why}"));
    if d.get(..4) != Some(b"\x7fELF") {
        return bad("no ELF magic");
    }
    if d[4] != 2 || d[5] != 1 {
        return bad("not 64-bit little-endian");
    }
    let field = |v: Option<u64>| v.ok_or_else(|| "truncated header".to_string());
    if u16_at(d, 18) != Some(EM_X86_64) {
        return bad("machine is not x86_64");
    }
    let kind = field(u16_at(d, 16).map(u64::from))? as u16;
    let entry = field(u64_at(d, 24))?;
    let phoff = field(u64_at(d, 32))? as usize;
    let phentsize = field(u16_at(d, 54).map(u64::from))? as usize;
    let phnum = field(u16_at(d, 56).map(u64::from))? as usize;
    if phentsize < 56 {
        return bad("program header entries too small");
    }
    let (mut interp, mut wx_segment) = (false, false);
    for i in 0..phnum {
        let o = phoff + i * phentsize;
        let ty = field(u32_at(d, o).map(u64::from))? as u32;
        let flags = field(u32_at(d, o + 4).map(u64::from))? as u32;
        interp |= ty == PT_INTERP;
        wx_segment |= ty == PT_LOAD && flags & (PF_W | PF_X) == (PF_W | PF_X);
    }
    Ok(Info { kind, entry, interp, wx_segment })
}

/// An Aetherion Linux-personality program: static or static-PIE, no
/// interpreter, strict W^X.
pub fn check_user(d: &[u8]) -> Result {
    let i = parse(d)?;
    if i.kind != ET_EXEC && i.kind != ET_DYN {
        return Err(format!("ELF type {} is not an executable", i.kind));
    }
    if i.interp {
        return Err("has PT_INTERP (dynamically linked); Sovereign user space is static".into());
    }
    if i.wx_segment {
        return Err("has a writable + executable segment (Aetherion refuses W+X)".into());
    }
    Ok(())
}

/// The Aetherion kernel: ELF64 executable entered in the higher half.
pub fn check_kernel(d: &[u8]) -> Result {
    let i = parse(d)?;
    if i.kind != ET_EXEC {
        return Err("kernel is not ET_EXEC".into());
    }
    if i.entry < KERNEL_BASE {
        return Err(format!("kernel entry {:#x} is below the higher half {KERNEL_BASE:#x}", i.entry));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A minimal ELF64 header + one program header.
    fn image(kind: u16, entry: u64, ph_type: u32, flags: u32) -> Vec<u8> {
        let mut d = vec![0u8; 64 + 56];
        d[..4].copy_from_slice(b"\x7fELF");
        d[4] = 2;
        d[5] = 1;
        d[16..18].copy_from_slice(&kind.to_le_bytes());
        d[18..20].copy_from_slice(&EM_X86_64.to_le_bytes());
        d[24..32].copy_from_slice(&entry.to_le_bytes());
        d[32..40].copy_from_slice(&64u64.to_le_bytes());
        d[54..56].copy_from_slice(&56u16.to_le_bytes());
        d[56..58].copy_from_slice(&1u16.to_le_bytes());
        d[64..68].copy_from_slice(&ph_type.to_le_bytes());
        d[68..72].copy_from_slice(&flags.to_le_bytes());
        d
    }

    #[test]
    fn user_programs() {
        assert!(check_user(&image(ET_DYN, 0x1000, PT_LOAD, PF_X | 4)).is_ok());
        assert!(check_user(&image(ET_EXEC, 0x1000, PT_LOAD, PF_W | 4)).is_ok());
        assert!(check_user(&image(ET_DYN, 0x1000, PT_INTERP, 4)).is_err());
        assert!(check_user(&image(ET_DYN, 0x1000, PT_LOAD, PF_W | PF_X)).is_err());
        assert!(check_user(&image(1, 0x1000, PT_LOAD, 4)).is_err());
        assert!(check_user(b"#!/bin/sh\n").is_err());
        assert!(check_user(&image(ET_DYN, 0, PT_LOAD, 4)[..40]).is_err());
    }

    #[test]
    fn kernel_entry() {
        assert!(check_kernel(&image(ET_EXEC, KERNEL_BASE + 0x1000, PT_LOAD, PF_X)).is_ok());
        assert!(check_kernel(&image(ET_EXEC, 0x10_0000, PT_LOAD, PF_X)).is_err());
        assert!(check_kernel(&image(ET_DYN, KERNEL_BASE, PT_LOAD, PF_X)).is_err());
    }
}
