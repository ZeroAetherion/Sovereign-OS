// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! `sovereign-ai --selftest`: the engine end to end against a scripted
//! Claude stream (the mock transport), with real tools on this machine's
//! `/proc` and real files in a scratch directory.
//!
//! It covers a Tier-1 round (two inspections and one refused read, all
//! results in one message, the thinking block sent back unchanged), a
//! Tier-2 write approved, a Tier-3 delete approved (snapshot first: the
//! kernel's directory snapshot on AetherionFS, required there; copies
//! elsewhere) and rolled
//! back, a denied write, an HTTP error, the audit chain (verified,
//! then a tampered copy refused) and the secret: only in the `x-api-key`
//! header, never in a body, the answer, events, history or the audit log.
//! Then the sign-ins through the same transport: OpenRouter's PKCE flow
//! (the verifier matches the challenge) and GitHub's device flow (pending,
//! slow down, token); the key and token are redacted like API keys.

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use sovereign_fs_ux::policy::Policy;

use crate::audit;
use crate::config::Config;
use crate::engine::{Engine, Event, Outcome};
use crate::ipc::{Event as IpcEvent, Login};
use crate::oauth;
use crate::provider::{ProviderId, Settings};
use crate::secret::{Redactor, Secret};
use crate::signin::SignIn;
use crate::tools::{Search, Tier, Tools};
use crate::transport::MockTransport;

/// The key the selftest configures (fake).
const KEY: &str = "sk-ant-selftest-0123456789abcdef";

fn sse(events: &[Value]) -> Vec<String> {
    events.iter().map(Value::to_string).collect()
}

/// One streamed Claude turn: a thinking block, optional text, tool calls
/// (`name`, JSON input text), stop reason.
fn turn(text: &str, calls: &[(&str, &str, String)], stop: &str) -> Vec<String> {
    let mut ev = vec![
        json!({"type":"message_start","message":{"id":"msg","type":"message","role":"assistant","content":[]}}),
        json!({"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":""}}),
        json!({"type":"content_block_delta","index":0,"delta":{"type":"signature_delta","signature":"SIG-selftest"}}),
        json!({"type":"content_block_stop","index":0}),
    ];
    let mut i = 1;
    if !text.is_empty() {
        ev.push(json!({"type":"content_block_start","index":i,"content_block":{"type":"text","text":""}}));
        // Streamed in small pieces, as the API does.
        let chars: Vec<char> = text.chars().collect();
        for piece in chars.chunks(7) {
            let piece: String = piece.iter().collect();
            ev.push(json!({"type":"content_block_delta","index":i,"delta":{"type":"text_delta","text":piece}}));
        }
        ev.push(json!({"type":"content_block_stop","index":i}));
        i += 1;
    }
    for (id, name, input) in calls {
        ev.push(json!({"type":"content_block_start","index":i,"content_block":{"type":"tool_use","id":id,"name":name,"input":{}}}));
        let (a, b) = input.split_at(input.len() / 2);
        for part in [a, b] {
            ev.push(
                json!({"type":"content_block_delta","index":i,"delta":{"type":"input_json_delta","partial_json":part}}),
            );
        }
        ev.push(json!({"type":"content_block_stop","index":i}));
        i += 1;
    }
    ev.push(
        json!({"type":"message_delta","delta":{"stop_reason":stop,"stop_details":null},"usage":{"output_tokens":42}}),
    );
    ev.push(json!({"type":"message_stop"}));
    sse(&ev)
}

fn push(mock: &MockTransport, t: Vec<String>) {
    let refs: Vec<&str> = t.iter().map(String::as_str).collect();
    mock.push_sse(&refs);
}

fn check(ok: bool, what: &str) -> Result<(), String> {
    if ok { Ok(()) } else { Err(what.to_string()) }
}

fn answer(o: Outcome, what: &str) -> Result<String, String> {
    match o {
        Outcome::Answer(t) => Ok(t),
        other => Err(format!("{what}: expected an answer, got {other:?}")),
    }
}

/// A sent request's headers and JSON body.
fn parse_request(raw: &str) -> Result<(String, Value), String> {
    let (head, body) = raw.split_once("\r\n\r\n").ok_or("request without a body")?;
    let v = serde_json::from_str(body).map_err(|e| format!("request body: {e}"))?;
    Ok((head.to_string(), v))
}

