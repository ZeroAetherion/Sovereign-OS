// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! The private protocol between the compositor (Quick Box, approval
//! prompts) and `/bin/sovereign-ai`, on the abstract socket
//! `@sovereign/ai-1`. No I/O here.
//!
//! A frame is `op` (u8), `len` (u32 LE, at most [`MAX_PAYLOAD`]) and the
//! payload. Integers are little-endian; a string is a u32 length and UTF-8
//! (at most [`MAX_TEXT`] bytes). Decoding is strict: a payload must be
//! used exactly.

use sovereign_choir::WorkerKind;

use crate::config::Account;
use crate::provider::ProviderId;
use crate::tools::Tier;

/// The assistant's socket (abstract).
pub const SOCKET: &str = "sovereign/ai-1";
/// Protocol version.
pub const VERSION: u16 = 5;
/// Largest payload.
pub const MAX_PAYLOAD: usize = 512 << 10;
/// Largest string.
pub const MAX_TEXT: usize = 256 << 10;
/// Frame header size.
pub const HEADER: usize = 5;

/// Compositor to assistant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Request {
    /// First, once.
    Hello {
        /// [`VERSION`].
        version: u16,
    },
    /// A question from the Quick Box.
    Ask(String),
    /// The person's answer to an approval.
    Decide {
        /// The approval.
        id: u32,
        /// Approve (or deny).
        approve: bool,
    },
    /// A key typed into the Quick Box (in RAM for this boot only).
    SetKey {
        /// For which provider.
        provider: ProviderId,
        /// The key.
        key: String,
    },
    /// Switch provider.
    UseProvider(ProviderId),
    /// Undo a Tier-3 action.
    Rollback(String),
    /// Start a new conversation.
    Reset,
    /// Use a model server on the LAN (OpenAI-compatible) and switch to it.
    SetLocal {
        /// Its base URL (`http://` only to a private address).
        url: String,
        /// The model to ask.
        model: String,
    },
    /// `/find WORDS`: search the file index (no model involved).
    Find(String),
    /// The machine's hardware profile (`decks::Profile::to_text`), probed
    /// by the compositor (the assistant keeps no device capability).
    Profile(String),
    /// Start a sign-in.
    Login(Login),
    /// What the person typed back for the sign-in in progress (a code, or
    /// the address the browser landed on): handled as a secret.
    Code(String),
    /// Send `Accounts`.
    Accounts,
    /// Abandon the sign-in in progress.
    CancelLogin,
    /// `/probe`: the bare-metal probe's summary (a Scout, tier 1; no model
    /// involved) (v5).
    Probe,
}

/// Something to sign in to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Login {
    /// OpenRouter (PKCE: buys an API key).
    OpenRouter,
    /// Google, for Gemini (OAuth 2.0 with PKCE).
    Gemini,
    /// GitHub (device flow), for filing issues later.
    GitHub,
}

impl Login {
    /// Every one.
    pub const ALL: [Self; 3] = [Self::OpenRouter, Self::Gemini, Self::GitHub];

    /// Its name in `/login NAME`.
    pub const fn name(self) -> &'static str {
        match self {
            Self::OpenRouter => "openrouter",
            Self::Gemini => "gemini",
            Self::GitHub => "github",
        }
    }

    /// By name.
    pub fn from_name(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|l| l.name() == s)
    }

    const fn code(self) -> u8 {
        match self {
            Self::OpenRouter => 1,
            Self::Gemini => 2,
            Self::GitHub => 3,
        }
    }
}

