// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MIT OR Apache-2.0
//! `/dev/aetherion-bus` (Aetherion v3.2.0+): typed *intents* called by name,
//! the kernel's or ones a process serves under `app.*`.
//!
//! Written from the pinned kernel's `docs/abi/aetherion-bus.md`, section 3.
//! A `write` carries exactly one command record and a `read` returns
//! exactly one event record; records are little-endian, 8-byte aligned and
//! self-delimiting (a 16-byte header with `op`, `len`, `tag`).
//!
//! * [`Command`] and [`Event`] are the records, encoded and decoded
//!   strictly in both directions (a server's logic can be tested on the
//!   host with plain values, no kernel).
//! * [`Bus`] is an open description: [`Bus::call`] waits for its
//!   [`Reply`]; a server [`Bus::register`]s intents, reads
//!   [`Event::Delivery`]s with [`Bus::recv`] and [`Bus::answer`]s each.
//!
//! Authority is the kernel's: calling needs EXECUTE on the intent (an
//! `INTENT` capability, given by a `GRANT` or minted at the first call of a
//! `PUBLIC` intent), registering needs WRITE on `APP_NAMESPACE` (volume
//! writers only). A process cannot drop `INTENT` capabilities it holds
//! (PUI-16), so it should call only the intents it needs.

use std::collections::VecDeque;
use std::io;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::time::{Duration, Instant};

use rustix::fs::{Mode, OFlags, open};
use rustix::io::Errno;

use crate::poll::{Pollable, sealed};

/// The device.
pub const PATH: &str = "/dev/aetherion-bus";
/// Largest record, header included.
pub const MAX_RECORD: usize = 73_728;
/// Most fields in a call or a schema.
pub const MAX_FIELDS: usize = 16;
/// Longest `str`/`bytes` value, and longest reply data.
pub const MAX_VALUE: usize = 4096;
/// Longest intent name.
pub const MAX_NAME: usize = 64;
/// Longest identifier (a name's dot-separated part, a field name).
pub const MAX_IDENT: usize = 32;

const HEADER: usize = 16;

mod op {
    pub const CALL: u32 = 1;
    pub const REGISTER: u32 = 2;
    pub const ANSWER: u32 = 3;
    pub const GRANT: u32 = 4;
    pub const RETIRE: u32 = 5;
    pub const DESCRIBE: u32 = 6;
    pub const REPLY: u32 = 0x81;
    pub const DELIVERY: u32 = 0x82;
    pub const SCHEMA: u32 = 0x83;
}

const fn pad8(n: usize) -> usize {
    (n + 7) & !7
}

/// A field's type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Type {
    /// `u64`.
    U64 = 1,
    /// `i64`.
    I64 = 2,
    /// `bool`.
    Bool = 3,
    /// UTF-8 text.
    Str = 4,
    /// Raw bytes.
    Bytes = 5,
}

impl Type {
    fn from_code(c: u8) -> Option<Self> {
        Some(match c {
            1 => Self::U64,
            2 => Self::I64,
            3 => Self::Bool,
            4 => Self::Str,
            5 => Self::Bytes,
            _ => return None,
        })
    }

    const fn sized(self) -> bool {
        matches!(self, Self::Str | Self::Bytes)
    }
}

/// A field's value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Value {
    /// `u64`.
    U64(u64),
    /// `i64`.
    I64(i64),
    /// `bool`.
    Bool(bool),
    /// UTF-8 text (<= [`MAX_VALUE`] bytes).
    Str(String),
    /// Raw bytes (<= [`MAX_VALUE`]).
    Bytes(Vec<u8>),
}

impl Value {
    /// Its type.
    pub const fn ty(&self) -> Type {
        match self {
            Self::U64(_) => Type::U64,
            Self::I64(_) => Type::I64,
            Self::Bool(_) => Type::Bool,
            Self::Str(_) => Type::Str,
            Self::Bytes(_) => Type::Bytes,
        }
    }
}

/// One field of a call: its index in the intent's schema and its value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Field {
    /// Index in the schema (fields go in strictly increasing order).
    pub index: u8,
    /// The value.
    pub value: Value,
}

impl Field {
    /// A field.
    pub const fn new(index: u8, value: Value) -> Self {
        Self { index, value }
    }
}

/// The `str` field at `index`, if present.
pub fn str_field(fields: &[Field], index: u8) -> Option<&str> {
    fields.iter().find(|f| f.index == index).and_then(|f| match &f.value {
        Value::Str(s) => Some(s.as_str()),
        _ => None,
    })
}

