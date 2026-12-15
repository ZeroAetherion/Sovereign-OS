// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! Signing in to providers without a password ever reaching Sovereign.
//!
//! - [`Pkce`] (RFC 7636, `S256` only): a random verifier kept as a
//!   [`Secret`] and its SHA-256 challenge.
//! - OpenRouter's PKCE flow ([`openrouter_auth_url`],
//!   [`openrouter_exchange`]): the person approves in a browser and types
//!   the code it shows (`/code CODE`); the code and the verifier buy an API
//!   key.
//! - OAuth 2.0 authorization code with PKCE ([`OAuthClient`], e.g.
//!   [`OAuthClient::google`] for Gemini): with no loopback listener on
//!   Aetherion (TCP is `gabriel-net-angel`'s), the browser lands on the
//!   registered redirect address and the person types that address (or
//!   just its `code`) back; [`code_from`] checks its `state`. Tokens are
//!   refreshed with [`OAuthClient::refresh`].
//! - GitHub's device flow (RFC 8628, [`DeviceFlow`]): the person enters a
//!   short code at `github.com/login/device`; a Watcher polls at the
//!   interval GitHub asks for (`slow_down` adds 5 s).
//! - [`key_console`]: where a key-only provider's keys are made, for the
//!   browser-assisted setup.
//!
//! Every token, refresh token, device code and verifier is a [`Secret`]:
//! the same handling as an API key (redacted everywhere, RAM only, sent
//! only to the endpoint that issued it). Requests here are pure
//! ([`http::Request`] values); `sovereign-ai` sends them through its
//! transport, so tests replay them against `MockTransport`.

use std::io::{self, Read};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::http::{self, Url};
use crate::provider::ProviderId;
use crate::secret::Secret;

/// OpenRouter's consent page.
pub const OPENROUTER_AUTH: &str = "https://openrouter.ai/auth";
/// Where OpenRouter trades a code for a key.
pub const OPENROUTER_KEYS: &str = "https://openrouter.ai/api/v1/auth/keys";
/// Google's consent page.
pub const GOOGLE_AUTH: &str = "https://accounts.google.com/o/oauth2/v2/auth";
/// Google's token endpoint.
pub const GOOGLE_TOKEN: &str = "https://oauth2.googleapis.com/token";
/// The scopes the Gemini API takes with OAuth.
pub const GOOGLE_SCOPE: &str =
    "https://www.googleapis.com/auth/cloud-platform https://www.googleapis.com/auth/generative-language.retriever";
/// The redirect address registered for a Google desktop client (nothing
/// listens there: the person copies the address the browser lands on).
pub const GOOGLE_REDIRECT: &str = "http://127.0.0.1:8085/";
/// GitHub's device-code endpoint.
pub const GITHUB_DEVICE: &str = "https://github.com/login/device/code";
/// GitHub's token endpoint.
pub const GITHUB_TOKEN: &str = "https://github.com/login/oauth/access_token";
/// The device-flow grant.
pub const DEVICE_GRANT: &str = "urn:ietf:params:oauth:grant-type:device_code";
/// The narrowest classic scope that can file issues on public repositories.
pub const GITHUB_SCOPE: &str = "public_repo";
/// Most bytes read from an auth endpoint's answer.
pub const MAX_BODY: usize = 64 * 1024;

/// Where `id`'s API keys are made (opened in Sovereign Browser once it
/// runs; until then shown to be opened on another device).
pub fn key_console(id: ProviderId) -> Option<&'static str> {
    match id {
        ProviderId::Claude => Some("https://platform.claude.com/settings/keys"),
        ProviderId::Gemini => Some("https://aistudio.google.com/apikey"),
        ProviderId::Xai => Some("https://console.x.ai"),
        ProviderId::OpenRouter => Some("https://openrouter.ai/settings/keys"),
        ProviderId::Local => None,
    }
}

/// Base64url without padding (RFC 4648, section 5).
pub fn base64url(bytes: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for i in 0..=chunk.len() {
            out.push(A[(n >> (18 - 6 * i) & 63) as usize] as char);
        }
    }
    out
}

/// `n` bytes from the kernel's random source.
pub fn random_bytes(n: usize) -> io::Result<Vec<u8>> {
    let mut buf = vec![0u8; n];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut buf)?;
    Ok(buf)
}

