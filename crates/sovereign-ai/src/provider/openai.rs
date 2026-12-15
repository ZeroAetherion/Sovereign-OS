// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! OpenAI-compatible chat completions (`POST {base}/chat/completions`,
//! streamed): xAI, OpenRouter, and a model server on the LAN (Ollama,
//! llama.cpp).

use serde_json::{Value, json};

use super::{
    Decoder, Delta, Message, Part, Provider, ProviderError, ProviderId, Role, Settings, Stop, ToolCall, ToolSpec, Turn,
    parse_input,
};
use crate::{http, sse};

/// xAI's API base.
pub const XAI_BASE: &str = "https://api.x.ai/v1";
/// xAI's default model (change it with `xai_model` in the keys file).
pub const XAI_DEFAULT_MODEL: &str = "grok-4.7";
/// OpenRouter's API base.
pub const OPENROUTER_BASE: &str = "https://openrouter.ai/api/v1";
/// OpenRouter's default model: its router, which picks a model per request
/// (change it with `openrouter_model` in the keys file).
pub const OPENROUTER_DEFAULT_MODEL: &str = "openrouter/auto";

/// An OpenAI-compatible provider.
#[derive(Debug)]
pub struct OpenAi {
    s: Settings,
}

impl OpenAi {
    /// With `settings`.
    pub fn new(s: Settings) -> Self {
        Self { s }
    }
}

fn messages_json(system: &str, history: &[Message]) -> Vec<Value> {
    let mut out = vec![json!({"role": "system", "content": system})];
    for m in history {
        match m.role {
            Role::Assistant => {
                let calls: Vec<Value> = m
                    .calls()
                    .iter()
                    .map(|c| json!({"id": c.id, "type": "function", "function": {"name": c.name, "arguments": c.input.to_string()}}))
                    .collect();
                let text = m.text();
                let mut msg = json!({"role": "assistant", "content": if text.is_empty() { Value::Null } else { Value::String(text) }});
                if !calls.is_empty() {
                    msg["tool_calls"] = Value::Array(calls);
                }
                out.push(msg);
            }
            Role::User => {
                for p in &m.parts {
                    match p {
                        Part::Text(t) => out.push(json!({"role": "user", "content": t})),
                        Part::Result(r) => {
                            out.push(json!({"role": "tool", "tool_call_id": r.id, "content": r.content}))
                        }
                        Part::Call(_) => {}
                    }
                }
            }
        }
    }
    out
}

impl Provider for OpenAi {
    fn id(&self) -> ProviderId {
        self.s.id
    }

    fn model(&self) -> &str {
        &self.s.model
    }

    fn request(&self, system: &str, history: &[Message], tools: &[ToolSpec]) -> http::Request {
        let tools: Vec<Value> = tools
            .iter()
            .map(|t| json!({"type": "function", "function": {"name": t.name, "description": t.description, "parameters": t.schema}}))
            .collect();
        let body = json!({
            "model": self.s.model,
            "stream": true,
            "messages": messages_json(system, history),
            "tools": tools,
        });
        let mut headers = Vec::new();
        if let Some(k) = self.s.key.as_ref().filter(|k| !k.is_empty()) {
            headers.push(("Authorization".to_string(), format!("Bearer {}", k.expose())));
        }
        let base = self.s.base.path.trim_end_matches('/');
        http::Request {
            url: self.s.base.with_path(&format!("{base}/chat/completions")),
            headers,
            body: body.to_string(),
        }
    }

    fn decoder(&self) -> Box<dyn Decoder> {
        Box::new(OpenAiDecoder::default())
    }
}

#[derive(Debug, Default)]
struct PartialCall {
    id: String,
    name: String,
    args: String,
}

/// Decoder of chat-completion chunks.
#[derive(Debug, Default)]
pub struct OpenAiDecoder {
    text: String,
    calls: Vec<PartialCall>,
    finish: Option<String>,
    done: bool,
}

impl Decoder for OpenAiDecoder {
    fn event(&mut self, ev: &sse::Event) -> Result<Vec<Delta>, ProviderError> {
        if ev.data == "[DONE]" {
            self.done = true;
            return Ok(vec![]);
        }
        if ev.data.is_empty() {
            return Ok(vec![]);
        }
        let v: Value = serde_json::from_str(&ev.data).map_err(|e| ProviderError::Decode(e.to_string()))?;
        if let Some(e) = v.get("error") {
            let m = e.get("message").and_then(Value::as_str).unwrap_or("unknown error");
            return Err(ProviderError::Stream(m.to_string()));
        }
        let mut out = Vec::new();
        let Some(c) = v.pointer("/choices/0") else { return Ok(out) };
        if let Some(d) = c.get("delta") {
            if let Some(t) = d.get("content").and_then(Value::as_str)
                && !t.is_empty()
            {
                self.text.push_str(t);
                out.push(Delta::Text(t.to_string()));
            }
            for tc in d.get("tool_calls").and_then(Value::as_array).into_iter().flatten() {
                let i = tc.get("index").and_then(Value::as_u64).unwrap_or(self.calls.len() as u64) as usize;
                if i > 64 {
                    return Err(ProviderError::Decode("tool call index too large".into()));
                }
                if self.calls.len() <= i {
                    self.calls.resize_with(i + 1, PartialCall::default);
                }
                let p = &mut self.calls[i];
                if let Some(id) = tc.get("id").and_then(Value::as_str) {
                    p.id = id.to_string();
                }
                if let Some(n) = tc.pointer("/function/name").and_then(Value::as_str) {
                    p.name.push_str(n);
                }
                if let Some(a) = tc.pointer("/function/arguments").and_then(Value::as_str) {
                    p.args.push_str(a);
                }
            }
        }
        if let Some(f) = c.get("finish_reason").and_then(Value::as_str) {
            self.finish = Some(f.to_string());
        }
        Ok(out)
    }