/// The `u64` field at `index`, if present.
pub fn u64_field(fields: &[Field], index: u8) -> Option<u64> {
    fields.iter().find(|f| f.index == index).and_then(|f| match f.value {
        Value::U64(v) => Some(v),
        _ => None,
    })
}

/// The `bool` field at `index`, if present.
pub fn bool_field(fields: &[Field], index: u8) -> Option<bool> {
    fields.iter().find(|f| f.index == index).and_then(|f| match f.value {
        Value::Bool(v) => Some(v),
        _ => None,
    })
}

/// One field of a schema; field `i` of a schema has index `i`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Spec {
    /// Field name (an identifier).
    pub name: String,
    /// Its type.
    pub ty: Type,
    /// Whether a call must carry it.
    pub required: bool,
    /// `str`/`bytes`: longest value, 1..=[`MAX_VALUE`]; 0 for the others.
    pub max: u16,
}

impl Spec {
    /// A field spec (`max` is ignored and stored as 0 for fixed types).
    pub fn new(name: &str, ty: Type, required: bool, max: u16) -> Self {
        Self { name: name.into(), ty, required, max: if ty.sized() { max } else { 0 } }
    }
}

/// A command (client to kernel).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    /// Invoke an intent; the answer is a [`Event::Reply`] with `tag`.
    Call {
        /// Echoed in the reply.
        tag: u64,
        /// Intent name.
        name: String,
        /// At most [`MAX_FIELDS`], indices strictly increasing.
        fields: Vec<Field>,
    },
    /// Serve a new `app.*` intent from this description.
    Register {
        /// Intent name.
        name: String,
        /// Schema version.
        version: u16,
        /// Any process may call it (its first call mints the caller a
        /// capability).
        public: bool,
        /// 1..=[`MAX_FIELDS`] field specs.
        specs: Vec<Spec>,
    },
    /// Answer a delivery.
    Answer {
        /// From the delivery.
        token: u64,
        /// Passed to the caller as is (negative: an errno).
        result: i64,
        /// Reply data, <= [`MAX_VALUE`] bytes.
        data: Vec<u8>,
    },
    /// Give process `pid` EXECUTE on an intent this description serves.
    Grant {
        /// The process.
        pid: u32,
        /// Intent name.
        name: String,
    },
    /// Stop serving an intent.
    Retire {
        /// Intent name.
        name: String,
    },
    /// Ask for an intent's schema; the answer is an [`Event::Schema`].
    Describe {
        /// Echoed in the answer.
        tag: u64,
        /// Intent name.
        name: String,
    },
}

/// An event (kernel to client).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// The answer to a call.
    Reply {
        /// The call's tag.
        tag: u64,
        /// The result (negative: an errno, e.g. `-ECONNRESET`).
        result: i64,
        /// Reply data (always empty for kernel intents).
        data: Vec<u8>,
    },
    /// A call to an intent this description serves.
    Delivery {
        /// Answer with it.
        token: u64,
        /// The caller.
        pid: u32,
        /// The intent called.
        name: String,
        /// The fields as the caller sent them (checked by the kernel
        /// against the schema).
        fields: Vec<Field>,
    },
    /// The answer to a describe.
    Schema {
        /// The request's tag.
        tag: u64,
        /// Intent name.
        name: String,
        /// Schema version.
        version: u16,
        /// Callable by any process.
        public: bool,
        /// Served by a process (not the kernel).
        ring3: bool,
        /// This process may call it now.
        callable: bool,
        /// The fields.
        specs: Vec<Spec>,
    },
}

fn bad(what: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, what.into())
}

fn malformed(what: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what.into())
}

fn valid_ident(s: &str) -> bool {
    let b = s.as_bytes();
    (1..=MAX_IDENT).contains(&b.len())
        && b[0].is_ascii_lowercase()
        && b.iter().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'_')
}

/// Whether `name` is a well-formed intent name: two or more dot-separated
/// identifiers (`[a-z][a-z0-9_]*`, 1..=32 bytes), <= 64 bytes in all.
pub fn valid_name(name: &str) -> bool {
    name.len() <= MAX_NAME && name.split('.').count() >= 2 && name.split('.').all(valid_ident)
}

/// Record builder: header placeholder, then little-endian fields.
struct Writer(Vec<u8>);

