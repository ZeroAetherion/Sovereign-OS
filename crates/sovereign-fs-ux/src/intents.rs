// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! The `app.fs.*` intents on `/dev/aetherion-bus`, their schemas and the
//! encoding of their replies. Servers register them with these specs;
//! callers build their fields with the helpers here.
//!
//! | intent          | served by         | who may call | fields | reply |
//! |-----------------|-------------------|--------------|--------|-------|
//! | `app.fs.search` | `uriel-index-angel`   | any (`PUBLIC`) | 0 `query` str <= 256, 1 `limit` u64 | hits: result = count, data = [`format_hits`] |
//! | `app.fs.status` | `uriel-index-angel`   | any | 0 `verbose` bool | result = files indexed, data = a summary line |
//! | `app.fs.open`   | `sovereign-files` | any | 0 `title` str, 1 `dir` str | result 0 + the chosen path, or `-ECANCELED` |
//! | `app.fs.save`   | `sovereign-files` | any | 0 `title`, 1 `dir`, 2 `name` str | result 0 + the chosen path (not created), or `-ECANCELED` |
//! | `app.fs.browse` | `sovereign-files` | its parent (the shell), by `GRANT` | 0 `path` str | result 0 once the window shows |
//!
//! The dialogs return a path only; the caller opens it with its own
//! rights. Each reply's data is at most 4096 bytes (the bus limit).

use cherub_blake3::Hash;
use sovereign_sdk::bus::{Field, Spec, Type, Value};

use crate::index::Hit;

/// Search the index.
pub const SEARCH: &str = "app.fs.search";
/// The index's state.
pub const STATUS: &str = "app.fs.status";
/// Ask the user for a file to open.
pub const OPEN: &str = "app.fs.open";
/// Ask the user where to save.
pub const SAVE: &str = "app.fs.save";
/// Show the file manager.
pub const BROWSE: &str = "app.fs.browse";
/// Schema version of every `app.fs.*` intent.
pub const VERSION: u16 = 1;
/// Longest query.
pub const MAX_QUERY: u16 = 256;
/// Most hits a search returns.
pub const MAX_HITS: u64 = 20;
/// `ECANCELED`: the user closed the dialog.
pub const ECANCELED: i64 = 125;

/// The specs of `name`, if it is one of these intents.
pub fn specs(name: &str) -> Option<Vec<Spec>> {
    Some(match name {
        SEARCH => vec![Spec::new("query", Type::Str, true, MAX_QUERY), Spec::new("limit", Type::U64, false, 0)],
        STATUS => vec![Spec::new("verbose", Type::Bool, false, 0)],
        OPEN => vec![Spec::new("title", Type::Str, false, 128), Spec::new("dir", Type::Str, false, 1024)],
        SAVE => vec![
            Spec::new("title", Type::Str, false, 128),
            Spec::new("dir", Type::Str, false, 1024),
            Spec::new("name", Type::Str, false, 255),
        ],
        BROWSE => vec![Spec::new("path", Type::Str, false, 1024)],
        _ => return None,
    })
}

/// Fields of a search call.
pub fn search_fields(query: &str, limit: u64) -> Vec<Field> {
    vec![Field::new(0, Value::Str(query.into())), Field::new(1, Value::U64(limit))]
}

/// Fields of an open (`save == None`) or save dialog call.
pub fn dialog_fields(title: &str, dir: Option<&str>, save: Option<&str>) -> Vec<Field> {
    let mut f = vec![Field::new(0, Value::Str(title.into()))];
    if let Some(d) = dir {
        f.push(Field::new(1, Value::Str(d.into())));
    }
    if let Some(n) = save {
        f.push(Field::new(2, Value::Str(n.into())));
    }
    f
}

/// A path or line as one tab-free, newline-free field.
fn clean(s: &str) -> String {
    s.chars().map(|c| if c.is_control() { ' ' } else { c }).collect()
}

