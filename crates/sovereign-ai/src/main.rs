// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! `/bin/sovereign-ai`: the assistant behind the Quick Box (a desktop-session
//! program: the compositor starts, restarts and stops it).
//!
//! Serves [`ipc::SOCKET`] to its parent only (the compositor starts it),
//! one client at a time. Keys come from `/etc/sovereign-ai/keys` (written
//! by `cargo xtask usb-image --secrets FILE`, opt-in) or are typed into the
//! Quick Box; state (history, audit log, snapshots) is under
//! `/var/lib/sovereign-ai`, on the RAM root: gone at power-off.
//!
//! At start it drops every kernel capability it does not need (Aetherion
//! v3.2.0 `PR_AETHERION_CAPS`): it keeps the volume (files, and EXECUTE for
//! Tier-3 directory snapshots) and gives up the GPU, input devices, power,
//! the network device and its policy (it reaches the network through
//! `gabriel-net-angel`'s socket), block lanes, attestation and the bus namespace; the
//! processes it could fork get nothing.
//!
//! `--selftest` runs the engine end to end against a scripted provider;
//! `--audit [FILE]` verifies the audit log's hash chain and prints it.

#![forbid(unsafe_code)]

use std::cell::RefCell;
use std::io::{self, Read, Write};
use std::path::Path;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use sovereign_ai::audit;
use sovereign_ai::config::{self, Config};
use sovereign_ai::decks::Profile;
use sovereign_ai::engine::{self, Engine, Outcome};
use sovereign_ai::ipc::{self, Event, Request};
use sovereign_ai::provider::ProviderId;
use sovereign_ai::secret::{Redactor, Secret};
use sovereign_ai::signin::{self, SignIn};
use sovereign_ai::tools::Tools;
use sovereign_ai::transport::NetTransport;
use sovereign_sdk::caps::{self, Kind};
use sovereign_sdk::poll::Poller;
use sovereign_sdk::unix::{Listener, Stream};

const NAME: &str = "sovereign-ai";

/// One console line in one `write`, so it never splits another process's
/// line (the assistant shares the console with the desktop session).
macro_rules! say {
    ($($arg:tt)*) => { say(&format!($($arg)*)) };
}

fn say(line: &str) {
    let _ = io::stderr().write_all(format!("{NAME}: {line}\n").as_bytes());
}
const STATE_DIR: &str = "/var/lib/sovereign-ai";
const KEYS_DIR: &str = "/etc/sovereign-ai";

fn main() -> ExitCode {
    match std::env::args().nth(1).as_deref() {
        Some("-h" | "--help") => {
            println!(
                "usage: {NAME} [--selftest | --audit [FILE]]\n  serve the assistant to the compositor on @{}",
                ipc::SOCKET
            );
            ExitCode::SUCCESS
        }
        Some("--selftest") => match sovereign_ai::selftest::run(&std::env::temp_dir()) {
            Ok(summary) => {
                println!("{NAME}: selftest ok: {summary}");
                ExitCode::SUCCESS
            }
            Err(e) => {
                say!("selftest FAILED: {e}");
                ExitCode::FAILURE
            }
        },
        Some("--audit") => {
            let default = format!("{STATE_DIR}/audit.jsonl");
            let path = std::env::args().nth(2).unwrap_or(default);
            match audit::verify(Path::new(&path)) {
                Ok(entries) => {
                    println!(
                        "{NAME}: audit {path}: {} entries, hash chain verified ({}'s record)",
                        entries.len(),
                        audit::CHOIR
                    );
                    for e in &entries {
                        println!("  #{} {}: {}", e.seq, e.kind, e.detail);
                    }
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    say!("audit {path}: FAILED: {e}");
                    ExitCode::FAILURE
                }
            }
        }
        Some(other) => {
            say!("unknown argument {other:?} (try --help)");
            ExitCode::from(2)
        }
        None => match serve() {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                say!("{e}");
                ExitCode::FAILURE
            }
        },
    }
}

fn load_config() -> Config {
    match std::fs::read_to_string(config::KEYS_FILE) {
        Ok(text) => Config::parse(&text).unwrap_or_else(|e| {
            // Line and setting only: never a value.
            say!("{}: {e}; ignoring the file", config::KEYS_FILE);
            Config::default()
        }),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Config::default(),
        Err(e) => {
            say!("{}: {e}", config::KEYS_FILE);
            Config::default()
        }
    }
}

