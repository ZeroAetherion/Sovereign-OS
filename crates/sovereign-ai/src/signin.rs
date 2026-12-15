// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! Sign-ins in progress (`/login`, `/code`) and what they change.
//!
//! One sign-in at a time. Every verifier, device code, `state`, typed
//! code and token is taught to the engine's redactor before anything can
//! echo it, and tokens land in [`Config`] exactly like typed keys: in RAM
//! for this boot, sent only to the provider that issued them. Times are
//! seconds on the caller's monotonic clock, so tests drive them.
//!
//! Sovereign Browser takes part when it runs: the sign-in page opens in it
//! ([`SignIn::take_page`], asked for by the person with `/login`, so no
//! approval), and the redirect a Google sign-in ends on
//! (`http://127.0.0.1:8085/?state=...&code=...`, where nothing listens) is
//! captured by the browser and collected here once a second by its
//! `state` ([`SignIn::poll`]), so nobody has to copy the address into
//! `/code` (which still works).

use sovereign_choir::WorkerKind;

use crate::config::Config;
use crate::engine::Engine;
use crate::ipc::{Event, Login};
use crate::oauth::{self, DeviceFlow, OAuthClient, Pkce, Step};
use crate::provider::ProviderId;
use crate::secret::Secret;

/// Refresh a Google token this long before it expires.
const REFRESH_MARGIN: u64 = 120;

enum Pending {
    OpenRouter(Pkce),
    Google { pkce: Pkce, state: String, client: OAuthClient, next: u64 },
    GitHub(DeviceFlow),
}

impl Pending {
    fn name(&self) -> &'static str {
        match self {
            Self::OpenRouter(_) => "openrouter",
            Self::Google { .. } => "gemini",
            Self::GitHub(_) => "github",
        }
    }
}

/// The sign-in state of the assistant.
#[derive(Default)]
pub struct SignIn {
    pending: Option<Pending>,
    /// Google's client and when its access token expires.
    google: Option<(OAuthClient, Option<u64>)>,
    /// A sign-in page to open in Sovereign Browser.
    page: Option<String>,
}

impl std::fmt::Debug for SignIn {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SignIn").field("pending", &self.pending()).finish()
    }
}

/// `Ready` for `config`.
pub fn ready(config: &Config) -> Event {
    let s = config.get(config.current);
    let usable = ProviderId::ALL.iter().filter(|p| config.usable(**p)).fold(0, |m, p| m | 1 << p.code());
    Event::Ready { provider: config.current, model: s.model.clone(), usable }
}

/// `Accounts` for `config`.
pub fn accounts(config: &Config) -> Event {
    Event::Accounts(config.accounts())
}

fn failed(engine: &Engine, e: &str) -> Vec<Event> {
    vec![Event::Failed(engine.redact(e))]
}

impl SignIn {
    /// Nothing in progress.
    pub fn new() -> Self {
        Self::default()
    }

