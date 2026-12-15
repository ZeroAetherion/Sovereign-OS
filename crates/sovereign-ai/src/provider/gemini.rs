// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! Google's Gemini API (`models/{model}:streamGenerateContent?alt=sse`).
//!
//! Each event is a whole `GenerateContentResponse`; the model's parts
//! (thought signatures included) are kept and sent back unchanged. Tool
//! schemas go as `parameters` without `additionalProperties`, which the
//! API's schema subset does not take.

use serde_json::{Map, Value, json};

use super::{
    Decoder, Delta, Message, Part, Provider, ProviderError, ProviderId, Role, Settings, Stop, ToolCall, ToolSpec, Turn,
};
use crate::{http, sse};

/// API base.
pub const BASE: &str = "https://generativelanguage.googleapis.com";
/// Default model (change it with `gemini_model` in the keys file).
pub const DEFAULT_MODEL: &str = "gemini-4-carbon";

/// The Gemini provider.
#[derive(Debug)]
pub struct Gemini {
    s: Settings,
}

impl Gemini {
    /// With `settings`.
    pub fn new(s: Settings) -> Self {
        Self { s }
    }
}

fn strip_additional(v: &Value) -> Value {
    match v {
        Value::Object(m) => {
            let mut out = Map::new();
            for (k, x) in m {
                if k != "additionalProperties" {
                    out.insert(k.clone(), strip_additional(x));
                }
            }
            Value::Object(out)
        }
        Value::Array(a) => Value::Array(a.iter().map(strip_additional).collect()),
        other => other.clone(),
    }
}

fn content_json(m: &Message) -> Value {
    if m.role == Role::Assistant
        && let Some((ProviderId::Gemini, raw)) = &m.raw
    {
        return json!({"role": "model", "parts": raw});
    }
    let parts: Vec<Value> = m
        .parts
        .iter()
        .map(|p| match p {
            Part::Text(t) => json!({"text": t}),
            Part::Call(c) => json!({"functionCall": {"name": c.name, "args": c.input}}),
            Part::Result(r) => json!({"functionResponse": {
                "name": r.name,
                "id": r.id,
                "response": if r.is_error { json!({"error": r.content}) } else { json!({"result": r.content}) },
            }}),
        })
        .collect();
    json!({"role": if m.role == Role::User { "user" } else { "model" }, "parts": parts})
}

impl Provider for Gemini {
    fn id(&self) -> ProviderId {
        ProviderId::Gemini
    }

    fn model(&self) -> &str {
        &self.s.model
    }

    fn request(&self, system: &str, history: &[Message], tools: &[ToolSpec]) -> http::Request {
        let decls: Vec<Value> = tools
            .iter()
            .map(|t| json!({"name": t.name, "description": t.description, "parameters": strip_additional(&t.schema)}))
            .collect();
        let body = json!({
            "systemInstruction": {"parts": [{"text": system}]},
            "contents": history.iter().map(content_json).collect::<Vec<_>>(),
            "tools": [{"functionDeclarations": decls}],
        });
        let mut headers = Vec::new();
        match &self.s.key {
            Some(k) if self.s.bearer => {
                headers.push(("Authorization".to_string(), format!("Bearer {}", k.expose())));
                if let Some(p) = &self.s.project {
                    headers.push(("x-goog-user-project".to_string(), p.clone()));
                }
            }
            Some(k) => headers.push(("x-goog-api-key".to_string(), k.expose().to_string())),
            None => {}
        }
        let path = format!("/v1beta/models/{}:streamGenerateContent?alt=sse", self.s.model);
        http::Request { url: self.s.base.with_path(&path), headers, body: body.to_string() }
    }

    fn decoder(&self) -> Box<dyn Decoder> {
        Box::new(GeminiDecoder::default())
    }
}

/// Decoder of Gemini's event stream.
#[derive(Debug, Default)]
pub struct GeminiDecoder {
    raw: Vec<Value>,
    parts: Vec<Part>,
    finish: Option<String>,
    blocked: Option<String>,
    calls: usize,
}