/// A PKCE verifier and its `S256` challenge.
#[derive(Debug, Clone)]
pub struct Pkce {
    /// The verifier (43 characters), sent only with the code.
    pub verifier: Secret,
    /// `BASE64URL(SHA256(verifier))`.
    pub challenge: String,
}

impl Pkce {
    /// From 32 random bytes.
    pub fn from_seed(seed: &[u8; 32]) -> Self {
        let verifier = base64url(seed);
        let challenge = base64url(&Sha256::digest(verifier.as_bytes()));
        Self { verifier: Secret::new(&verifier), challenge }
    }

    /// A fresh one.
    pub fn new() -> io::Result<Self> {
        let mut seed = [0u8; 32];
        seed.copy_from_slice(&random_bytes(32)?);
        Ok(Self::from_seed(&seed))
    }
}

/// A random `state` value (16 bytes, base64url).
pub fn new_state() -> io::Result<String> {
    Ok(base64url(&random_bytes(16)?))
}

/// `application/x-www-form-urlencoded` (also a URL's query).
pub fn form(pairs: &[(&str, &str)]) -> String {
    let enc = |s: &str| {
        let mut o = String::new();
        for b in s.bytes() {
            match b {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => o.push(b as char),
                _ => o.push_str(&format!("%{b:02X}")),
            }
        }
        o
    };
    pairs.iter().map(|(k, v)| format!("{}={}", enc(k), enc(v))).collect::<Vec<_>>().join("&")
}

fn decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < b.len() => {
                match u8::from_str_radix(std::str::from_utf8(&b[i + 1..i + 3]).unwrap_or("zz"), 16) {
                    Ok(v) => {
                        out.push(v);
                        i += 2;
                    }
                    Err(_) => out.push(b'%'),
                }
            }
            c => out.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// A query parameter of a URL (or of a bare query string).
pub fn query_param(url: &str, name: &str) -> Option<String> {
    let q = url.split_once('?').map_or(url, |(_, q)| q);
    let q = q.split('#').next().unwrap_or(q);
    q.split('&').find_map(|kv| {
        let (k, v) = kv.split_once('=')?;
        (decode(k) == name).then(|| decode(v))
    })
}

fn post(url: &str, headers: Vec<(String, String)>, body: String) -> http::Request {
    #[allow(clippy::expect_used)]
    let url = Url::parse(url).expect("built-in or checked URL");
    http::Request { url, headers, body }
}

fn form_post(url: &str, body: String) -> http::Request {
    post(
        url,
        vec![
            ("Content-Type".into(), "application/x-www-form-urlencoded".into()),
            ("Accept".into(), "application/json".into()),
        ],
        body,
    )
}

/// The JSON answer of an auth endpoint, or why it failed (the endpoint's
/// own `error_description`, `error` or `message`).
pub fn json_answer(status: u16, body: &[u8]) -> Result<Value, String> {
    let v: Value = serde_json::from_slice(body).map_err(|_| format!("HTTP {status}: not a JSON answer"))?;
    let field = |k: &str| v.get(k).and_then(Value::as_str).map(str::to_string);
    if status != 200 {
        let why = field("error_description")
            .or_else(|| field("error"))
            .or_else(|| v.pointer("/error/message").and_then(Value::as_str).map(str::to_string))
            .or_else(|| field("message"))
            .unwrap_or_else(|| "no reason given".into());
        return Err(format!("HTTP {status}: {}", why.chars().take(300).collect::<String>()));
    }
    Ok(v)
}

/// OpenRouter's consent page for `p`: no callback (the page shows the code).
pub fn openrouter_auth_url(p: &Pkce) -> String {
    format!("{OPENROUTER_AUTH}?{}", form(&[("code_challenge", &p.challenge), ("code_challenge_method", "S256")]))
}

/// Trade OpenRouter's `code` for an API key.
pub fn openrouter_exchange(code: &str, p: &Pkce) -> http::Request {
    let body = json!({"code": code, "code_verifier": p.verifier.expose(), "code_challenge_method": "S256"});
    post(OPENROUTER_KEYS, vec![("Accept".into(), "application/json".into())], body.to_string())
}

/// The API key in OpenRouter's answer.
pub fn openrouter_key(status: u16, body: &[u8]) -> Result<Secret, String> {
    let v = json_answer(status, body)?;
    match v.get("key").and_then(Value::as_str) {
        Some(k) if !k.is_empty() => Ok(Secret::new(k)),
        _ => Err("OpenRouter's answer has no key".into()),
    }
}