impl Writer {
    fn new(op: u32, tag: u64) -> Self {
        let mut v = Vec::with_capacity(64);
        v.extend_from_slice(&op.to_le_bytes());
        v.extend_from_slice(&0u32.to_le_bytes());
        v.extend_from_slice(&tag.to_le_bytes());
        Self(v)
    }

    fn u8(&mut self, v: u8) {
        self.0.push(v);
    }
    fn u16(&mut self, v: u16) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn u32(&mut self, v: u32) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn u64(&mut self, v: u64) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn zero(&mut self, n: usize) {
        self.0.resize(self.0.len() + n, 0);
    }
    /// Bytes, padded to 8.
    fn padded(&mut self, b: &[u8]) {
        self.0.extend_from_slice(b);
        self.zero(pad8(b.len()) - b.len());
    }

    fn finish(mut self) -> io::Result<Vec<u8>> {
        let len = self.0.len();
        if len > MAX_RECORD {
            return Err(bad(format!("record of {len} bytes (at most {MAX_RECORD})")));
        }
        self.0[4..8].copy_from_slice(&(len as u32).to_le_bytes());
        Ok(self.0)
    }
}

fn check_name(name: &str) -> io::Result<()> {
    if valid_name(name) { Ok(()) } else { Err(bad(format!("bad intent name {name:?}"))) }
}

fn put_fields(w: &mut Writer, fields: &[Field]) -> io::Result<()> {
    let mut last: Option<u8> = None;
    for f in fields {
        if last.is_some_and(|l| f.index <= l) {
            return Err(bad("field indices must increase strictly"));
        }
        last = Some(f.index);
        let (len, bytes): (usize, Vec<u8>) = match &f.value {
            Value::U64(v) => (8, v.to_le_bytes().to_vec()),
            Value::I64(v) => (8, v.to_le_bytes().to_vec()),
            Value::Bool(v) => (8, u64::from(*v).to_le_bytes().to_vec()),
            Value::Str(s) => (s.len(), s.as_bytes().to_vec()),
            Value::Bytes(b) => (b.len(), b.clone()),
        };
        if len > MAX_VALUE {
            return Err(bad(format!("field {} has {len} bytes (at most {MAX_VALUE})", f.index)));
        }
        w.u8(f.index);
        w.u8(f.value.ty() as u8);
        w.u16(len as u16);
        w.zero(4);
        w.padded(&bytes);
    }
    Ok(())
}

fn put_specs(w: &mut Writer, specs: &[Spec]) -> io::Result<()> {
    for s in specs {
        if !valid_ident(&s.name) {
            return Err(bad(format!("bad field name {:?}", s.name)));
        }
        let max_ok = if s.ty.sized() { (1..=MAX_VALUE as u16).contains(&s.max) } else { s.max == 0 };
        if !max_ok {
            return Err(bad(format!("field {:?}: bad max {}", s.name, s.max)));
        }
        w.u8(s.ty as u8);
        w.u8(u8::from(s.required));
        w.u16(s.max);
        w.u16(s.name.len() as u16);
        w.zero(2);
        w.padded(s.name.as_bytes());
    }
    Ok(())
}

impl Command {
    /// The record, checked as the kernel would.
    pub fn encode(&self) -> io::Result<Vec<u8>> {
        match self {
            Self::Call { tag, name, fields } => {
                check_name(name)?;
                if fields.len() > MAX_FIELDS {
                    return Err(bad(format!("{} fields (at most {MAX_FIELDS})", fields.len())));
                }
                let mut w = Writer::new(op::CALL, *tag);
                w.u16(name.len() as u16);
                w.u16(fields.len() as u16);
                w.zero(4);
                w.padded(name.as_bytes());
                put_fields(&mut w, fields)?;
                w.finish()
            }
            Self::Register { name, version, public, specs } => {
                check_name(name)?;
                if !name.starts_with("app.") {
                    return Err(bad(format!("{name}: processes register under app. only")));
                }
                if specs.is_empty() || specs.len() > MAX_FIELDS {
                    return Err(bad(format!("{} field specs (1..={MAX_FIELDS})", specs.len())));
                }
                let mut w = Writer::new(op::REGISTER, 0);
                w.u16(name.len() as u16);
                w.u16(*version);
                w.u8(specs.len() as u8);
                w.u8(u8::from(*public));
                w.zero(2);
                w.padded(name.as_bytes());
                put_specs(&mut w, specs)?;
                w.finish()
            }
            Self::Answer { token, result, data } => {
                if data.len() > MAX_VALUE {
                    return Err(bad(format!("answer of {} bytes (at most {MAX_VALUE})", data.len())));
                }
                let mut w = Writer::new(op::ANSWER, 0);
                w.u64(*token);
                w.u64(*result as u64);
                w.u32(data.len() as u32);
                w.zero(4);
                w.padded(data);
                w.finish()
            }
            Self::Grant { pid, name } => {
                check_name(name)?;
                let mut w = Writer::new(op::GRANT, 0);
                w.u32(*pid);
                w.u32(4);
                w.u16(name.len() as u16);
                w.zero(6);
                w.padded(name.as_bytes());
                w.finish()
            }
            Self::Retire { name } | Self::Describe { name, .. } => {
                check_name(name)?;
                let (code, tag) = match self {
                    Self::Describe { tag, .. } => (op::DESCRIBE, *tag),
                    _ => (op::RETIRE, 0),
                };
                let mut w = Writer::new(code, tag);
                w.u16(name.len() as u16);
                w.zero(6);
                w.padded(name.as_bytes());
                w.finish()
            }
        }
    }

