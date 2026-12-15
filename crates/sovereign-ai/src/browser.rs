// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! The assistant's side of the browser bridge ([`sovereign_bridge`]):
//! the `app.ai.browser.*` intents Sovereign Browser serves on
//! `/dev/aetherion-bus`, and the tools built on them.
//!
//! * `browser_status`, `browser_read`: Tier 1, a **Scout** reads (tabs,
//!   a page's text and links). Whatever comes back was written by web
//!   pages: it reaches the model only between [`bridge::untrusted`]'s
//!   markers.
//! * `browser_open`: Tier 2, a **Watcher** (it waits for the page) after
//!   the person approves the address at Michael's gate: going somewhere is
//!   an outward action.
//! * `browser_issue_draft`: Tier 2, a **Scribe** drafts a GitHub issue: a
//!   prefilled `issues/new` page in a new tab. The person reads it and
//!   submits it themselves; nothing is filed for them.
//!
//! A sign-in page the person asked for (`/login`) opens without a gate
//! ([`BrowserLink::open`] from `signin`), and a captured sign-in redirect
//! is collected with its `state` ([`BrowserLink::redirect`]).

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use sovereign_bridge as bridge;
use sovereign_sdk::bus::{Bus, Field, Reply};

/// What a caller is told when no browser serves the intents.
pub const NOT_RUNNING: &str = "Sovereign Browser is not running: open it from the Apps menu first";
/// Most page text one `browser_read` returns (four bus replies).
pub const READ_LIMIT: usize = 4 * bridge::CHUNK;
/// How long a status or read may take.
const QUICK: Duration = Duration::from_secs(10);
/// How long an open may take (the browser answers once the page shows,
/// or after [`bridge::OPEN_WAIT_MS`]).
const OPEN: Duration = Duration::from_millis(bridge::OPEN_WAIT_MS + 5_000);

/// A stand-in for the bus (tests and self-tests).
pub type CallFn = dyn Fn(&str, Vec<Field>, Duration) -> Result<Reply, String> + Send + Sync;

/// How the assistant reaches the browser.
#[derive(Clone)]
pub enum BrowserLink {
    /// `app.ai.browser.*` on `/dev/aetherion-bus`.
    Bus,
    /// A stand-in.
    Fake(Arc<CallFn>),
}

impl fmt::Debug for BrowserLink {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Bus => "BrowserLink::Bus",
            Self::Fake(_) => "BrowserLink::Fake",
        })
    }
}

fn errno_text(e: i64) -> &'static str {
    match e {
        bridge::EPERM => "refused: the browser answers only Sovereign AI",
        bridge::ENOENT => "no such tab",
        bridge::EIO => "the page could not be loaded or read",
        bridge::EBUSY => "the browser is busy (too many tabs, or a read under way)",
        bridge::EINVAL => "not an address the browser accepts",
        _ => "the browser refused",
    }
}

impl BrowserLink {
    fn call(&self, name: &str, fields: Vec<Field>, timeout: Duration) -> Result<Reply, String> {
        let r = match self {
            Self::Bus => {
                let mut bus = Bus::open().map_err(|e| format!("{}: {e}", sovereign_sdk::bus::PATH))?;
                bus.call(name, fields, timeout).map_err(|e| match e.raw_os_error() {
                    // No such intent, or the browser went away meanwhile.
                    Some(2 | 104 | 111) => NOT_RUNNING.to_string(),
                    _ => format!("Sovereign Browser: {e}"),
                })?
            }
            Self::Fake(f) => f(name, fields, timeout)?,
        };
        if r.result < 0 {
            let why = String::from_utf8_lossy(&r.data).trim().to_string();
            let base = errno_text(-r.result);
            return Err(if why.is_empty() { base.to_string() } else { format!("{base}: {why}") });
        }
        Ok(r)
    }

    /// The tabs and panes (web content: titles and addresses).
    pub fn status(&self) -> Result<String, String> {
        let r = self.call(bridge::STATUS, bridge::status_fields(), QUICK)?;
        Ok(String::from_utf8_lossy(&r.data).into_owned())
    }

