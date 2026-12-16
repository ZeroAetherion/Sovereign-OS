// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! `gabriel-net-angel`: Gabriel's network Angel, the user-space TCP/IP stack of Sovereign OS.
//!
//! * [`link::FrameLink`]: whole Ethernet frames in and out of a NIC (on
//!   Aetherion v3.2.0+: a raw lane of `/dev/aetherion-net`, [`aetherion`];
//!   without one the net angel serves its socket offline);
//! * [`stack::Stack`]: smoltcp over the link, DHCPv4, DNS through the
//!   leased servers, TCP;
//! * [`policy::Policy`]: the telemetry sinkhole and the deny list, checked
//!   before anything leaves the machine;
//! * [`server::Server`]: the private `AF_UNIX` socket programs use through
//!   `sovereign-net` (resolve, connect, then a plain byte stream). TLS runs
//!   in the programs: the net angel never sees keys or plaintext;
//! * [`mock`]: a simulated LAN (DHCP, DNS, a TCP echo and a TLS 1.3 HTTPS
//!   server with a test CA) for tests and [`selftest`].

#![forbid(unsafe_code)]

pub mod aetherion;
pub mod link;
pub mod mock;
pub mod policy;
pub mod server;
pub mod stack;

use std::io::{Read, Write};
use std::time::{Duration, Instant};

use sovereign_net::tls::TlsConfig;
use sovereign_net::{ErrorKind, LinkState, Net};

use crate::mock::{ECHO_PORT, HTTPS_BODY, HTTPS_PORT, SimLink, TEST_HOST};
use crate::policy::Policy;
use crate::server::Server;
use crate::stack::Stack;

fn check(ok: bool, what: &str) -> Result<(), String> {
    if ok { Ok(()) } else { Err(what.to_string()) }
}

/// The whole path on a simulated LAN, through a real socket: the net angel on a
/// thread at the abstract socket `socket`, `sovereign-net` as the client.
/// DHCP lease, DNS lookup, sinkholed name, denied port, TCP echo, TLS 1.3
/// with a verified test certificate (and a refused one), HTTP over it; the
/// sinkholed name and the denied port never reached the wire. Returns a
/// summary line.
pub fn selftest(socket: &str) -> Result<String, String> {
    let stack = Stack::new(SimLink::default(), Policy::builtin());
    let mut server = Server::bind(socket, Some(stack)).map_err(|e| format!("bind @{socket}: {e}"))?;
    // The net angel here, the client on a thread (the net angel's poller stays on this one).
    let name = socket.to_string();
    let client = std::thread::spawn(move || run_client(&name));
    let mut log = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(60);
    while !client.is_finished() {
        if Instant::now() > deadline {
            return Err("the selftest client did not finish in 60 s".into());
        }
        server.run_once(Duration::from_millis(5)).map_err(|e| format!("net angel: {e}"))?;
        log.extend(server.take_log());
    }
    let summary = client.join().map_err(|_| "the selftest client panicked".to_string())??;
    let mut stack = server.into_stack().ok_or("no stack")?;
    let wire = &stack.link().net;
    check(wire.leases >= 1, "no DHCP acknowledgement went out")?;
    check(wire.queries.iter().any(|q| q == TEST_HOST), "the DNS server was never asked for the test host")?;
    check(!wire.queries.iter().any(|q| q.contains("telemetry")), "a sinkholed name reached the DNS server")?;
    // Aetherion drops IPv4 fragments: no query may invite an answer larger
    // than one unfragmented frame.
    check(
        wire.query_wire.iter().all(|q| stack::dns_udp_payload(q).is_some_and(|n| n <= stack::DNS_UDP_PAYLOAD_MAX)),
        "a DNS query advertised a UDP payload above 1232 bytes (or was malformed)",
    )?;
    check(wire.truncated == 0, "a DNS answer was truncated")?;
    check(!wire.syns.iter().any(|(_, p)| *p == 4317), "a SYN to a denied port went out")?;
    check(log.iter().any(|l| l.starts_with("DHCP lease 10.0.2.15/24")), "no lease log line")?;
    Ok(summary)
}

