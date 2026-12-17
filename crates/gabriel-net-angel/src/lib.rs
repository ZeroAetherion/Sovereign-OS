// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! `gabriel-net-angel`: Gabriel's network Angel, the user-space TCP/IP stack of Sovereign OS.
//!
//! * [`link::FrameLink`]: whole Ethernet frames in and out of a NIC (on
//!   Aetherion v3.2.0+: a raw lane of `/dev/aetherion-net`, [`aetherion`];
//!   without one the net angel serves its socket offline);
//! * [`stack::Stack`]: smoltcp over the link, DHCPv4, DNS through the
//!   leased servers ([`resolver`]: queries advertise at most 1232 bytes,
//!   since Aetherion drops IPv4 fragments; a truncated answer is asked
//!   again over TCP), TCP;
//! * [`policy::Policy`]: the telemetry sinkhole and the deny list, checked
//!   before anything leaves the machine;
//! * [`server::Server`]: the private `AF_UNIX` socket programs use through
//!   `sovereign-net` (resolve, connect, then a plain byte stream; a
//!   `localhost` connection relayed to the kernel's loopback for the
//!   browser and the assistant). TLS runs in the programs: the net angel
//!   never sees keys or plaintext;
//! * [`inet::Carrier`]: Aetherion's `AF_INET` provider
//!   (`/dev/aetherion-inet`): every program's socket beyond loopback,
//!   carried by the stack under the same policy;
//! * [`stub::Stub`]: the DNS stub programs ask on `127.0.0.53`;
//! * [`mock`]: a simulated LAN (DHCP, DNS, a TCP and a UDP echo and a TLS
//!   1.3 HTTPS server with a test CA) for tests and [`selftest`].

#![forbid(unsafe_code)]

pub mod aetherion;
pub mod inet;
pub mod link;
pub mod mock;
pub mod policy;
pub mod resolver;
pub mod server;
pub mod stack;
pub mod stub;

use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, TcpListener, UdpSocket};
use std::time::{Duration, Instant};

use sovereign_sdk::inet::{Command, EventOp, SimKernel, errno};

use sovereign_net::tls::TlsConfig;
use sovereign_net::{ErrorKind, LinkState, Net};

use crate::inet::Script;
use crate::mock::{ECHO_PORT, HTTPS_BODY, HTTPS_PORT, SimLink, TEST_HOST};
use crate::policy::Policy;
use crate::server::Server;
use crate::stack::Stack;

fn check(ok: bool, what: &str) -> Result<(), String> {
    if ok { Ok(()) } else { Err(what.to_string()) }
}

/// The whole path on a simulated LAN, through a real socket: the net angel on a
/// thread at the abstract socket `socket`, `sovereign-net` as the client.
/// DHCP lease, DNS lookup (and an answer too large for UDP, asked again
/// over TCP), sinkholed name, denied port, TCP echo, TLS 1.3
/// with a verified test certificate (and a refused one), HTTP over it; the
/// sinkholed name and the denied port never reached the wire. Then the
/// rest of what programs see: `localhost` relayed to the kernel's loopback
/// (an echo on `127.0.0.1`), the DNS stub on a loopback port (UDP and
/// TCP, the sinkhole as `NXDOMAIN`), and the `AF_INET` provider against a
/// simulated kernel side (a TCP echo through the rings, port 53 and a
/// denied port refused, a UDP echo). Returns a summary line.
pub fn selftest(socket: &str) -> Result<String, String> {
    let stack = Stack::new(SimLink::default(), Policy::builtin());
    let mut server = Server::bind(socket, Some(stack)).map_err(|e| format!("bind @{socket}: {e}"))?;
    let dns = server
        .serve_dns(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0))
        .map_err(|e| format!("the DNS stub on 127.0.0.1: {e}"))?;
    let (seat, script) = Script::new();
    server.carry_for(Box::new(seat));
    // The net angel here, the client on a thread (the net angel's poller stays on this one).
    let name = socket.to_string();
    let client = std::thread::spawn(move || run_client(&name, dns, &script));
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
    // Only the large answer was truncated, and it came again over TCP.
    check(wire.truncated == 1 && wire.tcp_queries() == 1, "the large DNS answer did not come over TCP")?;
    check(
        log.iter().any(|l| l.contains(&format!("DNS answer for {} too large for UDP", mock::MANY_HOST))),
        "no TCP fallback log line",
    )?;
    check(!wire.syns.iter().any(|(_, p)| *p == 4317), "a SYN to a denied port went out")?;
    check(log.iter().any(|l| l.starts_with("DHCP lease 10.0.2.15/24")), "no lease log line")?;
    check(
        !wire.query_wire.is_empty() && !wire.queries.iter().any(|q| q.contains("doubleclick")),
        "the stub's blocked name left",
    )?;
    check(log.iter().any(|l| l.starts_with("relayed the net angel (pid ")), "no relay log line")?;
    check(
        log.iter().any(|l| l.contains("refused pid 4242's connection to 10.0.2.10:53")),
        "no log line for the refused port-53 connection",
    )?;
    Ok(summary)
}

