// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: GPL-2.0-only
//! `cargo xtask ai-mock` (internal): one scripted OpenAI-compatible
//! chat-completions exchange on stdin/stdout. The smoke test's QEMU runs it
//! for every guest connection to [`ADDR`]:[`PORT`] (`guestfwd=...-cmd:`),
//! and the Quick Box points `sovereign-ai`'s `local` provider at it
//! (`/local http://ADDR:PORT/v1 smoke-model`), so the desktop runs the
//! whole assistant path through `gabriel-net-angel` on the real virtio NIC
//! without a real model or the internet.
//!
//! The script follows the conversation it is sent (by how many tool
//! results it holds): first a Tier-1 `system_info` call; then a little
//! text and a Tier-2 `write_file` of [`NOTE`] to [`NOTE_PATH`], which the
//! person approves on the desktop; then the answer [`ANSWER`]. Anything
//! unexpected is answered `400` with the reason (QEMU shows this
//! process's stderr on the host).
//!
//! Payloads never contain words the kernel's built-in plain-HTTP payload
//! rule drops.

use std::io::{self, BufRead, BufReader, Read, Write};

use serde_json::{Value, json};

/// The guest address QEMU forwards to this server.
pub const ADDR: &str = "10.0.2.102";
/// Its port.
pub const PORT: u16 = 8080;
/// The model the Quick Box must ask for.
pub const MODEL: &str = "smoke-model";
/// What the smoke test asks.
pub const QUESTION: &str = "Save a note about this machine";
/// The text before the Tier-2 call.
pub const INTRO: &str = "This machine is up. I will save a short note.";
/// The file the Tier-2 call writes.
pub const NOTE_PATH: &str = "/tmp/ai-note.txt";
/// What it writes.
pub const NOTE: &str = "Sovereign OS smoke note\n";
/// The final answer.
pub const ANSWER: &str = "Saved the note in /tmp/ai-note.txt.";
/// The question that has the assistant read the browser's page and open
/// it again in a new tab (asked later in the same conversation).
pub const BROWSER_QUESTION: &str = "Read the page in my browser and open it in a new tab";
/// The address it opens (the browser's test page on `web-serve`).
pub const BROWSER_URL: &str = "http://10.0.2.103/test.html";
/// What the test page says, which the read must return.
pub const BROWSER_PAGE_TEXT: &str = "Network test page";
/// Said before the open.
pub const BROWSER_INTRO: &str = "The page is the network test page. Opening it in a new tab.";
/// The browser conversation's answer.
pub const BROWSER_ANSWER: &str = "Opened the test page in a new tab of Sovereign Browser.";
const MAX_BODY: usize = 4 << 20;

/// The `/local` command that points the assistant here.
pub fn local_command() -> String {
    format!("/local http://{ADDR}:{PORT}/v1 {MODEL}")
}

/// The SSE `data:` payloads answering `body` (a chat-completions request),
/// or why it is not what the script expects.
pub fn script(body: &Value) -> Result<Vec<String>, String> {
    if body["model"] != MODEL {
        return Err(format!("model {} (expected {MODEL})", body["model"]));
    }
    if body["stream"] != true {
        return Err("not a streamed request".into());
    }
    let tools = body["tools"].as_array().map_or(0, Vec::len);
    let messages = body["messages"].as_array().ok_or("no messages")?;
    if messages.first().map(|m| &m["role"]) != Some(&json!("system")) {
        return Err("no system prompt first".into());
    }
    let users: Vec<&Value> = messages.iter().filter(|m| m["role"] == "user").collect();
    let last = messages.iter().rposition(|m| m["role"] == "user").ok_or("no question")?;
    // Tool results of the last question.
    let results: Vec<&str> =
        messages[last..].iter().filter(|m| m["role"] == "tool").map(|m| m["content"].as_str().unwrap_or("")).collect();
    if users.last().is_some_and(|u| u["content"] == BROWSER_QUESTION) {
        return browser_script(tools, &results);
    }
    if users.len() != 1 || users[0]["content"] != QUESTION {
        return Err(format!("expected one question, {QUESTION:?}"));
    }
    let mut out = Vec::new();
    match results[..] {
        [] => {
            if tools == 0 {
                return Err("no tools offered".into());
            }
            out.push(chunk(json!({"role": "assistant"}), None));
            out.push(chunk(call("call_1", "system_info", &json!({})), Some("tool_calls")));
        }
        [info] => {
            if info.is_empty() {
                return Err("an empty system_info result".into());
            }
            let (a, b) = INTRO.split_at(INTRO.len() / 2);
            out.push(chunk(json!({"role": "assistant", "content": a}), None));
            out.push(chunk(json!({"content": b}), None));
            let args = json!({"path": NOTE_PATH, "content": NOTE});
            out.push(chunk(call("call_2", "write_file", &args), Some("tool_calls")));
        }
        [_, wrote] => {
            let want = format!("wrote {NOTE_PATH} ({} bytes)", NOTE.len());
            if wrote != want {
                return Err(format!("write_file result {wrote:?}, expected {want:?}"));
            }
            out.push(chunk(json!({"role": "assistant", "content": ANSWER}), None));
            out.push(chunk(json!({}), Some("stop")));
        }
        _ => return Err(format!("{} tool results", results.len())),
    }
    out.push("[DONE]".into());
    Ok(out)
}