/// Hits as reply data: one line each, `HASH\tLINE\tSTALE\tPATH\tSNIPPET`
/// (`HASH` = 64 hex characters or `-`, `STALE` = 0 or 1), as many as fit
/// in 4096 bytes. Returns the data and how many hits it holds.
pub fn format_hits(hits: &[Hit]) -> (Vec<u8>, usize) {
    let mut out = Vec::new();
    let mut n = 0;
    for h in hits {
        let line = format!(
            "{}\t{}\t{}\t{}\t{}\n",
            h.hash.map_or_else(|| "-".into(), |x| x.to_hex()),
            h.line,
            u8::from(h.stale),
            clean(&h.path),
            clean(&h.snippet)
        );
        if out.len() + line.len() > sovereign_sdk::bus::MAX_VALUE {
            break;
        }
        out.extend_from_slice(line.as_bytes());
        n += 1;
    }
    (out, n)
}

/// A search hit as a caller reads it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WireHit {
    /// BLAKE3 when indexed.
    pub hash: Option<Hash>,
    /// Matching line (0: matched by name).
    pub line: u32,
    /// Changed since indexed.
    pub stale: bool,
    /// Path.
    pub path: String,
    /// The line's text.
    pub snippet: String,
}

/// Parse [`format_hits`] data (malformed lines are skipped).
pub fn parse_hits(data: &[u8]) -> Vec<WireHit> {
    let Ok(text) = std::str::from_utf8(data) else { return Vec::new() };
    text.lines()
        .filter_map(|l| {
            let mut p = l.splitn(5, '\t');
            let hash = match p.next()? {
                "-" => None,
                h => Some(Hash::from_hex(h)?),
            };
            let line = p.next()?.parse().ok()?;
            let stale = match p.next()? {
                "0" => false,
                "1" => true,
                _ => return None,
            };
            Some(WireHit {
                hash,
                line,
                stale,
                path: p.next()?.to_string(),
                snippet: p.next().unwrap_or("").to_string(),
            })
        })
        .collect()
}

/// Hex digits of a hash in a citation.
pub const CITE_HEX: usize = 16;

/// How an answer cites an index hit: `[[file:PATH@HASH16]]`.
pub fn citation(path: &str, hash: &Hash) -> String {
    format!("[[file:{}@{}]]", clean(path), &hash.to_hex()[..CITE_HEX])
}

/// A citation found in a text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cited {
    /// The whole marker, as written.
    pub marker: String,
    /// The path.
    pub path: String,
    /// The hash prefix (lower-case hex).
    pub hash: String,
}

/// Every `[[file:PATH@HEX]]` in `text`, in order.
pub fn citations(text: &str) -> Vec<Cited> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(at) = rest.find("[[file:") {
        let after = &rest[at + 7..];
        let Some(end) = after.find("]]") else { break };
        let body = &after[..end];
        if let Some((path, hash)) = body.rsplit_once('@')
            && path.starts_with('/')
            && !path.contains('\n')
            && (CITE_HEX..=64).contains(&hash.len())
            && hash.bytes().all(|c| c.is_ascii_hexdigit())
        {
            out.push(Cited {
                marker: format!("[[file:{body}]]"),
                path: path.to_string(),
                hash: hash.to_ascii_lowercase(),
            });
        }
        rest = &after[end + 2..];
    }
    out
}

