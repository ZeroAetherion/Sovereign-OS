// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MIT OR Apache-2.0
//! BLAKE3 in portable, safe Rust: hash, keyed hash, key derivation and
//! extendable output.
//!
//! Sovereign OS needs BLAKE3 in user space (`sovereign-fs-ux`'s index, the
//! assistant's hash-checked citations) without C: the `blake3` crate builds
//! its SIMD kernels with `cc`, which `cargo xtask check` refuses, and
//! xtask's copy comes from Aetherion's GPL `cherub-fs`. This one is written
//! from the BLAKE3 specification (one compression function, 1 KiB chunks,
//! a binary tree of parents) and checked against the official test vectors
//! (`tests/vectors.rs`). It is scalar: no SIMD, no threads.
//!
//! ```
//! let h = cherub_blake3::hash(b"");
//! assert_eq!(h.to_hex(), "af1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262");
//! ```

#![forbid(unsafe_code)]

use std::fmt;
use std::io;

/// Bytes in a default output.
pub const OUT_LEN: usize = 32;
/// Bytes in a key.
pub const KEY_LEN: usize = 32;
const BLOCK_LEN: usize = 64;
const CHUNK_LEN: usize = 1024;

const CHUNK_START: u32 = 1 << 0;
const CHUNK_END: u32 = 1 << 1;
const PARENT: u32 = 1 << 2;
const ROOT: u32 = 1 << 3;
const KEYED_HASH: u32 = 1 << 4;
const DERIVE_KEY_CONTEXT: u32 = 1 << 5;
const DERIVE_KEY_MATERIAL: u32 = 1 << 6;

const IV: [u32; 8] =
    [0x6A09_E667, 0xBB67_AE85, 0x3C6E_F372, 0xA54F_F53A, 0x510E_527F, 0x9B05_688C, 0x1F83_D9AB, 0x5BE0_CD19];

const MSG_PERMUTATION: [usize; 16] = [2, 6, 3, 10, 7, 0, 4, 13, 1, 11, 12, 5, 9, 14, 15, 8];

/// The mixing function: mixes two message words into four state words.
#[inline(always)]
fn g(s: &mut [u32; 16], a: usize, b: usize, c: usize, d: usize, mx: u32, my: u32) {
    s[a] = s[a].wrapping_add(s[b]).wrapping_add(mx);
    s[d] = (s[d] ^ s[a]).rotate_right(16);
    s[c] = s[c].wrapping_add(s[d]);
    s[b] = (s[b] ^ s[c]).rotate_right(12);
    s[a] = s[a].wrapping_add(s[b]).wrapping_add(my);
    s[d] = (s[d] ^ s[a]).rotate_right(8);
    s[c] = s[c].wrapping_add(s[d]);
    s[b] = (s[b] ^ s[c]).rotate_right(7);
}

#[inline(always)]
fn round(s: &mut [u32; 16], m: &[u32; 16]) {
    // Columns.
    g(s, 0, 4, 8, 12, m[0], m[1]);
    g(s, 1, 5, 9, 13, m[2], m[3]);
    g(s, 2, 6, 10, 14, m[4], m[5]);
    g(s, 3, 7, 11, 15, m[6], m[7]);
    // Diagonals.
    g(s, 0, 5, 10, 15, m[8], m[9]);
    g(s, 1, 6, 11, 12, m[10], m[11]);
    g(s, 2, 7, 8, 13, m[12], m[13]);
    g(s, 3, 4, 9, 14, m[14], m[15]);
}

fn permute(m: &mut [u32; 16]) {
    let mut p = [0u32; 16];
    for (i, &from) in MSG_PERMUTATION.iter().enumerate() {
        p[i] = m[from];
    }
    *m = p;
}

