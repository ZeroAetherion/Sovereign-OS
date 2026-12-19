// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! What a Windows program is, from its headers: the `MZ` stub, the PE
//! signature its `e_lfanew` points at, the COFF header (machine, whether it
//! is a DLL) and the optional header (PE32 or PE32+, the subsystem). Only
//! a program Wine 11's pure WoW64 build runs is accepted: an x86-64 or
//! 32-bit x86 GUI or console executable. Nothing past the headers is read.

/// Bytes of a file [`parse`] needs: the headers lie within them.
pub const HEAD: usize = 4096;

/// `IMAGE_FILE_MACHINE_AMD64`.
const AMD64: u16 = 0x8664;
/// `IMAGE_FILE_MACHINE_I386`.
const I386: u16 = 0x014c;
/// `IMAGE_FILE_DLL`.
const DLL: u16 = 0x2000;
/// Optional-header magics.
const PE32: u16 = 0x010b;
const PE32_PLUS: u16 = 0x020b;
/// Subsystems.
const GUI: u16 = 2;
const CONSOLE: u16 = 3;

/// A runnable Windows program's headers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pe {
    /// x86-64 (`true`) or 32-bit x86.
    pub x86_64: bool,
    /// A GUI program (`true`) or a console one.
    pub gui: bool,
}

impl Pe {
    /// What it is, for logs and the shell's question:
    /// `Windows x86-64 GUI program (PE32+)`.
    pub fn describe(&self) -> String {
        format!(
            "Windows {} {} program ({})",
            if self.x86_64 { "x86-64" } else { "32-bit x86" },
            if self.gui { "GUI" } else { "console" },
            if self.x86_64 { "PE32+" } else { "PE32" }
        )
    }
}

fn u16_at(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?))
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

/// Whether `head` starts like a Windows (or DOS) executable: `MZ`.
pub fn is_mz(head: &[u8]) -> bool {
    head.starts_with(b"MZ")
}

/// The program `head` (a file's first [`HEAD`] bytes, or all of a smaller
/// one) holds, or why it is not one Wine runs here.
pub fn parse(head: &[u8]) -> Result<Pe, String> {
    if !is_mz(head) {
        return Err("not a Windows program (no MZ header)".into());
    }
    let short = || "a truncated PE header".to_string();
    let pe = u32_at(head, 0x3c).ok_or_else(short)? as usize;
    if !(0x40..=HEAD - 24).contains(&pe) {
        return Err("a DOS program, or a PE header outside the first 4 KiB".into());
    }
    if head.get(pe..pe + 4) != Some(b"PE\0\0".as_slice()) {
        return Err("a DOS program (no PE signature)".into());
    }
    let machine = u16_at(head, pe + 4).ok_or_else(short)?;
    let optional_size = u16_at(head, pe + 20).ok_or_else(short)? as usize;
    let characteristics = u16_at(head, pe + 22).ok_or_else(short)?;
    let opt = pe + 24;
    if optional_size < 70 {
        return Err("no optional header".into());
    }
    let magic = u16_at(head, opt).ok_or_else(short)?;
    let subsystem = u16_at(head, opt + 68).ok_or_else(short)?;
    let x86_64 = match (machine, magic) {
        (AMD64, PE32_PLUS) => true,
        (I386, PE32) => false,
        (AMD64 | I386, _) => return Err(format!("machine {machine:#06x} with optional header {magic:#06x}")),
        _ => return Err(format!("built for machine {machine:#06x}: only x86-64 and 32-bit x86 programs run")),
    };
    if characteristics & DLL != 0 {
        return Err("a DLL, not a program".into());
    }
    let gui = match subsystem {
        GUI => true,
        CONSOLE => false,
        other => return Err(format!("subsystem {other}: not a GUI or console program")),
    };
    Ok(Pe { x86_64, gui })
}

/// The headers of a smallest valid program (tests and the demo home):
/// `machine`, `subsystem`, and a DLL when `dll`.
#[cfg(test)]
pub(crate) fn sample(machine: u16, subsystem: u16, dll: bool) -> Vec<u8> {
    let mut b = vec![0u8; 0x400];
    b[0..2].copy_from_slice(b"MZ");
    b[0x3c..0x40].copy_from_slice(&0x80u32.to_le_bytes());
    b[0x80..0x84].copy_from_slice(b"PE\0\0");
    b[0x84..0x86].copy_from_slice(&machine.to_le_bytes());
    let plus = machine == AMD64;
    let opt_size: u16 = if plus { 240 } else { 224 };
    b[0x94..0x96].copy_from_slice(&opt_size.to_le_bytes());
    let ch: u16 = 0x0002 | if dll { DLL } else { 0 } | if plus { 0x0020 } else { 0x0100 };
    b[0x96..0x98].copy_from_slice(&ch.to_le_bytes());
    let magic = if plus { PE32_PLUS } else { PE32 };
    b[0x98..0x9a].copy_from_slice(&magic.to_le_bytes());
    b[0x98 + 68..0x98 + 70].copy_from_slice(&subsystem.to_le_bytes());
    b
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn programs_wine_runs() {
        let p = parse(&sample(AMD64, CONSOLE, false)).expect("x86-64 console");
        assert_eq!(p, Pe { x86_64: true, gui: false });
        assert_eq!(p.describe(), "Windows x86-64 console program (PE32+)");
        let p = parse(&sample(I386, GUI, false)).expect("32-bit GUI");
        assert_eq!(p.describe(), "Windows 32-bit x86 GUI program (PE32)");
    }

    #[test]
    fn everything_else_is_refused() {
        assert!(parse(b"").is_err());
        assert!(parse(b"\x7fELF").expect_err("refused").contains("no MZ"));
        assert!(parse(&sample(AMD64, CONSOLE, true)).expect_err("refused").contains("DLL"));
        assert!(parse(&sample(0xaa64, CONSOLE, false)).expect_err("refused").contains("0xaa64"));
        assert!(parse(&sample(AMD64, 10, false)).expect_err("refused").contains("subsystem 10"));
        // A DOS program: MZ, no PE signature.
        let mut dos = sample(AMD64, CONSOLE, false);
        dos[0x80] = 0;
        assert!(parse(&dos).expect_err("refused").contains("DOS"));
        // The PE header pointed outside what was read, or cut short.
        let mut far = sample(AMD64, CONSOLE, false);
        far[0x3c..0x40].copy_from_slice(&0x10_0000u32.to_le_bytes());
        assert!(parse(&far).is_err());
        let full = sample(AMD64, CONSOLE, false);
        assert!(parse(&full[..0x90]).is_err());
        // A PE32 optional header on an x86-64 machine.
        let mut mixed = sample(AMD64, CONSOLE, false);
        mixed[0x98..0x9a].copy_from_slice(&PE32.to_le_bytes());
        assert!(parse(&mixed).is_err());
    }
}
