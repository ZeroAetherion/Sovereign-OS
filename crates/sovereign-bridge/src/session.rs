// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! # Opening a web address for a program
//!
//! How a program in `virtue-compat`'s tree (the vendor's `claude auth
//! login`, say) gets an address shown in Sovereign Browser, and the rule
//! the browser applies to loopback addresses.
//!
//! ```text
//! claude ── exec ──> /usr/lib/virtue-compat/bin/xdg-open URL
//!                      │ CALL app.session.open_url (PUBLIC; answered only for OPEN_URL_CALLER)
//!                      ▼
//!                    sovereign-shell
//!                      │ CALL app.browser.open (PUBLIC; answered only for BROWSER_OPEN_CALLER)
//!                      │   or, when no browser serves it, starts `sovereign-browser --open URL`
//!                      ▼
//!                    Sovereign Browser: a new focused tab
//! ```
//!
//! | intent | served by | fields | reply |
//! |--------|-----------|--------|-------|
//! | [`OPEN_URL`] | `sovereign-shell` | 0 `url` str <= [`MAX_URL`] | 0 once handed to the browser (or the browser started); `-EPERM` for another caller, `-EINVAL` for an address [`web_address`] refuses, `-EIO` when it could not be opened |
//! | [`RUN_WINDOWS`] | `sovereign-shell` | 0 `path` str <= [`MAX_PATH`] | 0 once `virtue-compat run wine` started for it (approved earlier this boot), [`RUN_WINDOWS_ASKED`] as soon as the person is being asked (the answer comes from the person, not over the bus: no call waits for a click); `-EPERM` for another caller, `-EINVAL` for a path [`windows_program`] refuses or a file that is not a Windows program, `-EBUSY` with too many questions open, `-EIO` when it could not start |
//! | [`BROWSER_OPEN`] | Sovereign Browser | 0 `url` str <= [`MAX_URL`] | the new tab (>= 1) once it exists and has the focus (the page may still be loading); `-EPERM` for another caller, `-EINVAL` for a refused address, `-EBUSY` with too many tabs |
//!
//! Both are registered `PUBLIC` (a caller needs no grant: Aetherion gives
//! it the `INTENT` capability at its first call) and answered only for the
//! one program allowed to call them, read from `/proc/PID/exe`, so the
//! check holds whatever capabilities the caller kept.
//!
//! **Loopback addresses** (`localhost`, `127.0.0.0/8`, `[::1]`, any port)
//! are where a command-line program listens for its sign-in redirect. The
//! browser loads them only as the person's own top-level navigation
//! ([`loopback_load`]): typed, opened through these intents, a link or a
//! redirect in the top-level page. Never as a subresource, `fetch`, frame
//! or worker of a page that is not itself on loopback, and never as a
//! form a web page posts there: a web page cannot reach a program
//! listening on this machine (the private-network-access rule).

use sovereign_sdk::bus::{Field, Spec, Type, Value};

/// Open an address for a program: served by `sovereign-shell`.
pub const OPEN_URL: &str = "app.session.open_url";
/// The only program the shell answers [`OPEN_URL`] for.
pub const OPEN_URL_CALLER: &str = "/usr/lib/virtue-compat/bin/xdg-open";
/// Run a Windows program (a double click in Files): served by
/// `sovereign-shell`, which asks the person first (once a boot for each
/// program, W-S4) and starts `virtue-compat run wine --file PATH`.
pub const RUN_WINDOWS: &str = "app.session.run_windows";
/// The only program the shell answers [`RUN_WINDOWS`] for.
pub const RUN_WINDOWS_CALLER: &str = "/bin/sovereign-files";
/// Longest program path: one bus value.
pub const MAX_PATH: u16 = 4096;
/// [`RUN_WINDOWS`]'s answer while the person is asked: the call ends at
/// once, the program starts (or not) when they choose.
pub const RUN_WINDOWS_ASKED: i64 = 1;
/// Open an address in a new tab: served by Sovereign Browser.
pub const BROWSER_OPEN: &str = "app.browser.open";
/// The only program the browser answers [`BROWSER_OPEN`] for.
pub const BROWSER_OPEN_CALLER: &str = "/bin/sovereign-shell";
/// The browser, as the shell starts it.
pub const BROWSER: &str = "/bin/sovereign-browser";
/// The browser's option that opens an address as [`Load::Opened`].
pub const OPEN_OPTION: &str = "--open";
/// Schema version of both intents.
pub const VERSION: u16 = 1;
/// Longest address: one bus value.
pub const MAX_URL: u16 = 4096;
/// How long the shell waits for [`BROWSER_OPEN`] before it gives up.
pub const BROWSER_OPEN_WAIT_MS: u64 = 10_000;
/// How long `xdg-open` waits for [`OPEN_URL`] (the browser may have to
/// start first).
pub const OPEN_URL_WAIT_MS: u64 = 30_000;
/// `EPERM`: not the caller these intents answer.
pub const EPERM: i64 = 1;
/// `EIO`: the address could not be opened.
pub const EIO: i64 = 5;
/// `EBUSY`: too many tabs.
pub const EBUSY: i64 = 16;
/// `EINVAL`: not an address [`web_address`] accepts.
pub const EINVAL: i64 = 22;
/// `ECANCELED`: the person said no.
pub const ECANCELED: i64 = 125;

