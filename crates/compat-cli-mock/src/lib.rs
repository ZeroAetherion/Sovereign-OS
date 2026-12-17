// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! `compat-cli-mock`: the stand-in for a Linux AI CLI's sign-in (workstream
//! H of `docs/phase5-m1-plan.md`). **TEST-ONLY**: it is never on an image;
//! the smoke test fetches it from `web-serve` and runs it in a desktop
//! terminal, so CI walks the sign-in path a vendor CLI takes without the
//! vendor's binary or the internet.
//!
//! It copies the sequence `claude auth login` was measured doing:
//! 1. listen on `127.0.0.1:P` (the kernel's loopback; P from `bind(0)`
//!    unless the smoke test fixes it);
//! 2. run `xdg-open` with an authorization address ([`AUTHORIZE`], the
//!    stand-in server in xtask's `oauth_serve`: RFC 6749 4.1.1 with PKCE
//!    S256), which the session opens in Sovereign Browser;
//! 3. the consent page there sends the browser to
//!    `http://localhost:P/callback?code=..&state=..`, a top-level load the
//!    net angel relays to the kernel's loopback, here;
//! 4. check the `state` ([`parse_callback`]);
//! 5. exchange the code over HTTPS ([`exchange`]: an `AF_INET` socket
//!    through the net angel as the kernel's provider, TLS 1.3 in this
//!    process against the CA in `SSL_CERT_FILE`);
//! 6. write a credentials file under `HOME` ([`save`], mode 600) and draw a
//!    small 256-colour banner ([`banner`]). (No clipboard marker: the
//!    browser has the keyboard then, and the compositor sets the clipboard
//!    only for the window that has it.)
//!
//! Tokens are never printed; [`Tokens`]'s `Debug` redacts them.

#![forbid(unsafe_code)]

use std::fmt::{self, Write as _};
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, SocketAddrV4, TcpListener};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};
use sovereign_net::tls::TlsConfig;

/// The client the stand-in server knows.
pub const CLIENT_ID: &str = "compat-cli-mock";
/// The scope asked for.
pub const SCOPE: &str = "user:inference";
/// The authorization endpoint: `web-serve` on the smoke test's network.
pub const AUTHORIZE: &str = "http://10.0.2.103/oauth/authorize";
/// The token endpoint's name (its certificate's, from the TEST-ONLY CA).
pub const TOKEN_HOST: &str = sovereign_net::testing::HOST;
/// The token endpoint's address: `tls-serve` on the smoke test's network.
pub const TOKEN_ADDR: SocketAddrV4 = SocketAddrV4::new(Ipv4Addr::new(10, 0, 2, 101), 443);
/// The token endpoint's path.
pub const TOKEN_PATH: &str = "/oauth/token";
/// What opens the address (the `virtue-compat` tree's).
pub const XDG_OPEN: &str = "/usr/lib/virtue-compat/bin/xdg-open";
/// The CA bundle when `SSL_CERT_FILE` is not set.
pub const DEFAULT_CA: &str = "/etc/ssl/certs/ca-certificates.crt";
/// The credentials file, under `HOME`.
pub const CREDENTIALS: &str = ".config/compat-cli-mock/credentials.json";
/// The title of the page the browser shows once the code arrived.
pub const SIGNED_IN: &str = "compat-cli-mock: signed in";
/// The title of the page when the person denied the sign-in.
pub const DENIED: &str = "compat-cli-mock: sign-in denied";
/// `login --smoke`: the smoke test's fixed port, so the host renders the
/// very consent page the guest's browser shows.
pub const SMOKE_PORT: u16 = 47823;
/// `login --smoke`: the fixed `state`.
pub const SMOKE_STATE: &str = "smoke-state";
/// `login --smoke`: the fixed PKCE verifier (TEST-ONLY: RFC 7636's example).
pub const SMOKE_VERIFIER: &str = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";

