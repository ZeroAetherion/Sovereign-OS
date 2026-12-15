// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! Provider configuration: built-in defaults, the optional keys file
//! (`cargo xtask usb-image --secrets FILE` puts it at
//! `/etc/sovereign-ai/keys`), and keys typed into the Quick Box.
//!
//! The file holds `name = value` lines (`#` comments):
//!
//! ```text
//! provider = claude            # which one answers (default: claude)
//! claude = sk-ant-...          # API keys
//! gemini = AIza...
//! xai = xai-...
//! openrouter = sk-or-...       # or sign in: /login openrouter
//! local_url = http://192.168.1.20:11434/v1
//! local_key = ...              # optional
//! local_model = llama3.1
//! claude_model = claude-opus-5-5
//! gemini_model = ...
//! xai_model = ...
//! openrouter_model = openrouter/auto
//! google_client_id = ...       # a Google desktop OAuth client: /login gemini
//! google_client_secret = ...
//! google_project = ...         # billed for OAuth calls (x-goog-user-project)
//! github_client_id = ...       # a GitHub OAuth app with the device flow on
//! github = gho_...             # or sign in: /login github
//! ```
//!
//! Every key, token and client secret is a [`Secret`].
//!
//! Errors name the line and the setting, never a value.

use std::net::Ipv4Addr;

use crate::http::Url;
use crate::provider::{ProviderId, Settings};
use crate::secret::Secret;

/// Where the keys file is on the image.
pub const KEYS_FILE: &str = "/etc/sovereign-ai/keys";

/// Every provider's settings and the one in use.
#[derive(Debug, Clone)]
pub struct Config {
    /// Per provider.
    pub providers: Vec<Settings>,
    /// The provider that answers.
    pub current: ProviderId,
    /// Google OAuth client (for `/login gemini`).
    pub google_client_id: Option<String>,
    /// Its secret.
    pub google_client_secret: Option<Secret>,
    /// The project billed for Gemini OAuth calls.
    pub google_project: Option<String>,
    /// Google's refresh token after `/login gemini`.
    pub google_refresh: Option<Secret>,
    /// GitHub OAuth app (for `/login github`).
    pub github_client_id: Option<String>,
    /// GitHub token (the device flow's, or from the keys file).
    pub github: Option<Secret>,
}

/// How a provider or account is connected, for the workspace's Accounts
/// view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Account {
    /// `claude`, ..., `github`.
    pub name: String,
    /// One line: how it is connected (never a value).
    pub state: String,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            providers: ProviderId::ALL.iter().map(|p| Settings::default_for(*p)).collect(),
            current: ProviderId::Claude,
            google_client_id: None,
            google_client_secret: None,
            google_project: None,
            google_refresh: None,
            github_client_id: None,
            github: None,
        }
    }
}

/// Whether plain HTTP to `url` is acceptable: only to a private LAN
/// address (keys and prompts never cross the internet unencrypted).
pub fn check_local_url(url: &Url) -> Result<(), String> {
    if url.tls {
        return Ok(());
    }
    match url.host.parse::<Ipv4Addr>() {
        Ok(ip) if ip.is_private() => Ok(()),
        _ => Err("a local model server over plain http must be at a private LAN address (10.x, 172.16-31.x, 192.168.x); use https otherwise".into()),
    }
}

/// A model name: 1..=128 visible ASCII characters.
pub fn check_model(m: &str) -> Result<(), String> {
    if m.is_empty() || m.len() > 128 || !m.bytes().all(|b| b.is_ascii_graphic()) {
        return Err("not a model name".into());
    }
    Ok(())
}

impl Config {
    /// A provider's settings.
    pub fn get(&self, id: ProviderId) -> &Settings {
        // Always present: `default` and `parse` fill every provider.
        self.providers.iter().find(|s| s.id == id).unwrap_or(&self.providers[0])
    }

    fn get_mut(&mut self, id: ProviderId) -> &mut Settings {
        let i = self.providers.iter().position(|s| s.id == id).unwrap_or(0);
        &mut self.providers[i]
    }

    /// Whether `id` can be asked: a key (cloud) or a URL and model (local).
    pub fn usable(&self, id: ProviderId) -> bool {
        let s = self.get(id);
        match id {
            ProviderId::Local => !s.model.is_empty() && s.base.host != "127.0.0.1",
            _ => s.key.as_ref().is_some_and(|k| !k.is_empty()),
        }
    }