/// Assistant to compositor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// The answer to `Hello`, and after a provider or key change.
    Ready {
        /// The provider in use.
        provider: ProviderId,
        /// Its model.
        model: String,
        /// Which providers can be asked (bit `code()`).
        usable: u8,
    },
    /// Answer text as it streams.
    Text(String),
    /// A tool ran.
    Tool {
        /// Its tier.
        tier: Tier,
        /// Who carried it out (v4).
        worker: WorkerKind,
        /// What it did.
        summary: String,
    },
    /// An action waits for Approve/Deny.
    Approval {
        /// Answer with `Decide` and this id.
        id: u32,
        /// 2 or 3.
        tier: Tier,
        /// Who will carry it out (v4).
        worker: WorkerKind,
        /// The tool.
        tool: String,
        /// One line.
        summary: String,
        /// The unified diff.
        diff: String,
    },
    /// The whole answer (the question is done).
    Answer(String),
    /// The question (or request) failed.
    Failed(String),
    /// A status line (rollback done, key set, ...).
    Status(String),
    /// How every provider and account is connected (at most
    /// [`MAX_ACCOUNTS`]).
    Accounts(Vec<Account>),
    /// A sign-in waits for the person: open `url` (in Sovereign Browser,
    /// or on another device until it runs), enter `code` there if there is
    /// one, then follow `note`.
    SignIn {
        /// Where.
        url: String,
        /// A code to type there (device flow), or empty.
        code: String,
        /// What to do next.
        note: String,
    },
}

/// Most accounts in `Accounts`.
pub const MAX_ACCOUNTS: usize = 16;

/// A protocol error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error(pub &'static str);

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for Error {}

struct W(Vec<u8>);

impl W {
    fn new(op: u8) -> Self {
        Self(vec![op, 0, 0, 0, 0])
    }
    fn u8(mut self, v: u8) -> Self {
        self.0.push(v);
        self
    }
    fn u16(mut self, v: u16) -> Self {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }
    fn u32(mut self, v: u32) -> Self {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }
    fn s(self, v: &str) -> Self {
        // Cut on a character boundary rather than fail: text is display.
        let mut end = v.len().min(MAX_TEXT);
        while !v.is_char_boundary(end) {
            end -= 1;
        }
        let mut w = self.u32(end as u32);
        w.0.extend_from_slice(&v.as_bytes()[..end]);
        w
    }
    fn done(mut self) -> Vec<u8> {
        let len = (self.0.len() - HEADER) as u32;
        self.0[1..HEADER].copy_from_slice(&len.to_le_bytes());
        self.0
    }
}

struct R<'a>(&'a [u8]);

impl<'a> R<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], Error> {
        if self.0.len() < n {
            return Err(Error("payload too short"));
        }
        let (a, b) = self.0.split_at(n);
        self.0 = b;
        Ok(a)
    }
    fn u8(&mut self) -> Result<u8, Error> {
        Ok(self.take(1)?[0])
    }
    fn u16(&mut self) -> Result<u16, Error> {
        let b = self.take(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }
    fn u32(&mut self) -> Result<u32, Error> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }
    fn s(&mut self) -> Result<String, Error> {
        let n = self.u32()? as usize;
        if n > MAX_TEXT {
            return Err(Error("string too long"));
        }
        let b = self.take(n)?;
        String::from_utf8(b.to_vec()).map_err(|_| Error("string is not UTF-8"))
    }
    fn bool(&mut self) -> Result<bool, Error> {
        match self.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(Error("bad boolean")),
        }
    }
    fn provider(&mut self) -> Result<ProviderId, Error> {
        ProviderId::from_code(self.u8()?).ok_or(Error("unknown provider"))
    }
    fn tier(&mut self) -> Result<Tier, Error> {
        Tier::from_number(self.u8()?).ok_or(Error("unknown tier"))
    }
    fn worker(&mut self) -> Result<WorkerKind, Error> {
        WorkerKind::ALL.get(usize::from(self.u8()?)).copied().ok_or(Error("unknown worker"))
    }
    fn end(self) -> Result<(), Error> {
        if self.0.is_empty() { Ok(()) } else { Err(Error("trailing bytes in payload")) }
    }
}

/// A worker's code on the wire: its place in [`WorkerKind::ALL`].
fn worker_code(w: WorkerKind) -> u8 {
    WorkerKind::ALL.iter().position(|x| *x == w).unwrap_or(0) as u8
}

/// A frame's op and payload length from its header.
pub fn header(h: &[u8; HEADER]) -> Result<(u8, usize), Error> {
    let len = u32::from_le_bytes([h[1], h[2], h[3], h[4]]) as usize;
    if len > MAX_PAYLOAD {
        return Err(Error("frame too long"));
    }
    Ok((h[0], len))
}

/// A frame split off a buffer: op, payload, bytes used.
pub type Frame<'a> = (u8, &'a [u8], usize);

