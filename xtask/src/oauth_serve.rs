// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: GPL-2.0-only
//! The stand-in CLI's OAuth 2.0 server side (workstream H of
//! `docs/phase5-m1-plan.md`): the sign-in a Linux AI CLI makes, served by
//! the smoke test's own servers, so CI can walk the whole path without a
//! vendor binary or the internet, over Aetherion v4.2.0's loopback.
//!
//! The client (`crates/compat-cli-mock`) copies what `claude
//! auth login` was measured doing: it binds `127.0.0.1:0`, runs `xdg-open`
//! with an authorize address on `web-serve`, takes the redirect to
//! `http://localhost:P/callback?code=..&state=..`, checks the `state` and
//! exchanges the code over HTTPS with `tls-serve` (the TEST-ONLY CA).
//!
//! * [`AUTHORIZE_PATH`] on `web-serve` (plain HTTP, `web_serve::ADDR`):
//!   the authorization request of RFC 6749 4.1.1 with PKCE S256 (RFC
//!   7636), checked strictly, answered with a consent page whose Authorize
//!   and Deny links ([`Choice`]) are the redirect back to the client, with
//!   a code or `error=access_denied`;
//! * [`TOKEN_PATH`] on `tls-serve` (HTTPS): the token request of RFC 6749
//!   4.1.3, form-encoded or JSON, whose `code_verifier` must hash to the
//!   challenge; answered as 5.1 (a Bearer token) or 5.2 (an error).
//!
//! QEMU starts a fresh server process per connection, so nothing is kept
//! between the two: the code carries its challenge and a MAC over it, the
//! redirect address and the client, under a TEST-ONLY key ([`code`]).

use sha2::{Digest, Sha256};
use sovereign_ai::oauth::base64url;
use sovereign_bridge::query_param;

use crate::web_serve::Response;

/// The only client the stand-in knows.
pub const CLIENT_ID: &str = "compat-cli-mock";
/// The authorization endpoint (on `web-serve`).
pub const AUTHORIZE_PATH: &str = "/oauth/authorize";
/// The token endpoint (on `tls-serve`).
pub const TOKEN_PATH: &str = "/oauth/token";
/// The scope granted.
pub const SCOPE: &str = "user:inference";
/// Seconds an access token is said to last.
pub const EXPIRES_IN: u32 = 3600;
/// TEST-ONLY: the key of the codes' MAC (a stand-in, never a real secret).
const KEY: &[u8] = b"TEST-ONLY sovereign-os stand-in OAuth server";

/// The smoke test runs the stand-in CLI with a fixed port, `state` and
/// verifier (RFC 7636's example), so the host renders the very consent
/// page the guest's browser shows and knows the token it must end with.
pub const SMOKE_PORT: u16 = 47823;
/// The smoke test's `state`.
pub const SMOKE_STATE: &str = "smoke-state";
/// The smoke test's PKCE verifier (TEST-ONLY: RFC 7636, appendix B).
pub const SMOKE_VERIFIER: &str = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";

/// The smoke test's sign-in as this server sees it.
pub fn smoke_authorize() -> Authorize {
    Authorize {
        redirect_uri: format!("http://localhost:{SMOKE_PORT}/callback"),
        state: SMOKE_STATE.into(),
        challenge: base64url(&Sha256::digest(SMOKE_VERIFIER.as_bytes())),
    }
}

/// What the consent page offers, as 360x64 blocks at fixed places (page
/// pixels), as the click page does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Choice {
    /// Sign in: back to the client with a code.
    Authorize,
    /// Refuse: back to the client with `error=access_denied`.
    Deny,
}

impl Choice {
    /// The middle of the block on the page.
    pub const fn point(self) -> (i32, i32) {
        let top = match self {
            Self::Authorize => 140,
            Self::Deny => 240,
        };
        (40 + 360 / 2, top + 64 / 2)
    }
}

/// A checked authorization request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Authorize {
    /// `http://localhost:P/callback` or `http://127.0.0.1:P/callback`.
    pub redirect_uri: String,
    /// The client's `state`, sent back unchanged.
    pub state: String,
    /// The PKCE `S256` challenge.
    pub challenge: String,
}

/// RFC 3986's unreserved characters.
fn unreserved(s: &str) -> bool {
    s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~'))
}

/// A loopback redirect address the CLI listens on: `http`, `localhost` or
/// `127.0.0.1`, an explicit port, the path `/callback`, nothing more.
fn loopback_callback(uri: &str) -> bool {
    let Some(rest) = uri.strip_prefix("http://") else { return false };
    let Some((host_port, path)) = rest.split_once('/') else { return false };
    let Some((host, port)) = host_port.rsplit_once(':') else { return false };
    (host == "localhost" || host == "127.0.0.1")
        && !port.is_empty()
        && port.len() <= 5
        && port.bytes().all(|b| b.is_ascii_digit())
        && port.parse::<u16>().is_ok_and(|p| p > 0)
        && path == "callback"
}