    /// Decode a command record (what the kernel does; used by tests and
    /// host-side fakes).
    pub fn decode(b: &[u8]) -> io::Result<Self> {
        let mut r = Reader::new(b)?;
        let cmd = match r.op {
            op::CALL => {
                let name_len = r.u16()? as usize;
                let n = r.u16()? as usize;
                r.zero(4)?;
                let name = r.name(name_len)?;
                if n > MAX_FIELDS {
                    return Err(malformed("too many fields"));
                }
                Self::Call { tag: r.tag, name, fields: r.fields(n)? }
            }
            op::REGISTER => {
                r.no_tag()?;
                let name_len = r.u16()? as usize;
                let version = r.u16()?;
                let n = r.u8()? as usize;
                let flags = r.u8()?;
                r.zero(2)?;
                if flags > 1 || n == 0 || n > MAX_FIELDS {
                    return Err(malformed("bad register flags or field count"));
                }
                let name = r.name(name_len)?;
                Self::Register { name, version, public: flags == 1, specs: r.specs(n)? }
            }
            op::ANSWER => {
                r.no_tag()?;
                let token = r.u64()?;
                let result = r.u64()? as i64;
                let n = r.u32()? as usize;
                r.zero(4)?;
                if n > MAX_VALUE {
                    return Err(malformed("answer too long"));
                }
                Self::Answer { token, result, data: r.padded(n)?.to_vec() }
            }
            op::GRANT => {
                r.no_tag()?;
                let pid = r.u32()?;
                if r.u32()? != 4 {
                    return Err(malformed("grant rights must be 4"));
                }
                let name_len = r.u16()? as usize;
                r.zero(6)?;
                Self::Grant { pid, name: r.name(name_len)? }
            }
            op::RETIRE | op::DESCRIBE => {
                let name_len = r.u16()? as usize;
                r.zero(6)?;
                let name = r.name(name_len)?;
                if r.op == op::RETIRE {
                    r.no_tag()?;
                    Self::Retire { name }
                } else {
                    Self::Describe { tag: r.tag, name }
                }
            }
            other => return Err(malformed(format!("unknown command {other}"))),
        };
        r.end()?;
        Ok(cmd)
    }
}

/// Record reader with the strict checks of the ABI: exact length, zero
/// padding and reserved fields, no trailing bytes.
struct Reader<'a> {
    b: &'a [u8],
    at: usize,
    op: u32,
    tag: u64,
}

impl<'a> Reader<'a> {
    fn new(b: &'a [u8]) -> io::Result<Self> {
        if b.len() < HEADER {
            return Err(malformed("short record"));
        }
        let op = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
        let len = u32::from_le_bytes([b[4], b[5], b[6], b[7]]) as usize;
        if len != b.len() || len % 8 != 0 || len > MAX_RECORD {
            return Err(malformed(format!("record length {len} for {} bytes", b.len())));
        }
        let mut t = [0u8; 8];
        t.copy_from_slice(&b[8..16]);
        Ok(Self { b, at: HEADER, op, tag: u64::from_le_bytes(t) })
    }