/// The compression function: all 16 output words (the first 8 are a
/// chaining value; all 16 feed extended output).
fn compress(cv: &[u32; 8], block: &[u32; 16], counter: u64, block_len: u32, flags: u32) -> [u32; 16] {
    let mut s = [
        cv[0],
        cv[1],
        cv[2],
        cv[3],
        cv[4],
        cv[5],
        cv[6],
        cv[7],
        IV[0],
        IV[1],
        IV[2],
        IV[3],
        counter as u32,
        (counter >> 32) as u32,
        block_len,
        flags,
    ];
    let mut m = *block;
    for r in 0..7 {
        round(&mut s, &m);
        if r < 6 {
            permute(&mut m);
        }
    }
    for i in 0..8 {
        s[i] ^= s[i + 8];
        s[i + 8] ^= cv[i];
    }
    s
}

fn first_8(w: [u32; 16]) -> [u32; 8] {
    let mut o = [0u32; 8];
    o.copy_from_slice(&w[..8]);
    o
}

fn words_of(bytes: &[u8; BLOCK_LEN]) -> [u32; 16] {
    let mut w = [0u32; 16];
    for (o, c) in w.iter_mut().zip(bytes.as_chunks::<4>().0) {
        *o = u32::from_le_bytes(*c);
    }
    w
}

fn key_words(key: &[u8; KEY_LEN]) -> [u32; 8] {
    let mut w = [0u32; 8];
    for (o, c) in w.iter_mut().zip(key.as_chunks::<4>().0) {
        *o = u32::from_le_bytes(*c);
    }
    w
}

/// The last compression of a node, kept unapplied so the root can be
/// re-run with `ROOT` and any output counter.
#[derive(Clone, Copy)]
struct Output {
    cv: [u32; 8],
    block: [u32; 16],
    counter: u64,
    block_len: u32,
    flags: u32,
}

impl Output {
    fn chaining_value(&self) -> [u32; 8] {
        first_8(compress(&self.cv, &self.block, self.counter, self.block_len, self.flags))
    }

    fn root_bytes(&self, out: &mut [u8]) {
        for (n, block) in out.chunks_mut(2 * OUT_LEN).enumerate() {
            let words = compress(&self.cv, &self.block, n as u64, self.block_len, self.flags | ROOT);
            for (w, dst) in words.iter().zip(block.chunks_mut(4)) {
                dst.copy_from_slice(&w.to_le_bytes()[..dst.len()]);
            }
        }
    }
}

#[derive(Clone)]
struct ChunkState {
    cv: [u32; 8],
    chunk_counter: u64,
    block: [u8; BLOCK_LEN],
    block_len: usize,
    blocks_compressed: u8,
    flags: u32,
}

impl ChunkState {
    fn new(key: &[u32; 8], chunk_counter: u64, flags: u32) -> Self {
        Self { cv: *key, chunk_counter, block: [0; BLOCK_LEN], block_len: 0, blocks_compressed: 0, flags }
    }

    fn len(&self) -> usize {
        BLOCK_LEN * usize::from(self.blocks_compressed) + self.block_len
    }

    fn start_flag(&self) -> u32 {
        if self.blocks_compressed == 0 { CHUNK_START } else { 0 }
    }

    fn update(&mut self, mut input: &[u8]) {
        while !input.is_empty() {
            // A full block is compressed only once more input follows: the
            // last block of a chunk needs CHUNK_END.
            if self.block_len == BLOCK_LEN {
                let w = words_of(&self.block);
                self.cv = first_8(compress(
                    &self.cv,
                    &w,
                    self.chunk_counter,
                    BLOCK_LEN as u32,
                    self.flags | self.start_flag(),
                ));
                self.blocks_compressed += 1;
                self.block = [0; BLOCK_LEN];
                self.block_len = 0;
            }
            let take = (BLOCK_LEN - self.block_len).min(input.len());
            self.block[self.block_len..self.block_len + take].copy_from_slice(&input[..take]);
            self.block_len += take;
            input = &input[take..];
        }
    }

    fn output(&self) -> Output {
        Output {
            cv: self.cv,
            block: words_of(&self.block),
            counter: self.chunk_counter,
            block_len: self.block_len as u32,
            flags: self.flags | self.start_flag() | CHUNK_END,
        }
    }
}