/// The first whole frame in `buf`: its op, payload and size, or `None`
/// if more bytes are needed.
pub fn split(buf: &[u8]) -> Result<Option<Frame<'_>>, Error> {
    let Some(h) = buf.first_chunk::<HEADER>() else { return Ok(None) };
    let (op, len) = header(h)?;
    if buf.len() < HEADER + len {
        return Ok(None);
    }
    Ok(Some((op, &buf[HEADER..HEADER + len], HEADER + len)))
}

impl Request {
    /// The frame.
    pub fn encode(&self) -> Vec<u8> {
        match self {
            Self::Hello { version } => W::new(1).u16(*version),
            Self::Ask(t) => W::new(2).s(t),
            Self::Decide { id, approve } => W::new(3).u32(*id).u8(u8::from(*approve)),
            Self::SetKey { provider, key } => W::new(4).u8(provider.code()).s(key),
            Self::UseProvider(p) => W::new(5).u8(p.code()),
            Self::Rollback(s) => W::new(6).s(s),
            Self::Reset => W::new(7),
            Self::SetLocal { url, model } => W::new(8).s(url).s(model),
            Self::Find(q) => W::new(9).s(q),
            Self::Profile(t) => W::new(10).s(t),
            Self::Login(l) => W::new(11).u8(l.code()),
            Self::Code(t) => W::new(12).s(t),
            Self::Accounts => W::new(13),
            Self::CancelLogin => W::new(14),
            Self::Probe => W::new(15),
        }
        .done()
    }

    /// Decode a payload.
    pub fn decode(op: u8, payload: &[u8]) -> Result<Self, Error> {
        let mut r = R(payload);
        let req = match op {
            1 => Self::Hello { version: r.u16()? },
            2 => Self::Ask(r.s()?),
            3 => Self::Decide { id: r.u32()?, approve: r.bool()? },
            4 => Self::SetKey { provider: r.provider()?, key: r.s()? },
            5 => Self::UseProvider(r.provider()?),
            6 => Self::Rollback(r.s()?),
            7 => Self::Reset,
            8 => Self::SetLocal { url: r.s()?, model: r.s()? },
            9 => Self::Find(r.s()?),
            10 => Self::Profile(r.s()?),
            11 => {
                let c = r.u8()?;
                Self::Login(Login::ALL.into_iter().find(|l| l.code() == c).ok_or(Error("unknown sign-in"))?)
            }
            12 => Self::Code(r.s()?),
            13 => Self::Accounts,
            14 => Self::CancelLogin,
            15 => Self::Probe,
            _ => return Err(Error("unknown request")),
        };
        r.end()?;
        Ok(req)
    }
}

impl Event {
    /// The frame.
    pub fn encode(&self) -> Vec<u8> {
        match self {
            Self::Ready { provider, model, usable } => W::new(1).u8(provider.code()).s(model).u8(*usable),
            Self::Text(t) => W::new(2).s(t),
            Self::Tool { tier, worker, summary } => W::new(3).u8(tier.number()).u8(worker_code(*worker)).s(summary),
            Self::Approval { id, tier, worker, tool, summary, diff } => {
                W::new(4).u32(*id).u8(tier.number()).u8(worker_code(*worker)).s(tool).s(summary).s(diff)
            }
            Self::Answer(t) => W::new(5).s(t),
            Self::Failed(t) => W::new(6).s(t),
            Self::Status(t) => W::new(7).s(t),
            Self::Accounts(a) => {
                let a = &a[..a.len().min(MAX_ACCOUNTS)];
                a.iter().fold(W::new(8).u8(a.len() as u8), |w, x| w.s(&x.name).s(&x.state))
            }
            Self::SignIn { url, code, note } => W::new(9).s(url).s(code).s(note),
        }
        .done()
    }