/// How long the browser has to come back.
pub const WAIT: Duration = Duration::from_secs(180);
/// The most a callback request's head may take.
const HEAD_MAX: usize = 8192;
/// The most a token response may take.
const RESPONSE_MAX: usize = 64 * 1024;

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn base64(data: &[u8], url: bool) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b = [chunk[0], chunk.get(1).copied().unwrap_or(0), chunk.get(2).copied().unwrap_or(0)];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for i in 0..=chunk.len() {
            let c = B64[((n >> (18 - 6 * i)) & 63) as usize];
            out.push(match (url, c) {
                (true, b'+') => '-',
                (true, b'/') => '_',
                _ => char::from(c),
            });
        }
        if !url {
            for _ in chunk.len()..3 {
                out.push('=');
            }
        }
    }
    out
}

/// Base64url without padding (RFC 4648 5), as PKCE uses it.
pub fn base64url(data: &[u8]) -> String {
    base64(data, true)
}

/// Standard base64 with padding (RFC 4648 4), as OSC 52 uses it.
pub fn base64_std(data: &[u8]) -> String {
    base64(data, false)
}

/// Decode standard base64 (padding optional); `None` on any other byte.
fn base64_decode(s: &str) -> Option<Vec<u8>> {
    let (mut out, mut acc, mut bits) = (Vec::with_capacity(s.len() / 4 * 3), 0u32, 0u32);
    for c in s.bytes().take_while(|&c| c != b'=') {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        acc = (acc << 6) | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    Some(out)
}

/// The `CERTIFICATE` blocks of a PEM file, as DER (others are skipped).
pub fn pem_certificates(text: &str) -> Vec<Vec<u8>> {
    let (mut out, mut block) = (Vec::new(), None::<String>);
    for line in text.lines().map(str::trim) {
        match line {
            "-----BEGIN CERTIFICATE-----" => block = Some(String::new()),
            "-----END CERTIFICATE-----" => {
                if let Some(der) = block.take().as_deref().and_then(base64_decode) {
                    out.push(der);
                }
            }
            _ => {
                if let Some(b) = block.as_mut() {
                    b.push_str(line);
                }
            }
        }
    }
    out
}

/// The PKCE `S256` challenge of a verifier (RFC 7636 4.2).
pub fn challenge(verifier: &str) -> String {
    base64url(&Sha256::digest(verifier.as_bytes()))
}

/// `bytes` random bytes from the kernel, base64url.
pub fn random(bytes: usize) -> io::Result<String> {
    let mut buf = vec![0; bytes];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut buf)?;
    Ok(base64url(&buf))
}

/// RFC 3986's unreserved characters only.
fn unreserved(s: &str) -> bool {
    s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~'))
}

/// Percent-encode everything but the unreserved characters.
pub fn encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(b));
        } else {
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}