/// Keep only what the assistant needs of the kernel's capabilities.
fn drop_capabilities() {
    if !caps::supported() {
        say!("kernel capability scopes unavailable; tiers are enforced in this process only");
        return;
    }
    let mut dropped = Vec::new();
    for k in Kind::RESTRICTABLE.into_iter().filter(|k| *k != Kind::Volume) {
        match caps::restrict(k, 0) {
            Ok(()) => dropped.push(k.name()),
            Err(e) if e.raw_os_error() == Some(2) => {} // not held
            Err(e) => say!("could not drop the {} capability: {e}", k.name()),
        }
    }
    if let Err(e) = caps::set_child_scope(None, 0) {
        say!("could not empty the child scope: {e}");
    }
    let kept: Vec<String> = caps::list().unwrap_or_default().iter().map(ToString::to_string).collect();
    say!("kernel capabilities: kept {}; dropped {}", kept.join(", "), dropped.join(", "));
}

fn serve() -> io::Result<()> {
    drop_capabilities();
    let mut config = load_config();
    let redactor = Redactor::new();
    for s in config.secrets() {
        redactor.add(&s);
    }
    let transport = NetTransport::new()?;
    let tools = Tools::new(Path::new(STATE_DIR), Path::new(KEYS_DIR));
    let provider = config.get(config.current).build();
    let mut engine = Engine::new(provider, Box::new(transport), tools, redactor, Path::new(STATE_DIR))?;
    engine.audit("start", &format!("{NAME} {} using {}", env!("CARGO_PKG_VERSION"), config.current));

    let listener = Listener::bind(ipc::SOCKET).map_err(io::Error::other)?;
    let parent = std::os::unix::process::parent_id();
    say!("serving @{} (providers ready: {})", ipc::SOCKET, usable_names(&config));
    let mut poller = Poller::new().map_err(io::Error::other)?;
    poller.add(&listener, 0).map_err(io::Error::other)?;
    let mut signin = SignIn::new();
    let clock = Instant::now();
    loop {
        poller.wait(None).map_err(io::Error::other)?;
        let Some(client) = listener.accept().map_err(io::Error::other)? else { continue };
        client.set_nonblocking(false).map_err(io::Error::other)?;
        // Only the compositor that started us may ask (or approve).
        if client.peer_pid() != Some(parent) {
            say!("refused a client that is not the compositor");
            continue;
        }
        if let Err(e) = session(&client, &mut engine, &mut config, &mut signin, clock) {
            say!("client gone: {e}");
        }
    }
}

fn usable_names(config: &Config) -> String {
    let v: Vec<&str> = ProviderId::ALL.iter().filter(|p| config.usable(**p)).map(|p| p.name()).collect();
    if v.is_empty() { "none, keys can be typed into the Quick Box".into() } else { v.join(", ") }
}

fn send(mut s: &Stream, e: &Event) -> io::Result<()> {
    s.write_all(&e.encode())
}

