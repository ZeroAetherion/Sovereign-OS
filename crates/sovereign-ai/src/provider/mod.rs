// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! Model providers: one conversation model, four wire formats.
//!
//! * [`claude`]: Anthropic's Messages API;
//! * [`gemini`]: Google's Gemini API (`streamGenerateContent`);
//! * [`openai`]: OpenAI-compatible chat completions, for xAI and for a
//!   local model server on the LAN (Ollama, llama.cpp).
//!
//! A provider turns the conversation into an HTTP request and decodes the
//! streamed answer (server-sent events) into text deltas, tool calls and
//! a stop reason. An assistant message keeps the provider's own content
//! (`raw`) so it can go back unchanged (Claude's thinking blocks, Gemini's
//! thought signatures) when the conversation continues with that provider.

pub mod claude;
pub mod gemini;
pub mod openai;

use std::fmt;

use serde_json::Value;

use crate::http;
use crate::secret::Secret;
use crate::sse;

/// Which provider.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProviderId {
    /// Anthropic Claude.
    Claude,
    /// Google Gemini.
    Gemini,
    /// xAI Grok (OpenAI-compatible).
    Xai,
    /// An OpenAI-compatible server on the LAN.
    Local,
    /// OpenRouter (OpenAI-compatible; a key, or one bought with its PKCE
    /// sign-in).
    OpenRouter,
}

impl ProviderId {
    /// Every provider.
    pub const ALL: [Self; 5] = [Self::Claude, Self::Gemini, Self::Xai, Self::Local, Self::OpenRouter];

    /// Its name in configuration and logs.
    pub fn name(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Gemini => "gemini",
            Self::Xai => "xai",
            Self::Local => "local",
            Self::OpenRouter => "openrouter",
        }
    }

    /// By name.
    pub fn from_name(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.name() == s)
    }

    /// Its code on the compositor socket.
    pub fn code(self) -> u8 {
        match self {
            Self::Claude => 1,
            Self::Gemini => 2,
            Self::Xai => 3,
            Self::Local => 4,
            Self::OpenRouter => 5,
        }
    }

    /// By code.
    pub fn from_code(c: u8) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.code() == c)
    }
}

impl fmt::Display for ProviderId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// Who said it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// The person (and tool results, which answer the model).
    User,
    /// The model.
    Assistant,
}

/// A tool call the model made.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolCall {
    /// The provider's id for it (answered by the result).
    pub id: String,
    /// Tool name.
    pub name: String,
    /// Arguments (a JSON object).
    pub input: Value,
    /// The arguments' text when they were not valid JSON.
    pub invalid: Option<String>,
}

/// A tool's answer.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolResult {
    /// The call it answers.
    pub id: String,
    /// The tool's name.
    pub name: String,
    /// What it returned (or why it failed).
    pub content: String,
    /// Whether it failed (or was refused).
    pub is_error: bool,
}

/// Part of a message.
#[derive(Debug, Clone, PartialEq)]
pub enum Part {
    /// Text.
    Text(String),
    /// A tool call (assistant).
    Call(ToolCall),
    /// A tool result (user).
    Result(ToolResult),
}

/// One message of a conversation.
#[derive(Debug, Clone, PartialEq)]
pub struct Message {
    /// Who.
    pub role: Role,
    /// What.
    pub parts: Vec<Part>,
    /// The provider's own form of an assistant message, sent back as is
    /// to the same provider.
    pub raw: Option<(ProviderId, Value)>,
}

impl Message {
    /// A user's text.
    pub fn user(text: &str) -> Self {
        Self { role: Role::User, parts: vec![Part::Text(text.into())], raw: None }
    }

    /// The text parts, joined.
    pub fn text(&self) -> String {
        self.parts
            .iter()
            .filter_map(|p| match p {
                Part::Text(t) => Some(t.as_str()),
                _ => None,
            })
            .collect()
    }

    /// The tool calls.
    pub fn calls(&self) -> Vec<ToolCall> {
        self.parts
            .iter()
            .filter_map(|p| match p {
                Part::Call(c) => Some(c.clone()),
                _ => None,
            })
            .collect()
    }
}

/// A tool as models see it.
#[derive(Debug, Clone)]
pub struct ToolSpec {
    /// Name.
    pub name: &'static str,
    /// What it does and when to use it.
    pub description: &'static str,
    /// JSON Schema of its arguments (an object; every property required,
    /// no others).
    pub schema: Value,
}

/// Why the model stopped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stop {
    /// It finished its answer.
    EndTurn,
    /// It wants tool results.
    ToolUse,
    /// The answer was cut off at the token limit.
    MaxTokens,
    /// The provider declined (safety); detail if given.
    Refusal(String),
    /// Anything else the provider reported.
    Other(String),
}