/// An OAuth 2.0 client (authorization code with PKCE).
#[derive(Debug, Clone)]
pub struct OAuthClient {
    /// Consent page.
    pub auth_url: String,
    /// Token endpoint.
    pub token_url: String,
    /// The registered client.
    pub client_id: String,
    /// A desktop client's "secret" (not secret for an installed app, but
    /// handled as one).
    pub client_secret: Option<Secret>,
    /// The registered redirect address.
    pub redirect: String,
    /// Space-separated scopes.
    pub scope: String,
}

impl OAuthClient {
    /// Google, for the Gemini API.
    pub fn google(client_id: &str, client_secret: Option<Secret>) -> Self {
        Self {
            auth_url: GOOGLE_AUTH.into(),
            token_url: GOOGLE_TOKEN.into(),
            client_id: client_id.into(),
            client_secret,
            redirect: GOOGLE_REDIRECT.into(),
            scope: GOOGLE_SCOPE.into(),
        }
    }

    /// The consent page for `p` and `state`.
    pub fn authorize_url(&self, p: &Pkce, state: &str) -> String {
        format!(
            "{}?{}",
            self.auth_url,
            form(&[
                ("response_type", "code"),
                ("client_id", &self.client_id),
                ("redirect_uri", &self.redirect),
                ("scope", &self.scope),
                ("state", state),
                ("code_challenge", &p.challenge),
                ("code_challenge_method", "S256"),
                ("access_type", "offline"),
                ("prompt", "consent"),
            ])
        )
    }

    fn token_request<'a>(&'a self, mut pairs: Vec<(&'a str, &'a str)>) -> http::Request {
        pairs.push(("client_id", &self.client_id));
        if let Some(s) = &self.client_secret {
            pairs.push(("client_secret", s.expose()));
        }
        form_post(&self.token_url, form(&pairs))
    }

    /// Trade `code` for tokens.
    pub fn exchange(&self, code: &str, p: &Pkce) -> http::Request {
        self.token_request(vec![
            ("grant_type", "authorization_code"),
            ("code", code),
            ("code_verifier", p.verifier.expose()),
            ("redirect_uri", &self.redirect),
        ])
    }

    /// A new access token for `refresh`.
    pub fn refresh(&self, refresh: &Secret) -> http::Request {
        self.token_request(vec![("grant_type", "refresh_token"), ("refresh_token", refresh.expose())])
    }
}

/// The code in what the person typed back: the address the browser landed
/// on (its `state` must be `state`; an `error` there is reported) or the
/// bare code.
pub fn code_from(pasted: &str, state: &str) -> Result<String, String> {
    let pasted = pasted.trim();
    if pasted.contains("code=") || pasted.contains("error=") || pasted.contains('?') {
        if let Some(e) = query_param(pasted, "error") {
            return Err(format!("the provider said: {e}"));
        }
        if query_param(pasted, "state").as_deref() != Some(state) {
            return Err("that address is not from this sign-in (its state does not match)".into());
        }
        return query_param(pasted, "code").filter(|c| !c.is_empty()).ok_or_else(|| "no code in that address".into());
    }
    if pasted.is_empty() || pasted.len() > 2048 || !pasted.bytes().all(|b| b.is_ascii_graphic()) {
        return Err("not a code".into());
    }
    Ok(pasted.to_string())
}

/// Tokens from a token endpoint.
#[derive(Debug, Clone)]
pub struct Token {
    /// The access token.
    pub access: Secret,
    /// A refresh token, when given.
    pub refresh: Option<Secret>,
    /// Seconds it lasts, when said.
    pub expires_in: Option<u64>,
    /// The scopes granted, when said.
    pub scope: Option<String>,
}

/// The tokens in a token endpoint's answer.
pub fn parse_token(status: u16, body: &[u8]) -> Result<Token, String> {
    let v = json_answer(status, body)?;
    if let Some(e) = v.get("error").and_then(Value::as_str) {
        let d = v.get("error_description").and_then(Value::as_str).unwrap_or(e);
        return Err(d.chars().take(300).collect());
    }
    let s = |k: &str| v.get(k).and_then(Value::as_str).filter(|s| !s.is_empty());
    let access = s("access_token").ok_or("the answer has no access token")?;
    Ok(Token {
        access: Secret::new(access),
        refresh: s("refresh_token").map(Secret::new),
        expires_in: v.get("expires_in").and_then(Value::as_u64),
        scope: s("scope").map(str::to_string),
    })
}