/// A DNS query for `name` (type A, recursion desired).
fn dns_query(id: u16, name: &str) -> Vec<u8> {
    let mut m = vec![(id >> 8) as u8, id as u8, 1, 0, 0, 1, 0, 0, 0, 0, 0, 0];
    for l in name.split('.') {
        m.push(l.len() as u8);
        m.extend_from_slice(l.as_bytes());
    }
    m.extend_from_slice(&[0, 0, 1, 0, 1]);
    m
}

/// The stub answers over UDP and TCP; a sinkholed name is `NXDOMAIN`.
fn ask_stub(dns: SocketAddr) -> Result<(), String> {
    let u = UdpSocket::bind("127.0.0.1:0").map_err(|e| format!("UDP socket: {e}"))?;
    u.set_read_timeout(Some(Duration::from_secs(10))).map_err(|e| e.to_string())?;
    let ask = |id: u16, name: &str| -> Result<Vec<u8>, String> {
        u.send_to(&dns_query(id, name), dns).map_err(|e| format!("stub send: {e}"))?;
        let mut buf = [0u8; 1500];
        let n = u.recv(&mut buf).map_err(|e| format!("stub answer for {name}: {e}"))?;
        Ok(buf[..n].to_vec())
    };
    let labels = resolver::labels(TEST_HOST).ok_or("labels")?;
    let a = ask(1, TEST_HOST)?;
    check(
        resolver::parse_reply(&a, 1, &labels, false) == Some(resolver::Reply::Addresses(vec![mock::SERVER])),
        "the stub's UDP answer for the test host",
    )?;
    let blocked = ask(2, "ads.doubleclick.net")?;
    check(blocked[3] & 0x0f == 3, "a sinkholed name was not NXDOMAIN at the stub")?;
    let mut t = std::net::TcpStream::connect(dns).map_err(|e| format!("stub over TCP: {e}"))?;
    t.set_read_timeout(Some(Duration::from_secs(10))).map_err(|e| e.to_string())?;
    t.write_all(&resolver::tcp_frame(&dns_query(3, TEST_HOST))).map_err(|e| e.to_string())?;
    let mut len = [0u8; 2];
    t.read_exact(&mut len).map_err(|e| format!("stub TCP answer: {e}"))?;
    let mut msg = vec![0u8; usize::from(u16::from_be_bytes(len))];
    t.read_exact(&mut msg).map_err(|e| format!("stub TCP answer: {e}"))?;
    check(
        resolver::parse_reply(&msg, 3, &labels, true) == Some(resolver::Reply::Addresses(vec![mock::SERVER])),
        "the stub's TCP answer for the test host",
    )
}

/// `localhost` through the net angel reaches an echo on the kernel's
/// loopback.
fn relay_localhost(net: &Net) -> Result<(), String> {
    let l = TcpListener::bind("127.0.0.1:0").map_err(|e| format!("loopback listener: {e}"))?;
    let port = l.local_addr().map_err(|e| e.to_string())?.port();
    let echo = std::thread::spawn(move || -> std::io::Result<()> {
        let (mut s, _) = l.accept()?;
        let mut b = Vec::new();
        s.read_to_end(&mut b)?;
        s.write_all(&b)
    });
    let mut s = net.connect("localhost", port).map_err(|e| format!("relay to 127.0.0.1:{port}: {e}"))?;
    s.write_all(b"over the kernel's loopback").map_err(|e| e.to_string())?;
    s.shutdown_write().map_err(|e| e.to_string())?;
    let mut back = Vec::new();
    s.read_to_end(&mut back).map_err(|e| format!("relay read: {e}"))?;
    let _ = echo.join();
    check(back == b"over the kernel's loopback", "the relayed echo came back different")?;
    // Nothing listens on the port any more: refused with the far end's words.
    let e = net.connect("127.0.0.1", port).err().ok_or("a closed loopback port connected")?;
    check(
        e.kind() == Some(ErrorKind::Refused)
            && e.to_string().contains(&sovereign_net::proto::refused(Ipv4Addr::LOCALHOST, port)),
        "a closed loopback port: not refused with its reason",
    )
}