    /// Set a key (typed into the Quick Box).
    pub fn set_key(&mut self, id: ProviderId, key: Secret) {
        let s = self.get_mut(id);
        s.key = Some(key);
        s.bearer = false;
    }

    /// Use an OAuth access token for `id` (Gemini after `/login gemini`).
    pub fn set_token(&mut self, id: ProviderId, access: Secret) {
        let project = self.google_project.clone();
        let s = self.get_mut(id);
        s.key = Some(access);
        s.bearer = true;
        s.project = if id == ProviderId::Gemini { project } else { None };
    }

    /// How each provider and GitHub is connected.
    pub fn accounts(&self) -> Vec<Account> {
        let mut out: Vec<Account> = ProviderId::ALL
            .iter()
            .map(|&id| {
                let s = self.get(id);
                let state = match id {
                    ProviderId::Local if self.usable(id) => format!("{} at {}", s.model, s.base),
                    ProviderId::Local => "no server: /local URL MODEL".into(),
                    _ if !self.usable(id) => match id {
                        ProviderId::OpenRouter => "not connected: /login openrouter or /key".into(),
                        ProviderId::Gemini if self.google_client_id.is_some() => {
                            "not connected: /login gemini or /key".into()
                        }
                        _ => format!("not connected: /connect {id} or /key"),
                    },
                    _ if s.bearer => format!("signed in (OAuth, RAM), {}", s.model),
                    _ => format!("API key (RAM), {}", s.model),
                };
                let state = if id == self.current { format!("{state}  [in use]") } else { state };
                Account { name: id.name().into(), state }
            })
            .collect();
        let github = match (&self.github, &self.github_client_id) {
            (Some(_), _) => "signed in (token in RAM)",
            (None, Some(_)) => "not connected: /login github",
            (None, None) => "not connected: set github_client_id",
        };
        out.push(Account { name: "github".into(), state: github.into() });
        out
    }

    /// Use the model server at `url` (checked like `local_url`) with
    /// `model` (typed into the Quick Box).
    pub fn set_local(&mut self, url: &str, model: &str) -> Result<(), String> {
        let url = Url::parse(url).map_err(|e| format!("local_url: {e}"))?;
        check_local_url(&url)?;
        check_model(model)?;
        let s = self.get_mut(ProviderId::Local);
        s.base = url;
        s.model = model.to_string();
        Ok(())
    }

    /// Every configured secret.
    pub fn secrets(&self) -> Vec<Secret> {
        let mut v: Vec<Secret> = self.providers.iter().filter_map(|s| s.key.clone()).collect();
        v.extend([&self.google_client_secret, &self.google_refresh, &self.github].into_iter().flatten().cloned());
        v
    }