fn chunk(delta: Value, finish: Option<&str>) -> String {
    json!({"object": "chat.completion.chunk", "model": MODEL,
           "choices": [{"index": 0, "delta": delta, "finish_reason": finish}]})
    .to_string()
}

fn call(id: &str, name: &str, args: &Value) -> Value {
    json!({"tool_calls": [{"index": 0, "id": id, "type": "function",
           "function": {"name": name, "arguments": args.to_string()}}]})
}

/// [`BROWSER_QUESTION`]: `browser_read` of the focused tab (the page must
/// come back as untrusted web content), then `browser_open` of
/// [`BROWSER_URL`] in a new tab (Tier 2, approved), then the answer.
fn browser_script(tools: usize, results: &[&str]) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    match results {
        [] => {
            if tools == 0 {
                return Err("no tools offered".into());
            }
            out.push(chunk(json!({"role": "assistant"}), None));
            out.push(chunk(call("call_b1", "browser_read", &json!({"tab": 0, "offset": 0})), Some("tool_calls")));
        }
        [page] => {
            let wrapped = page.starts_with(sovereign_bridge::BEGIN) && page.contains(sovereign_bridge::END);
            if !wrapped || !page.contains(BROWSER_PAGE_TEXT) {
                return Err(format!("browser_read gave {:?}", page.chars().take(300).collect::<String>()));
            }
            out.push(chunk(json!({"role": "assistant", "content": BROWSER_INTRO}), None));
            let args = json!({"url": BROWSER_URL, "new_tab": true});
            out.push(chunk(call("call_b2", "browser_open", &args), Some("tool_calls")));
        }
        [_, opened] => {
            if !opened.starts_with("Opened in tab 2;") {
                return Err(format!("browser_open gave {opened:?}"));
            }
            out.push(chunk(json!({"role": "assistant", "content": BROWSER_ANSWER}), None));
            out.push(chunk(json!({}), Some("stop")));
        }
        _ => return Err(format!("{} browser tool results", results.len())),
    }
    out.push("[DONE]".into());
    Ok(out)
}

/// The HTTP response for `script`'s outcome.
fn response(r: Result<Vec<String>, String>) -> Vec<u8> {
    let (status, kind, body) = match r {
        Ok(events) => ("200 OK", "text/event-stream", events.iter().map(|e| format!("data: {e}\n\n")).collect()),
        Err(e) => {
            eprintln!("ai-mock: {e}");
            ("400 Bad Request", "application/json", json!({"error": {"message": format!("ai-mock: {e}")}}).to_string())
        }
    };
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    [head.into_bytes(), body.into_bytes()].concat()
}

/// Read one request from `input`: `POST /v1/chat/completions` with a JSON
/// body.
fn request(input: impl Read) -> Result<Value, String> {
    let mut r = BufReader::new(input);
    let mut line = String::new();
    r.read_line(&mut line).map_err(|e| format!("request line: {e}"))?;
    if !line.starts_with("POST /v1/chat/completions ") {
        return Err(format!("unexpected request {:?}", line.trim_end()));
    }
    let mut length = None;
    loop {
        let mut h = String::new();
        if r.read_line(&mut h).map_err(|e| format!("header: {e}"))? == 0 {
            return Err("connection closed in the head".into());
        }
        let h = h.trim_end();
        if h.is_empty() {
            break;
        }
        if let Some((k, v)) = h.split_once(':')
            && k.eq_ignore_ascii_case("content-length")
        {
            length = v.trim().parse::<usize>().ok();
        }
    }
    let n = length.filter(|n| *n <= MAX_BODY).ok_or("no usable Content-Length")?;
    let mut body = vec![0u8; n];
    r.read_exact(&mut body).map_err(|e| format!("body: {e}"))?;
    serde_json::from_slice(&body).map_err(|e| format!("body: {e}"))
}