/// Drive the simulated kernel side until `done` holds for what came back.
fn await_commands(script: &Script, what: &str, done: impl Fn(&[Command]) -> bool) -> Result<Vec<Command>, String> {
    let mut seen = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !done(&seen) {
        if Instant::now() > deadline {
            return Err(format!("provider: {what}: no answer in 10 s ({seen:?})"));
        }
        std::thread::sleep(Duration::from_millis(2));
        seen.extend(script.commands());
    }
    Ok(seen)
}

/// The provider against a simulated kernel: refusals, a TCP echo through
/// the rings, a UDP echo.
fn carry(script: &Script) -> Result<(), String> {
    script.socket(1, 4242, true, mock::SERVER, 53);
    script.socket(2, 4242, true, mock::SERVER, 4317);
    let seen = await_commands(script, "refusals", |c| c.len() >= 2)?;
    check(seen.contains(&Command::Refused { sock: 1, err: errno::EACCES }), "port 53 not refused EACCES")?;
    check(seen.contains(&Command::Refused { sock: 2, err: errno::ECONNREFUSED }), "a denied port not ECONNREFUSED")?;

    script.socket(3, 4242, true, mock::SERVER, ECHO_PORT);
    await_commands(script, "connect", |c| c.iter().any(|c| matches!(c, Command::Connected { sock: 3, .. })))?;
    let data: Vec<u8> = (0..20_000u32).map(|i| (i % 249) as u8).collect();
    let sent = script.program(3, |k| k.send(&data)).ok_or("socket 3")?;
    check(sent == data.len(), "the transmit ring took less than 20 kB")?;
    script.event(3, EventOp::Tx, 0);
    let mut back = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(10);
    while back.len() < data.len() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(2));
        back.extend(script.program(3, SimKernel::recv).ok_or("socket 3")?);
        script.event(3, EventOp::RxRoom, 0);
    }
    check(back == data, "the provider's TCP echo came back different")?;
    script.event(3, EventOp::Close, 0);
    await_commands(script, "release", |c| c.contains(&Command::Release(3)))?;

    script.socket(4, 4242, false, Ipv4Addr::UNSPECIFIED, 0);
    let ping =
        sovereign_sdk::inet::Datagram { addr: mock::SERVER, port: mock::UDP_ECHO_PORT, payload: b"ping".to_vec() };
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut sent = false;
    let got = loop {
        if Instant::now() > deadline {
            return Err("provider: no UDP echo in 10 s".into());
        }
        // The region is the provider's once it took the OPEN.
        if !sent && script.program(4, |k| k.send_datagram(&ping)) == Some(true) {
            script.event(4, EventOp::Tx, 0);
            sent = true;
        }
        std::thread::sleep(Duration::from_millis(2));
        if let Some(d) = script.program(4, SimKernel::recv_datagram).flatten() {
            break d;
        }
    };
    check(got == ping, "the provider's UDP echo came back different")?;
    script.event(4, EventOp::Close, 0);
    await_commands(script, "UDP release", |c| c.contains(&Command::Release(4))).map(|_| ())
}