/// The specs of `name`, if it is one of these intents.
pub fn specs(name: &str) -> Option<Vec<Spec>> {
    match name {
        OPEN_URL | BROWSER_OPEN => Some(vec![Spec::new("url", Type::Str, true, MAX_URL)]),
        RUN_WINDOWS => Some(vec![Spec::new("path", Type::Str, true, MAX_PATH)]),
        _ => None,
    }
}

/// The fields of either call.
pub fn url_fields(url: &str) -> Vec<Field> {
    vec![Field::new(0, Value::Str(url.into()))]
}

/// The fields of a [`RUN_WINDOWS`] call.
pub fn path_fields(path: &str) -> Vec<Field> {
    vec![Field::new(0, Value::Str(path.into()))]
}

/// `path` if it can name a Windows program to run: absolute, at most
/// [`MAX_PATH`] bytes, no control character, no `.` or `..` component and
/// a name ending in `.exe` (any case). The file itself (its `MZ` and PE
/// headers) is checked by whoever opens it.
pub fn windows_program(path: &str) -> Result<&str, &'static str> {
    if path.len() > usize::from(MAX_PATH) {
        return Err("path over 4096 bytes");
    }
    if !path.starts_with('/') {
        return Err("not an absolute path");
    }
    if path.chars().any(char::is_control) {
        return Err("path with control characters");
    }
    if path.split('/').skip(1).any(|c| c.is_empty() || c == "." || c == "..") {
        return Err("path with an empty, . or .. component");
    }
    let name = path.rsplit('/').next().unwrap_or_default();
    if !is_exe_name(name) {
        return Err("not a .exe file");
    }
    Ok(path)
}

/// Whether `name` is a `.exe` file name (any case): what Files offers to
/// run.
pub fn is_exe_name(name: &str) -> bool {
    name.len() > 4 && name.get(name.len() - 4..).is_some_and(|e| e.eq_ignore_ascii_case(".exe"))
}

/// `url` if it is one `http` or `https` address with a host, at most
/// [`MAX_URL`] bytes, with no space or control character; nothing else
/// (no files, no other schemes, no options) is ever opened for a program.
pub fn web_address(url: &str) -> Result<&str, &'static str> {
    if url.len() > usize::from(MAX_URL) {
        return Err("address over 4096 bytes");
    }
    if url.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("address with spaces or control characters");
    }
    let rest = strip_scheme(url, "https://")
        .or_else(|| strip_scheme(url, "http://"))
        .ok_or("only http and https addresses are opened")?;
    let host = host_of(rest);
    if host.is_empty() || host.starts_with(':') {
        return Err("address without a host");
    }
    Ok(url)
}

fn strip_scheme<'a>(url: &'a str, scheme: &str) -> Option<&'a str> {
    let head = url.get(..scheme.len())?;
    head.eq_ignore_ascii_case(scheme).then(|| &url[scheme.len()..])
}

/// The authority's host (and port) of what follows `scheme://`, without
/// user information.
fn host_of(rest: &str) -> &str {
    let authority = rest.split(['/', '?', '#', '\\']).next().unwrap_or_default();
    authority.rsplit_once('@').map_or(authority, |(_, h)| h)
}

/// The address as logged: scheme, host and path; the query and fragment
/// are cut (they carry sign-in state and challenges).
pub fn logged(url: &str) -> String {
    match url.find(['?', '#']) {
        Some(cut) => format!("{}?...", &url[..cut]),
        None => url.to_string(),
    }
}