    /// Parse a keys file.
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut c = Self::default();
        for (n, line) in text.lines().enumerate() {
            let line = line.split_once('#').map_or(line, |(a, _)| a).trim();
            if line.is_empty() {
                continue;
            }
            let at = n + 1;
            let (k, v) = line.split_once('=').ok_or_else(|| format!("line {at}: expected `name = value`"))?;
            let (k, v) = (k.trim(), v.trim());
            if v.is_empty() {
                return Err(format!("line {at}: `{k}` has no value"));
            }
            match k {
                "provider" => {
                    c.current = ProviderId::from_name(v).ok_or_else(|| format!("line {at}: unknown provider"))?
                }
                "claude" | "gemini" | "xai" | "openrouter" | "local_key" => {
                    let id = ProviderId::from_name(k.trim_end_matches("_key")).unwrap_or(ProviderId::Local);
                    c.set_key(id, Secret::new(v));
                }
                "local_url" => {
                    let url = Url::parse(v).map_err(|e| format!("line {at}: local_url: {e}"))?;
                    check_local_url(&url).map_err(|e| format!("line {at}: {e}"))?;
                    c.get_mut(ProviderId::Local).base = url;
                }
                "google_client_id" | "github_client_id" | "google_project" => {
                    if v.len() > 256 || !v.bytes().all(|b| b.is_ascii_graphic()) {
                        return Err(format!("line {at}: `{k}` is not an identifier"));
                    }
                    let slot = match k {
                        "google_client_id" => &mut c.google_client_id,
                        "github_client_id" => &mut c.github_client_id,
                        _ => &mut c.google_project,
                    };
                    *slot = Some(v.to_string());
                }
                "google_client_secret" => c.google_client_secret = Some(Secret::new(v)),
                "github" => c.github = Some(Secret::new(v)),
                "claude_model" | "gemini_model" | "xai_model" | "openrouter_model" | "local_model" => {
                    check_model(v).map_err(|_| format!("line {at}: `{k}` is not a model name"))?;
                    let id = ProviderId::from_name(k.trim_end_matches("_model")).unwrap_or(ProviderId::Local);
                    c.get_mut(id).model = v.to_string();
                }
                _ => return Err(format!("line {at}: unknown setting `{}`", k.chars().take(32).collect::<String>())),
            }
        }
        Ok(c)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_file() {
        let c = Config::parse(
            "# keys\nprovider = gemini\nclaude = sk-ant-AAAAAAAA # inline comment\ngemini=AIzaBBBBBBBB\nlocal_url = http://192.168.1.20:11434/v1\nlocal_model = llama3.1\n",
        )
        .expect("parse");
        assert_eq!(c.current, ProviderId::Gemini);
        assert_eq!(c.get(ProviderId::Claude).key.as_ref().map(|k| k.expose()), Some("sk-ant-AAAAAAAA"));
        assert!(c.usable(ProviderId::Claude) && c.usable(ProviderId::Gemini) && c.usable(ProviderId::Local));
        assert!(!c.usable(ProviderId::Xai));
        assert_eq!(c.get(ProviderId::Claude).model, "claude-opus-5-5");
        assert_eq!(c.secrets().len(), 2);
        let a = c.accounts();
        assert_eq!(a.len(), 6);
        assert_eq!(a[1], Account { name: "gemini".into(), state: "API key (RAM), gemini-4-carbon  [in use]".into() });
        assert_eq!(a[2].state, "not connected: /connect xai or /key");
        assert_eq!(a[4].state, "not connected: /login openrouter or /key");
        assert_eq!(a[5].state, "not connected: set github_client_id");

        let c = Config::parse(
            "openrouter = sk-or-v1-CCCCCCCC
openrouter_model = anthropic/claude-opus-5.5
google_client_id = 1.apps.googleusercontent.com
google_client_secret = GOCSPX-DDDDDDDD
google_project = p1
github_client_id = Iv1.EEEE
github = gho_FFFFFFFF
",
        )
        .expect("oauth settings");
        assert!(c.usable(ProviderId::OpenRouter));
        assert_eq!(c.get(ProviderId::OpenRouter).model, "anthropic/claude-opus-5.5");
        assert_eq!(c.secrets().len(), 3, "key, client secret, GitHub token");
        assert_eq!(c.accounts()[5].state, "signed in (token in RAM)");
        let mut c = c;
        c.set_token(ProviderId::Gemini, Secret::new("ya29.x"));
        let g = c.get(ProviderId::Gemini);
        assert!(g.bearer && g.project.as_deref() == Some("p1") && c.usable(ProviderId::Gemini));
        assert!(c.accounts()[1].state.starts_with("signed in (OAuth, RAM)"));
        c.set_key(ProviderId::Gemini, Secret::new("AIzaZZ"));
        assert!(!c.get(ProviderId::Gemini).bearer, "a typed key replaces the token");
        assert!(Config::parse("github_client_id = two words").is_err());

        for (text, want) in [
            ("claude sk-ant-X", "line 1: expected"),
            ("\nopenai = sk-123", "line 2: unknown setting `openai`"),
            ("local_url = http://203.0.113.5/v1", "private LAN"),
            ("provider = bard", "unknown provider"),
            ("claude =", "no value"),
        ] {
            let e = Config::parse(text).expect_err(text);
            assert!(e.contains(want), "{e}");
            assert!(!e.contains("sk-"), "errors never echo values: {e}");
        }
        assert!(Config::parse("local_url = https://models.example.com/v1").is_ok(), "https anywhere");

        let mut c = Config::default();
        assert!(!c.usable(ProviderId::Local));
        c.set_local("http://10.0.2.102:8080/v1", "smoke-model").expect("private LAN");
        assert!(c.usable(ProviderId::Local));
        assert_eq!(c.get(ProviderId::Local).model, "smoke-model");
        assert!(c.set_local("http://8.8.8.8/v1", "m").is_err(), "plain http to the internet");
        assert!(c.set_local("http://10.0.0.1/v1", "two words").is_err(), "model name");
    }
}
