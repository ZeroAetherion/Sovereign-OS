// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! Init's supervision record ([`STATUS_PATH`](crate::STATUS_PATH)): what
//! `dominion-init` keeps running, rewritten whenever an Angel starts or
//! ends, read by `angelctl`.
//!
//! ```text
//! angels 1
//! angel gabriel-net gabriel running 9 1 812 -
//! angel uriel-index uriel waiting - 3 20140 exit status 1
//! ```
//!
//! After the `angels 1` header, one line per Angel: name, archangel id,
//! state, pid, starts, the system uptime in milliseconds at the last start,
//! and the last exit (the rest of the line); `-` stands for none.

use std::fmt;

use crate::Archangel;

/// The header line.
pub const HEADER: &str = "angels 1";

/// What init is doing with an Angel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    /// Its process runs.
    Running,
    /// It ended (or could not start); init starts it again after its back-off.
    Waiting,
    /// Its program is not on the volume: not supervised.
    Absent,
}

impl State {
    /// `running`, `waiting`, `absent`.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Waiting => "waiting",
            Self::Absent => "absent",
        }
    }

    fn parse(s: &str) -> Option<Self> {
        [Self::Running, Self::Waiting, Self::Absent].into_iter().find(|v| v.name() == s)
    }
}

impl fmt::Display for State {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// One supervised Angel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Record {
    /// Its name (`gabriel-net`).
    pub name: String,
    /// Its Archangel.
    pub archangel: Archangel,
    /// What init is doing with it.
    pub state: State,
    /// Its process, while it runs.
    pub pid: Option<u32>,
    /// How often init started it.
    pub starts: u32,
    /// System uptime (ms) at its last start.
    pub since_ms: Option<u64>,
    /// How it last ended.
    pub last_exit: Option<String>,
}

fn opt<T: fmt::Display>(v: Option<T>) -> String {
    v.map_or_else(|| "-".into(), |v| v.to_string())
}

/// The record's text.
pub fn render(records: &[Record]) -> String {
    let mut s = format!("{HEADER}\n");
    for r in records {
        // One line each: the exit text never carries a newline.
        let exit = r.last_exit.as_deref().map(|e| e.replace(['\n', '\r'], " "));
        s.push_str(&format!(
            "angel {} {} {} {} {} {} {}\n",
            r.name,
            r.archangel.id(),
            r.state,
            opt(r.pid),
            r.starts,
            opt(r.since_ms),
            exit.as_deref().filter(|e| !e.is_empty()).unwrap_or("-")
        ));
    }
    s
}

/// Parse a record's text.
pub fn parse(text: &str) -> Result<Vec<Record>, String> {
    let mut lines = text.lines();
    if lines.next() != Some(HEADER) {
        return Err(format!("not an angel status record (no `{HEADER}` header)"));
    }
    let num = |field: &str, what: &str, n: usize| -> Result<Option<u64>, String> {
        if field == "-" {
            Ok(None)
        } else {
            field.parse().map(Some).map_err(|_| format!("line {n}: bad {what} `{field}`"))
        }
    };
    let mut out = Vec::new();
    for (i, line) in lines.enumerate() {
        let n = i + 2;
        let f: Vec<&str> = line.splitn(8, ' ').collect();
        let [tag, name, arch, state, pid, starts, since, exit] = f[..] else {
            return Err(format!("line {n}: expected 8 fields"));
        };
        if tag != "angel" {
            return Err(format!("line {n}: expected `angel`"));
        }
        let pid = num(pid, "pid", n)?.map(u32::try_from).transpose().map_err(|_| format!("line {n}: bad pid"))?;
        let starts =
            u32::try_from(num(starts, "starts", n)?.unwrap_or(0)).map_err(|_| format!("line {n}: bad starts"))?;
        out.push(Record {
            name: name.to_string(),
            archangel: Archangel::from_id(arch).ok_or_else(|| format!("line {n}: unknown archangel `{arch}`"))?,
            state: State::parse(state).ok_or_else(|| format!("line {n}: unknown state `{state}`"))?,
            pid,
            starts,
            since_ms: num(since, "uptime", n)?,
            last_exit: (exit != "-").then(|| exit.to_string()),
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let records = vec![
            Record {
                name: "gabriel-net".into(),
                archangel: Archangel::Gabriel,
                state: State::Running,
                pid: Some(9),
                starts: 1,
                since_ms: Some(812),
                last_exit: None,
            },
            Record {
                name: "uriel-index".into(),
                archangel: Archangel::Uriel,
                state: State::Waiting,
                pid: None,
                starts: 3,
                since_ms: Some(20_140),
                last_exit: Some("exit status 1\nsecond line".into()),
            },
            Record {
                name: "raphael-x".into(),
                archangel: Archangel::Raphael,
                state: State::Absent,
                pid: None,
                starts: 0,
                since_ms: None,
                last_exit: None,
            },
        ];
        let text = render(&records);
        assert!(text.starts_with("angels 1\nangel gabriel-net gabriel running 9 1 812 -\n"), "{text}");
        assert_eq!(text.lines().count(), 4, "one line per angel");
        let back = parse(&text).expect("parses");
        assert_eq!(back[0], records[0]);
        assert_eq!(back[1].last_exit.as_deref(), Some("exit status 1 second line"));
        assert_eq!(back[2], records[2]);
    }

    #[test]
    fn garbage_is_refused() {
        assert!(parse("").is_err());
        assert!(parse("angels 2\n").is_err());
        assert!(parse("angels 1\nangel x gabriel running 9 1\n").is_err());
        assert!(parse("angels 1\nangel x lucifer running 9 1 0 -\n").is_err());
        assert!(parse("angels 1\nangel x gabriel flying 9 1 0 -\n").is_err());
        assert!(parse("angels 1\nangel x gabriel running nine 1 0 -\n").is_err());
        assert_eq!(parse("angels 1\n").map(|r| r.len()), Ok(0));
    }
}