/// Run the selftest in a fresh directory under `base`; a one-line
/// summary.
pub fn run(base: &Path) -> Result<String, String> {
    let root = base.join(format!("sovereign-ai-selftest-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let result = run_in(&root);
    let _ = fs::remove_dir_all(&root);
    result
}

fn run_in(root: &Path) -> Result<String, String> {
    let state = root.join("state");
    let keys = root.join("keys");
    let work = root.join("work");
    for d in [&state, &keys, &work] {
        fs::create_dir_all(d).map_err(|e| format!("{}: {e}", d.display()))?;
    }
    let keys_file = keys.join("keys");
    fs::write(&keys_file, format!("claude = {KEY}\n")).map_err(|e| e.to_string())?;
    let w = |p: &str| -> String { work.join(p).to_string_lossy().into_owned() };

    let secret = Secret::new(KEY);
    let redactor = Redactor::new();
    redactor.add(&secret);
    let mut settings = Settings::default_for(ProviderId::Claude);
    settings.key = Some(secret);
    let mock = MockTransport::new();
    let mut tools = Tools::new(&state, &keys);
    tools.net_socket = format!("sovereign/net-selftest-absent-{}", std::process::id());
    tools.search = Search::Local(Policy::for_root(&work.to_string_lossy()));
    let mut engine = Engine::new(settings.build(), Box::new(mock.clone()), tools, redactor.clone(), &state)
        .map_err(|e| format!("engine: {e}"))?;
    let mut events: Vec<Event> = Vec::new();
    let mut sink = |e: Event| events.push(e);

    // 1. Tier 1: inspections run at once, one refused, all results in one
    //    message; the answer streams (and echoes the key, which must not
    //    get out).
    push(
        &mock,
        turn(
            "Let me look.",
            &[
                ("toolu_1", "system_info", "{}".into()),
                ("toolu_2", "list_processes", "{}".into()),
                ("toolu_3", "read_file", json!({"path": keys_file.to_string_lossy()}).to_string()),
            ],
            "tool_use",
        ),
    );
    push(&mock, turn(&format!("This machine is fine. Your key {KEY} works."), &[], "end_turn"));
    let a = answer(engine.ask(&format!("What is this machine running? My key is {KEY}."), &mut sink), "tier 1")?;
    check(a.contains("This machine is fine") && !a.contains(KEY), "tier-1 answer (redacted)")?;

    // 2. Tier 2: a write waits for approval with its diff; approved, it runs.
    let note = w("notes/todo.txt");
    push(
        &mock,
        turn("", &[("toolu_4", "write_file", json!({"path": note, "content": "buy milk\n"}).to_string())], "tool_use"),
    );
    push(&mock, turn("Saved.", &[], "end_turn"));
    let ap = match engine.ask("Save a note: buy milk", &mut sink) {
        Outcome::Approval(a) => a,
        other => return Err(format!("tier 2: expected an approval, got {other:?}")),
    };
    check(ap.tier == Tier::Confirm && ap.diff.contains("+buy milk"), "tier-2 approval with its diff")?;
    check(!Path::new(&note).exists(), "nothing written before approval")?;
    check(matches!(engine.ask("again?", &mut sink), Outcome::Failed(_)), "no new question while an approval waits")?;
    check(matches!(engine.decide(ap.id + 1, true, &mut sink), Outcome::Failed(_)), "wrong approval id refused")?;
    answer(engine.decide(ap.id, true, &mut sink), "tier 2 approved")?;
    check(fs::read_to_string(&note).ok().as_deref() == Some("buy milk\n"), "tier-2 write done")?;

    // 3. Tier 3: a delete is snapshotted first, then rolled back.
    let dir = w("notes");
    push(&mock, turn("", &[("toolu_5", "delete_path", json!({"path": dir}).to_string())], "tool_use"));
    push(&mock, turn("Deleted; it can be rolled back.", &[], "end_turn"));
    let ap = match engine.ask("Delete my notes folder", &mut sink) {
        Outcome::Approval(a) => a,
        other => return Err(format!("tier 3: expected an approval, got {other:?}")),
    };
    check(ap.tier == Tier::Guarded && ap.diff.contains("directory with 1 entries"), "tier-3 approval")?;
    answer(engine.decide(ap.id, true, &mut sink), "tier 3 approved")?;
    check(!Path::new(&dir).exists(), "tier-3 delete done")?;
    engine.rollback("snap-1")?;
    check(fs::read_to_string(&note).ok().as_deref() == Some("buy milk\n"), "rollback restored the note")?;
    check(engine.rollback("snap-9").is_err() && engine.rollback("../x").is_err(), "unknown snapshots refused")?;

    // 4. Denied: nothing happens and the model is told so.
    let other = w("other.txt");
    push(&mock, turn("", &[("toolu_6", "write_file", json!({"path": other, "content": "x"}).to_string())], "tool_use"));
    push(&mock, turn("Understood, I left it alone.", &[], "end_turn"));
    let ap = match engine.ask("Write other.txt", &mut sink) {
        Outcome::Approval(a) => a,
        other => return Err(format!("deny: expected an approval, got {other:?}")),
    };
    answer(engine.decide(ap.id, false, &mut sink), "denied")?;
    check(!Path::new(&other).exists(), "denied write not done")?;

    // 5. An HTTP error that quotes the key comes back redacted.
    let body =
        json!({"type":"error","error":{"type":"authentication_error","message":format!("invalid x-api-key {KEY}")}})
            .to_string();
    mock.push(
        format!(
            "HTTP/1.1 401 Unauthorized\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        )
        .into_bytes(),
    );
    let failed = match engine.ask("hello?", &mut sink) {
        Outcome::Failed(f) => f,
        other => return Err(format!("http error: expected a failure, got {other:?}")),
    };
    check(
        failed.contains("HTTP 401") && failed.contains("[redacted]") && !failed.contains(KEY),
        "HTTP error redacted",
    )?;

    // 6. Search: the model may cite only what search_files gave it, and
    //    only while the file still has that hash; /find needs no model.
    let pantry = w("pantry.txt");
    fs::write(&pantry, "orange marmalade\nbread\n").map_err(|e| e.to_string())?;
    let real = sovereign_fs_ux::intents::citation(&pantry, &cherub_blake3::hash(b"orange marmalade\nbread\n"));
    let forged = format!("[[file:{}@{}]]", w("notes/todo.txt"), "0".repeat(16));
    push(&mock, turn("", &[("toolu_7", "search_files", json!({"query": "marmalade"}).to_string())], "tool_use"));
    push(&mock, turn(&format!("It is in {real}, not {forged}."), &[], "end_turn"));
    let a = answer(engine.ask("Where did I write about marmalade?", &mut sink), "search")?;
    check(
        a == format!("It is in [{pantry}, verified], not [{}, NOT VERIFIED].", w("notes/todo.txt")),
        &format!("citations checked: {a}"),
    )?;
    let found = answer(engine.find("marmalade"), "/find")?;
    check(found.starts_with("1 file matches \"marmalade\":") && found.contains(" verified]"), "/find verified")?;
    fs::write(&pantry, "plum jam\n").map_err(|e| e.to_string())?;
    let found = answer(engine.find("marmalade"), "/find after a change")?;
    check(found.starts_with("No indexed file"), "/find sees the change")?;

    // What went on the wire.
    let sent = mock.sent_text();
    check(sent.len() == 11, &format!("11 requests sent, not {}", sent.len()))?;
    for raw in &sent {
        let (head, body) = parse_request(raw)?;
        check(head.starts_with("POST /v1/messages HTTP/1.1\r\nHost: api.anthropic.com"), "Claude endpoint")?;
        check(head.contains(&format!("x-api-key: {KEY}")), "key in its header")?;
        check(
            head.contains("anthropic-version: 2026-10-21")
                && head.contains("anthropic-beta: server-side-fallback-2026-07-01"),
            "API headers",
        )?;
        let text = body.to_string();
        check(!text.contains(KEY), "the key never in a request body")?;
        check(
            body["model"] == "claude-opus-5-5" && body["stream"] == true && body["fallbacks"] == "default",
            "request fields",
        )?;
        check(
            body["output_config"]["effort"] == "medium" && body.get("thinking").is_none(),
            "effort set, thinking left adaptive",
        )?;
        check(
            body["tools"]
                .as_array()
                .is_some_and(|t| t.iter().all(|t| t["strict"] == true && t["eager_input_streaming"] == true)),
            "strict tools",
        )?;
    }
    let (_, first) = parse_request(&sent[0])?;
    check(
        first["messages"][0]["content"][0]["text"].as_str().is_some_and(|t| t.contains("My key is [redacted]")),
        "a key in the question is redacted",
    )?;
    let (_, second) = parse_request(&sent[1])?;
    let msgs = second["messages"].as_array().ok_or("messages")?;
    check(msgs.len() == 3, "question, tool calls, results")?;
    check(
        msgs[1]["content"][0] == json!({"type":"thinking","thinking":"","signature":"SIG-selftest"}),
        "thinking block sent back unchanged",
    )?;
    let results = msgs[2]["content"].as_array().ok_or("results")?;
    check(results.len() == 3 && results.iter().all(|r| r["type"] == "tool_result"), "all results in one message")?;
    let cpu = results[0]["content"].as_str().unwrap_or("");
    check(results[0]["is_error"] == false && cpu.contains("CPU"), "system_info ran on this machine")?;
    check(results[1]["is_error"] == false, "list_processes ran")?;
    check(
        results[2]["is_error"] == true && results[2]["content"].as_str().is_some_and(|c| c.contains("never read")),
        "keys refused",
    )?;
    let (_, denied) = parse_request(&sent[7])?;
    let last = denied["messages"].as_array().and_then(|m| m.last()).ok_or("denied messages")?;
    check(
        last["content"][0]["is_error"] == true
            && last["content"][0]["content"].as_str().is_some_and(|c| c.contains("denied")),
        "the model is told of a denial",
    )?;

    // Streamed events.
    let streamed: String =
        events.iter().filter_map(|e| if let Event::Text(t) = e { Some(t.as_str()) } else { None }).collect();
    check(streamed.contains("Let me look.") && streamed.contains("Your key [redacted] works"), "answer text streamed")?;
    check(!streamed.contains(KEY), "the key never in the streamed text, even split across pieces")?;
    check(events.iter().all(|e| !format!("{e:?}").contains(KEY)), "the key never in an event")?;
    let tools_run = events.iter().filter(|e| matches!(e, Event::Tool { .. })).count();
    check(tools_run == 7, &format!("7 tool events, not {tools_run}"))?;
    let (_, searched) = parse_request(&sent[10])?;
    let result = searched["messages"].as_array().and_then(|m| m.last()).ok_or("search messages")?;
    check(
        result["content"][0]["content"].as_str().is_some_and(|c| c.contains(&real)),
        "search_files gave the model the citation",
    )?;

    // History and audit: no key; the chain holds; a tampered copy fails.
    let history = fs::read_to_string(state.join("history.jsonl")).map_err(|e| format!("history: {e}"))?;
    check(!history.contains(KEY) && history.contains("buy milk"), "history recorded, redacted")?;
    let audit_path: PathBuf = engine.audit_path().to_path_buf();
    let entries = audit::verify(&audit_path)?;
    let text = fs::read_to_string(&audit_path).map_err(|e| e.to_string())?;
    check(!text.contains(KEY), "the key never in the audit log")?;
    for kind in ["ask", "tool", "approval", "snapshot", "rollback", "provider", "citations", "find"] {
        check(entries.iter().any(|e| e.kind == kind), &format!("audit has a {kind} entry"))?;
    }
    let tampered = state.join("audit-tampered.jsonl");
    fs::write(&tampered, text.replacen("approved", "rejected", 1)).map_err(|e| e.to_string())?;
    check(audit::verify(&tampered).is_err(), "tampered audit log refused")?;
    let mut lines: Vec<&str> = text.lines().collect();
    lines.remove(1);
    fs::write(&tampered, lines.join("\n") + "\n").map_err(|e| e.to_string())?;
    check(audit::verify(&tampered).is_err(), "audit log with an entry removed refused")?;

    // Which snapshot Tier 3 got: the kernel's on AetherionFS, copies
    // elsewhere. On Aetherion (capability scopes answer: v3.2.0 or later) a
    // copy is a failure: the `'P'` snapshot ioctl must have succeeded.
    let snap = entries.iter().find(|e| e.kind == "snapshot").map(|e| e.detail.as_str()).unwrap_or_default();
    let how = if snap.contains(": kernel snapshot ") { "kernel" } else { "copy" };
    if how != "kernel" && sovereign_sdk::caps::supported() {
        return Err(format!("tier 3 fell back to copying files on Aetherion: {snap}"));
    }
    let signed = sign_ins(&mut engine, &mock)?;
    let entries = audit::verify(&audit_path)?;
    let rolled = entries.iter().find(|e| e.kind == "rollback").map(|e| e.detail.as_str()).unwrap_or_default();
    check(
        rolled.contains(&format!("({}", if how == "kernel" { "kernel snapshot" } else { "copy of" })),
        "rollback used the same snapshot",
    )?;
    Ok(format!(
        "{} requests, tier 1 (/proc), tier 2 approved, tier 3 {how} snapshot+rollback, denial, HTTP error, search with checked citations, {signed}, {} audit entries chained, keys redacted",
        sent.len(),
        entries.len()
    ))
}

/// The OpenRouter key and GitHub token the mock endpoints hand out (fake).
const OR_KEY: &str = "sk-or-v1-selftest-0123456789abcdef";
const GH_TOKEN: &str = "gho_selftest0123456789abcdef";

fn json_response(body: &str) -> Vec<u8> {
    format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}", body.len())
        .into_bytes()
}

fn sign_ins(engine: &mut Engine, mock: &MockTransport) -> Result<String, String> {
    let mut config = Config::parse("github_client_id = Iv1.selftest")?;
    let mut s = SignIn::new();
    let url = match s.start(Login::OpenRouter, engine, &config, 0).first() {
        Some(IpcEvent::SignIn { url, .. }) => url.clone(),
        other => return Err(format!("OpenRouter sign-in did not start: {other:?}")),
    };
    let challenge = oauth::query_param(&url, "code_challenge").ok_or("no code challenge")?;
    mock.push(json_response(&format!("{{\"key\":\"{OR_KEY}\"}}")));
    let ev = s.code("selftest-code", engine, &mut config, 1);
    check(
        matches!(ev.first(), Some(IpcEvent::Status(m)) if m.starts_with("Signed in to OpenRouter")),
        "OpenRouter signed in",
    )?;
    check(config.usable(ProviderId::OpenRouter), "OpenRouter usable")?;
    let sent = mock.sent_text();
    let (head, body) = parse_request(sent.last().ok_or("nothing sent")?)?;
    check(head.starts_with("POST /api/v1/auth/keys HTTP/1.1\r\nHost: openrouter.ai"), "OpenRouter key endpoint")?;
    let verifier = body["code_verifier"].as_str().unwrap_or("");
    let digest = <sha2::Sha256 as sha2::Digest>::digest(verifier.as_bytes());
    check(oauth::base64url(&digest) == challenge && body["code"] == "selftest-code", "PKCE S256 verifier")?;

    mock.push(json_response(
        r#"{"device_code":"selftest-device-code","user_code":"SELF-TEST","verification_uri":"https://github.com/login/device","expires_in":900,"interval":5}"#,
    ));
    let ev = s.start(Login::GitHub, engine, &config, 10);
    check(
        matches!(ev.first(), Some(IpcEvent::SignIn { code, .. }) if code == "SELF-TEST"),
        "GitHub device code shown",
    )?;
    mock.push(json_response(r#"{"error":"authorization_pending"}"#));
    mock.push(json_response(r#"{"error":"slow_down","interval":10}"#));
    mock.push(json_response(&format!("{{\"access_token\":\"{GH_TOKEN}\",\"scope\":\"public_repo\"}}")));
    let mut now = 10;
    let mut polls = 0;
    while let Some(wait) = s.wait(now) {
        now += wait;
        s.poll(engine, &mut config, now);
        polls += 1;
        check(polls <= 3, "the device flow ends")?;
    }
    check(
        polls == 3 && now == 10 + 5 + 5 + 10,
        &format!("GitHub polled at the asked intervals ({polls} polls, t={now})"),
    )?;
    check(config.github.as_ref().is_some_and(|t| t.expose() == GH_TOKEN), "GitHub token stored")?;
    for secret in [OR_KEY, GH_TOKEN, verifier, "selftest-device-code", "selftest-code"] {
        check(engine.redact(&format!("x {secret} y")) == "x [redacted] y", "sign-in secrets redacted")?;
    }
    let audit = fs::read_to_string(engine.audit_path()).map_err(|e| e.to_string())?;
    check(audit.contains("signed in to openrouter") && audit.contains("signed in to github"), "sign-ins audited")?;
    check(![OR_KEY, GH_TOKEN, "selftest-device-code"].iter().any(|k| audit.contains(k)), "no token in the audit log")?;
    Ok("OpenRouter PKCE + GitHub device flow".into())
}

#[cfg(test)]
mod tests {
    #[test]
    fn selftest() {
        let s = super::run(&std::env::temp_dir()).expect("selftest");
        assert!(s.contains("audit entries chained"), "{s}");
    }
}