/// A base64url SHA-256 (43 characters, no padding).
fn is_challenge(c: &str) -> bool {
    c.len() == 43 && c.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Check an authorization request (`path` with its query). `Err`: what is
/// wrong, for a 400 page (never a redirect: the address may be anyone's).
pub fn parse_authorize(path: &str) -> Result<Authorize, String> {
    let url = format!("http://stand-in{path}");
    let get = |k: &str| query_param(&url, k).ok_or_else(|| format!("{k} missing"));
    if get("response_type")? != "code" {
        return Err("response_type must be code".into());
    }
    if get("client_id")? != CLIENT_ID {
        return Err("unknown client_id".into());
    }
    let redirect_uri = get("redirect_uri")?;
    if !loopback_callback(&redirect_uri) {
        return Err("redirect_uri must be http://localhost:PORT/callback".into());
    }
    let state = get("state")?;
    if state.is_empty() || state.len() > 128 || !unreserved(&state) {
        return Err("state must be 1-128 unreserved characters".into());
    }
    if get("code_challenge_method")? != "S256" {
        return Err("code_challenge_method must be S256".into());
    }
    let challenge = get("code_challenge")?;
    if !is_challenge(&challenge) {
        return Err("code_challenge must be a base64url SHA-256".into());
    }
    Ok(Authorize { redirect_uri, state, challenge })
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// The MAC binding a code to its challenge, redirect address and client.
fn mac(challenge: &str, redirect_uri: &str) -> String {
    let mut h = Sha256::new();
    for part in [KEY, CLIENT_ID.as_bytes(), challenge.as_bytes(), redirect_uri.as_bytes()] {
        h.update((part.len() as u32).to_be_bytes());
        h.update(part);
    }
    hex(&h.finalize()[..16])
}

/// The authorization code for `a`: `CHALLENGE.MAC`.
pub fn code(a: &Authorize) -> String {
    format!("{}.{}", a.challenge, mac(&a.challenge, &a.redirect_uri))
}

/// Where a choice on the consent page sends the browser.
pub fn redirect(a: &Authorize, choice: Choice) -> String {
    match choice {
        Choice::Authorize => format!("{}?code={}&state={}", a.redirect_uri, code(a), a.state),
        Choice::Deny => format!("{}?error=access_denied&state={}", a.redirect_uri, a.state),
    }
}

fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('"', "&quot;").replace('<', "&lt;").replace('>', "&gt;")
}

/// `GET /oauth/authorize?...`: the consent page, or a 400 page.
pub fn authorize_page(path: &str) -> Response {
    let a = match parse_authorize(path) {
        Ok(a) => a,
        Err(e) => {
            let body = format!(
                "<!DOCTYPE html>\n<html><head><meta charset=\"utf-8\"><title>Sign-in refused</title></head>\
                 <body><h1>Sign-in refused</h1><p>{}</p></body></html>\n",
                html_escape(&e)
            );
            return ("400 Bad Request", "text/html; charset=utf-8", body.into_bytes());
        }
    };
    let body = format!(
        r#"<!DOCTYPE html>
<html><head><meta charset="utf-8"><title>Stand-in sign-in</title>
<style>
body {{ margin: 0; background: #f6f7fb; color: #1d222e; font: 16px sans-serif; }}
h1 {{ position: absolute; left: 40px; top: 40px; margin: 0; font: 24px sans-serif; }}
a {{ position: absolute; left: 40px; width: 360px; height: 64px; display: block; color: #ffffff;
  font: 20px sans-serif; line-height: 64px; text-align: center; text-decoration: none; }}
#authorize {{ top: 140px; background: #2e7d32; }}
#deny {{ top: 240px; background: #9c2b2b; }}
</style></head><body>
<h1>{CLIENT_ID} asks for {SCOPE}</h1>
<a id="authorize" href="{}">Authorize</a>
<a id="deny" href="{}">Deny</a>
</body></html>
"#,
        html_escape(&redirect(&a, Choice::Authorize)),
        html_escape(&redirect(&a, Choice::Deny)),
    );
    ("200 OK", "text/html; charset=utf-8", body.into_bytes())
}

/// A token request's fields.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TokenRequest {
    /// `authorization_code`.
    pub grant_type: String,
    /// The code from the redirect.
    pub code: String,
    /// The same redirect address as in the authorization request.
    pub redirect_uri: String,
    /// The client.
    pub client_id: String,
    /// The PKCE verifier.
    pub code_verifier: String,
}

impl TokenRequest {
    fn set(&mut self, k: &str, v: String) {
        match k {
            "grant_type" => self.grant_type = v,
            "code" => self.code = v,
            "redirect_uri" => self.redirect_uri = v,
            "client_id" => self.client_id = v,
            "code_verifier" => self.code_verifier = v,
            _ => {}
        }
    }
}

/// Read a token request body: `application/x-www-form-urlencoded` (RFC
/// 6749) or `application/json` (as some CLIs send).
pub fn parse_token_request(content_type: &str, body: &[u8]) -> Result<TokenRequest, &'static str> {
    let body = std::str::from_utf8(body).map_err(|_| "invalid_request")?;
    let mut req = TokenRequest::default();
    let media = content_type.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    match media.as_str() {
        "application/x-www-form-urlencoded" => {
            let url = format!("http://stand-in/?{body}");
            for k in ["grant_type", "code", "redirect_uri", "client_id", "code_verifier"] {
                if let Some(v) = query_param(&url, k) {
                    req.set(k, v);
                }
            }
        }
        "application/json" => {
            let v: serde_json::Value = serde_json::from_str(body).map_err(|_| "invalid_request")?;
            let obj = v.as_object().ok_or("invalid_request")?;
            for (k, v) in obj {
                if let Some(s) = v.as_str() {
                    req.set(k, s.to_string());
                }
            }
        }
        _ => return Err("invalid_request"),
    }
    Ok(req)
}

/// The access token a code buys (deterministic, so tests can name it).
pub fn access_token(code: &str) -> String {
    format!("sct-{}", hex(&Sha256::digest([KEY, b"access", code.as_bytes()].concat())[..16]))
}

/// The refresh token beside it.
pub fn refresh_token(code: &str) -> String {
    format!("scr-{}", hex(&Sha256::digest([KEY, b"refresh", code.as_bytes()].concat())[..16]))
}

/// Check a token request against its code (RFC 6749 4.1.3, RFC 7636 4.6).
pub fn check(req: &TokenRequest) -> Result<(), &'static str> {
    if req.grant_type != "authorization_code" {
        return Err("unsupported_grant_type");
    }
    if req.client_id != CLIENT_ID {
        return Err("invalid_client");
    }
    let v = &req.code_verifier;
    if !(43..=128).contains(&v.len()) || !unreserved(v) {
        return Err("invalid_request");
    }
    let Some((challenge, tag)) = req.code.split_once('.') else { return Err("invalid_grant") };
    if !is_challenge(challenge) || tag != mac(challenge, &req.redirect_uri) {
        return Err("invalid_grant");
    }
    if base64url(&Sha256::digest(v.as_bytes())) != challenge {
        return Err("invalid_grant");
    }
    Ok(())
}