/// Whether `url` is an `http`/`https` address on loopback: `localhost`
/// (or a name under `.localhost`), `127.0.0.0/8` in dotted form, or
/// `[::1]`, any port.
pub fn is_loopback(url: &str) -> bool {
    let Some(rest) = strip_scheme(url, "http://").or_else(|| strip_scheme(url, "https://")) else {
        return false;
    };
    let host_port = host_of(rest);
    if let Some(v6) = host_port.strip_prefix('[') {
        return match v6.split_once(']') {
            Some(("::1", port)) => port.is_empty() || port.starts_with(':'),
            _ => false,
        };
    }
    let host = host_port.split(':').next().unwrap_or_default().trim_end_matches('.');
    let lower = host.to_ascii_lowercase();
    if lower == "localhost" || lower.ends_with(".localhost") {
        return true;
    }
    let octets: Vec<&str> = host.split('.').collect();
    octets.len() == 4
        && octets[0] == "127"
        && octets.iter().all(|o| !o.is_empty() && o.len() <= 3 && o.bytes().all(|b| b.is_ascii_digit()))
        && octets.iter().all(|o| o.parse::<u16>().is_ok_and(|n| n <= 255))
}

/// How a load came about, for the loopback rule.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Load<'a> {
    /// Typed in the address bar.
    Typed,
    /// Opened by [`OPEN_OPTION`] or [`BROWSER_OPEN`] (a program the
    /// person started asked for it).
    Opened,
    /// A navigation of the top-level page: a link, a script's location
    /// change or a server's redirect. `get`: not a form submission.
    TopLevel {
        /// The page it came from, if any.
        from: Option<&'a str>,
        /// A `GET` (a form posts with another method).
        get: bool,
    },
    /// Anything else a page loads: a subresource, `fetch`, a frame, a
    /// worker.
    Embedded {
        /// The page that asked, if known.
        from: Option<&'a str>,
    },
}

/// What the browser does with a load under the loopback rule.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// Not a loopback address: the rule does not apply.
    NotLoopback,
    /// A loopback address the person's own navigation reaches.
    Allowed,
    /// A loopback address a web page tried to reach: cancelled.
    Refused,
}