/// Percent-decode (and `+` as a space, as forms send it); `None` for bad
/// escapes or text that is not UTF-8.
fn decode(s: &str) -> Option<String> {
    let (b, mut out, mut i) = (s.as_bytes(), Vec::with_capacity(s.len()), 0);
    while i < b.len() {
        match b[i] {
            b'%' => {
                let hex = std::str::from_utf8(b.get(i + 1..i + 3)?).ok()?;
                out.push(u8::from_str_radix(hex, 16).ok()?);
                i += 3;
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8(out).ok()
}

/// The first value of `key` in a request target's query.
fn query(target: &str, key: &str) -> Option<String> {
    let (_, q) = target.split_once('?')?;
    q.split('&').find_map(|pair| {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        (decode(k)? == key).then(|| decode(v)).flatten()
    })
}

/// Escape text for HTML.
fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('"', "&quot;").replace('<', "&lt;").replace('>', "&gt;")
}

/// One sign-in: the PKCE verifier, the `state` and where the browser comes
/// back.
#[derive(Clone)]
pub struct Login {
    /// The PKCE verifier (43-128 unreserved characters).
    pub verifier: String,
    /// The `state` (1-128 unreserved characters).
    pub state: String,
    /// `http://localhost:P/callback`.
    pub redirect_uri: String,
}

impl fmt::Debug for Login {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Login").field("verifier", &"[redacted]").field("redirect_uri", &self.redirect_uri).finish()
    }
}

impl Login {
    /// A sign-in listening on `port`; the verifier and state are checked
    /// (they may come from the command line).
    pub fn new(port: u16, state: String, verifier: String) -> Result<Self, String> {
        if !(43..=128).contains(&verifier.len()) || !unreserved(&verifier) {
            return Err("the PKCE verifier must be 43-128 unreserved characters".into());
        }
        if state.is_empty() || state.len() > 128 || !unreserved(&state) {
            return Err("the state must be 1-128 unreserved characters".into());
        }
        if port == 0 {
            return Err("the callback needs the port the listener got".into());
        }
        Ok(Self { verifier, state, redirect_uri: format!("http://localhost:{port}/callback") })
    }

    /// The authorization request (RFC 6749 4.1.1, RFC 7636 4.3).
    pub fn authorize_url(&self, base: &str) -> String {
        format!(
            "{base}?response_type=code&client_id={CLIENT_ID}&redirect_uri={}&scope={}&state={}\
             &code_challenge={}&code_challenge_method=S256",
            encode(&self.redirect_uri),
            encode(SCOPE),
            encode(&self.state),
            challenge(&self.verifier)
        )
    }

    /// The token request's form body (RFC 6749 4.1.3, RFC 7636 4.5).
    pub fn token_body(&self, code: &str) -> String {
        format!(
            "grant_type=authorization_code&code={}&redirect_uri={}&client_id={CLIENT_ID}&code_verifier={}",
            encode(code),
            encode(&self.redirect_uri),
            encode(&self.verifier)
        )
    }
}

/// What a request to the listener was.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Callback {
    /// The redirect back, with a code.
    Code(String),
    /// The redirect back, with an error (`access_denied`, ...).
    Denied(String),
    /// Something else (a `favicon.ico`, ...): answered 404.
    Elsewhere,
}

/// Read a callback request's first line. `Err`: a redirect back that is
/// not this sign-in's (its `state` differs) or is malformed.
pub fn parse_callback(request_line: &str, state: &str) -> Result<Callback, String> {
    let mut parts = request_line.split(' ');
    let (Some(method), Some(target), Some(version), None) = (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err("not an HTTP request".into());
    };
    if !version.starts_with("HTTP/1.") {
        return Err("not an HTTP/1 request".into());
    }
    if method != "GET" || target.split('?').next() != Some("/callback") {
        return Ok(Callback::Elsewhere);
    }
    if query(target, "state").as_deref() != Some(state) {
        return Err("a redirect back whose state is not this sign-in's".into());
    }
    if let Some(e) = query(target, "error") {
        return Ok(Callback::Denied(e));
    }
    match query(target, "code") {
        Some(c) if !c.is_empty() => Ok(Callback::Code(c)),
        _ => Err("a redirect back without a code".into()),
    }
}

/// An HTML answer for the browser.
pub fn page(status: &str, title: &str, text: &str) -> Vec<u8> {
    let body = format!(
        "<!DOCTYPE html>\n<html><head><meta charset=\"utf-8\"><title>{title}</title>\n<style>\n\
         body {{ margin: 0; background: #f6f7fb; color: #1d222e; font: 16px sans-serif; }}\n\
         h1 {{ position: absolute; left: 40px; top: 40px; margin: 0; font: 24px sans-serif; }}\n\
         p {{ position: absolute; left: 40px; top: 100px; margin: 0; }}\n\
         </style></head>\n<body><h1>{title}</h1><p>{}</p></body></html>\n",
        html_escape(text)
    );
    format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\n\
         Cache-Control: no-store\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .into_bytes()
}

