// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! Anthropic's Messages API (`POST /v1/messages`, streamed).
//!
//! Request: `anthropic-version: 2026-10-21`, adaptive thinking (the
//! model's default), an explicit effort, server-side refusal fallbacks
//! (`fallbacks: "default"`), tools with `strict` schemas and
//! `eager_input_streaming` (their arguments are parsed strictly here and
//! a failure goes back as an `INVALID_JSON` error result). Every content
//! block of the answer (thinking blocks with their signatures included)
//! is kept and sent back unchanged.

use serde_json::{Value, json};

use super::{
    Decoder, Delta, Message, Part, Provider, ProviderError, ProviderId, Role, Settings, Stop, ToolCall, ToolSpec, Turn,
    parse_input,
};
use crate::{http, sse};

/// API base.
pub const BASE: &str = "https://api.anthropic.com";
/// Default model.
pub const DEFAULT_MODEL: &str = "claude-opus-5-5";
/// API version header.
pub const VERSION: &str = "2026-10-21";
/// Beta header for server-side refusal fallbacks.
pub const FALLBACK_BETA: &str = "server-side-fallback-2026-07-01";
/// Answer budget (streamed, so a large one is safe).
pub const MAX_TOKENS: u32 = 64000;
/// Effort (the model's default is `medium`; set explicitly).
pub const EFFORT: &str = "medium";

/// The Claude provider.
#[derive(Debug)]
pub struct Claude {
    s: Settings,
}

impl Claude {
    /// With `settings`.
    pub fn new(s: Settings) -> Self {
        Self { s }
    }
}

fn message_json(m: &Message) -> Value {
    if m.role == Role::Assistant
        && let Some((ProviderId::Claude, raw)) = &m.raw
    {
        return json!({"role": "assistant", "content": raw});
    }
    let content: Vec<Value> = m
        .parts
        .iter()
        .map(|p| match p {
            Part::Text(t) => json!({"type": "text", "text": t}),
            Part::Call(c) => json!({"type": "tool_use", "id": c.id, "name": c.name, "input": c.input}),
            Part::Result(r) => {
                json!({"type": "tool_result", "tool_use_id": r.id, "content": r.content, "is_error": r.is_error})
            }
        })
        .collect();
    let role = if m.role == Role::User { "user" } else { "assistant" };
    json!({"role": role, "content": content})
}

impl Provider for Claude {
    fn id(&self) -> ProviderId {
        ProviderId::Claude
    }

    fn model(&self) -> &str {
        &self.s.model
    }

    fn request(&self, system: &str, history: &[Message], tools: &[ToolSpec]) -> http::Request {
        let tools: Vec<Value> = tools
            .iter()
            .map(|t| {
                json!({
                    "name": t.name,
                    "description": t.description,
                    "input_schema": t.schema,
                    "strict": true,
                    "eager_input_streaming": true,
                })
            })
            .collect();
        let body = json!({
            "model": self.s.model,
            "max_tokens": MAX_TOKENS,
            "stream": true,
            "system": system,
            "output_config": {"effort": EFFORT},
            "fallbacks": "default",
            "tools": tools,
            "messages": history.iter().map(message_json).collect::<Vec<_>>(),
        });
        let mut headers = vec![
            ("anthropic-version".to_string(), VERSION.to_string()),
            ("anthropic-beta".to_string(), FALLBACK_BETA.to_string()),
        ];
        if let Some(k) = &self.s.key {
            headers.push(("x-api-key".into(), k.expose().into()));
        }
        http::Request { url: self.s.base.with_path("/v1/messages"), headers, body: body.to_string() }
    }

    fn decoder(&self) -> Box<dyn Decoder> {
        Box::new(ClaudeDecoder::default())
    }
}

/// A content block being streamed.
#[derive(Debug)]
struct Block {
    /// The block as it started.
    start: Value,
    /// Accumulated text, thinking or tool-input JSON.
    text: String,
    signature: Option<String>,
}

/// Decoder of Claude's event stream.
#[derive(Debug, Default)]
pub struct ClaudeDecoder {
    blocks: Vec<Option<Block>>,
    stop: Option<String>,
    stop_details: Option<String>,
    done: bool,
}

fn field<'a>(v: &'a Value, k: &str) -> Result<&'a Value, ProviderError> {
    v.get(k).ok_or_else(|| ProviderError::Decode(format!("missing {k}")))
}