fn parent_output(left: &[u32; 8], right: &[u32; 8], key: &[u32; 8], flags: u32) -> Output {
    let mut block = [0u32; 16];
    block[..8].copy_from_slice(left);
    block[8..].copy_from_slice(right);
    Output { cv: *key, block, counter: 0, block_len: BLOCK_LEN as u32, flags: PARENT | flags }
}

/// A 32-byte BLAKE3 digest.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Hash([u8; OUT_LEN]);

impl Hash {
    /// The digest's bytes.
    pub const fn as_bytes(&self) -> &[u8; OUT_LEN] {
        &self.0
    }

    /// A digest from its bytes.
    pub const fn from_bytes(bytes: [u8; OUT_LEN]) -> Self {
        Self(bytes)
    }

    /// Lower-case hex, 64 characters.
    pub fn to_hex(&self) -> String {
        const DIGITS: &[u8; 16] = b"0123456789abcdef";
        let mut s = String::with_capacity(2 * OUT_LEN);
        for b in self.0 {
            s.push(char::from(DIGITS[usize::from(b >> 4)]));
            s.push(char::from(DIGITS[usize::from(b & 15)]));
        }
        s
    }

    /// Parse 64 hex characters (either case); `None` otherwise.
    pub fn from_hex(s: &str) -> Option<Self> {
        let b = s.as_bytes();
        if b.len() != 2 * OUT_LEN {
            return None;
        }
        let nibble = |c: u8| match c {
            b'0'..=b'9' => Some(c - b'0'),
            b'a'..=b'f' => Some(c - b'a' + 10),
            b'A'..=b'F' => Some(c - b'A' + 10),
            _ => None,
        };
        let mut out = [0u8; OUT_LEN];
        for (i, o) in out.iter_mut().enumerate() {
            *o = (nibble(b[2 * i])? << 4) | nibble(b[2 * i + 1])?;
        }
        Some(Self(out))
    }
}

impl fmt::Display for Hash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_hex())
    }
}

impl fmt::Debug for Hash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Hash({})", self.to_hex())
    }
}

/// An incremental hasher: [`update`](Hasher::update) any number of times,
/// then [`finalize`](Hasher::finalize) (which may be called again after
/// more input).
#[derive(Clone)]
pub struct Hasher {
    chunk: ChunkState,
    key: [u32; 8],
    // One chaining value per level of the tree: 2^54 chunks is past any
    // 64-bit length.
    stack: [[u32; 8]; 54],
    stack_len: usize,
    flags: u32,
}

// No state in the output: a keyed hasher's state derives from its key.
impl fmt::Debug for Hasher {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Hasher").finish_non_exhaustive()
    }
}

impl Default for Hasher {
    fn default() -> Self {
        Self::new()
    }
}

impl Hasher {
    fn with(key: [u32; 8], flags: u32) -> Self {
        Self { chunk: ChunkState::new(&key, 0, flags), key, stack: [[0; 8]; 54], stack_len: 0, flags }
    }

    /// A hasher for the default mode.
    pub fn new() -> Self {
        Self::with(IV, 0)
    }

    /// A hasher for the keyed mode (a MAC or PRF).
    pub fn new_keyed(key: &[u8; KEY_LEN]) -> Self {
        Self::with(key_words(key), KEYED_HASH)
    }

    /// A hasher for key derivation in `context` (a hard-coded, globally
    /// unique string); the input is the key material.
    pub fn new_derive_key(context: &str) -> Self {
        let mut ctx = Self::with(IV, DERIVE_KEY_CONTEXT);
        ctx.update(context.as_bytes());
        let mut key = [0u8; KEY_LEN];
        ctx.finalize_xof(&mut key);
        Self::with(key_words(&key), DERIVE_KEY_MATERIAL)
    }

    fn push(&mut self, cv: [u32; 8]) {
        self.stack[self.stack_len] = cv;
        self.stack_len += 1;
    }

    fn pop(&mut self) -> [u32; 8] {
        self.stack_len -= 1;
        self.stack[self.stack_len]
    }