    fn take(&mut self, n: usize) -> io::Result<&'a [u8]> {
        let end = self.at.checked_add(n).filter(|&e| e <= self.b.len()).ok_or_else(|| malformed("truncated"))?;
        let s = &self.b[self.at..end];
        self.at = end;
        Ok(s)
    }
    fn u8(&mut self) -> io::Result<u8> {
        Ok(self.take(1)?[0])
    }
    fn u16(&mut self) -> io::Result<u16> {
        let s = self.take(2)?;
        Ok(u16::from_le_bytes([s[0], s[1]]))
    }
    fn u32(&mut self) -> io::Result<u32> {
        let s = self.take(4)?;
        Ok(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
    }
    fn u64(&mut self) -> io::Result<u64> {
        let mut v = [0u8; 8];
        v.copy_from_slice(self.take(8)?);
        Ok(u64::from_le_bytes(v))
    }
    fn zero(&mut self, n: usize) -> io::Result<()> {
        if self.take(n)?.iter().all(|&b| b == 0) { Ok(()) } else { Err(malformed("non-zero reserved bytes")) }
    }
    fn no_tag(&self) -> io::Result<()> {
        if self.tag == 0 { Ok(()) } else { Err(malformed("tag must be zero")) }
    }
    /// `n` bytes, then zero padding to 8.
    fn padded(&mut self, n: usize) -> io::Result<&'a [u8]> {
        let s = self.take(n)?;
        self.zero(pad8(n) - n)?;
        Ok(s)
    }
    fn name(&mut self, n: usize) -> io::Result<String> {
        let s = std::str::from_utf8(self.padded(n)?).map_err(|_| malformed("name is not UTF-8"))?;
        if valid_name(s) { Ok(s.to_string()) } else { Err(malformed(format!("bad intent name {s:?}"))) }
    }
    fn fields(&mut self, n: usize) -> io::Result<Vec<Field>> {
        let mut out: Vec<Field> = Vec::with_capacity(n);
        for _ in 0..n {
            let index = self.u8()?;
            if out.last().is_some_and(|l| index <= l.index) {
                return Err(malformed("field indices must increase strictly"));
            }
            let ty = Type::from_code(self.u8()?).ok_or_else(|| malformed("unknown field type"))?;
            let len = self.u16()? as usize;
            self.zero(4)?;
            if (!ty.sized() && len != 8) || len > MAX_VALUE {
                return Err(malformed(format!("field {index}: length {len}")));
            }
            let v = self.padded(len)?;
            let word = || {
                let mut a = [0u8; 8];
                a.copy_from_slice(v);
                u64::from_le_bytes(a)
            };
            let value = match ty {
                Type::U64 => Value::U64(word()),
                Type::I64 => Value::I64(word() as i64),
                Type::Bool => match word() {
                    0 => Value::Bool(false),
                    1 => Value::Bool(true),
                    _ => return Err(malformed("bool must be 0 or 1")),
                },
                Type::Str => {
                    Value::Str(std::str::from_utf8(v).map_err(|_| malformed("str field is not UTF-8"))?.to_string())
                }
                Type::Bytes => Value::Bytes(v.to_vec()),
            };
            out.push(Field { index, value });
        }
        Ok(out)
    }
    fn specs(&mut self, n: usize) -> io::Result<Vec<Spec>> {
        let mut out = Vec::with_capacity(n);
        for _ in 0..n {
            let ty = Type::from_code(self.u8()?).ok_or_else(|| malformed("unknown field type"))?;
            let required = match self.u8()? {
                0 => false,
                1 => true,
                _ => return Err(malformed("required must be 0 or 1")),
            };
            let max = self.u16()?;
            let name_len = self.u16()? as usize;
            self.zero(2)?;
            let name = std::str::from_utf8(self.padded(name_len)?).map_err(|_| malformed("field name not UTF-8"))?;
            let max_ok = if ty.sized() { (1..=MAX_VALUE as u16).contains(&max) } else { max == 0 };
            if !valid_ident(name) || !max_ok {
                return Err(malformed(format!("bad field spec {name:?}")));
            }
            out.push(Spec { name: name.to_string(), ty, required, max });
        }
        Ok(out)
    }
    fn end(&self) -> io::Result<()> {
        if self.at == self.b.len() { Ok(()) } else { Err(malformed("trailing bytes")) }
    }
}