impl Decoder for ClaudeDecoder {
    fn event(&mut self, ev: &sse::Event) -> Result<Vec<Delta>, ProviderError> {
        if ev.data.is_empty() {
            return Ok(vec![]);
        }
        let v: Value = serde_json::from_str(&ev.data).map_err(|e| ProviderError::Decode(e.to_string()))?;
        let kind = v.get("type").and_then(Value::as_str).unwrap_or(ev.event.as_str());
        let index = || v.get("index").and_then(Value::as_u64).map(|i| i as usize);
        match kind {
            "content_block_start" => {
                let i = index().ok_or_else(|| ProviderError::Decode("block index".into()))?;
                if i > 1024 {
                    return Err(ProviderError::Decode("block index too large".into()));
                }
                if self.blocks.len() <= i {
                    self.blocks.resize_with(i + 1, || None);
                }
                let start = field(&v, "content_block")?.clone();
                let text = start.get("text").and_then(Value::as_str).unwrap_or("").to_string();
                let first = text.clone();
                self.blocks[i] = Some(Block { start, text, signature: None });
                if !first.is_empty() {
                    return Ok(vec![Delta::Text(first)]);
                }
            }
            "content_block_delta" => {
                let i = index().ok_or_else(|| ProviderError::Decode("block index".into()))?;
                let b = self
                    .blocks
                    .get_mut(i)
                    .and_then(Option::as_mut)
                    .ok_or_else(|| ProviderError::Decode("delta for an unknown block".into()))?;
                let d = field(&v, "delta")?;
                let s = |k: &str| d.get(k).and_then(Value::as_str).unwrap_or("").to_string();
                match d.get("type").and_then(Value::as_str).unwrap_or("") {
                    "text_delta" => {
                        let t = s("text");
                        b.text.push_str(&t);
                        return Ok(vec![Delta::Text(t)]);
                    }
                    "input_json_delta" => b.text.push_str(&s("partial_json")),
                    "thinking_delta" => b.text.push_str(&s("thinking")),
                    "signature_delta" => b.signature = Some(s("signature")),
                    _ => {}
                }
            }
            "message_delta" => {
                if let Some(d) = v.get("delta") {
                    if let Some(r) = d.get("stop_reason").and_then(Value::as_str) {
                        self.stop = Some(r.to_string());
                    }
                    if let Some(sd) = d.get("stop_details").filter(|x| !x.is_null()) {
                        self.stop_details = Some(
                            sd.get("explanation")
                                .and_then(Value::as_str)
                                .or_else(|| sd.get("category").and_then(Value::as_str))
                                .unwrap_or("")
                                .to_string(),
                        );
                    }
                }
            }
            "message_stop" => self.done = true,
            "error" => {
                let m = v.pointer("/error/message").and_then(Value::as_str).unwrap_or("unknown error");
                return Err(ProviderError::Stream(m.to_string()));
            }
            _ => {}
        }
        Ok(vec![])
    }

    fn done(&self) -> bool {
        self.done
    }