/// A streamed piece of the answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Delta {
    /// Answer text.
    Text(String),
}

/// A model's whole turn.
#[derive(Debug, Clone)]
pub struct Turn {
    /// The assistant message.
    pub message: Message,
    /// Why it stopped.
    pub stop: Stop,
}

/// A provider failure (redacted before anyone sees it).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProviderError {
    /// The provider answered with an HTTP error.
    Http {
        /// Status code.
        status: u16,
        /// The provider's message.
        message: String,
    },
    /// The provider reported an error in the stream.
    Stream(String),
    /// The answer did not decode.
    Decode(String),
}

impl fmt::Display for ProviderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Http { status, message } => write!(f, "HTTP {status}: {message}"),
            Self::Stream(m) => write!(f, "stream error: {m}"),
            Self::Decode(m) => write!(f, "bad answer: {m}"),
        }
    }
}

/// Decodes one streamed answer.
pub trait Decoder: Send {
    /// One server-sent event; the text it adds.
    fn event(&mut self, ev: &sse::Event) -> Result<Vec<Delta>, ProviderError>;
    /// Whether the stream said it is complete.
    fn done(&self) -> bool;
    /// The whole turn.
    fn finish(self: Box<Self>) -> Result<Turn, ProviderError>;
}

/// A configured provider.
pub trait Provider: Send {
    /// Which.
    fn id(&self) -> ProviderId;
    /// The model it asks.
    fn model(&self) -> &str;
    /// The request for the next turn of `history`.
    fn request(&self, system: &str, history: &[Message], tools: &[ToolSpec]) -> http::Request;
    /// A decoder for the answer.
    fn decoder(&self) -> Box<dyn Decoder>;
    /// The error message in an HTTP error body.
    fn error_message(&self, body: &[u8]) -> String {
        error_message(body)
    }
}

/// `error.message` (or `message`) of a JSON error body, else the start of
/// the body.
pub fn error_message(body: &[u8]) -> String {
    if let Ok(v) = serde_json::from_slice::<Value>(body) {
        let e = if v.is_array() { v.get(0).cloned().unwrap_or(Value::Null) } else { v };
        for path in [&["error", "message"][..], &["message"], &["error"]] {
            let mut cur = &e;
            for k in path {
                cur = match cur.get(*k) {
                    Some(c) => c,
                    None => break,
                };
            }
            if let Some(s) = cur.as_str() {
                return s.chars().take(500).collect();
            }
        }
    }
    String::from_utf8_lossy(&body[..body.len().min(300)]).into_owned()
}

/// Settings of one provider.
#[derive(Debug, Clone)]
pub struct Settings {
    /// Which.
    pub id: ProviderId,
    /// API key (optional for a local server).
    pub key: Option<Secret>,
    /// Model.
    pub model: String,
    /// Base URL.
    pub base: http::Url,
    /// `key` is an OAuth access token (sent as `Authorization: Bearer`).
    pub bearer: bool,
    /// The Google Cloud project billed for OAuth calls
    /// (`x-goog-user-project`), if set.
    pub project: Option<String>,
}

impl Settings {
    /// The built-in defaults (no key).
    pub fn default_for(id: ProviderId) -> Self {
        let (model, base) = match id {
            ProviderId::Claude => (claude::DEFAULT_MODEL, claude::BASE),
            ProviderId::Gemini => (gemini::DEFAULT_MODEL, gemini::BASE),
            ProviderId::Xai => (openai::XAI_DEFAULT_MODEL, openai::XAI_BASE),
            ProviderId::Local => ("", "http://127.0.0.1:11434/v1"),
            ProviderId::OpenRouter => (openai::OPENROUTER_DEFAULT_MODEL, openai::OPENROUTER_BASE),
        };
        #[allow(clippy::expect_used)]
        let base = http::Url::parse(base).expect("built-in URL");
        Self { id, key: None, model: model.into(), base, bearer: false, project: None }
    }

    /// The provider these settings describe.
    pub fn build(&self) -> Box<dyn Provider> {
        match self.id {
            ProviderId::Claude => Box::new(claude::Claude::new(self.clone())),
            ProviderId::Gemini => Box::new(gemini::Gemini::new(self.clone())),
            ProviderId::Xai | ProviderId::Local | ProviderId::OpenRouter => Box::new(openai::OpenAi::new(self.clone())),
        }
    }
}

/// A tool call's arguments, strictly: a JSON object, or the text kept as
/// invalid.
pub(crate) fn parse_input(text: &str) -> (Value, Option<String>) {
    if text.trim().is_empty() {
        return (Value::Object(Default::default()), None);
    }
    match serde_json::from_str::<Value>(text) {
        Ok(v @ Value::Object(_)) => (v, None),
        _ => (Value::Object(Default::default()), Some(text.chars().take(2000).collect())),
    }
}
