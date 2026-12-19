// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! The demo home directory every image ships (`/home/user`): the file
//! manager opens there, and the smoke test's reference frames list the same
//! files from a [`crate::fs::MemFs`] built from [`all_files`]: [`FILES`]
//! and the demo Windows program [`EXE`].

use crate::fs::MemFs;

/// The demo home.
pub const HOME: &str = "/home/user";

/// Files under [`HOME`]: relative path, contents.
pub const FILES: &[(&str, &str)] = &[
    (
        "Documents/welcome.txt",
        "Welcome to Sovereign OS.\nFiles are indexed with BLAKE3: try /find in the Quick Box (Ctrl+Space).\n",
    ),
    ("Documents/recipes.md", "# Breakfast\n\nToast with orange marmalade and a strong coffee.\n"),
    ("Projects/plan.md", "# Plan\n\n1. Boot the USB stick.\n2. Open Files and take a snapshot.\n"),
    ("notes.txt", "Shopping: bread, butter, marmalade, coffee.\nCall the bike shop.\n"),
    ("todo.txt", "- Back up the photos\n- Try the snapshot rollback\n"),
];

/// The demo Windows program under [`HOME`]: what a double click in Files
/// hands to the shell (`app.session.run_windows`). It sorts after
/// [`FILES`]' last file, so the rows above it keep their places.
pub const EXE: &str = "win-hello.exe";

/// [`EXE`]'s bytes: the smallest x86-64 Windows console program that
/// exits with 0 (`xor eax, eax; ret`), PE32+ with one `.text` section and
/// no imports. Built here, byte for byte: no compiler, no vendor file.
pub fn hello_exe() -> Vec<u8> {
    fn put(b: &mut [u8], at: usize, v: &[u8]) {
        b[at..at + v.len()].copy_from_slice(v);
    }
    let mut b = vec![0u8; 0x400];
    put(&mut b, 0, b"MZ");
    put(&mut b, 0x3c, &0x40u32.to_le_bytes()); // e_lfanew
    put(&mut b, 0x40, b"PE\0\0");
    // COFF header: AMD64, one section, a 240-byte optional header,
    // EXECUTABLE_IMAGE | LARGE_ADDRESS_AWARE.
    put(&mut b, 0x44, &0x8664u16.to_le_bytes());
    put(&mut b, 0x46, &1u16.to_le_bytes());
    put(&mut b, 0x54, &0xf0u16.to_le_bytes());
    put(&mut b, 0x56, &0x0022u16.to_le_bytes());
    // Optional header (PE32+).
    let o = 0x58;
    put(&mut b, o, &0x020bu16.to_le_bytes());
    put(&mut b, o + 4, &0x200u32.to_le_bytes()); // SizeOfCode
    put(&mut b, o + 16, &0x1000u32.to_le_bytes()); // AddressOfEntryPoint
    put(&mut b, o + 20, &0x1000u32.to_le_bytes()); // BaseOfCode
    put(&mut b, o + 24, &0x1_4000_0000u64.to_le_bytes()); // ImageBase
    put(&mut b, o + 32, &0x1000u32.to_le_bytes()); // SectionAlignment
    put(&mut b, o + 36, &0x200u32.to_le_bytes()); // FileAlignment
    put(&mut b, o + 40, &6u16.to_le_bytes()); // MajorOperatingSystemVersion
    put(&mut b, o + 48, &6u16.to_le_bytes()); // MajorSubsystemVersion
    put(&mut b, o + 56, &0x2000u32.to_le_bytes()); // SizeOfImage
    put(&mut b, o + 60, &0x200u32.to_le_bytes()); // SizeOfHeaders
    put(&mut b, o + 68, &3u16.to_le_bytes()); // Subsystem: console
    put(&mut b, o + 70, &0x8100u16.to_le_bytes()); // NX_COMPAT | TERMINAL_SERVER_AWARE
    put(&mut b, o + 72, &0x10_0000u64.to_le_bytes()); // SizeOfStackReserve
    put(&mut b, o + 80, &0x1000u64.to_le_bytes()); // SizeOfStackCommit
    put(&mut b, o + 88, &0x10_0000u64.to_le_bytes()); // SizeOfHeapReserve
    put(&mut b, o + 96, &0x1000u64.to_le_bytes()); // SizeOfHeapCommit
    put(&mut b, o + 108, &16u32.to_le_bytes()); // NumberOfRvaAndSizes (all empty)
    // The section header: .text, 3 bytes at RVA 0x1000, file offset 0x200,
    // CODE | EXECUTE | READ.
    let sh = o + 0xf0;
    put(&mut b, sh, b".text");
    put(&mut b, sh + 8, &3u32.to_le_bytes());
    put(&mut b, sh + 12, &0x1000u32.to_le_bytes());
    put(&mut b, sh + 16, &0x200u32.to_le_bytes());
    put(&mut b, sh + 20, &0x200u32.to_le_bytes());
    put(&mut b, sh + 36, &0x6000_0020u32.to_le_bytes());
    put(&mut b, 0x200, &[0x31, 0xc0, 0xc3]);
    b
}

/// Every file under [`HOME`] with its bytes, [`FILES`] and [`EXE`]:
/// relative path, contents.
pub fn all_files() -> Vec<(String, Vec<u8>)> {
    let mut v: Vec<(String, Vec<u8>)> = FILES.iter().map(|(p, t)| (p.to_string(), t.as_bytes().to_vec())).collect();
    v.push((EXE.to_string(), hello_exe()));
    v
}

/// [`all_files`] as a [`MemFs`] (with `/home/user` and its folders).
pub fn memfs() -> MemFs {
    let mut fs = MemFs::new();
    fs.dirs(HOME);
    for (rel, bytes) in all_files() {
        fs.file_with(&format!("{HOME}/{rel}"), &bytes);
    }
    fs
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs::Fs;

    #[test]
    fn the_demo_program_is_a_windows_program() {
        let b = hello_exe();
        assert_eq!(b.len(), 0x400);
        assert_eq!(&b[..2], b"MZ");
        assert_eq!(&b[0x40..0x44], b"PE\0\0");
        let fs = memfs();
        assert_eq!(fs.head(&format!("{HOME}/{EXE}"), 2).expect("read"), b"MZ");
        let names: Vec<String> = fs.list(HOME).expect("home").into_iter().map(|e| e.name).collect();
        assert_eq!(names.last().map(String::as_str), Some(EXE), "listed last: {names:?}");
    }
}
