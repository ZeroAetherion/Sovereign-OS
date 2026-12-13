//! `/bin/sovereign-netd`: serve the network on `@sovereign/net-1`.
//!
//! `--selftest` runs the whole path (DHCP, DNS, sinkhole, TCP, TLS 1.3) on
//! a simulated LAN inside the process, through a real socket.

#![forbid(unsafe_code)]

use std::process::ExitCode;
use std::time::Duration;

use sovereign_netd::link::NoLink;
use sovereign_netd::server::Server;

const NAME: &str = "sovereign-netd";

fn main() -> ExitCode {
    match std::env::args().nth(1).as_deref() {
        Some("-h" | "--help") => {
            println!("usage: {NAME} [--selftest]\n  serve the network on @{}", sovereign_net::proto::SOCKET);
            ExitCode::SUCCESS
        }
        Some("--selftest") => {
            let socket = format!("sovereign/net-selftest-{}", std::process::id());
            match sovereign_netd::selftest(&socket) {
                Ok(summary) => {
                    println!("{NAME}: selftest ok: {summary}");
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("{NAME}: selftest FAILED: {e}");
                    ExitCode::FAILURE
                }
            }
        }
        Some(other) => {
            eprintln!("{NAME}: unknown argument {other:?} (try --help)");
            ExitCode::from(2)
        }
        None => match serve() {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("{NAME}: {e}");
                ExitCode::FAILURE
            }
        },
    }
}

fn serve() -> std::io::Result<()> {
    // Popcorn v3.1.2 has no raw-frame lane for a user-space stack (PUI-11):
    // serve the socket and answer every request `Offline` until it does.
    eprintln!("{NAME}: no network link (Popcorn v3.1.2 has no raw-frame lane, PUI-11); serving offline");
    let mut server = Server::<NoLink>::bind(sovereign_net::proto::SOCKET, None)?;
    loop {
        server.run_once(Duration::from_secs(1))?;
        for line in server.take_log() {
            eprintln!("{NAME}: {line}");
        }
    }
}