/// The end of an HTTP head in `buf`, if it is there.
fn head_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n").map(|p| p + 4)
}

/// Read a request's head (all of it, so closing does not reset the
/// connection under the browser) and return its first line.
fn request_line(s: &mut impl Read) -> io::Result<String> {
    let (mut buf, mut chunk) = (Vec::new(), [0u8; 1024]);
    while head_end(&buf).is_none() {
        let n = s.read(&mut chunk)?;
        if n == 0 {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "the request ended early"));
        }
        buf.extend_from_slice(&chunk[..n]);
        if buf.len() > HEAD_MAX {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "the request head is too long"));
        }
    }
    let line = buf.split(|&b| b == b'\n').next().unwrap_or_default();
    Ok(String::from_utf8_lossy(line).trim_end_matches('\r').to_string())
}

/// Wait on `listener` for the browser to come back with this sign-in's
/// code, answering it with a page; other requests get a 404. `log` hears
/// about requests that could not be read.
pub fn wait_callback(
    listener: &TcpListener,
    login: &Login,
    within: Duration,
    log: &mut dyn FnMut(&str),
) -> Result<String, String> {
    listener.set_nonblocking(true).map_err(|e| format!("listener: {e}"))?;
    let deadline = Instant::now() + within;
    loop {
        let (mut s, peer) = match listener.accept() {
            Ok(c) => c,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                if Instant::now() >= deadline {
                    return Err(format!("the browser did not come back within {} s", within.as_secs()));
                }
                std::thread::sleep(Duration::from_millis(50));
                continue;
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(format!("accept: {e}")),
        };
        let line = s
            .set_nonblocking(false)
            .and_then(|()| s.set_read_timeout(Some(Duration::from_secs(10))))
            .and_then(|()| s.set_write_timeout(Some(Duration::from_secs(10))))
            .and_then(|()| request_line(&mut s));
        let line = match line {
            Ok(l) => l,
            Err(e) => {
                log(&format!("a request from {peer} could not be read: {e}"));
                continue;
            }
        };
        let (answer, outcome) = match parse_callback(&line, &login.state) {
            Ok(Callback::Code(code)) => (
                page("200 OK", SIGNED_IN, "Signed in. You can close this tab and go back to the terminal."),
                Some(Ok(code)),
            ),
            Ok(Callback::Denied(e)) => (
                page("200 OK", DENIED, &format!("The sign-in was refused ({e}).")),
                Some(Err(format!("the sign-in was refused ({e})"))),
            ),
            Ok(Callback::Elsewhere) => (page("404 Not Found", "Not found", "Nothing here."), None),
            Err(e) => (page("400 Bad Request", "Not this sign-in", &e), Some(Err(e))),
        };
        let _ = s.write_all(&answer).and_then(|()| s.flush());
        if let Some(outcome) = outcome {
            return outcome;
        }
    }
}

/// What the token endpoint gave.
#[derive(Clone, PartialEq, Eq)]
pub struct Tokens {
    /// The access token.
    pub access_token: String,
    /// The refresh token, if any.
    pub refresh_token: Option<String>,
    /// Seconds the access token lasts.
    pub expires_in: u64,
    /// The scope granted.
    pub scope: String,
}

impl fmt::Debug for Tokens {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Tokens")
            .field("access_token", &"[redacted]")
            .field("refresh_token", &self.refresh_token.as_ref().map(|_| "[redacted]"))
            .field("expires_in", &self.expires_in)
            .field("scope", &self.scope)
            .finish()
    }
}

