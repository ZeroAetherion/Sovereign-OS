// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! The shell's side of `app.session.open_url`
//! ([`sovereign_bridge::session`]): a program in `virtue-compat`'s tree
//! runs `xdg-open URL`, `xdg-open` calls the intent, and the shell shows
//! the address in Sovereign Browser.
//!
//! [`Opener`] is the decision, without I/O: a call from anything but
//! [`OPEN_URL_CALLER`] is refused (`-EPERM`) and an address
//! [`web_address`] refuses is `-EINVAL`. An accepted address goes to a
//! running browser through `app.browser.open`; when none serves it (the
//! call fails, the browser goes away or does not answer it), the shell
//! starts the browser with `--open URL` instead. The caller is answered
//! once the address is handed over. Logs never carry the query
//! ([`logged`]): it holds sign-in state.

use sovereign_bridge::session::{
    BROWSER_OPEN_WAIT_MS, EINVAL, EIO, EPERM, OPEN_URL, OPEN_URL_CALLER, logged, web_address,
};

/// Who called: the calling process as `/proc` shows it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Caller {
    /// Its pid.
    pub pid: u32,
    /// `/proc/PID/exe`, if readable.
    pub exe: Option<String>,
    /// Its parent's pid and `comm` (the program that ran `xdg-open`).
    pub parent: Option<(u32, String)>,
}

impl Caller {
    fn describe(&self) -> String {
        match &self.parent {
            Some((pid, comm)) => format!("{comm} (pid {pid}) via xdg-open (pid {})", self.pid),
            None => format!("xdg-open (pid {})", self.pid),
        }
    }
}

/// What the shell has to do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    /// Answer the caller's call.
    Answer {
        /// The delivery's token.
        token: u64,
        /// 0, or a negative errno.
        result: i64,
    },
    /// Call `app.browser.open` with `url`, tag `tag`; report a failed send
    /// with [`Opener::send_failed`].
    Call {
        /// The call's tag.
        tag: u64,
        /// The address.
        url: String,
    },
    /// Start the browser with `--open url`, then answer `token` with 0
    /// (started) or `-EIO`.
    Start {
        /// The delivery's token.
        token: u64,
        /// The address.
        url: String,
    },
    /// A log line.
    Log(String),
}

#[derive(Debug)]
struct Pending {
    tag: u64,
    token: u64,
    url: String,
    since_ms: u64,
}

/// The open-URL calls under way.
#[derive(Debug)]
pub struct Opener {
    pending: Vec<Pending>,
    next_tag: u64,
}

/// Tags of the shell's `app.browser.open` calls (the shell's other bus
/// calls use small tags).
pub const TAG_BASE: u64 = 1 << 32;
/// Most open-URL calls under way at once (more are refused with `-EIO`).
pub const MAX_PENDING: usize = 8;

impl Default for Opener {
    fn default() -> Self {
        Self { pending: Vec::new(), next_tag: TAG_BASE }
    }
}

impl Opener {
    /// A call to `app.session.open_url` with `url` (its field 0).
    pub fn delivery(&mut self, token: u64, caller: &Caller, url: Option<&str>, now_ms: u64) -> Vec<Action> {
        if caller.exe.as_deref() != Some(OPEN_URL_CALLER) {
            let exe = caller.exe.as_deref().unwrap_or("unknown program");
            return vec![
                Action::Log(format!("{OPEN_URL}: refused pid {} ({exe}): only {OPEN_URL_CALLER} may ask", caller.pid)),
                Action::Answer { token, result: -EPERM },
            ];
        }
        let url = match web_address(url.unwrap_or_default()) {
            Ok(u) => u.to_string(),
            Err(e) => {
                return vec![
                    Action::Log(format!("{OPEN_URL}: refused for {}: {e}", caller.describe())),
                    Action::Answer { token, result: -EINVAL },
                ];
            }
        };
        let mut out = vec![Action::Log(format!("{OPEN_URL} for {}: {}", caller.describe(), logged(&url)))];
        if self.pending.len() >= MAX_PENDING {
            out.push(Action::Log(format!("{OPEN_URL}: {MAX_PENDING} addresses already on their way; refused")));
            out.push(Action::Answer { token, result: -EIO });
            return out;
        }
        let tag = self.next_tag;
        self.next_tag += 1;
        self.pending.push(Pending { tag, token, url: url.clone(), since_ms: now_ms });
        out.push(Action::Call { tag, url });
        out
    }