/// A device code to show.
#[derive(Debug, Clone)]
pub struct DeviceCode {
    /// The code the Watcher polls with.
    pub device_code: Secret,
    /// What the person types.
    pub user_code: String,
    /// Where.
    pub verification_uri: String,
    /// Seconds it lasts.
    pub expires_in: u64,
    /// Seconds between polls.
    pub interval: u64,
}

/// Ask GitHub for a device code.
pub fn github_device_request(client_id: &str, scope: &str) -> http::Request {
    form_post(GITHUB_DEVICE, form(&[("client_id", client_id), ("scope", scope)]))
}

/// The device code in GitHub's answer.
pub fn parse_device_code(status: u16, body: &[u8]) -> Result<DeviceCode, String> {
    let v = json_answer(status, body)?;
    if let Some(e) = v.get("error").and_then(Value::as_str) {
        return Err(v.get("error_description").and_then(Value::as_str).unwrap_or(e).chars().take(300).collect());
    }
    let s = |k: &str| v.get(k).and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string);
    let user_code = s("user_code").ok_or("no user code in the answer")?;
    if user_code.len() > 32 || !user_code.bytes().all(|b| b.is_ascii_graphic()) {
        return Err("a strange user code".into());
    }
    let uri = s("verification_uri").ok_or("no verification address in the answer")?;
    if !uri.starts_with("https://github.com/") {
        return Err("the verification address is not on github.com".into());
    }
    Ok(DeviceCode {
        device_code: Secret::new(&s("device_code").ok_or("no device code in the answer")?),
        user_code,
        verification_uri: uri,
        expires_in: v.get("expires_in").and_then(Value::as_u64).unwrap_or(900).min(3600),
        interval: v.get("interval").and_then(Value::as_u64).unwrap_or(5).clamp(1, 60),
    })
}

/// What one poll said.
#[derive(Debug, Clone)]
pub enum Poll {
    /// Not approved yet.
    Pending,
    /// Poll less often (the new interval, if given).
    SlowDown(Option<u64>),
    /// Approved.
    Token(Token),
    /// Ended without a token.
    Failed(String),
}

/// One poll's answer.
pub fn parse_poll(status: u16, body: &[u8]) -> Poll {
    let v = match json_answer(status, body) {
        Ok(v) => v,
        Err(e) => return Poll::Failed(e),
    };
    match v.get("error").and_then(Value::as_str) {
        Some("authorization_pending") => Poll::Pending,
        Some("slow_down") => Poll::SlowDown(v.get("interval").and_then(Value::as_u64)),
        Some("expired_token") => Poll::Failed("the code expired before it was entered; start again".into()),
        Some("access_denied") => Poll::Failed("the sign-in was cancelled".into()),
        Some("device_flow_disabled") => Poll::Failed("the device flow is not enabled for this GitHub app".into()),
        Some(e) => {
            Poll::Failed(v.get("error_description").and_then(Value::as_str).unwrap_or(e).chars().take(300).collect())
        }
        None => match parse_token(status, body) {
            Ok(t) => Poll::Token(t),
            Err(e) => Poll::Failed(e),
        },
    }
}

/// A device sign-in in progress (times are seconds on the caller's clock).
#[derive(Debug, Clone)]
pub struct DeviceFlow {
    /// Its client.
    pub client_id: String,
    /// The code.
    pub code: DeviceCode,
    interval: u64,
    next: u64,
    deadline: u64,
}

/// What a poll's answer means for the flow.
#[derive(Debug, Clone)]
pub enum Step {
    /// Keep waiting.
    Wait,
    /// Signed in.
    Done(Token),
    /// Ended.
    Failed(String),
}

impl DeviceFlow {
    /// Started at `now`.
    pub fn new(client_id: &str, code: DeviceCode, now: u64) -> Self {
        let interval = code.interval;
        let deadline = now + code.expires_in;
        Self { client_id: client_id.into(), code, interval, next: now + interval, deadline }
    }

    /// Seconds between polls now.
    pub fn interval(&self) -> u64 {
        self.interval
    }

    /// Seconds until the next poll is due (0: now).
    pub fn wait(&self, now: u64) -> u64 {
        self.next.saturating_sub(now)
    }