    fn done(&self) -> bool {
        self.done
    }

    fn finish(self: Box<Self>) -> Result<Turn, ProviderError> {
        let mut parts = Vec::new();
        if !self.text.is_empty() {
            parts.push(Part::Text(self.text));
        }
        for (i, c) in self.calls.into_iter().enumerate() {
            let (input, invalid) = parse_input(&c.args);
            let id = if c.id.is_empty() { format!("call_{i}") } else { c.id };
            parts.push(Part::Call(ToolCall { id, name: c.name, input, invalid }));
        }
        let has_calls = parts.iter().any(|p| matches!(p, Part::Call(_)));
        let stop = match self.finish.as_deref() {
            Some("length") => Stop::MaxTokens,
            Some("content_filter") => Stop::Refusal("content filter".into()),
            _ if has_calls => Stop::ToolUse,
            Some("stop") | None => Stop::EndTurn,
            Some(other) => Stop::Other(other.to_string()),
        };
        Ok(Turn { message: Message { role: Role::Assistant, parts, raw: None }, stop })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::ToolResult;
    use crate::secret::Secret;

    #[test]
    fn request_and_stream() {
        let mut s = Settings::default_for(ProviderId::Xai);
        s.key = Some(Secret::new("xai-test-key-123456"));
        let p = OpenAi::new(s);
        let history = [
            Message::user("hi"),
            Message {
                role: Role::Assistant,
                parts: vec![Part::Call(ToolCall {
                    id: "c1".into(),
                    name: "system_info".into(),
                    input: json!({}),
                    invalid: None,
                })],
                raw: None,
            },
            Message {
                role: Role::User,
                parts: vec![Part::Result(ToolResult {
                    id: "c1".into(),
                    name: "system_info".into(),
                    content: "ok".into(),
                    is_error: false,
                })],
                raw: None,
            },
        ];
        let r = p.request("sys", &history, &[]);
        assert_eq!(r.url.to_string(), "https://api.x.ai/v1/chat/completions");
        assert!(r.headers.contains(&("Authorization".into(), "Bearer xai-test-key-123456".into())));
        let body: Value = serde_json::from_str(&r.body).expect("json");
        assert_eq!(body["messages"][0]["role"], "system");
        assert_eq!(body["messages"][2]["tool_calls"][0]["function"]["arguments"], "{}");
        assert_eq!(body["messages"][3], json!({"role":"tool","tool_call_id":"c1","content":"ok"}));

        let local = Settings {
            id: ProviderId::Local,
            key: None,
            model: "llama3".into(),
            base: http::Url::parse("http://192.168.1.20:11434/v1/").expect("url"),
            bearer: false,
            project: None,
        };
        let r = OpenAi::new(local).request("s", &[Message::user("x")], &[]);
        assert_eq!(r.url.to_string(), "http://192.168.1.20:11434/v1/chat/completions");
        assert!(r.headers.is_empty(), "no key, no Authorization");

        let mut or = Settings::default_for(ProviderId::OpenRouter);
        or.key = Some(crate::secret::Secret::new("sk-or-v1-test"));
        let r = OpenAi::new(or).request("s", &[Message::user("x")], &[]);
        assert_eq!(r.url.to_string(), "https://openrouter.ai/api/v1/chat/completions");
        assert!(r.headers.contains(&("Authorization".into(), "Bearer sk-or-v1-test".into())));
        assert_eq!(serde_json::from_str::<Value>(&r.body).expect("json")["model"], "openrouter/auto");

        let mut d: Box<dyn Decoder> = Box::new(OpenAiDecoder::default());
        for data in [
            r#"{"choices":[{"index":0,"delta":{"role":"assistant","content":"On it."}}]}"#,
            r#"{"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"call_a","type":"function","function":{"name":"read_file","arguments":"{\"pa"}}]}}]}"#,
            r#"{"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"function":{"arguments":"th\":\"/etc/hostname\"}"}}]},"finish_reason":"tool_calls"}]}"#,
            "[DONE]",
        ] {
            d.event(&sse::Event { event: String::new(), data: data.into() }).expect("event");
        }
        assert!(d.done());
        let turn = d.finish().expect("turn");
        assert_eq!(turn.stop, Stop::ToolUse);
        assert_eq!(turn.message.text(), "On it.");
        assert_eq!(turn.message.calls()[0].input, json!({"path": "/etc/hostname"}));
    }
}