fn run_client(socket: &str) -> Result<String, String> {
    let net = Net::at(socket);
    let start = Instant::now();
    let status = loop {
        let st = net.status().map_err(|e| e.to_string())?;
        if st.state == LinkState::Up {
            break st;
        }
        if start.elapsed() > Duration::from_secs(10) {
            return Err(format!("no DHCP lease in 10 s ({st:?})"));
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let lease_ms = start.elapsed().as_millis();
    check(status.address == Some((mock::CLIENT, 24)), "leased address")?;
    check(status.gateway == Some(mock::GATEWAY), "gateway")?;
    check(status.dns == [mock::DNS_SERVER], "DNS server")?;

    let addrs = net.resolve(TEST_HOST).map_err(|e| format!("resolve {TEST_HOST}: {e}"))?;
    check(addrs == [mock::SERVER], "resolved address")?;
    let e = net.resolve("nosuch.sovereign.internal").err().ok_or("a missing name resolved")?;
    check(e.kind() == Some(ErrorKind::NotFound), "missing name: not NotFound")?;
    let e = net.resolve("telemetry.example.com").err().ok_or("a sinkholed name resolved")?;
    check(e.kind() == Some(ErrorKind::Blocked), "sinkholed name: not Blocked")?;
    let e = net.connect(TEST_HOST, 4317).err().ok_or("a denied port connected")?;
    check(e.kind() == Some(ErrorKind::Blocked), "denied port: not Blocked")?;
    // localhost is answered here (RFC 6761); loopback waits on PUI-27.
    check(net.resolve("localhost").ok() == Some(vec![std::net::Ipv4Addr::LOCALHOST]), "localhost: not 127.0.0.1")?;
    let e = net.connect("localhost", 43117).err().ok_or("a loopback connection was made")?;
    check(
        e.kind() == Some(ErrorKind::Refused) && e.to_string().contains(sovereign_net::proto::LOOPBACK_REFUSED),
        "loopback: not refused with its reason",
    )?;

    let mut echo = net.connect(TEST_HOST, ECHO_PORT).map_err(|e| format!("echo connect: {e}"))?;
    let payload: Vec<u8> = (0..100_000u32).map(|i| (i % 251) as u8).collect();
    // 100 kB fits the socket buffers both ways: write it all, then read.
    echo.write_all(&payload).map_err(|e| format!("echo write: {e}"))?;
    echo.shutdown_write().map_err(|e| format!("echo shutdown: {e}"))?;
    let mut back = Vec::new();
    echo.read_to_end(&mut back).map_err(|e| format!("echo read: {e}"))?;
    check(back == payload, "the echo came back different")?;

    let tls = TlsConfig::with_roots(&[sovereign_net::testing::CA_DER]).map_err(|e| e.to_string())?;
    let tcp = net.connect(TEST_HOST, HTTPS_PORT).map_err(|e| format!("https connect: {e}"))?;
    let mut s = tls.connect(tcp, TEST_HOST).map_err(|e| format!("TLS: {e}"))?;
    check(s.conn.protocol_version() == Some(rustls::ProtocolVersion::TLSv1_3), "not TLS 1.3")?;
    s.write_all(format!("GET / HTTP/1.1\r\nHost: {TEST_HOST}\r\nConnection: close\r\n\r\n").as_bytes())
        .map_err(|e| format!("https write: {e}"))?;
    let mut resp = Vec::new();
    s.read_to_end(&mut resp).map_err(|e| format!("https read: {e}"))?;
    let resp = String::from_utf8_lossy(&resp);
    check(resp.starts_with("HTTP/1.1 200 OK") && resp.ends_with(HTTPS_BODY), "unexpected HTTPS response")?;

    let other = TlsConfig::with_roots(&[sovereign_net::testing::OTHER_CA_DER]).map_err(|e| e.to_string())?;
    let tcp = net.connect(TEST_HOST, HTTPS_PORT).map_err(|e| format!("https connect: {e}"))?;
    check(other.connect(tcp, TEST_HOST).is_err(), "a certificate from an untrusted CA was accepted")?;

    let st = net.status().map_err(|e| e.to_string())?;
    check(st.blocked >= 1, "the sinkhole counted nothing")?;
    Ok(format!(
        "lease {}/24 in {lease_ms} ms, DNS, sinkhole, deny list, localhost, TCP echo {} bytes, TLS 1.3 HTTPS verified",
        mock::CLIENT,
        payload.len()
    ))
}

#[cfg(test)]
mod tests {
    #[test]
    fn selftest_on_the_simulated_lan() {
        let socket = format!("gabriel-net-angel-test-{}", std::process::id());
        let summary = super::selftest(&socket).expect("selftest");
        assert!(summary.contains("TLS 1.3"), "{summary}");
    }
}
