// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! `/bin/gabriel-net-angel`: Gabriel's network Angel (`/etc/angels/gabriel-net.angel`):
//! serve the network on `@sovereign/net-1`, carry programs' `AF_INET`
//! sockets as Aetherion's provider (`/dev/aetherion-inet`, when init opened
//! the capability for it) and answer their DNS questions on
//! `127.0.0.53:53`.
//!
//! `--selftest` runs the whole path (DHCP, DNS, sinkhole, TCP, TLS 1.3) on
//! a simulated LAN inside the process, through a real socket.

#![forbid(unsafe_code)]

use std::io::{self, Write as _};
use std::process::ExitCode;
use std::time::Duration;

use gabriel_net_angel::aetherion::{self, AetherionLink};
use gabriel_net_angel::link::{FrameLink, NoLink};
use gabriel_net_angel::policy::{self, Policy};
use gabriel_net_angel::server::Server;
use gabriel_net_angel::stack::Stack;
use gabriel_net_angel::stub;
use sovereign_sdk::net::{NetDevice, NicInfo};

const NAME: &str = "gabriel-net-angel";

/// One console line in one `write`, so it never splits another process's
/// line (the net angel shares the console with the session).
macro_rules! say {
    ($($arg:tt)*) => { say(&format!($($arg)*)) };
}

fn say(line: &str) {
    let _ = io::stderr().write_all(format!("{NAME}: {line}\n").as_bytes());
}

fn main() -> ExitCode {
    match std::env::args().nth(1).as_deref() {
        Some("-h" | "--help") => {
            println!("usage: {NAME} [--selftest]\n  serve the network on @{}", sovereign_net::proto::SOCKET);
            ExitCode::SUCCESS
        }
        Some("--selftest") => {
            let socket = format!("sovereign/net-selftest-{}", std::process::id());
            match gabriel_net_angel::selftest(&socket) {
                Ok(summary) => {
                    println!("{NAME}: selftest ok: {summary}");
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    say!("selftest FAILED: {e}");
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

fn serve() -> io::Result<()> {
    let socket = sovereign_net::proto::SOCKET;
    let (dev, nic) = match find_nic() {
        Ok(found) => found,
        Err(why) => {
            say!("no network link ({why}); serving offline");
            let mut server = Server::<NoLink>::bind(socket, None)?;
            server.set_offline_reason(&why);
            serve_dns(&mut server);
            return run(&mut server, |_| None);
        }
    };
    let link = match AetherionLink::open(&dev, &nic) {
        Ok(l) => l,
        Err(e) => {
            let why = format!("raw lane on NIC {} ({}): {e}", nic.nic, nic.driver);
            say!("no network link ({why}); serving offline");
            let mut server = Server::<NoLink>::bind(socket, None)?;
            server.set_offline_reason(&why);
            serve_dns(&mut server);
            return run(&mut server, |_| None);
        }
    };
    say!("using NIC {} ({}): raw lane {} open, asking for a DHCP lease", nic.nic, nic.driver, link.lane().stream());
    match aetherion::mirror_policy(&dev) {
        Ok((rules, builtin, added)) => {
            say!("kernel blackhole: {rules} rules ({builtin} built-in), {added} added for the net angel's deny list")
        }
        Err(e) => say!("kernel blackhole: the net angel's deny list not added ({e}); the net angel still enforces it"),
    }
    drop(dev);
    let stack = Stack::new(link, policy());
    let mut server = Server::bind(socket, Some(stack))?;
    server.watch_lane()?;
    match sovereign_sdk::inet::Provider::open() {
        Ok(p) => {
            server.serve_inet(p)?;
            say!(
                "AF_INET provider registered ({}): programs' sockets beyond loopback pass the deny list",
                sovereign_sdk::inet::DEVICE
            )
        }
        Err(e) => {
            say!("AF_INET provider not registered ({}: {e}); programs reach loopback only", sovereign_sdk::inet::DEVICE)
        }
    }
    serve_dns(&mut server);
    run(&mut server, |s| s.stack().and_then(|st| st.link().take_failure()))
}

/// The DNS stub programs ask (`/etc/resolv.conf`).
fn serve_dns<L: FrameLink>(server: &mut Server<L>) {
    match server.serve_dns(stub::ADDRESS) {
        Ok(at) => say!("DNS stub on {at} (UDP and TCP): the sinkhole and the blocklist apply to programs' lookups"),
        Err(e) => say!("DNS stub not serving on {} ({e}); programs' lookups fail", stub::ADDRESS),
    }
}

/// The built-in rules, the ad/tracker blocklist and the owner's own list.
fn policy() -> Policy {
    let mut p = Policy::default();
    let extra = match std::fs::read_to_string(policy::USER_LIST) {
        Ok(text) => match p.add_list(&text) {
            Ok(n) => format!(" + {n} from {}", policy::USER_LIST),
            Err(e) => format!(" ({}: {e}; ignored)", policy::USER_LIST),
        },
        Err(_) => String::new(),
    };
    say!("blocklist: {} ad/tracker domains sinkholed at DNS{extra}", sovereign_net::blocklist::DOMAINS.len());
    p
}

/// `/dev/aetherion-net` and the NIC to use, or why there is none.
fn find_nic() -> Result<(NetDevice, NicInfo), String> {
    let dev = NetDevice::open().map_err(|e| format!("{}: {e}", sovereign_sdk::net::DEVICE))?;
    let nics = dev.nics().map_err(|e| format!("NIC list: {e}"))?;
    for n in &nics {
        say!("found NIC {}: {n}", n.nic);
    }
    let nic = aetherion::choose(&nics).cloned().ok_or("the kernel drives no NIC")?;
    Ok((dev, nic))
}

/// Serve until a fatal error; `broken` reports a link that failed for good
/// (init then restarts the net angel).
fn run<L: FrameLink>(server: &mut Server<L>, broken: impl Fn(&mut Server<L>) -> Option<String>) -> io::Result<()> {
    loop {
        server.run_once(Duration::from_secs(1))?;
        for line in server.take_log() {
            say!("{line}");
        }
        if let Some(why) = broken(server) {
            return Err(io::Error::other(format!("link failed: {why}")));
        }
    }
}