impl Event {
    /// Decode an event record.
    pub fn decode(b: &[u8]) -> io::Result<Self> {
        let mut r = Reader::new(b)?;
        let ev = match r.op {
            op::REPLY => {
                let result = r.u64()? as i64;
                let n = r.u32()? as usize;
                r.zero(4)?;
                if n > MAX_VALUE {
                    return Err(malformed("reply too long"));
                }
                Self::Reply { tag: r.tag, result, data: r.padded(n)?.to_vec() }
            }
            op::DELIVERY => {
                r.no_tag()?;
                let token = r.u64()?;
                let pid = r.u32()?;
                let name_len = r.u16()? as usize;
                let n = r.u16()? as usize;
                if n > MAX_FIELDS {
                    return Err(malformed("too many fields"));
                }
                let name = r.name(name_len)?;
                Self::Delivery { token, pid, name, fields: r.fields(n)? }
            }
            op::SCHEMA => {
                let name_len = r.u16()? as usize;
                let version = r.u16()?;
                let n = r.u8()? as usize;
                let flags = r.u8()?;
                r.zero(2)?;
                if flags > 7 || n > MAX_FIELDS {
                    return Err(malformed("bad schema flags or field count"));
                }
                let name = r.name(name_len)?;
                Self::Schema {
                    tag: r.tag,
                    name,
                    version,
                    public: flags & 1 != 0,
                    ring3: flags & 2 != 0,
                    callable: flags & 4 != 0,
                    specs: r.specs(n)?,
                }
            }
            other => return Err(malformed(format!("unknown event {other:#x}"))),
        };
        r.end()?;
        Ok(ev)
    }

    /// Encode an event record (what the kernel sends; for tests and fakes).
    pub fn encode(&self) -> io::Result<Vec<u8>> {
        match self {
            Self::Reply { tag, result, data } => {
                if data.len() > MAX_VALUE {
                    return Err(bad("reply too long"));
                }
                let mut w = Writer::new(op::REPLY, *tag);
                w.u64(*result as u64);
                w.u32(data.len() as u32);
                w.zero(4);
                w.padded(data);
                w.finish()
            }
            Self::Delivery { token, pid, name, fields } => {
                check_name(name)?;
                let mut w = Writer::new(op::DELIVERY, 0);
                w.u64(*token);
                w.u32(*pid);
                w.u16(name.len() as u16);
                w.u16(fields.len() as u16);
                w.padded(name.as_bytes());
                put_fields(&mut w, fields)?;
                w.finish()
            }
            Self::Schema { tag, name, version, public, ring3, callable, specs } => {
                check_name(name)?;
                let mut w = Writer::new(op::SCHEMA, *tag);
                w.u16(name.len() as u16);
                w.u16(*version);
                w.u8(specs.len() as u8);
                w.u8(u8::from(*public) | (u8::from(*ring3) << 1) | (u8::from(*callable) << 2));
                w.zero(2);
                w.padded(name.as_bytes());
                put_specs(&mut w, specs)?;
                w.finish()
            }
        }
    }
}

/// The answer to a call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reply {
    /// The result (negative: an errno).
    pub result: i64,
    /// Reply data.
    pub data: Vec<u8>,
}

impl Reply {
    /// The result as `Ok(value)`, or the errno as an error.
    pub fn ok(&self) -> io::Result<i64> {
        if self.result >= 0 {
            Ok(self.result)
        } else {
            Err(io::Error::from_raw_os_error(i32::try_from(-self.result).unwrap_or(i32::MAX)))
        }
    }
}

/// An open description of `/dev/aetherion-bus` (non-blocking). Events read
/// while [`Bus::call`] waits for its reply are kept for [`Bus::recv`].
pub struct Bus {
    fd: OwnedFd,
    pending: VecDeque<Event>,
    next_tag: u64,
}

impl std::fmt::Debug for Bus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Bus").field("pending", &self.pending.len()).finish_non_exhaustive()
    }
}

impl sealed::Source for Bus {
    fn source_fd(&self) -> BorrowedFd<'_> {
        self.fd.as_fd()
    }
}

impl Pollable for Bus {}

impl Bus {
    /// Open the bus (`ENOENT`: the kernel predates v3.2.0).
    pub fn open() -> crate::Result<Self> {
        let fd = open(PATH, OFlags::RDWR | OFlags::CLOEXEC | OFlags::NONBLOCK, Mode::empty())?;
        Ok(Self { fd, pending: VecDeque::new(), next_tag: 1 })
    }

    /// Send one command (all or nothing).
    pub fn send(&self, cmd: &Command) -> crate::Result<()> {
        let rec = cmd.encode()?;
        let n = rustix::io::write(&self.fd, &rec)?;
        if n != rec.len() {
            return Err(io::Error::new(io::ErrorKind::WriteZero, "short bus write"));
        }
        Ok(())
    }

    /// The next event, if one is queued (`None`: nothing yet; watch the
    /// bus with a [`crate::poll::Poller`]).
    pub fn recv(&mut self) -> crate::Result<Option<Event>> {
        if let Some(ev) = self.pending.pop_front() {
            return Ok(Some(ev));
        }
        self.read_one()
    }