fn json(status: &'static str, v: serde_json::Value) -> Response {
    (status, "application/json", format!("{v}\n").into_bytes())
}

/// `POST /oauth/token`: a Bearer token (5.1) or an error (5.2).
pub fn token(content_type: &str, body: &[u8]) -> Response {
    let req = match parse_token_request(content_type, body) {
        Ok(r) => r,
        Err(e) => return json("400 Bad Request", serde_json::json!({ "error": e })),
    };
    match check(&req) {
        Ok(()) => json(
            "200 OK",
            serde_json::json!({
                "access_token": access_token(&req.code),
                "token_type": "Bearer",
                "expires_in": EXPIRES_IN,
                "refresh_token": refresh_token(&req.code),
                "scope": SCOPE,
            }),
        ),
        Err("invalid_client") => json("401 Unauthorized", serde_json::json!({ "error": "invalid_client" })),
        Err(e) => json("400 Bad Request", serde_json::json!({ "error": e })),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sovereign_bridge::encode;

    const VERIFIER: &str = SMOKE_VERIFIER;
    const CHALLENGE: &str = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";

    fn authorize_path(redirect: &str, state: &str) -> String {
        format!(
            "{AUTHORIZE_PATH}?response_type=code&client_id={CLIENT_ID}&redirect_uri={}&state={state}\
             &code_challenge={CHALLENGE}&code_challenge_method=S256&scope={}",
            encode(redirect),
            encode(SCOPE)
        )
    }

    #[test]
    fn the_challenge_is_rfc_7636s() {
        // RFC 7636, appendix B.
        assert_eq!(base64url(&Sha256::digest(VERIFIER.as_bytes())), CHALLENGE);
    }

    #[test]
    fn authorize_checks_every_field() {
        let a = parse_authorize(&authorize_path("http://localhost:43123/callback", "st-1")).expect("valid");
        assert_eq!(a.redirect_uri, "http://localhost:43123/callback");
        assert_eq!((a.state.as_str(), a.challenge.as_str()), ("st-1", CHALLENGE));
        assert!(parse_authorize(&authorize_path("http://127.0.0.1:9/callback", "s")).is_ok());
        for (bad, why) in [
            ("https://localhost:1/callback", "redirect_uri"),
            ("http://localhost/callback", "redirect_uri"),
            ("http://evil.example:80/callback", "redirect_uri"),
            ("http://localhost:0/callback", "redirect_uri"),
            ("http://localhost:70000/callback", "redirect_uri"),
            ("http://localhost:1/callback?x=1", "redirect_uri"),
            ("http://localhost:1/other", "redirect_uri"),
        ] {
            assert!(parse_authorize(&authorize_path(bad, "s")).expect_err(bad).contains(why), "{bad}");
        }
        assert!(parse_authorize(&authorize_path("http://localhost:1/callback", "a b")).is_err());
        assert!(parse_authorize(&authorize_path("http://localhost:1/callback", "")).is_err());
        let p = authorize_path("http://localhost:1/callback", "s");
        assert!(parse_authorize(&p.replace("S256", "plain")).is_err());
        assert!(parse_authorize(&p.replace(CLIENT_ID, "someone-else")).is_err());
        assert!(parse_authorize(&p.replace("response_type=code", "response_type=token")).is_err());
        assert!(parse_authorize(&p.replace(CHALLENGE, "short")).is_err());
        assert!(parse_authorize(AUTHORIZE_PATH).is_err());
    }

    #[test]
    fn the_consent_page_links_back_to_the_client() {
        let (status, ctype, body) = authorize_page(&authorize_path("http://localhost:43123/callback", "st-1"));
        assert_eq!((status, ctype), ("200 OK", "text/html; charset=utf-8"));
        let page = String::from_utf8(body).expect("utf-8");
        let a = parse_authorize(&authorize_path("http://localhost:43123/callback", "st-1")).expect("valid");
        let code = code(&a);
        assert!(page.contains(&format!(r#"href="http://localhost:43123/callback?code={code}&amp;state=st-1""#)));
        assert!(page.contains(r#"href="http://localhost:43123/callback?error=access_denied&amp;state=st-1""#));
        // What the browser hands the client is a loopback redirect with the code.
        let back = sovereign_bridge::loopback_redirect(&redirect(&a, Choice::Authorize)).expect("loopback");
        assert_eq!(back.state.as_deref(), Some("st-1"));
        let (status, _, body) = authorize_page(&format!("{AUTHORIZE_PATH}?client_id=<script>"));
        assert_eq!(status, "400 Bad Request");
        assert!(!String::from_utf8(body).expect("utf-8").contains("<script>"));
        assert_eq!(Choice::Authorize.point(), (220, 172));
    }

    fn exchange(code: &str, verifier: &str, redirect: &str) -> TokenRequest {
        TokenRequest {
            grant_type: "authorization_code".into(),
            code: code.into(),
            redirect_uri: redirect.into(),
            client_id: CLIENT_ID.into(),
            code_verifier: verifier.into(),
        }
    }

    #[test]
    fn the_token_endpoint_checks_the_verifier_and_the_code() {
        let r = "http://localhost:43123/callback";
        let a = parse_authorize(&authorize_path(r, "st-1")).expect("valid");
        let c = code(&a);
        assert_eq!(check(&exchange(&c, VERIFIER, r)), Ok(()));
        // The wrong verifier, another redirect address, a forged MAC.
        let other = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXX";
        assert_eq!(check(&exchange(&c, other, r)), Err("invalid_grant"));
        assert_eq!(check(&exchange(&c, VERIFIER, "http://localhost:1/callback")), Err("invalid_grant"));
        let forged = format!("{CHALLENGE}.{}", "0".repeat(32));
        assert_eq!(check(&exchange(&forged, VERIFIER, r)), Err("invalid_grant"));
        assert_eq!(check(&exchange("nonsense", VERIFIER, r)), Err("invalid_grant"));
        assert_eq!(check(&exchange(&c, "short", r)), Err("invalid_request"));
        let mut wrong = exchange(&c, VERIFIER, r);
        wrong.grant_type = "password".into();
        assert_eq!(check(&wrong), Err("unsupported_grant_type"));
        wrong = exchange(&c, VERIFIER, r);
        wrong.client_id = "x".into();
        assert_eq!(check(&wrong), Err("invalid_client"));
    }

    /// The stand-in CLI (`crates/compat-cli-mock`) and this server agree:
    /// its authorization request passes [`parse_authorize`], the redirect
    /// back gives it this server's code, and its token request passes
    /// [`check`]; and it points at the smoke test's servers.
    #[test]
    fn the_stand_in_client_agrees() {
        use compat_cli_mock as cli;
        assert_eq!((cli::CLIENT_ID, cli::SCOPE, cli::TOKEN_PATH), (CLIENT_ID, SCOPE, TOKEN_PATH));
        assert_eq!(cli::AUTHORIZE, format!("http://{}{AUTHORIZE_PATH}", crate::web_serve::ADDR));
        assert_eq!(cli::TOKEN_ADDR.to_string(), format!("{}:443", crate::tls_serve::ADDR));
        assert_eq!(cli::TOKEN_HOST, sovereign_net::testing::HOST);
        assert_eq!(cli::XDG_OPEN, sovereign_bridge::session::OPEN_URL_CALLER);
        let login = cli::Login::new(SMOKE_PORT, SMOKE_STATE.into(), SMOKE_VERIFIER.into()).expect("valid");
        let url = login.authorize_url(cli::AUTHORIZE);
        let a = parse_authorize(url.strip_prefix("http://10.0.2.103").expect("web-serve")).expect("accepted");
        assert_eq!(a, smoke_authorize());
        assert_eq!(a.challenge, CHALLENGE);
        let back = redirect(&a, Choice::Authorize);
        let target = back.strip_prefix("http://localhost:47823").expect("loopback");
        let got = cli::parse_callback(&format!("GET {target} HTTP/1.1"), "smoke-state").expect("this sign-in");
        assert_eq!(got, cli::Callback::Code(code(&a)));
        let denied = redirect(&a, Choice::Deny);
        let target = denied.strip_prefix("http://localhost:47823").expect("loopback");
        let got = cli::parse_callback(&format!("GET {target} HTTP/1.1"), "smoke-state").expect("this sign-in");
        assert_eq!(got, cli::Callback::Denied("access_denied".into()));
        let body = login.token_body(&code(&a));
        let req = parse_token_request("application/x-www-form-urlencoded", body.as_bytes()).expect("form");
        assert_eq!(check(&req), Ok(()));
        let (status, _, answer) = token("application/x-www-form-urlencoded", body.as_bytes());
        let raw = [format!("HTTP/1.1 {status}\r\nContent-Type: application/json\r\n\r\n").as_bytes(), &answer].concat();
        let t = cli::parse_token_response(&raw).expect("tokens");
        assert_eq!(t.access_token, access_token(&code(&a)));
        assert_eq!((t.expires_in, t.scope.as_str()), (u64::from(EXPIRES_IN), SCOPE));
    }

    #[test]
    fn token_responses_in_both_encodings() {
        let r = "http://127.0.0.1:5000/callback";
        let a = parse_authorize(&authorize_path(r, "s")).expect("valid");
        let c = code(&a);
        let form = format!(
            "grant_type=authorization_code&code={}&redirect_uri={}&client_id={CLIENT_ID}&code_verifier={VERIFIER}",
            encode(&c),
            encode(r)
        );
        let (status, ctype, body) = token("application/x-www-form-urlencoded", form.as_bytes());
        assert_eq!((status, ctype), ("200 OK", "application/json"));
        let v: serde_json::Value = serde_json::from_slice(&body).expect("json");
        assert_eq!(v["access_token"], access_token(&c));
        assert_eq!(v["token_type"], "Bearer");
        assert_eq!(v["expires_in"], EXPIRES_IN);
        assert_eq!(v["refresh_token"], refresh_token(&c));
        assert_eq!(v["scope"], SCOPE);
        let body = serde_json::json!({
            "grant_type": "authorization_code", "code": c, "redirect_uri": r,
            "client_id": CLIENT_ID, "code_verifier": VERIFIER, "state": "s",
        });
        assert_eq!(token("application/json; charset=utf-8", body.to_string().as_bytes()).0, "200 OK");
        let (status, _, body) = token("application/json", b"{\"grant_type\":\"authorization_code\"}");
        assert_eq!(status, "401 Unauthorized");
        assert_eq!(String::from_utf8(body).expect("utf-8"), "{\"error\":\"invalid_client\"}\n");
        assert_eq!(token("text/plain", b"x").0, "400 Bad Request");
        assert_eq!(token("application/json", b"[1]").0, "400 Bad Request");
        assert!(access_token(&c).starts_with("sct-") && access_token(&c).len() == 36);
        assert_ne!(access_token(&c), access_token("other"));
    }
}
