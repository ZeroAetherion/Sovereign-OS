// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! `compat-cli-mock login [--smoke | --port P --state S --verifier V]`:
//! the stand-in CLI's sign-in (TEST-ONLY; see the library). Without options
//! it takes an ephemeral port and a random state and verifier, as `claude
//! auth login` does; `--smoke` fixes all three (the library's `SMOKE_*`),
//! so the host can render the same consent page the guest's browser shows
//! and the smoke test types a short line.

#![forbid(unsafe_code)]

use std::io::Write;
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::Path;
use std::process::{Command, ExitCode};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use compat_cli_mock::{
    AUTHORIZE, DEFAULT_CA, Login, TOKEN_ADDR, TOKEN_HOST, WAIT, XDG_OPEN, banner, exchange, pem_certificates, random,
    save, wait_callback,
};
use sovereign_net::tls::TlsConfig;

const USAGE: &str = "usage: compat-cli-mock login [--smoke | --port P --state S --verifier V]";

#[derive(Debug, Default)]
struct Options {
    port: u16,
    state: Option<String>,
    verifier: Option<String>,
}

fn options(args: &[String]) -> Result<Options, String> {
    let Some(("login", mut rest)) = args.split_first().map(|(c, r)| (c.as_str(), r)) else {
        return Err(USAGE.into());
    };
    let mut o = Options::default();
    if let [flag] = rest
        && flag == "--smoke"
    {
        o.port = compat_cli_mock::SMOKE_PORT;
        o.state = Some(compat_cli_mock::SMOKE_STATE.into());
        o.verifier = Some(compat_cli_mock::SMOKE_VERIFIER.into());
        return Ok(o);
    }
    while let [flag, value, more @ ..] = rest {
        match flag.as_str() {
            "--port" => o.port = value.parse().map_err(|_| format!("not a port: {value}"))?,
            "--state" => o.state = Some(value.clone()),
            "--verifier" => o.verifier = Some(value.clone()),
            _ => return Err(USAGE.into()),
        }
        rest = more;
    }
    if rest.is_empty() { Ok(o) } else { Err(USAGE.into()) }
}

fn run(o: Options) -> Result<(), String> {
    let verifier = match o.verifier {
        Some(v) => v,
        None => random(32).map_err(|e| format!("/dev/urandom: {e}"))?,
    };
    let state = match o.state {
        Some(s) => s,
        None => random(16).map_err(|e| format!("/dev/urandom: {e}"))?,
    };
    let listener =
        TcpListener::bind((Ipv4Addr::LOCALHOST, o.port)).map_err(|e| format!("listen on 127.0.0.1:{}: {e}", o.port))?;
    let port = listener.local_addr().map_err(|e| format!("listener: {e}"))?.port();
    let login = Login::new(port, state, verifier)?;
    let url = login.authorize_url(AUTHORIZE);
    println!("Opening Sovereign Browser to sign in (listening on 127.0.0.1:{port}).");
    println!("If it does not open, visit:\n{url}");
    let opener = Command::new(XDG_OPEN).arg(&url).spawn();
    if let Err(e) = &opener {
        eprintln!("compat-cli-mock: {XDG_OPEN}: {e}");
    }
    let code = wait_callback(&listener, &login, WAIT, &mut |m| eprintln!("compat-cli-mock: {m}"));
    if let Ok(mut child) = opener {
        let _ = child.wait();
    }
    let code = code?;
    println!("Back from the browser; exchanging the code with {TOKEN_HOST}.");
    let ca = std::env::var("SSL_CERT_FILE").unwrap_or_else(|_| DEFAULT_CA.into());
    let pem = std::fs::read_to_string(&ca).map_err(|e| format!("{ca}: {e}"))?;
    let ders = pem_certificates(&pem);
    if ders.is_empty() {
        return Err(format!("{ca}: no certificate"));
    }
    let roots: Vec<&[u8]> = ders.iter().map(Vec::as_slice).collect();
    let tls = TlsConfig::with_roots(&roots).map_err(|e| format!("{ca}: {e}"))?;
    let tcp = TcpStream::connect_timeout(&SocketAddr::V4(TOKEN_ADDR), Duration::from_secs(20))
        .map_err(|e| format!("connect {TOKEN_ADDR}: {e}"))?;
    tcp.set_read_timeout(Some(Duration::from_secs(20))).map_err(|e| e.to_string())?;
    let tokens = exchange(&tls, tcp, TOKEN_HOST, &login, &code)?;
    let home = std::env::var("HOME").map_err(|_| "HOME is not set".to_string())?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let path = save(Path::new(&home), &tokens, now).map_err(|e| format!("saving the credentials: {e}"))?;
    let mut out = std::io::stdout();
    out.write_all(banner(&tokens, &path).as_bytes()).and_then(|()| out.flush()).map_err(|e| e.to_string())
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match options(&args).and_then(run) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("compat-cli-mock: {e}");
            ExitCode::from(1)
        }
    }
}