    /// Up to [`READ_LIMIT`] bytes of tab `tab`'s page text from `offset`
    /// (0: extracted afresh): the text, the page's whole length and the
    /// offset after it.
    pub fn read(&self, tab: u64, offset: u64) -> Result<(String, u64, u64), String> {
        let mut text = String::new();
        let mut at = offset;
        let mut total = 0;
        while text.len() < READ_LIMIT {
            let r = self.call(bridge::READ, bridge::read_fields(tab, at, at == 0 && text.is_empty()), QUICK)?;
            total = r.result.max(0) as u64;
            if r.data.is_empty() {
                break;
            }
            let chunk = String::from_utf8_lossy(&r.data);
            at += r.data.len() as u64;
            text.push_str(&chunk);
            if at >= total {
                break;
            }
        }
        Ok((text, total, at))
    }

    /// Open `url` (in a new tab or the focused pane's) and wait for it:
    /// the tab and `TITLE\nURL`.
    pub fn open(&self, url: &str, new_tab: bool) -> Result<(u64, String), String> {
        let r = self.call(bridge::OPEN, bridge::open_fields(url, new_tab), OPEN)?;
        Ok((r.result as u64, String::from_utf8_lossy(&r.data).into_owned()))
    }

    /// The redirect the browser captured for `state`, handed out once.
    pub fn redirect(&self, state: &str) -> Result<Option<String>, String> {
        let r = self.call(bridge::REDIRECT, bridge::redirect_fields(state), QUICK)?;
        Ok((r.result == 1).then(|| String::from_utf8_lossy(&r.data).into_owned()))
    }
}

/// `owner/repo` as GitHub allows it.
pub fn valid_repo(repo: &str) -> bool {
    let ok = |s: &str| {
        (1..=100).contains(&s.len())
            && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
            && s != "."
            && s != ".."
    };
    matches!(repo.split_once('/'), Some((o, r)) if ok(o) && ok(r) && !r.contains('/'))
}

/// Longest issue title.
pub const MAX_TITLE: usize = 256;

/// The prefilled new-issue page for `repo` (`owner/repo`).
pub fn issue_draft_url(repo: &str, title: &str, body: &str) -> Result<String, String> {
    if !valid_repo(repo) {
        return Err(format!("{repo:?} is not a GitHub repository (owner/name)"));
    }
    let title = title.trim();
    if title.is_empty() || title.chars().count() > MAX_TITLE {
        return Err(format!("the title must be 1..={MAX_TITLE} characters"));
    }
    let url =
        format!("https://github.com/{repo}/issues/new?title={}&body={}", bridge::encode(title), bridge::encode(body));
    if url.len() > usize::from(bridge::MAX_URL) {
        return Err(format!(
            "the draft is too long for an address ({} bytes, at most {}): shorten the body",
            url.len(),
            bridge::MAX_URL
        ));
    }
    Ok(url)
}

/// What the browser accepts as an address to open (`http(s)://`, or one of
/// its own `sovereign:` pages); a bare host is given `https://`.
pub fn clean_url(url: &str) -> Result<String, String> {
    let url = url.trim();
    if url.is_empty() || url.len() > usize::from(bridge::MAX_URL) || url.chars().any(char::is_control) {
        return Err("not a usable address".into());
    }
    if url.contains(char::is_whitespace) {
        return Err(format!("{url:?} has spaces: not an address"));
    }
    let lower = url.to_ascii_lowercase();
    if lower.starts_with("https://") || lower.starts_with("http://") || lower.starts_with("sovereign:") {
        return Ok(url.to_string());
    }
    if lower.contains("://")
        || lower.starts_with("javascript:")
        || lower.starts_with("data:")
        || lower.starts_with("file:")
    {
        return Err(format!("{url:?}: only http(s) addresses can be opened"));
    }
    Ok(format!("https://{url}"))
}

/// A scripted browser for tests.
#[cfg(test)]
pub(crate) mod testing {
    use super::*;
    use sovereign_sdk::bus::{str_field, u64_field};
    use std::sync::Mutex;