/// The Quick Box's answer to `/find QUERY`: one line per hit, each with
/// its hash prefix and whether the file still has that hash (`verified`)
/// as `checked` says.
pub fn find_answer(query: &str, hits: &[WireHit], checked: impl Fn(&WireHit) -> bool) -> String {
    let query = clean(query.trim());
    if hits.is_empty() {
        return format!("No indexed file matches \"{query}\".");
    }
    let mut out =
        format!("{} {} \"{query}\":", hits.len(), if hits.len() == 1 { "file matches" } else { "files match" });
    for h in hits {
        let at = if h.line > 0 { format!("{}:{}", h.path, h.line) } else { h.path.clone() };
        let state = match &h.hash {
            Some(x) if !h.stale && checked(h) => format!("{} verified", &x.to_hex()[..CITE_HEX]),
            Some(x) => format!("{} changed", &x.to_hex()[..CITE_HEX]),
            None => "not hashed".into(),
        };
        out.push_str(&format!("\n{at} [{state}]"));
        if !h.snippet.is_empty() {
            out.push_str(&format!("\n  {}", h.snippet));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use sovereign_sdk::bus::Command;

    #[test]
    fn citations_and_find() {
        let x = cherub_blake3::hash(b"x");
        let c = citation("/home/user/a b.txt", &x);
        let text = format!("See {c} and [[file:rel@00]] and [[file:/p@{}]].", "AB".repeat(8));
        let found = citations(&text);
        assert_eq!(found.len(), 2);
        assert_eq!((found[0].path.as_str(), found[0].marker.as_str()), ("/home/user/a b.txt", c.as_str()));
        assert_eq!(found[0].hash, x.to_hex()[..16]);
        assert_eq!(found[1].hash, "ab".repeat(8));
        let hits = vec![
            WireHit { hash: Some(x), line: 2, stale: false, path: "/a".into(), snippet: "line two".into() },
            WireHit { hash: None, line: 0, stale: false, path: "/big".into(), snippet: String::new() },
        ];
        let a = find_answer("two", &hits, |_| true);
        assert_eq!(
            a,
            format!("2 files match \"two\":\n/a:2 [{} verified]\n  line two\n/big [not hashed]", &x.to_hex()[..16])
        );
        assert!(find_answer("two", &hits[..1], |_| false).contains("changed"));
        assert_eq!(find_answer("zz", &[], |_| true), "No indexed file matches \"zz\".");
    }

    #[test]
    fn every_intent_registers() {
        for name in [SEARCH, STATUS, OPEN, SAVE, BROWSE] {
            let specs = specs(name).expect("specs");
            let cmd = Command::Register { name: name.into(), version: VERSION, public: true, specs };
            assert!(cmd.encode().is_ok(), "{name}");
        }
        assert!(specs("app.fs.other").is_none());
        let c =
            Command::Call { tag: 1, name: SAVE.into(), fields: dialog_fields("Save as", Some("/tmp"), Some("a.txt")) };
        assert!(c.encode().is_ok());
        assert!(Command::Call { tag: 1, name: SEARCH.into(), fields: search_fields("aetherion", 5) }.encode().is_ok());
    }

    #[test]
    fn hits_round_trip_and_fit() {
        let h = |i: u32| Hit {
            path: format!("/home/user/file\t{i}.txt"),
            hash: if i == 0 { None } else { Some(cherub_blake3::hash(&i.to_le_bytes())) },
            size: 1,
            line: i,
            snippet: "a\nline".into(),
            score: 1,
            stale: i == 2,
        };
        let hits: Vec<Hit> = (0..3).map(h).collect();
        let (data, n) = format_hits(&hits);
        assert_eq!(n, 3);
        let back = parse_hits(&data);
        assert_eq!(back.len(), 3);
        assert_eq!(back[0].hash, None);
        assert_eq!(back[1].hash, hits[1].hash);
        assert_eq!(back[2].path, "/home/user/file 2.txt", "tabs become spaces");
        assert_eq!(back[2].snippet, "a line");
        assert!(back[2].stale && !back[1].stale);
        let many: Vec<Hit> = (0..100).map(h).collect();
        let (data, n) = format_hits(&many);
        assert!(data.len() <= 4096 && n < 100 && parse_hits(&data).len() == n);
        assert!(parse_hits(b"zz\t1\t0\t/p\ts\n").is_empty(), "bad hash");
    }
}