    /// The sign-in in progress, by name.
    pub fn pending(&self) -> Option<&'static str> {
        self.pending.as_ref().map(Pending::name)
    }

    /// `/login WHICH`.
    pub fn start(&mut self, which: Login, engine: &mut Engine, config: &Config, now: u64) -> Vec<Event> {
        let pkce = || Pkce::new().map_err(|e| format!("no random source: {e}"));
        let result = match which {
            Login::OpenRouter => pkce().map(|p| {
                engine.learn_secret(&p.verifier);
                let url = oauth::openrouter_auth_url(&p);
                self.pending = Some(Pending::OpenRouter(p));
                Event::SignIn {
                    url,
                    code: String::new(),
                    note: "Approve there, then type /code and the code the page shows. Sovereign gets an OpenRouter key, kept in RAM for this boot.".into(),
                }
            }),
            Login::Gemini => match &config.google_client_id {
                None => Err("Google sign-in needs a Google OAuth desktop client: set google_client_id (and google_client_secret) in the keys file. A Gemini API key also works: /connect gemini.".into()),
                Some(id) => pkce().and_then(|p| {
                    let state = oauth::new_state().map_err(|e| format!("no random source: {e}"))?;
                    engine.learn_secret(&p.verifier);
                    engine.learn_secret(&Secret::new(&state));
                    let client = OAuthClient::google(id, config.google_client_secret.clone());
                    let url = client.authorize_url(&p, &state);
                    self.pending = Some(Pending::Google { pkce: p, state, client, next: now + 1 });
                    Ok(Event::SignIn {
                        url,
                        code: String::new(),
                        note: format!(
                            "Sign in there. Sovereign Browser hands the address Google sends it back to ({}...) to Sovereign AI by itself; in another browser, type /code and that whole address.",
                            oauth::GOOGLE_REDIRECT
                        ),
                    })
                }),
            },
            Login::GitHub => match config.github_client_id.clone() {
                None => Err("GitHub sign-in needs a GitHub OAuth app with the device flow enabled: set github_client_id in the keys file.".into()),
                Some(id) => {
                    let req = oauth::github_device_request(&id, oauth::GITHUB_SCOPE);
                    engine
                        .exchange(&req)
                        .and_then(|(status, body)| oauth::parse_device_code(status, &body))
                        .map(|code| {
                            engine.learn_secret(&code.device_code);
                            let ev = Event::SignIn {
                                url: code.verification_uri.clone(),
                                code: code.user_code.clone(),
                                note: format!(
                                    "Enter the code there within {} minutes; this finishes on its own (scope {}: enough to file issues).",
                                    code.expires_in / 60,
                                    oauth::GITHUB_SCOPE
                                ),
                            };
                            self.pending = Some(Pending::GitHub(DeviceFlow::new(&id, code, now)));
                            ev
                        })
                }
            },
        };
        match result {
            Ok(ev) => {
                engine.audit("login", &format!("{} sign-in started", which.name()));
                if let Event::SignIn { url, .. } = &ev {
                    self.page = Some(url.clone());
                }
                vec![ev]
            }
            Err(e) => failed(engine, &e),
        }
    }

    /// `/code TEXT`.
    pub fn code(&mut self, text: &str, engine: &mut Engine, config: &mut Config, now: u64) -> Vec<Event> {
        engine.learn_secret(&Secret::new(text.trim()));
        match self.pending.take() {
            None => failed(engine, "no sign-in is waiting for a code (/login openrouter or /login gemini first)"),
            Some(p @ Pending::GitHub(_)) => {
                self.pending = Some(p);
                failed(engine, "the GitHub sign-in needs no code here: enter the code on GitHub's page")
            }
            Some(Pending::OpenRouter(p)) => {
                let code = text.trim();
                let got = engine
                    .exchange(&oauth::openrouter_exchange(code, &p))
                    .and_then(|(status, body)| oauth::openrouter_key(status, &body));
                match got {
                    Ok(key) => {
                        engine.learn_secret(&key);
                        config.set_key(ProviderId::OpenRouter, key);
                        engine.audit("login", "signed in to openrouter (a key, in RAM for this boot)");
                        self.after(engine, config, ProviderId::OpenRouter, "Signed in to OpenRouter")
                    }
                    Err(e) => failed(engine, &format!("OpenRouter: {e}")),
                }
            }
            Some(Pending::Google { pkce, state, client, next }) => {
                let code = match oauth::code_from(text, &state) {
                    Ok(c) => c,
                    Err(e) => {
                        // A mistyped address: the sign-in stays open.
                        self.pending = Some(Pending::Google { pkce, state, client, next });
                        return failed(engine, &format!("Google: {e}"));
                    }
                };
                engine.learn_secret(&Secret::new(&code));
                let got = engine
                    .exchange(&client.exchange(&code, &pkce))
                    .and_then(|(status, body)| oauth::parse_token(status, &body));
                match got {
                    Ok(t) => {
                        self.store_google(engine, config, client, t, now);
                        engine.audit("login", "signed in to Google for gemini (OAuth tokens, in RAM for this boot)");
                        self.after(engine, config, ProviderId::Gemini, "Signed in to Google")
                    }
                    Err(e) => failed(engine, &format!("Google: {e}")),
                }
            }
        }
    }

    fn store_google(
        &mut self,
        engine: &mut Engine,
        config: &mut Config,
        client: OAuthClient,
        t: oauth::Token,
        now: u64,
    ) {
        engine.learn_secret(&t.access);
        if let Some(r) = &t.refresh {
            engine.learn_secret(r);
            config.google_refresh = Some(r.clone());
        }
        config.set_token(ProviderId::Gemini, t.access);
        self.google = Some((client, t.expires_in.map(|s| now + s)));
    }

    fn after(&mut self, engine: &mut Engine, config: &Config, id: ProviderId, what: &str) -> Vec<Event> {
        if id == config.current {
            engine.set_provider(config.get(id).build());
        }
        let hint = if id == config.current { String::new() } else { format!(": /use {id} to switch") };
        vec![Event::Status(format!("{what}{hint}")), ready(config), accounts(config)]
    }

    /// The sign-in page just started, to open in Sovereign Browser (once).
    pub fn take_page(&mut self) -> Option<String> {
        self.page.take()
    }

    /// Open the sign-in page in Sovereign Browser (the person asked for it
    /// with `/login`): a status line, or nothing when the browser is not
    /// running (the page's address is in the conversation already).
    pub fn open_page(engine: &mut Engine, url: &str) -> Option<Event> {
        let opened = engine.browser().open(url, true);
        match opened {
            Ok((tab, _)) => {
                engine.audit(
                    "login",
                    &format!("sign-in page opened in Sovereign Browser, tab {tab} (asked for with /login)"),
                );
                Some(Event::Status(format!("The sign-in page is open in Sovereign Browser (tab {tab}).")))
            }
            Err(e) => {
                engine.audit("login", &format!("sign-in page not opened in Sovereign Browser: {e}"));
                None
            }
        }
    }

    /// Seconds until a sign-in wants a poll (the device flow, or the
    /// browser's captured redirect), if one is running.
    pub fn wait(&self, now: u64) -> Option<u64> {
        match &self.pending {
            Some(Pending::GitHub(f)) => Some(f.wait(now)),
            Some(Pending::Google { next, .. }) => Some(next.saturating_sub(now)),
            _ => None,
        }
    }

    /// Poll (when [`SignIn::wait`] said 0): GitHub's device flow, or
    /// Sovereign Browser for the redirect a Google sign-in ended on (by
    /// its `state`, which only this sign-in knows).
    pub fn poll(&mut self, engine: &mut Engine, config: &mut Config, now: u64) -> Vec<Event> {
        if let Some(Pending::Google { state, next, .. }) = &mut self.pending {
            *next = now + 1;
            let captured = engine.browser().redirect(state);
            return match captured {
                Ok(Some(url)) => {
                    engine.learn_secret(&Secret::new(&url));
                    engine.audit(
                        "login",
                        &format!("{}: Sovereign Browser handed over the Google sign-in redirect", WorkerKind::Watcher),
                    );
                    self.code(&url, engine, config, now)
                }
                // Not yet, or no browser: keep waiting (/code still works).
                Ok(None) | Err(_) => Vec::new(),
            };
        }
        let Some(Pending::GitHub(mut flow)) = self.pending.take() else { return Vec::new() };
        let poll = match engine.exchange(&flow.request()) {
            Ok((status, body)) => oauth::parse_poll(status, &body),
            // A network hiccup: try again at the next interval.
            Err(_) => oauth::Poll::Pending,
        };
        match flow.answer(poll, now) {
            Step::Wait => {
                self.pending = Some(Pending::GitHub(flow));
                Vec::new()
            }
            Step::Done(t) => {
                engine.learn_secret(&t.access);
                config.github = Some(t.access);
                engine.audit(
                    "login",
                    &format!("{}: signed in to github (a token, in RAM for this boot)", WorkerKind::Watcher),
                );
                vec![Event::Status("Signed in to GitHub".into()), accounts(config)]
            }
            Step::Failed(e) => failed(engine, &format!("GitHub: {e}")),
        }
    }

    /// `/login cancel`.
    pub fn cancel(&mut self, engine: &mut Engine) -> Vec<Event> {
        match self.pending.take() {
            Some(p) => {
                engine.audit("login", &format!("{} sign-in cancelled", p.name()));
                vec![Event::Status(format!("{} sign-in cancelled", p.name()))]
            }
            None => vec![Event::Status("no sign-in in progress".into())],
        }
    }

    /// Before Gemini is asked with an OAuth token: refresh it when it is
    /// about to expire.
    pub fn refresh(&mut self, engine: &mut Engine, config: &mut Config, now: u64) -> Result<(), String> {
        let gemini = config.get(ProviderId::Gemini);
        if config.current != ProviderId::Gemini || !gemini.bearer {
            return Ok(());
        }
        let Some((client, Some(expires))) = self.google.clone() else { return Ok(()) };
        if now + REFRESH_MARGIN < expires {
            return Ok(());
        }
        let Some(refresh) = config.google_refresh.clone() else {
            return Err("the Google sign-in expired: /login gemini again".into());
        };
        let t = engine
            .exchange(&client.refresh(&refresh))
            .and_then(|(status, body)| oauth::parse_token(status, &body))
            .map_err(|e| engine.redact(&format!("Google token refresh: {e}")))?;
        self.store_google(engine, config, client, t, now);
        engine.set_provider(config.get(ProviderId::Gemini).build());
        engine.audit("login", &format!("{}: Google token refreshed", WorkerKind::Watcher));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::secret::Redactor;
    use crate::tools::Tools;
    use crate::transport::MockTransport;

    fn engine(t: &MockTransport, dir: &std::path::Path) -> Engine {
        let tools = Tools::new(&dir.join("state"), &dir.join("keys"));
        Engine::new(
            Config::default().get(ProviderId::Claude).build(),
            Box::new(t.clone()),
            tools,
            Redactor::new(),
            &dir.join("state"),
        )
        .expect("engine")
    }

    fn json(status: u16, body: &str) -> Vec<u8> {
        format!("HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}", body.len())
            .into_bytes()
    }

    fn tmp(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("sovereign-signin-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).expect("tmp");
        d
    }

    #[test]
    fn openrouter_pkce() {
        let dir = tmp("or");
        let t = MockTransport::new();
        let mut e = engine(&t, &dir);
        let mut c = Config::default();
        let mut s = SignIn::new();
        assert!(matches!(&s.code("x", &mut e, &mut c, 0)[0], Event::Failed(m) if m.contains("no sign-in")));
        let ev = s.start(Login::OpenRouter, &mut e, &c, 0);
        let Event::SignIn { url, .. } = &ev[0] else { panic!("{ev:?}") };
        let challenge = oauth::query_param(url, "code_challenge").expect("challenge");
        assert_eq!(s.pending(), Some("openrouter"));
        t.push(json(200, r#"{"key":"sk-or-v1-0123456789abcdef"}"#));
        let ev = s.code(" c0de-1 ", &mut e, &mut c, 1);
        assert!(
            matches!(&ev[0], Event::Status(m) if m == "Signed in to OpenRouter: /use openrouter to switch"),
            "{ev:?}"
        );
        assert!(c.usable(ProviderId::OpenRouter) && s.pending().is_none());
        let sent = t.sent_text().pop().expect("sent");
        assert!(sent.starts_with("POST /api/v1/auth/keys HTTP/1.1\r\nHost: openrouter.ai\r\n"));
        let body: serde_json::Value =
            serde_json::from_str(sent.rsplit("\r\n\r\n").next().expect("body")).expect("json");
        assert_eq!(body["code"], "c0de-1");
        let verifier = body["code_verifier"].as_str().expect("verifier");
        assert_eq!(oauth::base64url(&<sha2::Sha256 as sha2::Digest>::digest(verifier.as_bytes())), challenge);
        assert_eq!(e.redact("key sk-or-v1-0123456789abcdef verifier "), "key [redacted] verifier ");
        assert!(!e.redact(verifier).contains(verifier), "the verifier is a secret");
        let audit = std::fs::read_to_string(e.audit_path()).expect("audit");
        assert!(audit.contains("signed in to openrouter") && !audit.contains("sk-or-v1") && !audit.contains("c0de-1"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn google_code_and_refresh() {
        let dir = tmp("google");
        let t = MockTransport::new();
        let mut e = engine(&t, &dir);
        let mut c =
            Config::parse("provider = gemini\ngoogle_client_id = 1.apps.googleusercontent.com\ngoogle_project = proj")
                .expect("cfg");
        let mut s = SignIn::new();
        assert!(
            matches!(&SignIn::new().start(Login::GitHub, &mut e, &c, 0)[0], Event::Failed(m) if m.contains("github_client_id"))
        );
        let ev = s.start(Login::Gemini, &mut e, &c, 0);
        let Event::SignIn { url, .. } = &ev[0] else { panic!("{ev:?}") };
        let state = oauth::query_param(url, "state").expect("state");
        let ev = s.code("http://127.0.0.1:8085/?state=wrong&code=abc", &mut e, &mut c, 1);
        assert!(matches!(&ev[0], Event::Failed(m) if m.contains("state does not match")));
        assert_eq!(s.pending(), Some("gemini"), "a bad address keeps the sign-in open");
        t.push(json(200, r#"{"access_token":"ya29.first-token","expires_in":3600,"refresh_token":"1//refresh-token","token_type":"Bearer"}"#));
        let ev = s.code(&format!("http://127.0.0.1:8085/?state={state}&code=4%2F0Ab&scope=x"), &mut e, &mut c, 10);
        assert!(matches!(&ev[0], Event::Status(m) if m == "Signed in to Google"), "{ev:?}");
        assert!(matches!(&ev[1], Event::Ready { provider: ProviderId::Gemini, usable, .. } if usable & (1 << 2) != 0));
        let g = c.get(ProviderId::Gemini);
        assert!(g.bearer && g.project.as_deref() == Some("proj"));
        assert!(t.sent_text().pop().expect("sent").contains("code=4%2F0Ab&code_verifier="));
        s.refresh(&mut e, &mut c, 100).expect("not due");
        assert_eq!(t.sent_text().len(), 1, "no refresh while the token is fresh");
        t.push(json(200, r#"{"access_token":"ya29.second-token","expires_in":3600}"#));
        s.refresh(&mut e, &mut c, 3500).expect("refreshed");
        assert!(
            t.sent_text().pop().expect("sent").contains("grant_type=refresh_token&refresh_token=1%2F%2Frefresh-token")
        );
        assert_eq!(c.get(ProviderId::Gemini).key.as_ref().map(Secret::expose), Some("ya29.second-token"));
        assert_eq!(c.google_refresh.as_ref().map(Secret::expose), Some("1//refresh-token"), "kept when not rotated");
        assert_eq!(e.redact("ya29.first-token ya29.second-token 1//refresh-token"), "[redacted] [redacted] [redacted]");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn google_redirect_from_the_browser() {
        use crate::browser::BrowserLink;
        use sovereign_sdk::bus::{Reply, str_field};
        use std::sync::{Arc, Mutex};
        let dir = tmp("google-browser");
        let t = MockTransport::new();
        let mut e = engine(&t, &dir);
        // The browser: it opens pages, and holds one captured redirect.
        let captured: Arc<Mutex<Option<String>>> = Arc::default();
        let calls: Arc<Mutex<Vec<String>>> = Arc::default();
        let (cap, log) = (captured.clone(), calls.clone());
        e.set_browser(BrowserLink::Fake(Arc::new(move |name, fields, _| {
            log.lock().expect("lock").push(name.to_string());
            Ok(match name {
                sovereign_bridge::OPEN => Reply { result: 3, data: b"Sign in\nhttps://accounts.google.com/".to_vec() },
                sovereign_bridge::REDIRECT => {
                    let mut c = cap.lock().expect("lock");
                    match c.as_deref() {
                        Some(u) if sovereign_bridge::query_param(u, "state").as_deref() == str_field(&fields, 0) => {
                            Reply { result: 1, data: c.take().expect("url").into_bytes() }
                        }
                        _ => Reply { result: 0, data: vec![] },
                    }
                }
                _ => Reply { result: -22, data: vec![] },
            })
        })));
        let mut c = Config::parse("provider = gemini\ngoogle_client_id = 1.apps.googleusercontent.com").expect("cfg");
        let mut s = SignIn::new();
        let ev = s.start(Login::Gemini, &mut e, &c, 100);
        let Event::SignIn { url, .. } = &ev[0] else { panic!("{ev:?}") };
        let state = oauth::query_param(url, "state").expect("state");
        let page = s.take_page().expect("a page to open");
        assert_eq!(&page, url);
        assert!(s.take_page().is_none(), "once");
        assert!(matches!(SignIn::open_page(&mut e, &page), Some(Event::Status(m)) if m.contains("tab 3")));
        assert_eq!(s.wait(100), Some(1));
        assert!(s.poll(&mut e, &mut c, 101).is_empty(), "nothing captured yet");
        assert_eq!(s.wait(101), Some(1));
        // A redirect for another sign-in is not handed out.
        *captured.lock().expect("lock") = Some("http://127.0.0.1:8085/?state=other&code=x".into());
        assert!(s.poll(&mut e, &mut c, 102).is_empty());
        *captured.lock().expect("lock") = Some(format!("http://127.0.0.1:8085/?state={state}&code=4%2F0Ab"));
        t.push(json(200, r#"{"access_token":"ya29.browser-token","expires_in":3600,"token_type":"Bearer"}"#));
        let ev = s.poll(&mut e, &mut c, 103);
        assert!(matches!(&ev[0], Event::Status(m) if m == "Signed in to Google"), "{ev:?}");
        assert!(s.pending().is_none() && s.wait(104).is_none());
        assert_eq!(e.redact("ya29.browser-token"), "[redacted]");
        let audit = std::fs::read_to_string(e.audit_path()).expect("audit");
        assert!(audit.contains("Watcher: Sovereign Browser handed over the Google sign-in redirect"), "{audit}");
        assert!(audit.contains("sign-in page opened in Sovereign Browser, tab 3"));
        assert!(!audit.contains("4%2F0Ab") && !audit.contains(&state));
        let n = calls.lock().expect("lock").len();
        assert_eq!(n, 4, "one open, three redirect polls");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn github_device_flow() {
        let dir = tmp("gh");
        let t = MockTransport::new();
        let mut e = engine(&t, &dir);
        let mut c = Config::parse("github_client_id = Iv1.test").expect("cfg");
        let mut s = SignIn::new();
        t.push(json(200, r#"{"device_code":"dc-secret-123","user_code":"WDJB-MJHT","verification_uri":"https://github.com/login/device","expires_in":900,"interval":5}"#));
        let ev = s.start(Login::GitHub, &mut e, &c, 1000);
        assert!(
            matches!(&ev[0], Event::SignIn { code, url, .. } if code == "WDJB-MJHT" && url == "https://github.com/login/device")
        );
        assert_eq!(s.wait(1000), Some(5));
        assert!(matches!(&s.code("WDJB-MJHT", &mut e, &mut c, 1001)[0], Event::Failed(_)));
        assert_eq!(s.pending(), Some("github"));
        t.push(json(200, r#"{"error":"authorization_pending"}"#));
        assert!(s.poll(&mut e, &mut c, 1005).is_empty());
        t.push(json(200, r#"{"error":"slow_down","interval":10}"#));
        assert!(s.poll(&mut e, &mut c, 1010).is_empty());
        assert_eq!(s.wait(1010), Some(10));
        t.push(json(200, r#"{"access_token":"gho_device-token","token_type":"bearer","scope":"public_repo"}"#));
        let ev = s.poll(&mut e, &mut c, 1020);
        assert!(matches!(&ev[0], Event::Status(m) if m == "Signed in to GitHub"));
        assert!(matches!(&ev[1], Event::Accounts(a) if a[5].state == "signed in (token in RAM)"));
        assert!(s.pending().is_none() && s.wait(1020).is_none());
        assert!(t.sent_text().iter().skip(1).all(|r| r.contains("device_code=dc-secret-123")));
        assert_eq!(e.redact("dc-secret-123 gho_device-token"), "[redacted] [redacted]");
        assert_eq!(c.secrets().len(), 1);
        t.push(json(200, r#"{"device_code":"d2","user_code":"AAAA-BBBB","verification_uri":"https://github.com/login/device","interval":5}"#));
        s.start(Login::GitHub, &mut e, &c, 2000);
        assert!(matches!(&s.cancel(&mut e)[0], Event::Status(m) if m == "github sign-in cancelled"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