/// Read a token response (RFC 6749 5.1, or 5.2's error).
pub fn parse_token_response(raw: &[u8]) -> Result<Tokens, String> {
    let end = head_end(raw).ok_or("the token endpoint's answer has no complete head")?;
    let head = String::from_utf8_lossy(&raw[..end]);
    let status = head.lines().next().unwrap_or_default().to_string();
    let body: serde_json::Value = serde_json::from_slice(&raw[end..])
        .map_err(|e| format!("the token endpoint answered {status:?} without JSON: {e}"))?;
    if status.split(' ').nth(1) != Some("200") {
        let error = body["error"].as_str().unwrap_or("no error code");
        return Err(format!("the token endpoint refused the code: {status} ({error})"));
    }
    let text = |k: &str| body[k].as_str().map(str::to_string);
    let access_token = text("access_token").filter(|t| !t.is_empty()).ok_or("no access_token")?;
    if !text("token_type").is_some_and(|t| t.eq_ignore_ascii_case("bearer")) {
        return Err("the token is not a Bearer token".into());
    }
    let expires_in = body["expires_in"].as_u64().ok_or("no expires_in")?;
    Ok(Tokens {
        access_token,
        refresh_token: text("refresh_token"),
        expires_in,
        scope: text("scope").unwrap_or_default(),
    })
}

/// Read an HTTP response: the head, then `Content-Length` bytes (or up to
/// the end of the stream).
fn read_response(s: &mut impl Read) -> Result<Vec<u8>, String> {
    let (mut raw, mut chunk) = (Vec::new(), [0u8; 4096]);
    loop {
        let want = head_end(&raw).map(|end| {
            let head = String::from_utf8_lossy(&raw[..end]).to_ascii_lowercase();
            let len = head.lines().find_map(|l| l.strip_prefix("content-length:").and_then(|v| v.trim().parse().ok()));
            len.map(|n: usize| end + n)
        });
        if let Some(Some(total)) = want
            && raw.len() >= total
        {
            raw.truncate(total);
            return Ok(raw);
        }
        match s.read(&mut chunk) {
            Ok(0) => return Ok(raw),
            Ok(n) => raw.extend_from_slice(&chunk[..n]),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            // A peer that closes without close_notify after a whole answer.
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof && want == Some(None) => return Ok(raw),
            Err(e) => return Err(format!("reading the token endpoint's answer: {e}")),
        }
        if raw.len() > RESPONSE_MAX {
            return Err("the token endpoint's answer is too long".into());
        }
    }
}

/// Exchange `code` for tokens at `host`'s token endpoint over `io`, in TLS
/// 1.3 verified for `host`.
pub fn exchange<S: Read + Write>(
    tls: &TlsConfig,
    io: S,
    host: &str,
    login: &Login,
    code: &str,
) -> Result<Tokens, String> {
    let mut s = tls.connect(io, host).map_err(|e| e.to_string())?;
    let body = login.token_body(code);
    let request = format!(
        "POST {TOKEN_PATH} HTTP/1.1\r\nHost: {host}\r\nContent-Type: application/x-www-form-urlencoded\r\n\
         Accept: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    s.write_all(request.as_bytes()).and_then(|()| s.flush()).map_err(|e| format!("token request: {e}"))?;
    parse_token_response(&read_response(&mut s)?)
}

/// The credentials file's text (the shape `claude` keeps its own in).
pub fn credentials_json(t: &Tokens, now_unix: u64) -> String {
    let scopes: Vec<&str> = t.scope.split(' ').filter(|s| !s.is_empty()).collect();
    let v = serde_json::json!({
        "compatCliMockOauth": {
            "accessToken": t.access_token,
            "refreshToken": t.refresh_token,
            "expiresAt": (now_unix + t.expires_in) * 1000,
            "scopes": scopes,
        }
    });
    format!("{v}\n")
}

/// Write the credentials file under `home` (directories 700, the file 600,
/// replaced whole) and return its path.
pub fn save(home: &Path, t: &Tokens, now_unix: u64) -> io::Result<PathBuf> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let path = home.join(CREDENTIALS);
    let dir = path.parent().unwrap_or(home);
    std::fs::create_dir_all(dir)?;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    let tmp = dir.join(".credentials.json.new");
    let _ = std::fs::remove_file(&tmp);
    let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp)?;
    f.write_all(credentials_json(t, now_unix).as_bytes())?;
    f.sync_all()?;
    std::fs::rename(&tmp, &path)?;
    Ok(path)
}