fn read_request(mut s: &Stream) -> io::Result<Option<Request>> {
    let mut h = [0u8; ipc::HEADER];
    match s.read_exact(&mut h) {
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        r => r?,
    }
    let (op, len) = ipc::header(&h).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    let mut payload = vec![0u8; len];
    s.read_exact(&mut payload)?;
    Request::decode(op, &payload).map(Some).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

fn outcome(s: &Stream, o: Outcome) -> io::Result<()> {
    send(
        s,
        &match o {
            Outcome::Answer(t) => Event::Answer(t),
            Outcome::Approval(a) => Event::Approval {
                id: a.id,
                tier: a.tier,
                worker: a.worker,
                tool: a.tool,
                summary: a.summary,
                diff: a.diff,
            },
            Outcome::Failed(f) => Event::Failed(f),
        },
    )
}

fn session(
    s: &Stream,
    engine: &mut Engine,
    config: &mut Config,
    signin: &mut SignIn,
    clock: Instant,
) -> io::Result<()> {
    let now = || clock.elapsed().as_secs();
    match read_request(s)? {
        Some(Request::Hello { version }) if version == ipc::VERSION => {
            send(s, &signin::ready(config))?;
            send(s, &signin::accounts(config))?;
        }
        _ => return Err(io::Error::new(io::ErrorKind::InvalidData, "expected Hello")),
    }
    let send_err = RefCell::new(None);
    let mut sink = |e: engine::Event| {
        let e = match e {
            engine::Event::Text(t) => Event::Text(t),
            engine::Event::Tool { tier, worker, summary } => Event::Tool { tier, worker, summary },
        };
        let mut failed = send_err.borrow_mut();
        if failed.is_none()
            && let Err(err) = send(s, &e)
        {
            *failed = Some(err);
        }
    };
    let mut poller = Poller::new().map_err(io::Error::other)?;
    poller.add(s, 0).map_err(io::Error::other)?;
    loop {
        // A device sign-in polls GitHub between requests.
        if let Some(wait) = signin.wait(now()) {
            if wait == 0 {
                for e in signin.poll(engine, config, now()) {
                    send(s, &e)?;
                }
                continue;
            }
            if poller.wait(Some(Duration::from_secs(wait))).map_err(io::Error::other)?.is_empty() {
                continue;
            }
        }
        let Some(req) = read_request(s)? else { break };
        match req {
            Request::Hello { .. } => return Err(io::Error::new(io::ErrorKind::InvalidData, "second Hello")),
            Request::Ask(q) => {
                if let Err(e) = signin.refresh(engine, config, now()) {
                    send(s, &Event::Failed(e))?;
                    continue;
                }
                if !config.usable(config.current) {
                    send(
                        s,
                        &Event::Failed(format!("no API key for {}: type one into the Quick Box first", config.current)),
                    )?;
                    continue;
                }
                let o = engine.ask(&q, &mut sink);
                outcome(s, o)?;
            }
            Request::Find(q) => {
                let o = engine.find(&q);
                outcome(s, o)?;
            }
            Request::Probe => {
                let o = engine.probe();
                outcome(s, o)?;
            }
            Request::Decide { id, approve } => {
                let o = engine.decide(id, approve, &mut sink);
                outcome(s, o)?;
            }
            Request::SetKey { provider, key } => {
                let key = Secret::new(&key);
                if key.is_empty() {
                    send(s, &Event::Failed("an empty key".into()))?;
                    continue;
                }
                engine.learn_secret(&key);
                config.set_key(provider, key);
                engine.audit("key", &format!("a key was set for {provider} (in RAM for this boot)"));
                if provider == config.current {
                    engine.set_provider(config.get(provider).build());
                }
                send(s, &Event::Status(format!("key set for {provider}")))?;
                send(s, &signin::ready(config))?;
                send(s, &signin::accounts(config))?;
            }
            Request::UseProvider(p) => {
                config.current = p;
                engine.set_provider(config.get(p).build());
                send(s, &signin::ready(config))?;
                send(s, &signin::accounts(config))?;
            }
            Request::Rollback(id) => {
                let e = match engine.rollback(&id) {
                    Ok(m) => Event::Status(m),
                    Err(e) => Event::Failed(e),
                };
                send(s, &e)?;
            }
            Request::Reset => {
                engine.reset();
                send(s, &Event::Status("new conversation".into()))?;
            }
            Request::SetLocal { url, model } => match config.set_local(&url, &model) {
                Ok(()) => {
                    config.current = ProviderId::Local;
                    engine.set_provider(config.get(ProviderId::Local).build());
                    engine.audit("provider", &format!("local model server {url}, model {model}"));
                    send(s, &signin::ready(config))?;
                    send(s, &signin::accounts(config))?;
                }
                Err(e) => send(s, &Event::Failed(e))?,
            },
            Request::Profile(text) => {
                let p = Profile::parse(&text);
                say!(
                    "hardware profile from the desktop: {} threads, {} MiB, {}",
                    p.threads,
                    p.mem_mib,
                    p.display_line()
                );
                engine.set_profile(p);
            }
            Request::Login(which) => {
                for e in signin.start(which, engine, config, now()) {
                    send(s, &e)?;
                }
                if let Some(url) = signin.take_page()
                    && let Some(e) = SignIn::open_page(engine, &url)
                {
                    send(s, &e)?;
                }
            }
            Request::Code(text) => {
                for e in signin.code(&text, engine, config, now()) {
                    send(s, &e)?;
                }
            }
            Request::Accounts => send(s, &signin::accounts(config))?,
            Request::CancelLogin => {
                for e in signin.cancel(engine) {
                    send(s, &e)?;
                }
            }
        }
        if let Some(e) = send_err.borrow_mut().take() {
            return Err(e);
        }
    }
    Ok(())
}