    /// The poll to send.
    pub fn request(&self) -> http::Request {
        form_post(
            GITHUB_TOKEN,
            form(&[
                ("client_id", &self.client_id),
                ("device_code", self.code.device_code.expose()),
                ("grant_type", DEVICE_GRANT),
            ]),
        )
    }

    /// Apply a poll's answer at `now`.
    pub fn answer(&mut self, poll: Poll, now: u64) -> Step {
        match poll {
            Poll::Token(t) => return Step::Done(t),
            Poll::Failed(e) => return Step::Failed(e),
            Poll::Pending => {}
            Poll::SlowDown(given) => self.interval = given.unwrap_or(self.interval + 5).max(self.interval + 5).min(120),
        }
        if now >= self.deadline {
            return Step::Failed("the code expired before it was entered; start again".into());
        }
        self.next = now + self.interval;
        Step::Wait
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64url_and_pkce() {
        assert_eq!(base64url(b""), "");
        assert_eq!(base64url(b"f"), "Zg");
        assert_eq!(base64url(b"fo"), "Zm8");
        assert_eq!(base64url(b"foo"), "Zm9v");
        assert_eq!(base64url(&[0xfb, 0xff]), "-_8");
        // RFC 7636, appendix B.
        let seed = [
            116, 24, 223, 180, 151, 153, 224, 37, 79, 250, 96, 125, 216, 173, 187, 186, 22, 212, 37, 77, 105, 214, 191,
            240, 91, 88, 5, 88, 83, 132, 141, 121,
        ];
        let p = Pkce::from_seed(&seed);
        assert_eq!(p.verifier.expose(), "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk");
        assert_eq!(p.challenge, "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
        assert_eq!(format!("{:?}", p.verifier), "[redacted]");
    }

    #[test]
    fn forms_and_queries() {
        assert_eq!(form(&[("a b", "x&y=z/é")]), "a%20b=x%26y%3Dz%2F%C3%A9");
        assert_eq!(query_param("http://127.0.0.1:8085/?state=s1&code=4%2F0Ab+c", "code").as_deref(), Some("4/0Ab c"));
        assert_eq!(query_param("a=1&b=2#frag", "b").as_deref(), Some("2"));
        assert_eq!(query_param("a=1", "b"), None);
        assert_eq!(query_param("a=%", "a").as_deref(), Some("%"));
        assert_eq!(code_from("http://127.0.0.1:8085/?state=s1&code=abc", "s1"), Ok("abc".into()));
        assert!(code_from("http://127.0.0.1:8085/?state=evil&code=abc", "s1").is_err(), "state checked");
        assert!(
            code_from("http://127.0.0.1:8085/?error=access_denied&state=s1", "s1")
                .expect_err("an error")
                .contains("access_denied")
        );
        assert_eq!(code_from("  4/0AbCd  ", "s1"), Ok("4/0AbCd".into()));
        assert!(code_from("two words", "s1").is_err());
    }

    #[test]
    fn openrouter_flow() {
        let p = Pkce::from_seed(&[7; 32]);
        let url = openrouter_auth_url(&p);
        assert!(url.starts_with("https://openrouter.ai/auth?code_challenge="));
        assert!(url.ends_with("&code_challenge_method=S256") && !url.contains(p.verifier.expose()));
        let req = openrouter_exchange("c0de", &p);
        assert_eq!((req.url.host.as_str(), req.url.path.as_str()), ("openrouter.ai", "/api/v1/auth/keys"));
        let body: Value = serde_json::from_str(&req.body).expect("json");
        assert_eq!(body["code_verifier"], p.verifier.expose());
        assert_eq!(body["code_challenge_method"], "S256");
        let text = String::from_utf8(req.encode()).expect("utf8");
        assert!(text.contains("Content-Type: application/json") && text.contains("Accept: application/json"));
        assert_eq!(openrouter_key(200, br#"{"key":"sk-or-v1-abc"}"#).expect("key").expose(), "sk-or-v1-abc");
        assert_eq!(
            openrouter_key(403, br#"{"error":{"message":"Invalid code or code_verifier"}}"#).expect_err("an error"),
            "HTTP 403: Invalid code or code_verifier"
        );
        assert!(openrouter_key(200, b"{}").is_err());
    }

    #[test]
    fn google_code_flow() {
        let c = OAuthClient::google("123.apps.googleusercontent.com", Some(Secret::new("GOCSPX-s")));
        let p = Pkce::from_seed(&[9; 32]);
        let url = c.authorize_url(&p, "st8");
        assert!(url.starts_with("https://accounts.google.com/o/oauth2/v2/auth?response_type=code&client_id=123.apps"));
        for part in [
            "state=st8",
            "code_challenge_method=S256",
            "redirect_uri=http%3A%2F%2F127.0.0.1%3A8085%2F",
            "access_type=offline",
        ] {
            assert!(url.contains(part), "{part}");
        }
        assert_eq!(query_param(&url, "scope").as_deref(), Some(GOOGLE_SCOPE));
        let req = c.exchange("4/0Ab", &p);
        let text = String::from_utf8(req.encode()).expect("utf8");
        assert!(text.starts_with("POST /token HTTP/1.1\r\nHost: oauth2.googleapis.com\r\n"));
        assert!(text.contains("Content-Type: application/x-www-form-urlencoded\r\n"));
        assert!(req.body.contains("grant_type=authorization_code&code=4%2F0Ab&code_verifier="));
        assert!(req.body.ends_with("&client_id=123.apps.googleusercontent.com&client_secret=GOCSPX-s"));
        let t = parse_token(
            200,
            br#"{"access_token":"ya29.a","expires_in":3599,"refresh_token":"1//r","scope":"x","token_type":"Bearer"}"#,
        )
        .expect("token");
        assert_eq!(
            (t.access.expose(), t.refresh.as_ref().map(Secret::expose), t.expires_in),
            ("ya29.a", Some("1//r"), Some(3599))
        );
        let r = c.refresh(&Secret::new("1//r"));
        assert!(r.body.starts_with("grant_type=refresh_token&refresh_token=1%2F%2Fr&client_id="));
        assert_eq!(
            parse_token(400, br#"{"error":"invalid_grant","error_description":"Bad Request"}"#).expect_err("an error"),
            "HTTP 400: Bad Request"
        );
    }

    #[test]
    fn github_device_flow() {
        let req = github_device_request("Iv1.abc", GITHUB_SCOPE);
        assert_eq!(req.body, "client_id=Iv1.abc&scope=public_repo");
        assert_eq!(req.url.path, "/login/device/code");
        let code = parse_device_code(
            200,
            br#"{"device_code":"3584d83530557fdd1f46af8289938c8ef79f9dc5","user_code":"WDJB-MJHT","verification_uri":"https://github.com/login/device","expires_in":900,"interval":5}"#,
        )
        .expect("code");
        assert_eq!((code.user_code.as_str(), code.interval, code.expires_in), ("WDJB-MJHT", 5, 900));
        assert!(
            parse_device_code(
                200,
                br#"{"device_code":"d","user_code":"A","verification_uri":"https://evil.example/","interval":5}"#
            )
            .is_err()
        );
        let mut f = DeviceFlow::new("Iv1.abc", code, 100);
        assert_eq!(f.wait(100), 5);
        assert!(f.request().body.ends_with("&grant_type=urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Adevice_code"));
        assert!(matches!(f.answer(parse_poll(200, br#"{"error":"authorization_pending"}"#), 105), Step::Wait));
        assert_eq!(f.wait(105), 5);
        assert!(matches!(f.answer(parse_poll(200, br#"{"error":"slow_down","interval":10}"#), 110), Step::Wait));
        assert_eq!((f.interval(), f.wait(110)), (10, 10));
        assert!(matches!(f.answer(parse_poll(200, br#"{"error":"slow_down"}"#), 120), Step::Wait));
        assert_eq!(f.interval(), 15, "slow_down adds 5 s");
        match f
            .answer(parse_poll(200, br#"{"access_token":"gho_xyz","token_type":"bearer","scope":"public_repo"}"#), 135)
        {
            Step::Done(t) => assert_eq!((t.access.expose(), t.scope.as_deref()), ("gho_xyz", Some("public_repo"))),
            s => panic!("{s:?}"),
        }
        assert!(matches!(f.answer(parse_poll(200, br#"{"error":"access_denied"}"#), 140), Step::Failed(_)));
        let mut late = f.clone();
        assert!(matches!(late.answer(Poll::Pending, 100 + 900), Step::Failed(_)), "expired");
    }

    #[test]
    fn key_consoles() {
        for p in ProviderId::ALL {
            assert_eq!(key_console(p).is_some(), p != ProviderId::Local);
            assert!(key_console(p).is_none_or(|u| u.starts_with("https://")));
        }
    }
}