/// The banner drawn once signed in: 256-colour text. Never a token.
pub fn banner(t: &Tokens, saved: &Path) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "\x1b[38;5;208m\u{273b}\x1b[0m \x1b[1mcompat-cli-mock\x1b[0m signed in \
         \x1b[38;5;245m(stand-in CLI, TEST-ONLY)\x1b[0m"
    );
    let _ = writeln!(
        out,
        "  \x1b[38;5;245m\u{23bf}\x1b[0m scope \x1b[38;5;39m{}\x1b[0m, the token lasts {} min",
        t.scope,
        t.expires_in / 60
    );
    let _ = writeln!(out, "  \x1b[38;5;245m\u{23bf}\x1b[0m saved to {} (mode 600)", saved.display());
    out.push_str("  ");
    for c in [21, 27, 33, 39, 45, 51, 50, 49, 48, 47, 46, 82, 118, 154, 190, 226] {
        let _ = write!(out, "\x1b[48;5;{c}m  ");
    }
    out.push_str("\x1b[0m\n");
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use sovereign_net::testing;
    use std::net::TcpStream;

    const VERIFIER: &str = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";

    #[test]
    fn pkce_is_rfc_7636s() {
        // RFC 7636, appendix B.
        assert_eq!(challenge(VERIFIER), "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
        let r = random(32).expect("urandom");
        assert_eq!(r.len(), 43);
        assert!(unreserved(&r));
        assert_ne!(r, random(32).expect("urandom"));
    }

    #[test]
    fn base64_both_ways() {
        // RFC 4648, section 10.
        for (plain, enc) in [("", ""), ("f", "Zg=="), ("fo", "Zm8="), ("foo", "Zm9v"), ("foobar", "Zm9vYmFy")] {
            assert_eq!(base64_std(plain.as_bytes()), enc);
            assert_eq!(base64_decode(enc).expect(enc), plain.as_bytes());
        }
        assert_eq!(base64url(&[0xfb, 0xff]), "-_8");
        assert_eq!(base64_decode("a$b"), None);
        let pem = format!("junk\n{}{}", testing::pem(testing::CA_DER), testing::pem(testing::OTHER_CA_DER));
        assert_eq!(pem_certificates(&pem), vec![testing::CA_DER.to_vec(), testing::OTHER_CA_DER.to_vec()]);
    }

    #[test]
    fn requests_are_encoded() {
        let l = Login::new(47823, "smoke-state".into(), VERIFIER.into()).expect("valid");
        assert_eq!(l.redirect_uri, "http://localhost:47823/callback");
        let url = l.authorize_url(AUTHORIZE);
        assert!(url.starts_with("http://10.0.2.103/oauth/authorize?response_type=code&client_id=compat-cli-mock&"));
        assert_eq!(query(&url, "redirect_uri").as_deref(), Some("http://localhost:47823/callback"));
        assert_eq!(query(&url, "scope").as_deref(), Some(SCOPE));
        assert_eq!(query(&url, "code_challenge").map(|c| c.len()), Some(43));
        assert_eq!(query(&url, "code_challenge_method").as_deref(), Some("S256"));
        let body = l.token_body("a.b c");
        assert_eq!(query(&format!("?{body}"), "code").as_deref(), Some("a.b c"));
        assert_eq!(query(&format!("?{body}"), "code_verifier").as_deref(), Some(VERIFIER));
        assert!(Login::new(1, "s".into(), "short".into()).is_err());
        assert!(Login::new(1, "a b".into(), VERIFIER.into()).is_err());
        assert!(Login::new(0, "s".into(), VERIFIER.into()).is_err());
        assert!(!format!("{l:?}").contains(VERIFIER));
    }

    #[test]
    fn callbacks() {
        let ok = parse_callback("GET /callback?code=c%2E1&state=st HTTP/1.1", "st");
        assert_eq!(ok, Ok(Callback::Code("c.1".into())));
        let denied = parse_callback("GET /callback?error=access_denied&state=st HTTP/1.1", "st");
        assert_eq!(denied, Ok(Callback::Denied("access_denied".into())));
        assert_eq!(parse_callback("GET /favicon.ico HTTP/1.1", "st"), Ok(Callback::Elsewhere));
        assert_eq!(parse_callback("POST /callback?code=c&state=st HTTP/1.1", "st"), Ok(Callback::Elsewhere));
        assert!(parse_callback("GET /callback?code=c&state=other HTTP/1.1", "st").is_err());
        assert!(parse_callback("GET /callback?code=c HTTP/1.1", "st").is_err());
        assert!(parse_callback("GET /callback?code=&state=st HTTP/1.1", "st").is_err());
        assert!(parse_callback("GET /callback?code=c&state=st", "st").is_err());
        assert!(parse_callback("", "st").is_err());
    }

    fn json_response(status: &str, body: &str) -> Vec<u8> {
        format!("HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}", body.len())
            .into_bytes()
    }

    #[test]
    fn token_responses() {
        let ok = r#"{"access_token":"sct-1","token_type":"Bearer","expires_in":3600,"refresh_token":"scr-1","scope":"user:inference"}"#;
        let t = parse_token_response(&json_response("200 OK", ok)).expect("tokens");
        assert_eq!((t.access_token.as_str(), t.refresh_token.as_deref(), t.expires_in), ("sct-1", Some("scr-1"), 3600));
        assert!(!format!("{t:?}").contains("sct-1"));
        let e = parse_token_response(&json_response("400 Bad Request", r#"{"error":"invalid_grant"}"#))
            .expect_err("refused");
        assert!(e.contains("invalid_grant"), "{e}");
        let mac = r#"{"access_token":"x","token_type":"mac","expires_in":1}"#;
        assert!(parse_token_response(&json_response("200 OK", mac)).is_err());
        assert!(parse_token_response(b"HTTP/1.1 200 OK\r\n").is_err());
        let json = credentials_json(&t, 1_000);
        let v: serde_json::Value = serde_json::from_str(&json).expect("json");
        assert_eq!(v["compatCliMockOauth"]["expiresAt"], 4_600_000);
        assert_eq!(v["compatCliMockOauth"]["scopes"], serde_json::json!(["user:inference"]));
        let b = banner(&t, Path::new("/root/.config/compat-cli-mock/credentials.json"));
        assert!(b.contains("\x1b[48;5;226m") && b.ends_with("\x1b[0m\n"));
        assert!(!b.contains("sct-1") && !b.contains("scr-1"));
    }

    /// The whole sign-in on the host: the browser's requests to the
    /// listener, then the exchange in TLS 1.3 with a token server on the
    /// TEST-ONLY certificate, then the credentials file.
    #[test]
    fn sign_in_end_to_end() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("listen");
        let port = listener.local_addr().expect("addr").port();
        let login = Login::new(port, "st-9".into(), VERIFIER.into()).expect("valid");
        let browser = std::thread::spawn(move || {
            let get = |target: &str| {
                let mut s = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).expect("connect");
                write!(s, "GET {target} HTTP/1.1\r\nHost: localhost:{port}\r\n\r\n").expect("request");
                let mut answer = String::new();
                s.read_to_string(&mut answer).expect("answer");
                answer
            };
            let first = get("/favicon.ico");
            (first, get("/callback?code=abc.def&state=st-9"))
        });
        let mut logged = Vec::new();
        let code = wait_callback(&listener, &login, Duration::from_secs(20), &mut |m| logged.push(m.to_string()));
        assert_eq!(code.as_deref(), Ok("abc.def"), "{logged:?}");
        let (first, second) = browser.join().expect("browser");
        assert!(first.starts_with("HTTP/1.1 404 "), "{first}");
        assert!(second.starts_with("HTTP/1.1 200 ") && second.contains(&format!("<title>{SIGNED_IN}</title>")));

        let server = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("listen");
        let at = server.local_addr().expect("addr");
        let token_server = std::thread::spawn(move || {
            let (tcp, _) = server.accept().expect("accept");
            let conn = rustls::ServerConnection::new(testing::server_config()).expect("server");
            let mut s = rustls::StreamOwned::new(conn, tcp);
            let mut raw = Vec::new();
            let mut chunk = [0u8; 1024];
            let body = loop {
                let n = s.read(&mut chunk).expect("read");
                raw.extend_from_slice(&chunk[..n]);
                let Some(end) = head_end(&raw) else { continue };
                let head = String::from_utf8_lossy(&raw[..end]).to_ascii_lowercase();
                let len: usize = head
                    .lines()
                    .find_map(|l| l.strip_prefix("content-length:").and_then(|v| v.trim().parse().ok()))
                    .expect("a Content-Length");
                if raw.len() >= end + len {
                    break String::from_utf8_lossy(&raw[end..end + len]).to_string();
                }
            };
            let answer = r#"{"access_token":"sct-e2e","token_type":"Bearer","expires_in":3600,"refresh_token":"scr-e2e","scope":"user:inference"}"#;
            s.write_all(&json_response("200 OK", answer)).expect("answer");
            s.conn.send_close_notify();
            s.flush().expect("flush");
            body
        });
        let tls = TlsConfig::with_roots(&[testing::CA_DER]).expect("tls");
        let tcp = TcpStream::connect(at).expect("connect");
        let tokens = exchange(&tls, tcp, testing::HOST, &login, "abc.def").expect("tokens");
        assert_eq!(tokens.access_token, "sct-e2e");
        let body = token_server.join().expect("token server");
        assert_eq!(query(&format!("?{body}"), "code").as_deref(), Some("abc.def"));
        assert_eq!(query(&format!("?{body}"), "code_verifier").as_deref(), Some(VERIFIER));

        let home = std::env::temp_dir().join(format!("compat-cli-mock-test-{}", std::process::id()));
        let path = save(&home, &tokens, 10).expect("save");
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&path).expect("file").permissions().mode() & 0o777, 0o600);
        let saved: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).expect("read")).expect("json");
        assert_eq!(saved["compatCliMockOauth"]["accessToken"], "sct-e2e");
        save(&home, &tokens, 20).expect("saved again over the old file");
        std::fs::remove_dir_all(&home).expect("clean up");
    }

    #[test]
    fn a_wrong_state_ends_the_wait() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("listen");
        let port = listener.local_addr().expect("addr").port();
        let login = Login::new(port, "mine".into(), VERIFIER.into()).expect("valid");
        let t = std::thread::spawn(move || {
            let mut s = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).expect("connect");
            write!(s, "GET /callback?code=x&state=theirs HTTP/1.1\r\n\r\n").expect("request");
            let mut answer = String::new();
            s.read_to_string(&mut answer).expect("answer");
            answer
        });
        let e = wait_callback(&listener, &login, Duration::from_secs(20), &mut |_| {}).expect_err("refused");
        assert!(e.contains("state"), "{e}");
        assert!(t.join().expect("client").starts_with("HTTP/1.1 400 "));
        let quiet = Login::new(port, "mine".into(), VERIFIER.into()).expect("valid");
        let e = wait_callback(&listener, &quiet, Duration::from_millis(200), &mut |_| {}).expect_err("timeout");
        assert!(e.contains("did not come back"), "{e}");
    }
}