/// Serve one exchange on stdin/stdout.
pub fn run() -> crate::Result {
    let reply = response(request(io::stdin()).and_then(|b| script(&b)));
    let mut out = io::stdout();
    out.write_all(&reply).and_then(|()| out.flush()).map_err(|e| format!("ai-mock: write: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn conversation(results: &[&str]) -> Value {
        let mut messages =
            vec![json!({"role": "system", "content": "s"}), json!({"role": "user", "content": QUESTION})];
        for r in results {
            messages.push(json!({"role": "assistant", "content": null, "tool_calls": []}));
            messages.push(json!({"role": "tool", "tool_call_id": "c", "content": r}));
        }
        json!({"model": MODEL, "stream": true, "messages": messages, "tools": [{"type": "function"}]})
    }

    #[test]
    fn the_script() {
        let first = script(&conversation(&[])).expect("turn 1");
        assert!(first[1].contains("system_info") && first.last().map(String::as_str) == Some("[DONE]"));
        let second = script(&conversation(&["cpus 4"])).expect("turn 2");
        assert!(second[2].contains("write_file") && second[2].contains("ai-note.txt"));
        let wrote = format!("wrote {NOTE_PATH} ({} bytes)", NOTE.len());
        let third = script(&conversation(&["cpus 4", &wrote])).expect("turn 3");
        assert!(third[0].contains(ANSWER));
        assert!(script(&conversation(&["cpus 4", "The person denied this action."])).is_err());
        let mut wrong = conversation(&[]);
        wrong["model"] = json!("other");
        assert!(script(&wrong).is_err());
        for events in [first, second, third] {
            for e in events {
                assert!(!e.contains("telemetry") && !e.contains("analytics"), "{e}");
            }
        }
    }

    #[test]
    fn the_browser_script() {
        let wrote = format!("wrote {NOTE_PATH} ({} bytes)", NOTE.len());
        let mut c = conversation(&["cpus 4", &wrote]);
        let msgs = c["messages"].as_array_mut().expect("messages");
        msgs.push(json!({"role": "assistant", "content": ANSWER}));
        msgs.push(json!({"role": "user", "content": BROWSER_QUESTION}));
        let first = script(&c).expect("browser turn 1");
        assert!(first[1].contains("browser_read"), "{first:?}");
        let page =
            sovereign_bridge::untrusted("the page in the focused tab", "Title: Network test\n\nNetwork test page");
        let push = |c: &mut Value, r: &str| {
            let m = c["messages"].as_array_mut().expect("messages");
            m.push(json!({"role": "assistant", "content": null, "tool_calls": []}));
            m.push(json!({"role": "tool", "tool_call_id": "c", "content": r}));
        };
        let mut bad = c.clone();
        push(&mut bad, "Network test page");
        assert!(script(&bad).is_err(), "the page must arrive marked untrusted");
        push(&mut c, &page);
        let second = script(&c).expect("browser turn 2");
        assert!(second[1].contains("browser_open") && second[1].contains("10.0.2.103"), "{second:?}");
        push(&mut c, "Opened in tab 2; read it with browser_read. x");
        assert!(script(&c).expect("browser turn 3")[0].contains(BROWSER_ANSWER));
    }

    #[test]
    fn http() {
        let body = conversation(&[]).to_string();
        let req =
            format!("POST /v1/chat/completions HTTP/1.1\r\nHost: x\r\nContent-Length: {}\r\n\r\n{body}", body.len());
        assert_eq!(request(req.as_bytes()).expect("request"), conversation(&[]));
        assert!(request(&b"GET / HTTP/1.1\r\n\r\n"[..]).is_err());
        let r = String::from_utf8(response(Err("x".into()))).expect("utf-8");
        assert!(r.starts_with("HTTP/1.1 400 ") && r.ends_with(r#"{"error":{"message":"ai-mock: x"}}"#));
        // The assistant's own client reads it.
        let ok = response(script(&conversation(&[])));
        let text = String::from_utf8(ok).expect("utf-8");
        assert!(text.contains("Content-Type: text/event-stream\r\n") && text.contains("data: [DONE]\n\n"));
    }
}