fn run_client(socket: &str, dns: SocketAddr, script: &Script) -> Result<String, String> {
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
    // Too large for 1232 bytes: truncated over UDP, then whole over TCP.
    let many = net.resolve(mock::MANY_HOST).map_err(|e| format!("resolve {}: {e}", mock::MANY_HOST))?;
    check(
        many.len() == sovereign_net::proto::MAX_ADDRS && many[0] == std::net::Ipv4Addr::new(10, 0, 3, 1),
        "the large answer's addresses",
    )?;
    let e = net.resolve("nosuch.sovereign.internal").err().ok_or("a missing name resolved")?;
    check(e.kind() == Some(ErrorKind::NotFound), "missing name: not NotFound")?;
    let e = net.resolve("telemetry.example.com").err().ok_or("a sinkholed name resolved")?;
    check(e.kind() == Some(ErrorKind::Blocked), "sinkholed name: not Blocked")?;
    let e = net.connect(TEST_HOST, 4317).err().ok_or("a denied port connected")?;
    check(e.kind() == Some(ErrorKind::Blocked), "denied port: not Blocked")?;
    // localhost is answered here (RFC 6761) and relayed to the kernel's
    // loopback.
    check(net.resolve("localhost").ok() == Some(vec![Ipv4Addr::LOCALHOST]), "localhost: not 127.0.0.1")?;
    relay_localhost(&net)?;
    ask_stub(dns)?;
    carry(script)?;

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
        "lease {}/24 in {lease_ms} ms, DNS (EDNS0 1232, TCP fallback), sinkhole, deny list, localhost relayed to loopback, DNS stub (UDP, TCP), AF_INET provider (TCP and UDP echo, refusals), TCP echo {} bytes, TLS 1.3 HTTPS verified",
        mock::CLIENT,
        payload.len()
    ))
}

#[cfg(test)]
mod tests {
    /// A send the link refuses before the kernel sees it counts as Ring 3's
    /// drop; the kernel's own answers (busy, rejected) stay apart.
    #[test]
    fn lost_sends_are_counted_where_they_were_lost() {
        use crate::link::{Counters, FrameLink};
        use crate::policy::Policy;
        use crate::stack::Stack;

        struct Refusing;
        impl FrameLink for Refusing {
            fn mac(&self) -> [u8; 6] {
                [2, 0, 0, 0, 0, 1]
            }
            fn send(&mut self, _: &[u8]) -> std::io::Result<()> {
                Err(std::io::ErrorKind::WouldBlock.into())
            }
            fn recv(&mut self) -> Option<Vec<u8>> {
                None
            }
            fn counters(&self) -> Counters {
                Counters { send_busy: 3, send_rejected: 1, recycle_failed: 2, ..Counters::default() }
            }
        }
        let mut stack = Stack::new(Refusing, Policy::builtin());
        for _ in 0..4 {
            stack.poll();
        }
        let s = stack.status();
        assert!(s.send_dropped >= 1, "the DHCP discover was dropped in Ring 3: {s:?}");
        assert_eq!((s.send_busy, s.send_rejected, s.recycle_failed), (3, 1, 2));
        assert_eq!(s.sends_lost(), s.send_dropped + 4);
    }

    /// A lost DNS query is sent again (the same id and question, a second
    /// later) and its answer is cached.
    #[test]
    fn a_lost_query_is_asked_again() {
        use std::time::{Duration, Instant};

        use crate::stack::Lookup;
        let mut stack = crate::stack::Stack::new(crate::mock::SimLink::default(), crate::policy::Policy::builtin());
        let start = Instant::now();
        while stack.lease().is_none() {
            assert!(start.elapsed() < Duration::from_secs(10), "no lease");
            stack.poll();
            std::thread::sleep(Duration::from_millis(5));
        }
        stack.link().net.lose_queries = 1;
        let host = crate::mock::TEST_HOST;
        assert_eq!(stack.resolve(host), Ok(Lookup::Pending));
        let start = Instant::now();
        let addrs = loop {
            stack.poll();
            if let Some(r) = stack.lookup(host) {
                break r.expect("answered");
            }
            assert!(start.elapsed() < Duration::from_secs(5), "no answer after a lost query");
            std::thread::sleep(Duration::from_millis(10));
        };
        assert_eq!(addrs, [crate::mock::SERVER]);
        assert!(start.elapsed() >= Duration::from_millis(900), "resent only after its wait");
        let sent = &stack.link().net.query_wire;
        assert_eq!(sent.len(), 2, "sent twice");
        assert_eq!(sent[0], sent[1], "the same query (id and question) again");
        // Cached: no third query.
        assert_eq!(stack.resolve(host), Ok(Lookup::Done(vec![crate::mock::SERVER])));
        assert_eq!(stack.link().net.query_wire.len(), 2);
    }

    #[test]
    fn selftest_on_the_simulated_lan() {
        let socket = format!("gabriel-net-angel-test-{}", std::process::id());
        let summary = super::selftest(&socket).expect("selftest");
        assert!(summary.contains("TLS 1.3"), "{summary}");
    }