impl Decoder for GeminiDecoder {
    fn event(&mut self, ev: &sse::Event) -> Result<Vec<Delta>, ProviderError> {
        if ev.data.is_empty() {
            return Ok(vec![]);
        }
        let v: Value = serde_json::from_str(&ev.data).map_err(|e| ProviderError::Decode(e.to_string()))?;
        if let Some(e) = v.get("error") {
            let m = e.get("message").and_then(Value::as_str).unwrap_or("unknown error");
            return Err(ProviderError::Stream(m.to_string()));
        }
        if let Some(r) = v.pointer("/promptFeedback/blockReason").and_then(Value::as_str) {
            self.blocked = Some(r.to_string());
        }
        let mut out = Vec::new();
        let Some(c) = v.pointer("/candidates/0") else { return Ok(out) };
        if let Some(parts) = c.pointer("/content/parts").and_then(Value::as_array) {
            for p in parts {
                self.raw.push(p.clone());
                let thought = p.get("thought").and_then(Value::as_bool).unwrap_or(false);
                if let Some(t) = p.get("text").and_then(Value::as_str)
                    && !thought
                {
                    out.push(Delta::Text(t.to_string()));
                    match self.parts.last_mut() {
                        Some(Part::Text(prev)) => prev.push_str(t),
                        _ => self.parts.push(Part::Text(t.to_string())),
                    }
                }
                if let Some(f) = p.get("functionCall") {
                    self.calls += 1;
                    let id = f
                        .get("id")
                        .and_then(Value::as_str)
                        .map_or_else(|| format!("call_{}", self.calls), str::to_string);
                    let name = f.get("name").and_then(Value::as_str).unwrap_or("").to_string();
                    let (input, invalid) = match f.get("args") {
                        None | Some(Value::Null) => (json!({}), None),
                        Some(a @ Value::Object(_)) => (a.clone(), None),
                        Some(other) => (json!({}), Some(other.to_string())),
                    };
                    self.parts.push(Part::Call(ToolCall { id, name, input, invalid }));
                }
            }
        }
        if let Some(f) = c.get("finishReason").and_then(Value::as_str) {
            self.finish = Some(f.to_string());
        }
        Ok(out)
    }

    fn done(&self) -> bool {
        self.finish.is_some() || self.blocked.is_some()
    }

    fn finish(self: Box<Self>) -> Result<Turn, ProviderError> {
        let has_calls = self.parts.iter().any(|p| matches!(p, Part::Call(_)));
        let stop = if let Some(b) = self.blocked {
            Stop::Refusal(b)
        } else {
            match self.finish.as_deref() {
                Some("MAX_TOKENS") => Stop::MaxTokens,
                Some("SAFETY" | "PROHIBITED_CONTENT" | "BLOCKLIST" | "SPII" | "RECITATION") => {
                    Stop::Refusal(self.finish.unwrap_or_default())
                }
                _ if has_calls => Stop::ToolUse,
                Some("STOP") | None => Stop::EndTurn,
                Some(other) => Stop::Other(other.to_string()),
            }
        };
        Ok(Turn {
            message: Message {
                role: Role::Assistant,
                parts: self.parts,
                raw: Some((ProviderId::Gemini, Value::Array(self.raw))),
            },
            stop,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::secret::Secret;

    #[test]
    fn request_and_stream() {
        let mut s = Settings::default_for(ProviderId::Gemini);
        s.key = Some(Secret::new("AIza-test-key-123456"));
        s.model = "gemini-test".into();
        let tools = [ToolSpec {
            name: "read_file",
            description: "d",
            schema: json!({"type":"object","properties":{"path":{"type":"string"}},"required":["path"],"additionalProperties":false}),
        }];
        let r = Gemini::new(s.clone()).request("sys", &[Message::user("hi")], &tools);
        assert_eq!(r.url.path, "/v1beta/models/gemini-test:streamGenerateContent?alt=sse");
        assert!(r.headers.contains(&("x-goog-api-key".into(), "AIza-test-key-123456".into())));
        let oauth = Settings { bearer: true, project: Some("my-proj".into()), key: Some(Secret::new("ya29.tok")), ..s };
        let o = Gemini::new(oauth).request("sys", &[Message::user("hi")], &tools);
        assert_eq!(
            o.headers,
            [("Authorization".into(), "Bearer ya29.tok".into()), ("x-goog-user-project".into(), "my-proj".into())],
            "an OAuth token is a bearer token, never an API key header"
        );
        let body: Value = serde_json::from_str(&r.body).expect("json");
        assert!(body["tools"][0]["functionDeclarations"][0]["parameters"].get("additionalProperties").is_none());
        assert_eq!(body["contents"][0]["parts"][0]["text"], "hi");

        let mut d: Box<dyn Decoder> = Box::new(GeminiDecoder::default());
        let mut text = String::new();
        for data in [
            r#"{"candidates":[{"content":{"role":"model","parts":[{"text":"thinking...","thought":true},{"text":"Reading "}]}}]}"#,
            r#"{"candidates":[{"content":{"role":"model","parts":[{"text":"it.","thoughtSignature":"abc"},{"functionCall":{"name":"read_file","args":{"path":"/etc/os-release"}}}]},"finishReason":"STOP"}]}"#,
        ] {
            for Delta::Text(t) in d.event(&sse::Event { event: String::new(), data: data.into() }).expect("event") {
                text.push_str(&t);
            }
        }
        let turn = d.finish().expect("turn");
        assert_eq!(text, "Reading it.");
        assert_eq!(turn.stop, Stop::ToolUse);
        assert_eq!(turn.message.calls()[0].input, json!({"path": "/etc/os-release"}));
        let (_, raw) = turn.message.raw.expect("raw");
        assert_eq!(raw[2]["thoughtSignature"], "abc", "signatures go back unchanged");
    }
}