    fn take(&mut self, tag: u64) -> Option<Pending> {
        let i = self.pending.iter().position(|p| p.tag == tag)?;
        Some(self.pending.remove(i))
    }

    fn start(p: Pending, why: &str) -> Vec<Action> {
        vec![
            Action::Log(format!("{OPEN_URL}: {why}; starting Sovereign Browser with {}", logged(&p.url))),
            Action::Start { token: p.token, url: p.url },
        ]
    }

    /// The `app.browser.open` call `tag` could not be sent (`errno`;
    /// `ENOENT`: no browser serves it).
    pub fn send_failed(&mut self, tag: u64, errno: i32) -> Vec<Action> {
        let Some(p) = self.take(tag) else { return Vec::new() };
        let why = if errno == 2 {
            "no browser is open".to_string()
        } else {
            format!("the browser call failed (errno {errno})")
        };
        Self::start(p, &why)
    }

    /// A reply on the bus: `None` when it is not one of these calls.
    pub fn reply(&mut self, tag: u64, result: i64) -> Option<Vec<Action>> {
        let p = self.take(tag)?;
        Some(if result >= 0 {
            vec![
                Action::Log(format!("{OPEN_URL}: opened in Sovereign Browser (tab {result})")),
                Action::Answer { token: p.token, result: 0 },
            ]
        } else if result == -2 || result == -104 {
            // ENOENT (retired meanwhile), ECONNRESET (the browser ended).
            Self::start(p, "the browser went away")
        } else {
            vec![
                Action::Log(format!("{OPEN_URL}: the browser refused it (errno {})", -result)),
                Action::Answer { token: p.token, result: if result == -EINVAL { -EINVAL } else { -EIO } },
            ]
        })
    }

    /// Calls the browser has not answered within [`BROWSER_OPEN_WAIT_MS`]:
    /// the caller gets `-EIO` (a late reply is then ignored).
    pub fn tick(&mut self, now_ms: u64) -> Vec<Action> {
        let (late, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut self.pending)
            .into_iter()
            .partition(|p| now_ms.saturating_sub(p.since_ms) >= BROWSER_OPEN_WAIT_MS);
        self.pending = kept;
        late.into_iter()
            .flat_map(|p| {
                [
                    Action::Log(format!(
                        "{OPEN_URL}: Sovereign Browser did not answer within {} s",
                        BROWSER_OPEN_WAIT_MS / 1000
                    )),
                    Action::Answer { token: p.token, result: -EIO },
                ]
            })
            .collect()
    }