    /// Merge a finished chunk into the tree: one parent per trailing zero
    /// bit of the chunk count so far.
    fn add_chunk_cv(&mut self, mut cv: [u32; 8], mut total_chunks: u64) {
        while total_chunks & 1 == 0 {
            let left = self.pop();
            cv = parent_output(&left, &cv, &self.key, self.flags).chaining_value();
            total_chunks >>= 1;
        }
        self.push(cv);
    }

    /// Add input.
    pub fn update(&mut self, mut input: &[u8]) -> &mut Self {
        while !input.is_empty() {
            // A full chunk is finished only once more input follows: the
            // last chunk may be the root.
            if self.chunk.len() == CHUNK_LEN {
                let cv = self.chunk.output().chaining_value();
                let total = self.chunk.chunk_counter + 1;
                self.add_chunk_cv(cv, total);
                self.chunk = ChunkState::new(&self.key, total, self.flags);
            }
            let take = (CHUNK_LEN - self.chunk.len()).min(input.len());
            self.chunk.update(&input[..take]);
            input = &input[take..];
        }
        self
    }

    fn root(&self) -> Output {
        let mut out = self.chunk.output();
        for i in (0..self.stack_len).rev() {
            out = parent_output(&self.stack[i], &out.chaining_value(), &self.key, self.flags);
        }
        out
    }

    /// The 32-byte digest of everything added so far.
    pub fn finalize(&self) -> Hash {
        let mut out = [0u8; OUT_LEN];
        self.root().root_bytes(&mut out);
        Hash(out)
    }

    /// Fill `out` with extended output (its first 32 bytes are
    /// [`finalize`](Hasher::finalize)'s).
    pub fn finalize_xof(&self, out: &mut [u8]) {
        self.root().root_bytes(out);
    }
}

impl io::Write for Hasher {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.update(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// The digest of `input`.
pub fn hash(input: &[u8]) -> Hash {
    Hasher::new().update(input).finalize()
}

/// The keyed digest of `input`.
pub fn keyed_hash(key: &[u8; KEY_LEN], input: &[u8]) -> Hash {
    Hasher::new_keyed(key).update(input).finalize()
}

/// A 32-byte key derived from `material` in `context`.
pub fn derive_key(context: &str, material: &[u8]) -> [u8; KEY_LEN] {
    let mut out = [0u8; KEY_LEN];
    Hasher::new_derive_key(context).update(material).finalize_xof(&mut out);
    out
}

/// The digest of everything `reader` yields, read in 64 KiB pieces.
pub fn hash_reader<R: io::Read>(mut reader: R) -> io::Result<Hash> {
    let mut h = Hasher::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        match reader.read(&mut buf) {
            Ok(0) => return Ok(h.finalize()),
            Ok(n) => {
                h.update(&buf[..n]);
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_round_trip_and_refusals() {
        let h = hash(b"abc");
        assert_eq!(Hash::from_hex(&h.to_hex()), Some(h));
        assert_eq!(Hash::from_hex(&h.to_hex().to_uppercase()), Some(h));
        assert_eq!(Hash::from_hex("00"), None);
        assert_eq!(Hash::from_hex(&"g".repeat(64)), None);
        assert_eq!(format!("{h}"), h.to_hex());
    }

    #[test]
    fn split_updates_match_one_shot() {
        let data: Vec<u8> = (0..5000u32).map(|i| (i % 251) as u8).collect();
        let whole = hash(&data);
        for split in [0, 1, 63, 64, 65, 1023, 1024, 1025, 2048, 4999, 5000] {
            let mut h = Hasher::new();
            h.update(&data[..split]).update(&data[split..]);
            assert_eq!(h.finalize(), whole, "split at {split}");
        }
        let mut h = Hasher::new();
        for b in &data {
            h.update(std::slice::from_ref(b));
        }
        assert_eq!(h.finalize(), whole, "byte by byte");
        assert_eq!(hash_reader(&data[..]).expect("read"), whole);
    }

    #[test]
    fn finalize_does_not_consume() {
        let mut h = Hasher::new();
        h.update(b"ab");
        let first = h.finalize();
        assert_eq!(h.finalize(), first);
        h.update(b"c");
        assert_eq!(h.finalize(), hash(b"abc"));
    }
}