    fn read_one(&mut self) -> crate::Result<Option<Event>> {
        let mut buf = vec![0u8; 16 * 1024];
        loop {
            match rustix::io::read(&self.fd, &mut buf) {
                Ok(n) => return Ok(Some(Event::decode(&buf[..n])?)),
                Err(Errno::AGAIN) => return Ok(None),
                Err(Errno::INTR) => {}
                // The event is larger than the buffer: size it.
                Err(Errno::INVAL) if buf.len() < MAX_RECORD => {
                    let want = rustix::io::ioctl_fionread(&self.fd)? as usize;
                    buf.resize(want.clamp(buf.len() + 8, MAX_RECORD), 0);
                }
                Err(e) => return Err(e.into()),
            }
        }
    }

    /// Call `name` with `fields` and wait up to `timeout` for its reply.
    pub fn call(&mut self, name: &str, fields: Vec<Field>, timeout: Duration) -> crate::Result<Reply> {
        let tag = self.next_tag;
        self.next_tag = self.next_tag.wrapping_add(1).max(1);
        self.send(&Command::Call { tag, name: name.into(), fields })?;
        let deadline = Instant::now() + timeout;
        loop {
            while let Some(ev) = self.read_one()? {
                match ev {
                    Event::Reply { tag: t, result, data } if t == tag => return Ok(Reply { result, data }),
                    other => self.pending.push_back(other),
                }
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(io::Error::new(io::ErrorKind::TimedOut, format!("{name}: no reply")));
            }
            let ts = rustix::event::Timespec {
                tv_sec: i64::try_from(left.as_secs()).unwrap_or(i64::MAX),
                tv_nsec: i64::from(left.subsec_nanos()),
            };
            let mut fds = [rustix::event::PollFd::new(&self.fd, rustix::event::PollFlags::IN)];
            match rustix::event::poll(&mut fds, Some(&ts)) {
                Ok(_) | Err(Errno::INTR) => {}
                Err(e) => return Err(e.into()),
            }
        }
    }

    /// Serve `name` (`app.*`) from this description.
    pub fn register(&self, name: &str, version: u16, public: bool, specs: Vec<Spec>) -> crate::Result<()> {
        self.send(&Command::Register { name: name.into(), version, public, specs })
    }

    /// Answer a delivery.
    pub fn answer(&self, token: u64, result: i64, data: Vec<u8>) -> crate::Result<()> {
        self.send(&Command::Answer { token, result, data })
    }