/// The loopback rule: a loopback address loads only as a top-level
/// navigation ([`Load::Typed`], [`Load::Opened`], a `GET`
/// [`Load::TopLevel`]); a form posted there or anything embedded loads
/// only from a page that is itself on loopback.
pub fn loopback_load(url: &str, load: Load<'_>) -> Verdict {
    if !is_loopback(url) {
        return Verdict::NotLoopback;
    }
    let from_loopback = |from: Option<&str>| from.is_some_and(is_loopback);
    let allowed = match load {
        Load::Typed | Load::Opened | Load::TopLevel { get: true, .. } => true,
        Load::TopLevel { get: false, from } | Load::Embedded { from } => from_loopback(from),
    };
    if allowed { Verdict::Allowed } else { Verdict::Refused }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schemas_are_valid() {
        for name in [OPEN_URL, BROWSER_OPEN] {
            assert!(sovereign_sdk::bus::valid_name(name), "{name}");
            let specs = specs(name).expect("specs");
            let reg =
                sovereign_sdk::bus::Command::Register { name: name.into(), version: VERSION, public: true, specs };
            reg.encode().expect("a valid registration");
            let call = sovereign_sdk::bus::Command::Call {
                tag: 1,
                name: name.into(),
                fields: url_fields("https://a.example/"),
            };
            call.encode().expect("a valid call");
        }
        assert!(specs("app.session.nope").is_none());
        assert!(sovereign_sdk::bus::valid_name(RUN_WINDOWS));
        let specs = specs(RUN_WINDOWS).expect("specs");
        let reg =
            sovereign_sdk::bus::Command::Register { name: RUN_WINDOWS.into(), version: VERSION, public: true, specs };
        reg.encode().expect("a valid registration");
        let call = sovereign_sdk::bus::Command::Call {
            tag: 1,
            name: RUN_WINDOWS.into(),
            fields: path_fields("/home/user/win-hello.exe"),
        };
        call.encode().expect("a valid call");
    }

    #[test]
    fn windows_programs_only() {
        for good in ["/home/user/win-hello.exe", "/data/Games/SETUP.EXE", "/tmp/a b.Exe"] {
            assert_eq!(windows_program(good), Ok(good));
            assert!(is_exe_name(good.rsplit('/').next().expect("name")));
        }
        for bad in [
            "",
            "win-hello.exe",
            "/home/user/notes.txt",
            "/home/user/.exe",
            "/home/../etc/x.exe",
            "/home/./x.exe",
            "/home//x.exe",
            "/home/user/x.exe/",
            "/home/user/\u{7}.exe",
            "/home/user/x\n.exe",
        ] {
            assert!(windows_program(bad).is_err(), "{bad:?}");
        }
        assert!(windows_program("/home/user/x\u{1}.exe").is_err());
        let long = format!("/{}.exe", "x".repeat(usize::from(MAX_PATH)));
        assert!(windows_program(&long).is_err());
        assert!(!is_exe_name(".exe") && !is_exe_name("exe") && !is_exe_name("a.exe.txt"));
    }

    #[test]
    fn web_addresses_only() {
        let sign_in = "https://claude.com/cai/oauth/authorize?code=true&client_id=x&redirect_uri=http%3A%2F%2Flocalhost%3A43117%2Fcallback&state=abc";
        assert_eq!(web_address(sign_in), Ok(sign_in));
        assert!(web_address("HTTP://Example.com").is_ok());
        assert!(web_address("http://localhost:43117/callback?code=1").is_ok());
        for bad in [
            "",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "sovereign:start",
            "/home/user/notes.txt",
            "--help",
            "https://",
            "https://:443/x",
            "https://user@/x",
            "https://a.example/ b",
            "https://a.example/\u{7}",
            "httpsx://a.example/",
        ] {
            assert!(web_address(bad).is_err(), "{bad:?}");
        }
        let long = format!("https://a.example/{}", "x".repeat(usize::from(MAX_URL)));
        assert!(web_address(&long).is_err());
    }

    #[test]
    fn logs_without_the_query() {
        assert_eq!(
            logged("https://claude.com/cai/oauth/authorize?state=secret"),
            "https://claude.com/cai/oauth/authorize?..."
        );
        assert_eq!(logged("https://example.com/a#frag"), "https://example.com/a?...");
        assert_eq!(logged("https://example.com/a"), "https://example.com/a");
    }

    #[test]
    fn loopback_addresses() {
        for yes in [
            "http://localhost:43117/callback?code=x",
            "http://LOCALHOST/",
            "http://app.localhost:3000/",
            "http://localhost./",
            "https://127.0.0.1/",
            "http://127.1.2.3:8085/?code=x",
            "http://[::1]:8080/",
            "http://user@127.0.0.1/",
        ] {
            assert!(is_loopback(yes), "{yes}");
        }
        for no in [
            "http://127.0.0.1.evil.example/",
            "http://localhost.evil.example/",
            "http://evil.example/?u=http://127.0.0.1/",
            "http://127.0.0.1@evil.example/",
            "http://10.0.0.1/",
            "http://128.0.0.1/",
            "http://127.0.0.256/",
            "http://127.1/",
            "http://[::2]/",
            "http://[::1].evil.example/",
            "file://localhost/etc/passwd",
            "ws://localhost/",
        ] {
            assert!(!is_loopback(no), "{no}");
        }
    }

    #[test]
    fn loopback_only_as_a_top_level_navigation() {
        let cb = "http://localhost:43117/callback?code=c&state=s";
        let web = Some("https://evil.example/");
        let local = Some("http://localhost:43117/");
        assert_eq!(loopback_load("https://claude.com/", Load::Embedded { from: web }), Verdict::NotLoopback);
        assert_eq!(loopback_load(cb, Load::Typed), Verdict::Allowed);
        assert_eq!(loopback_load(cb, Load::Opened), Verdict::Allowed);
        // The provider's 302 back to the program, or a link the person follows.
        assert_eq!(
            loopback_load(cb, Load::TopLevel { from: Some("https://claude.com/"), get: true }),
            Verdict::Allowed
        );
        assert_eq!(loopback_load(cb, Load::TopLevel { from: None, get: true }), Verdict::Allowed);
        // A web page posting a form at the program, embedding or fetching it.
        assert_eq!(loopback_load(cb, Load::TopLevel { from: web, get: false }), Verdict::Refused);
        assert_eq!(loopback_load(cb, Load::TopLevel { from: None, get: false }), Verdict::Refused);
        assert_eq!(loopback_load(cb, Load::Embedded { from: web }), Verdict::Refused);
        assert_eq!(loopback_load(cb, Load::Embedded { from: None }), Verdict::Refused);
        // The program's own page loading its own resources.
        assert_eq!(loopback_load("http://localhost:43117/style.css", Load::Embedded { from: local }), Verdict::Allowed);
        assert_eq!(loopback_load(cb, Load::TopLevel { from: local, get: false }), Verdict::Allowed);
    }
}