    /// A browser with one page of `text`; the intents called are logged.
    pub(crate) fn fake(text: &'static str) -> (BrowserLink, Arc<Mutex<Vec<String>>>) {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = seen.clone();
        let link = BrowserLink::Fake(Arc::new(move |name, fields, _| {
            log.lock().expect("lock").push(name.to_string());
            Ok(match name {
                bridge::STATUS => Reply { result: 1, data: b"tab 1 [pane 1, focused] \"T\" https://x/".to_vec() },
                bridge::READ => {
                    let off = u64_field(&fields, 1).unwrap_or(0) as usize;
                    let (_, c) = bridge::chunk(text, off);
                    Reply { result: text.len() as i64, data: c.as_bytes().to_vec() }
                }
                bridge::OPEN => {
                    let url = str_field(&fields, 0).unwrap_or("").to_string();
                    if url.contains("bad") {
                        Reply { result: -bridge::EIO, data: b"connection refused".to_vec() }
                    } else {
                        Reply { result: 2, data: format!("Title\n{url}").into_bytes() }
                    }
                }
                bridge::REDIRECT => match str_field(&fields, 0) {
                    Some("s1") => Reply { result: 1, data: b"http://127.0.0.1:8085/?state=s1&code=c".to_vec() },
                    _ => Reply { result: 0, data: vec![] },
                },
                _ => Reply { result: -22, data: vec![] },
            })
        }));
        (link, seen)
    }
}

#[cfg(test)]
mod tests {
    use super::testing::fake;
    use super::*;

    #[test]
    fn reads_in_chunks_and_errors() {
        let long: &'static str = Box::leak("é".repeat(10_000).into_boxed_str()); // 20000 bytes
        let (link, seen) = fake(long);
        let (t, total, next) = link.read(0, 0).expect("read");
        assert_eq!((t.len(), total, next), (READ_LIMIT, 20_000, READ_LIMIT as u64));
        let (t2, _, next2) = link.read(0, next).expect("more");
        assert_eq!((t2.len() as u64, next2), (20_000 - next, 20_000));
        assert_eq!(seen.lock().expect("lock").len(), 5, "four chunks, then one");
        assert_eq!(link.open("https://ok/", true).expect("open"), (2, "Title\nhttps://ok/".into()));
        assert_eq!(
            link.open("https://bad/", false).expect_err("refused"),
            "the page could not be loaded or read: connection refused"
        );
        assert_eq!(link.redirect("s1").expect("ok").as_deref(), Some("http://127.0.0.1:8085/?state=s1&code=c"));
        assert_eq!(link.redirect("other").expect("ok"), None);
    }

    #[test]
    fn drafts_and_addresses() {
        let u = issue_draft_url("ZeroAetherion/Sovereign-OS", "Wi-Fi: no link", "Steps:\n1. boot").expect("url");
        assert_eq!(
            u,
            "https://github.com/ZeroAetherion/Sovereign-OS/issues/new?title=Wi-Fi%3A%20no%20link&body=Steps%3A%0A1.%20boot"
        );
        for bad in ["noslash", "a/b/c", "../x", "a/..", "o w/r", "/r"] {
            assert!(issue_draft_url(bad, "t", "b").is_err(), "{bad}");
        }
        assert!(issue_draft_url("a/b", " ", "b").is_err());
        assert!(issue_draft_url("a/b", "t", &"x".repeat(5000)).is_err(), "too long for an address");
        assert_eq!(clean_url("example.org/a").as_deref(), Ok("https://example.org/a"));
        assert_eq!(clean_url("http://10.0.2.103/test.html").as_deref(), Ok("http://10.0.2.103/test.html"));
        assert_eq!(clean_url("sovereign:start").as_deref(), Ok("sovereign:start"));
        for bad in ["javascript:alert(1)", "file:///etc/passwd", "ftp://x", "a b", "", "data:text/html,x"] {
            assert!(clean_url(bad).is_err(), "{bad}");
        }
    }
}