    fn finish(self: Box<Self>) -> Result<Turn, ProviderError> {
        let mut raw = Vec::new();
        let mut parts = Vec::new();
        for b in self.blocks.into_iter().flatten() {
            let mut block = b.start;
            match block.get("type").and_then(Value::as_str).unwrap_or("") {
                "text" => {
                    block["text"] = Value::String(b.text.clone());
                    parts.push(Part::Text(b.text));
                }
                "tool_use" => {
                    let (input, invalid) = parse_input(&b.text);
                    block["input"] = input.clone();
                    let id = block.get("id").and_then(Value::as_str).unwrap_or("").to_string();
                    let name = block.get("name").and_then(Value::as_str).unwrap_or("").to_string();
                    parts.push(Part::Call(ToolCall { id, name, input, invalid }));
                }
                "thinking" => {
                    block["thinking"] = Value::String(b.text);
                    if let Some(sig) = b.signature {
                        block["signature"] = Value::String(sig);
                    }
                }
                // redacted_thinking, fallback and anything newer: as sent.
                _ => {}
            }
            raw.push(block);
        }
        let stop = match self.stop.as_deref() {
            Some("end_turn" | "stop_sequence" | "pause_turn") | None => Stop::EndTurn,
            Some("tool_use") => Stop::ToolUse,
            Some("max_tokens") => Stop::MaxTokens,
            Some("refusal") => Stop::Refusal(self.stop_details.unwrap_or_default()),
            Some(other) => Stop::Other(other.to_string()),
        };
        Ok(Turn {
            message: Message { role: Role::Assistant, parts, raw: Some((ProviderId::Claude, Value::Array(raw))) },
            stop,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::ToolResult;
    use crate::secret::Secret;

    fn ev(data: &str) -> sse::Event {
        sse::Event { event: String::new(), data: data.into() }
    }

    #[test]
    fn request_shape() {
        let mut s = Settings::default_for(ProviderId::Claude);
        s.key = Some(Secret::new("sk-ant-test-0123456789"));
        let p = Claude::new(s);
        let tools = [ToolSpec {
            name: "system_info",
            description: "d",
            schema: json!({"type":"object","properties":{},"required":[],"additionalProperties":false}),
        }];
        let thinking = json!([{"type":"thinking","thinking":"","signature":"sig"},{"type":"tool_use","id":"t1","name":"system_info","input":{}}]);
        let history = [
            Message::user("What CPU is this?"),
            Message { role: Role::Assistant, parts: vec![], raw: Some((ProviderId::Claude, thinking.clone())) },
            Message {
                role: Role::User,
                parts: vec![Part::Result(ToolResult {
                    id: "t1".into(),
                    name: "system_info".into(),
                    content: "x".into(),
                    is_error: false,
                })],
                raw: None,
            },
        ];
        let r = p.request("sys", &history, &tools);
        assert_eq!(r.url.to_string(), "https://api.anthropic.com/v1/messages");
        assert!(r.headers.contains(&("anthropic-version".into(), "2026-10-21".into())));
        assert!(r.headers.contains(&("x-api-key".into(), "sk-ant-test-0123456789".into())));
        let body: Value = serde_json::from_str(&r.body).expect("json");
        assert_eq!(body["model"], "claude-opus-5-5");
        assert_eq!(body["stream"], true);
        assert_eq!(body["output_config"]["effort"], "medium");
        assert!(body.get("thinking").is_none(), "adaptive thinking is the default; never disabled");
        assert_eq!(body["tools"][0]["eager_input_streaming"], true);
        assert_eq!(body["tools"][0]["strict"], true);
        assert_eq!(body["messages"][1]["content"], thinking, "thinking blocks go back unchanged");
        assert_eq!(body["messages"][2]["content"][0]["type"], "tool_result");
        assert!(!r.body.contains("sk-ant-test"), "the key is only in the header");
    }

    #[test]
    fn decodes_a_streamed_tool_turn() {
        let mut d: Box<dyn Decoder> = Box::new(ClaudeDecoder::default());
        let mut text = String::new();
        for data in [
            r#"{"type":"message_start","message":{"id":"m","content":[]}}"#,
            r#"{"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":""}}"#,
            r#"{"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"hm"}}"#,
            r#"{"type":"content_block_delta","index":0,"delta":{"type":"signature_delta","signature":"SIG"}}"#,
            r#"{"type":"content_block_stop","index":0}"#,
            r#"{"type":"content_block_start","index":1,"content_block":{"type":"text","text":""}}"#,
            r#"{"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"Let me "}}"#,
            r#"{"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"look."}}"#,
            r#"{"type":"content_block_start","index":2,"content_block":{"type":"tool_use","id":"toolu_1","name":"read_file","input":{}}}"#,
            r#"{"type":"content_block_delta","index":2,"delta":{"type":"input_json_delta","partial_json":"{\"path\": \"/proc/"}}"#,
            r#"{"type":"content_block_delta","index":2,"delta":{"type":"input_json_delta","partial_json":"cpuinfo\"}"}}"#,
            r#"{"type":"content_block_start","index":3,"content_block":{"type":"tool_use","id":"toolu_2","name":"read_file","input":{}}}"#,
            r#"{"type":"content_block_delta","index":3,"delta":{"type":"input_json_delta","partial_json":"{\"path\": \"/x"}}"#,
            r#"{"type":"message_delta","delta":{"stop_reason":"tool_use","stop_details":null},"usage":{"output_tokens":9}}"#,
            r#"{"type":"message_stop"}"#,
        ] {
            for Delta::Text(t) in d.event(&ev(data)).expect("event") {
                text.push_str(&t);
            }
        }
        assert!(d.done());
        let turn = d.finish().expect("turn");
        assert_eq!(text, "Let me look.");
        assert_eq!(turn.stop, Stop::ToolUse);
        let calls = turn.message.calls();
        assert_eq!(calls[0].input, json!({"path": "/proc/cpuinfo"}));
        assert_eq!(calls[0].invalid, None);
        assert_eq!(calls[1].invalid.as_deref(), Some("{\"path\": \"/x"), "cut-off JSON is not run");
        let (_, raw) = turn.message.raw.expect("raw");
        assert_eq!(raw[0], json!({"type":"thinking","thinking":"hm","signature":"SIG"}));
        assert_eq!(raw[2]["input"], json!({"path": "/proc/cpuinfo"}));
    }

    #[test]
    fn refusals_and_errors() {
        let mut d: Box<dyn Decoder> = Box::new(ClaudeDecoder::default());
        d.event(&ev(r#"{"type":"message_delta","delta":{"stop_reason":"refusal","stop_details":{"type":"refusal","category":"cyber","explanation":"no"}}}"#)).expect("ok");
        assert_eq!(d.finish().expect("turn").stop, Stop::Refusal("no".into()));
        let mut d = ClaudeDecoder::default();
        let e = d.event(&ev(r#"{"type":"error","error":{"type":"overloaded_error","message":"Overloaded"}}"#));
        assert_eq!(e, Err(ProviderError::Stream("Overloaded".into())));
    }
}