    /// One client's connection in a burst: echo `n` bytes, hold the
    /// connection a little (as a page's connections overlap), close.
    fn echo_once(socket: &str, host: &str, n: usize) -> Result<(), String> {
        use std::io::{Read, Write};
        let net = sovereign_net::Net::at(socket);
        let mut s = net.connect(host, crate::mock::ECHO_PORT).map_err(|e| format!("connect {host}: {e}"))?;
        let payload: Vec<u8> = (0..n).map(|i| (i % 253) as u8).collect();
        s.write_all(&payload).map_err(|e| format!("write {host}: {e}"))?;
        let mut back = vec![0; n];
        s.read_exact(&mut back).map_err(|e| format!("read {host}: {e}"))?;
        std::thread::sleep(std::time::Duration::from_millis(20));
        s.shutdown_write().map_err(|e| format!("shutdown {host}: {e}"))?;
        let mut rest = Vec::new();
        s.read_to_end(&mut rest).map_err(|e| format!("read to end {host}: {e}"))?;
        if back != payload || !rest.is_empty() {
            return Err(format!("{host}: the echo came back different"));
        }
        Ok(())
    }

    /// A page's burst: many connections at once to more names than there
    /// are query slots, with fewer TCP connections allowed than clients.
    /// Each name goes on the wire once (lookups shared, then cached), the
    /// connections beyond the cap wait for room, and nothing is refused
    /// `Busy`; a second burst is answered from the cache.
    #[test]
    fn a_burst_of_connections_shares_lookups_and_waits_for_room() {
        use std::time::{Duration, Instant};

        use crate::mock::{MockNet, SimLink};
        use crate::policy::Policy;
        use crate::server::Server;
        use crate::stack::{MAX_QUERIES, Stack};

        const NAMES: usize = MAX_QUERIES + 8;
        const CLIENTS: usize = 96;
        const CAP: usize = 8;
        let socket = format!("gabriel-net-angel-burst-{}", std::process::id());
        let names: Vec<String> = (0..NAMES).map(|i| format!("cdn{i}.sovereign.internal")).collect();
        let mut link = SimLink { net: MockNet::with_listeners(CLIENTS) };
        for n in &names {
            link.net.add_name(n, crate::mock::SERVER);
        }
        let mut stack = Stack::new(link, Policy::builtin());
        stack.set_max_tcp(CAP);
        let mut server = Server::bind(&socket, Some(stack)).expect("bind");
        let deadline = Instant::now() + Duration::from_secs(10);
        while server.stack().is_some_and(|s| s.lease().is_none()) {
            assert!(Instant::now() < deadline, "no DHCP lease");
            server.run_once(Duration::from_millis(1)).expect("run");
        }
        for round in 0..2 {
            let clients: Vec<_> = (0..CLIENTS)
                .map(|i| {
                    let (socket, host) = (socket.clone(), names[i % NAMES].clone());
                    std::thread::spawn(move || echo_once(&socket, &host, 1000))
                })
                .collect();
            let deadline = Instant::now() + Duration::from_secs(60);
            while !clients.iter().all(|c| c.is_finished()) {
                assert!(Instant::now() < deadline, "round {round}: the burst did not finish in 60 s");
                server.run_once(Duration::from_millis(1)).expect("run");
            }
            let failed: Vec<String> = clients.into_iter().filter_map(|c| c.join().expect("client").err()).collect();
            assert!(failed.is_empty(), "round {round}: {} of {CLIENTS} failed: {failed:?}", failed.len());
        }
        let stack = server.stack().expect("stack");
        let load = stack.status().load;
        let asked = &stack.link_ref().net.queries;
        for n in &names {
            assert_eq!(asked.iter().filter(|q| *q == n).count(), 1, "{n} asked {asked:?}");
        }
        assert_eq!(load.busy_tcp + load.busy_lookups, 0, "{load:?}");
        assert!(load.tcp_peak as usize <= CAP, "{load:?}");
        assert!(load.waited > 0, "nothing waited for room: {load:?}");
        assert!(load.dns_cached as usize >= CLIENTS, "the second burst was not answered from the cache: {load:?}");
        assert!(load.lookups_peak as usize <= MAX_QUERIES, "{load:?}");
        assert_eq!(load.lookups, 0, "{load:?}");
    }
}