    /// Let process `pid` call `name`.
    pub fn grant(&self, pid: u32, name: &str) -> crate::Result<()> {
        self.send(&Command::Grant { pid, name: name.into() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The ABI document's example (section 3.9).
    #[test]
    fn sys_status_example_bytes() {
        let call = Command::Call { tag: 7, name: "sys.status".into(), fields: vec![] };
        let want: Vec<u8> = [
            [0x01, 0, 0, 0, 0x28, 0, 0, 0, 7, 0, 0, 0, 0, 0, 0, 0].as_slice(),
            &[0x0a, 0, 0, 0, 0, 0, 0, 0],
            b"sys.status\0\0\0\0\0\0",
        ]
        .concat();
        assert_eq!(call.encode().expect("encode"), want);
        assert_eq!(Command::decode(&want).expect("decode"), call);
        let reply: Vec<u8> = [
            [0x81, 0, 0, 0, 0x20, 0, 0, 0, 7, 0, 0, 0, 0, 0, 0, 0].as_slice(),
            &[0xf7, 0x1c, 0, 0, 0, 0, 0, 0],
            &[0; 8],
        ]
        .concat();
        assert_eq!(Event::decode(&reply).expect("reply"), Event::Reply { tag: 7, result: 7415, data: vec![] });
    }

    #[test]
    fn round_trips() {
        let specs = vec![
            Spec::new("query", Type::Str, true, 256),
            Spec::new("limit", Type::U64, false, 0),
            Spec::new("exact", Type::Bool, false, 99),
            Spec::new("blob", Type::Bytes, false, 4096),
            Spec::new("delta", Type::I64, false, 0),
        ];
        assert_eq!(specs[2].max, 0, "fixed types carry no max");
        let fields = vec![
            Field::new(0, Value::Str("héllo".into())),
            Field::new(1, Value::U64(u64::MAX)),
            Field::new(2, Value::Bool(true)),
            Field::new(3, Value::Bytes(vec![1, 2, 3])),
            Field::new(4, Value::I64(-5)),
        ];
        let cmds = [
            Command::Call { tag: 9, name: "app.fs.search".into(), fields: fields.clone() },
            Command::Register { name: "app.fs.search".into(), version: 1, public: true, specs: specs.clone() },
            Command::Answer { token: 3, result: -125, data: b"x".to_vec() },
            Command::Grant { pid: 42, name: "app.fs.browse".into() },
            Command::Retire { name: "app.fs.browse".into() },
            Command::Describe { tag: 1, name: "sys.status".into() },
        ];
        for c in cmds {
            let b = c.encode().expect("encode");
            assert_eq!(b.len() % 8, 0);
            assert_eq!(Command::decode(&b).expect("decode"), c);
        }
        let events = [
            Event::Reply { tag: 2, result: -104, data: vec![7; 4096] },
            Event::Delivery { token: 77, pid: 12, name: "app.fs.search".into(), fields },
            Event::Schema {
                tag: 4,
                name: "app.fs.search".into(),
                version: 1,
                public: true,
                ring3: true,
                callable: false,
                specs,
            },
        ];
        for e in events {
            assert_eq!(Event::decode(&e.encode().expect("encode")).expect("decode"), e);
        }
        assert_eq!(str_field(&[Field::new(0, Value::Str("a".into()))], 0), Some("a"));
        assert_eq!(u64_field(&[Field::new(1, Value::U64(3))], 1), Some(3));
        assert_eq!(bool_field(&[], 0), None);
    }

    #[test]
    fn refusals() {
        for name in ["sys", "app.", ".app.x", "App.x", "app.x-y", "app.1x", &format!("app.{}", "a".repeat(33))] {
            assert!(!valid_name(name), "{name}");
        }
        assert!(valid_name("app.fs.open") && valid_name("sys.status"));
        let reg =
            |name: &str, specs: Vec<Spec>| Command::Register { name: name.into(), version: 1, public: false, specs };
        assert!(reg("sys.mine", vec![Spec::new("a", Type::U64, true, 0)]).encode().is_err(), "app. only");
        assert!(reg("app.x", vec![]).encode().is_err(), "at least one field");
        assert!(reg("app.x", vec![Spec::new("s", Type::Str, true, 0)]).encode().is_err(), "str needs a max");
        let call = |fields| Command::Call { tag: 1, name: "app.x".into(), fields };
        assert!(call(vec![Field::new(1, Value::U64(0)), Field::new(1, Value::U64(0))]).encode().is_err());
        assert!(call(vec![Field::new(0, Value::Str("x".repeat(4097)))]).encode().is_err());
        assert!(call((0..17).map(|i| Field::new(i, Value::U64(0))).collect()).encode().is_err());
        assert!(Command::Answer { token: 1, result: 0, data: vec![0; 4097] }.encode().is_err());

        let good = call(vec![Field::new(0, Value::Bool(true))]).encode().expect("encode");
        // Wrong length, short, non-zero padding, bad bool, trailing bytes.
        let mut b = good.clone();
        b[4] += 8;
        assert!(Command::decode(&b).is_err());
        assert!(Command::decode(&good[..8]).is_err());
        let mut b = good.clone();
        b[29] = 1; // the name's padding
        assert!(Command::decode(&b).is_err());
        let mut b = good.clone();
        let last = b.len() - 8;
        b[last] = 2; // bool value 2
        assert!(Command::decode(&b).is_err());
        let mut b = good.clone();
        b.extend_from_slice(&[0; 8]);
        b[4] = b.len() as u8;
        assert!(Command::decode(&b).is_err());
        // A non-zero tag where it must be zero.
        let mut b = Command::Retire { name: "app.x".into() }.encode().expect("encode");
        b[8] = 1;
        assert!(Command::decode(&b).is_err());
        assert!(Event::decode(&good).is_err(), "a command is not an event");
    }

    #[test]
    fn reply_errno() {
        assert_eq!(Reply { result: 5, data: vec![] }.ok().expect("ok"), 5);
        let e = Reply { result: -13, data: vec![] }.ok().expect_err("EACCES");
        assert_eq!(e.raw_os_error(), Some(13));
    }

    /// Without Aetherion the device is not there.
    #[test]
    fn open_off_aetherion() {
        if std::path::Path::new(PATH).exists() {
            return;
        }
        assert!(Bus::open().is_err());
    }
}