    /// Calls under way.
    pub fn pending(&self) -> usize {
        self.pending.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn xdg(pid: u32) -> Caller {
        Caller { pid, exe: Some(OPEN_URL_CALLER.into()), parent: Some((pid - 1, "claude".into())) }
    }

    const SIGN_IN: &str = "https://claude.com/cai/oauth/authorize?code=true&state=SECRET";

    fn logs(a: &[Action]) -> String {
        a.iter()
            .filter_map(|a| match a {
                Action::Log(l) => Some(l.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn only_xdg_open_with_a_web_address() {
        let mut o = Opener::default();
        let other = Caller { pid: 9, exe: Some("/bin/sovereign-sh".into()), parent: None };
        let a = o.delivery(1, &other, Some(SIGN_IN), 0);
        assert_eq!(a.last(), Some(&Action::Answer { token: 1, result: -EPERM }));
        assert!(logs(&a).contains("refused pid 9 (/bin/sovereign-sh)"));
        let gone = Caller { pid: 9, exe: None, parent: None };
        assert_eq!(o.delivery(2, &gone, Some(SIGN_IN), 0).last(), Some(&Action::Answer { token: 2, result: -EPERM }));
        for bad in [None, Some("file:///etc/passwd"), Some("javascript:alert(1)"), Some("https://a b/")] {
            let a = o.delivery(3, &xdg(20), bad, 0);
            assert_eq!(a.last(), Some(&Action::Answer { token: 3, result: -EINVAL }), "{bad:?}");
        }
        assert_eq!(o.pending(), 0);
    }

    #[test]
    fn handed_to_the_running_browser_without_logging_the_query() {
        let mut o = Opener::default();
        let a = o.delivery(7, &xdg(20), Some(SIGN_IN), 100);
        let log = logs(&a);
        assert!(log.contains("for claude (pid 19) via xdg-open (pid 20): https://claude.com/cai/oauth/authorize?..."));
        assert!(!log.contains("SECRET"));
        let Some(Action::Call { tag, url }) = a.last().cloned() else { panic!("{a:?}") };
        assert!(tag >= TAG_BASE);
        assert_eq!(url, SIGN_IN);
        assert_eq!(o.reply(1, 0), None, "not ours");
        let a = o.reply(tag, 3).expect("ours");
        assert_eq!(a.last(), Some(&Action::Answer { token: 7, result: 0 }));
        assert!(logs(&a).contains("tab 3"));
        assert_eq!(o.reply(tag, 3), None, "answered once");
    }

    #[test]
    fn starts_the_browser_when_none_serves_it() {
        let mut o = Opener::default();
        let Some(Action::Call { tag, .. }) = o.delivery(7, &xdg(20), Some(SIGN_IN), 0).pop() else { panic!() };
        let a = o.send_failed(tag, 2);
        assert_eq!(a.last(), Some(&Action::Start { token: 7, url: SIGN_IN.into() }));
        assert!(logs(&a).contains("no browser is open") && !logs(&a).contains("SECRET"));
        // The browser ending under the call.
        let Some(Action::Call { tag, .. }) = o.delivery(8, &xdg(20), Some(SIGN_IN), 0).pop() else { panic!() };
        assert_eq!(o.reply(tag, -104).and_then(|mut a| a.pop()), Some(Action::Start { token: 8, url: SIGN_IN.into() }));
        // A refusal is passed on, not retried.
        let Some(Action::Call { tag, .. }) = o.delivery(9, &xdg(20), Some(SIGN_IN), 0).pop() else { panic!() };
        assert_eq!(o.reply(tag, -16).and_then(|mut a| a.pop()), Some(Action::Answer { token: 9, result: -EIO }));
    }

    #[test]
    fn a_silent_browser_times_out_and_calls_are_bounded() {
        let mut o = Opener::default();
        let Some(Action::Call { tag, .. }) = o.delivery(7, &xdg(20), Some(SIGN_IN), 1000).pop() else { panic!() };
        assert!(o.tick(1000 + BROWSER_OPEN_WAIT_MS - 1).is_empty());
        let a = o.tick(1000 + BROWSER_OPEN_WAIT_MS);
        assert_eq!(a.last(), Some(&Action::Answer { token: 7, result: -EIO }));
        assert_eq!(o.reply(tag, 1), None, "a late reply is ignored");
        for t in 0..MAX_PENDING as u64 {
            assert!(matches!(o.delivery(t, &xdg(20), Some(SIGN_IN), 0).last(), Some(Action::Call { .. })));
        }
        assert_eq!(
            o.delivery(99, &xdg(20), Some(SIGN_IN), 0).last(),
            Some(&Action::Answer { token: 99, result: -EIO })
        );
    }
}