    /// Decode a payload.
    pub fn decode(op: u8, payload: &[u8]) -> Result<Self, Error> {
        let mut r = R(payload);
        let ev = match op {
            1 => Self::Ready { provider: r.provider()?, model: r.s()?, usable: r.u8()? },
            2 => Self::Text(r.s()?),
            3 => Self::Tool { tier: r.tier()?, worker: r.worker()?, summary: r.s()? },
            4 => Self::Approval {
                id: r.u32()?,
                tier: r.tier()?,
                worker: r.worker()?,
                tool: r.s()?,
                summary: r.s()?,
                diff: r.s()?,
            },
            5 => Self::Answer(r.s()?),
            6 => Self::Failed(r.s()?),
            7 => Self::Status(r.s()?),
            8 => {
                let n = r.u8()? as usize;
                if n > MAX_ACCOUNTS {
                    return Err(Error("too many accounts"));
                }
                let mut v = Vec::with_capacity(n);
                for _ in 0..n {
                    v.push(Account { name: r.s()?, state: r.s()? });
                }
                Self::Accounts(v)
            }
            9 => Self::SignIn { url: r.s()?, code: r.s()?, note: r.s()? },
            _ => return Err(Error("unknown event")),
        };
        r.end()?;
        Ok(ev)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips() {
        for r in [
            Request::Hello { version: VERSION },
            Request::Ask("what GPU is this?".into()),
            Request::Decide { id: 7, approve: true },
            Request::SetKey { provider: ProviderId::Gemini, key: "AIza-test".into() },
            Request::UseProvider(ProviderId::Local),
            Request::Rollback("snap-1".into()),
            Request::Reset,
            Request::SetLocal { url: "http://192.168.1.20:11434/v1".into(), model: "llama3.1".into() },
            Request::Find("marmalade coffee".into()),
            Request::Profile("cpu: x\nthreads: 4".into()),
            Request::Login(Login::GitHub),
            Request::Code("4/0Ab".into()),
            Request::Accounts,
            Request::CancelLogin,
            Request::Probe,
        ] {
            let f = r.encode();
            let (op, p, n) = split(&f).expect("ok").expect("whole");
            assert_eq!(n, f.len());
            assert_eq!(Request::decode(op, p).expect("decode"), r);
        }
        for e in [
            Event::Ready { provider: ProviderId::Claude, model: "claude-opus-5-5".into(), usable: 0b101 },
            Event::Text("héllo".into()),
            Event::Tool { tier: Tier::Inspect, worker: WorkerKind::Scout, summary: "read /proc/cpuinfo".into() },
            Event::Approval {
                id: 3,
                tier: Tier::Confirm,
                worker: WorkerKind::Watcher,
                tool: "write_file".into(),
                summary: "s".into(),
                diff: "d".into(),
            },
            Event::Answer("done".into()),
            Event::Failed("no key".into()),
            Event::Status("ok".into()),
            Event::Accounts(vec![Account { name: "claude".into(), state: "API key (RAM)".into() }]),
            Event::SignIn { url: "https://github.com/login/device".into(), code: "WDJB-MJHT".into(), note: "n".into() },
        ] {
            let f = e.encode();
            let (op, p, _) = split(&f).expect("ok").expect("whole");
            assert_eq!(Event::decode(op, p).expect("decode"), e);
        }
    }

    #[test]
    fn strict() {
        let f = Request::Decide { id: 1, approve: true }.encode();
        assert_eq!(split(&f[..f.len() - 1]).expect("ok"), None, "partial frame waits");
        assert!(Request::decode(3, &[1, 0, 0, 0, 2]).is_err(), "bad bool");
        assert!(Request::decode(3, &[1, 0, 0, 0, 1, 0]).is_err(), "trailing");
        assert!(Request::decode(2, &[2, 0, 0, 0, 0xff, 0xfe]).is_err(), "utf-8");
        assert!(Request::decode(5, &[9]).is_err(), "provider");
        assert!(Request::decode(99, &[]).is_err(), "op");
        assert!(Event::decode(3, &[4, 0, 0, 0, 0]).is_err(), "tier");
        assert!(Event::decode(3, &[1, 4, 0, 0, 0, 0]).is_err(), "worker");
        assert!(Request::decode(11, &[4]).is_err(), "sign-in");
        assert!(Event::decode(8, &[17]).is_err(), "accounts");
        let mut big = vec![2u8];
        big.extend_from_slice(&((MAX_PAYLOAD + 1) as u32).to_le_bytes());
        assert!(split(&big).is_err(), "frame too long");
        let mut long = Vec::new();
        long.extend_from_slice(&((MAX_TEXT + 1) as u32).to_le_bytes());
        assert!(Request::decode(2, &long).is_err(), "string too long");
    }
}
