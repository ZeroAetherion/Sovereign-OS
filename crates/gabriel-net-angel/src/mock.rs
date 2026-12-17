// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! A simulated network, for tests and `gabriel-net-angel --selftest`.
//!
//! [`SimLink`] is a [`FrameLink`] whose far end is [`MockNet`], a tiny LAN
//! `10.0.2.0/24` that behaves like QEMU's user network:
//!
//! * the router `10.0.2.2` answers ARP and DHCPv4 (Discover/Offer,
//!   Request/Ack: `10.0.2.15/24`, gateway `10.0.2.2`, DNS `10.0.2.3`);
//! * the DNS server `10.0.2.3` answers A queries from a fixed table
//!   ([`TEST_HOST`] -> [`SERVER`], and [`MANY_HOST`] with [`MANY_COUNT`]
//!   addresses, an answer too large for 1232 bytes) and `NXDOMAIN` for
//!   anything else, and records every name it was asked. Over UDP, an
//!   answer larger than the query advertises goes out truncated (`TC`), as
//!   a real server does; over TCP (served by the server host, which also
//!   holds `10.0.2.3`) it goes out whole;
//! * the server host [`SERVER`] (its own smoltcp stack) runs a TCP echo
//!   service on [`ECHO_PORT`], a UDP echo on [`UDP_ECHO_PORT`] and a TLS 1.3 HTTPS server on [`HTTPS_PORT`]
//!   with the test certificate (`sovereign_net::testing`), answering any
//!   request with [`HTTPS_BODY`];
//! * nothing lies beyond the router: packets for outside addresses are
//!   recorded in [`MockNet::outside`] and dropped.

use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::net::Ipv4Addr;

use rustls::ServerConnection;
use smoltcp::iface::{Config, Interface, SocketHandle, SocketSet};
use smoltcp::phy::{self, ChecksumCapabilities, Device, DeviceCapabilities, Medium};
use smoltcp::socket::{tcp, udp};
use smoltcp::time::Instant;
use smoltcp::wire::{
    ArpOperation, ArpPacket, ArpRepr, DhcpMessageType, DhcpPacket, DhcpRepr, EthernetAddress, EthernetFrame,
    EthernetProtocol, EthernetRepr, HardwareAddress, IpAddress, IpCidr, IpProtocol, Ipv4Packet, Ipv4Repr, UdpPacket,
    UdpRepr,
};

use crate::link::{FrameLink, MAX_FRAME};

/// The router: ARP, DHCP, default gateway.
pub const GATEWAY: Ipv4Addr = Ipv4Addr::new(10, 0, 2, 2);
/// The DNS server.
pub const DNS_SERVER: Ipv4Addr = Ipv4Addr::new(10, 0, 2, 3);
/// The server host.
pub const SERVER: Ipv4Addr = Ipv4Addr::new(10, 0, 2, 10);
/// The address DHCP leases.
pub const CLIENT: Ipv4Addr = Ipv4Addr::new(10, 0, 2, 15);
/// The server host's name.
pub const TEST_HOST: &str = sovereign_net::testing::HOST;
/// TCP echo service.
pub const ECHO_PORT: u16 = 7;
/// UDP echo service.
pub const UDP_ECHO_PORT: u16 = 7;
/// TLS 1.3 HTTPS service.
pub const HTTPS_PORT: u16 = 443;
/// What the HTTPS service answers.
pub const HTTPS_BODY: &str = "sovereign selftest ok\n";
/// A name with so many addresses that its answer exceeds 1232 bytes.
pub const MANY_HOST: &str = "many.sovereign.internal";
/// How many: `10.0.3.1` to `10.0.3.MANY_COUNT`.
pub const MANY_COUNT: u8 = 100;

const ROUTER_MAC: [u8; 6] = [0x02, 0, 0, 0, 0, 0x02];
const SERVER_MAC: [u8; 6] = [0x02, 0, 0, 0, 0, 0x10];
/// The simulated NIC's MAC.
pub const CLIENT_MAC: [u8; 6] = [0x02, 0, 0, 0, 0, 0x15];

fn in_lan(ip: Ipv4Addr) -> bool {
    ip.octets()[..3] == [10, 0, 2]
}

/// Frames in and out of a smoltcp interface, in memory.
#[derive(Debug, Default)]
struct Queue {
    rx: VecDeque<Vec<u8>>,
    tx: VecDeque<Vec<u8>>,
}

#[derive(Debug)]
struct QRx(Vec<u8>);

#[derive(Debug)]
struct QTx<'a>(&'a mut VecDeque<Vec<u8>>);

impl phy::RxToken for QRx {
    fn consume<R, F: FnOnce(&[u8]) -> R>(self, f: F) -> R {
        f(&self.0)
    }
}

impl phy::TxToken for QTx<'_> {
    fn consume<R, F: FnOnce(&mut [u8]) -> R>(self, len: usize, f: F) -> R {
        let mut frame = vec![0u8; len];
        let r = f(&mut frame);
        self.0.push_back(frame);
        r
    }
}

impl Device for Queue {
    type RxToken<'a> = QRx;
    type TxToken<'a> = QTx<'a>;

    fn receive(&mut self, _: Instant) -> Option<(QRx, QTx<'_>)> {
        let f = self.rx.pop_front()?;
        Some((QRx(f), QTx(&mut self.tx)))
    }

    fn transmit(&mut self, _: Instant) -> Option<QTx<'_>> {
        Some(QTx(&mut self.tx))
    }

    fn capabilities(&self) -> DeviceCapabilities {
        let mut caps = DeviceCapabilities::default();
        caps.medium = Medium::Ethernet;
        caps.max_transmission_unit = MAX_FRAME;
        caps
    }
}

/// One HTTPS connection's TLS state.
struct Https {
    tls: ServerConnection,
    request: Vec<u8>,
    answered: bool,
    out: Vec<u8>,
}

/// Listening sockets per service by default: a socket in TIME-WAIT does
/// not listen, and a SYN that finds no listener is reset
/// ([`MockNet::with_listeners`] for more).
const POOL: usize = 4;

/// The server host: a second smoltcp stack.
struct ServerHost {
    dev: Queue,
    iface: Interface,
    sockets: SocketSet<'static>,
    echo: Vec<SocketHandle>,
    udp_echo: SocketHandle,
    https: Vec<(SocketHandle, Option<Https>)>,
    /// DNS over TCP on `DNS_SERVER:53`: each socket's bytes so far.
    dns: Vec<(SocketHandle, Vec<u8>)>,
    /// The DNS table (the UDP server in [`MockNet`] answers from it too).
    names: Vec<(String, Ipv4Addr)>,
    /// DNS queries answered over TCP.
    tcp_queries: u32,
    epoch: std::time::Instant,
}

fn tcp_socket() -> tcp::Socket<'static> {
    tcp::Socket::new(tcp::SocketBuffer::new(vec![0; 32 << 10]), tcp::SocketBuffer::new(vec![0; 32 << 10]))
}

impl ServerHost {
    fn new(pool: usize) -> Self {
        let mut dev = Queue::default();
        let mut config = Config::new(HardwareAddress::Ethernet(EthernetAddress(SERVER_MAC)));
        config.random_seed = 0x0123_4567_89ab_cdef;
        let mut iface = Interface::new(config, &mut dev, Instant::from_millis(0));
        iface.update_ip_addrs(|a| {
            let _ = a.push(IpCidr::new(IpAddress::Ipv4(SERVER), 24));
            let _ = a.push(IpCidr::new(IpAddress::Ipv4(DNS_SERVER), 24));
        });
        let mut sockets = SocketSet::new(Vec::new());
        let echo = (0..pool).map(|_| sockets.add(tcp_socket())).collect();
        let mut u = udp::Socket::new(
            udp::PacketBuffer::new(vec![udp::PacketMetadata::EMPTY; 8], vec![0; 8 * 1500]),
            udp::PacketBuffer::new(vec![udp::PacketMetadata::EMPTY; 8], vec![0; 8 * 1500]),
        );
        #[allow(clippy::expect_used)]
        u.bind(UDP_ECHO_PORT).expect("a fresh socket binds");
        let udp_echo = sockets.add(u);
        let https = (0..pool).map(|_| (sockets.add(tcp_socket()), None)).collect();
        let dns = (0..POOL).map(|_| (sockets.add(tcp_socket()), Vec::new())).collect();
        let mut names = vec![(TEST_HOST.to_string(), SERVER)];
        names.extend((1..=MANY_COUNT).map(|i| (MANY_HOST.to_string(), Ipv4Addr::new(10, 0, 3, i))));
        let epoch = std::time::Instant::now();
        let mut host = Self { dev, iface, sockets, echo, udp_echo, https, dns, names, tcp_queries: 0, epoch };
        host.serve();
        host
    }

    fn poll(&mut self) {
        for _ in 0..8 {
            let now = Instant::from_millis(self.epoch.elapsed().as_millis() as i64);
            self.iface.poll(now, &mut self.dev, &mut self.sockets);
            let busy = self.serve();
            if !busy && self.dev.rx.is_empty() {
                break;
            }
        }
    }

    fn serve(&mut self) -> bool {
        let mut busy = false;
        let u = self.sockets.get_mut::<udp::Socket>(self.udp_echo);
        while u.can_send() {
            let Ok((data, meta)) = u.recv() else { break };
            let (data, to) = (data.to_vec(), meta.endpoint);
            let _ = u.send_slice(&data, to);
            busy = true;
        }
        for i in 0..self.echo.len() {
            busy |= self.serve_echo(self.echo[i]);
            let (h, mut session) = (self.https[i].0, self.https[i].1.take());
            busy |= self.serve_https(h, &mut session);
            self.https[i].1 = session;
        }
        for i in 0..self.dns.len() {
            let (h, mut buf) = (self.dns[i].0, std::mem::take(&mut self.dns[i].1));
            busy |= self.serve_dns(h, &mut buf);
            self.dns[i].1 = buf;
        }
        busy
    }

    /// DNS over TCP: one length-prefixed query, one whole answer, close.
    fn serve_dns(&mut self, h: SocketHandle, buf: &mut Vec<u8>) -> bool {
        let s = self.sockets.get_mut::<tcp::Socket>(h);
        if !s.is_open() {
            buf.clear();
            let _ = s.listen((IpAddress::Ipv4(DNS_SERVER), 53));
            return false;
        }
        let mut busy = false;
        while s.can_recv() {
            let mut b = [0u8; 2048];
            let n = s.recv_slice(&mut b).unwrap_or(0);
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&b[..n]);
            busy = true;
        }
        let Some(q) = crate::resolver::tcp_message(buf) else { return busy };
        if let Some((_, answer)) = dns_answer(q, &self.names) {
            let _ = s.send_slice(&crate::resolver::tcp_frame(&answer));
            self.tcp_queries += 1;
        }
        s.close();
        buf.clear();
        buf.push(0xff); // answered: wait for the close
        true
    }

    fn serve_echo(&mut self, h: SocketHandle) -> bool {
        let s = self.sockets.get_mut::<tcp::Socket>(h);
        if !s.is_open() {
            let _ = s.listen(ECHO_PORT);
            return false;
        }
        let mut busy = false;
        while s.can_recv() && s.can_send() {
            let mut buf = [0u8; 2048];
            let room = s.send_capacity() - s.send_queue();
            let n = s.recv_slice(&mut buf[..room.min(2048)]).unwrap_or(0);
            if n == 0 {
                break;
            }
            let _ = s.send_slice(&buf[..n]);
            busy = true;
        }
        if !s.may_recv() && s.recv_queue() == 0 && s.state() == tcp::State::CloseWait {
            s.close();
        }
        busy
    }

    fn serve_https(&mut self, handle: SocketHandle, session: &mut Option<Https>) -> bool {
        let s = self.sockets.get_mut::<tcp::Socket>(handle);
        if !s.is_open() {
            *session = None;
            let _ = s.listen(HTTPS_PORT);
            return false;
        }
        if !s.is_active() {
            return false;
        }
        let h = session.get_or_insert_with(|| Https {
            #[allow(clippy::expect_used)]
            tls: ServerConnection::new(sovereign_net::testing::server_config()).expect("server config"),
            request: Vec::new(),
            answered: false,
            out: Vec::new(),
        });
        let mut busy = false;
        while s.can_recv() {
            let mut buf = [0u8; 4096];
            let n = s.recv_slice(&mut buf).unwrap_or(0);
            if n == 0 {
                break;
            }
            busy = true;
            let mut slice = &buf[..n];
            while !slice.is_empty() {
                if h.tls.read_tls(&mut slice).is_err() || h.tls.process_new_packets().is_err() {
                    s.abort();
                    *session = None;
                    return true;
                }
            }
            let mut plain = [0u8; 4096];
            while let Ok(n) = h.tls.reader().read(&mut plain) {
                if n == 0 {
                    break;
                }
                h.request.extend_from_slice(&plain[..n]);
            }
        }
        if !h.answered && h.request.windows(4).any(|w| w == b"\r\n\r\n") {
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{HTTPS_BODY}",
                HTTPS_BODY.len()
            );
            let _ = h.tls.writer().write_all(resp.as_bytes());
            h.tls.send_close_notify();
            h.answered = true;
            busy = true;
        }
        while h.tls.wants_write() {
            let _ = h.tls.write_tls(&mut h.out);
        }
        if !h.out.is_empty() && s.can_send() {
            let n = s.send_slice(&h.out).unwrap_or(0);
            h.out.drain(..n);
            busy |= n > 0;
        }
        if h.answered && h.out.is_empty() && s.may_send() {
            s.close();
        }
        busy
    }
}

/// The simulated LAN.
pub struct MockNet {
    to_client: VecDeque<Vec<u8>>,
    host: ServerHost,
    /// Every name the DNS server was asked, in order.
    pub queries: Vec<String>,
    /// Every DNS query as it arrived (UDP payload), in order.
    pub query_wire: Vec<Vec<u8>>,
    /// Answers sent truncated (TC set) because they exceeded the size the
    /// query advertised.
    pub truncated: u32,
    /// DNS queries over UDP still to be lost (recorded, never answered).
    pub lose_queries: u32,
    /// DHCP acknowledgements sent.
    pub leases: u32,
    /// Packets that would have left the LAN: destination address and
    /// port (0 for neither TCP nor UDP).
    pub outside: Vec<(Ipv4Addr, u16)>,
    /// TCP connection attempts (SYNs) seen, by destination.
    pub syns: Vec<(Ipv4Addr, u16)>,
}

impl std::fmt::Debug for MockNet {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MockNet").field("queries", &self.queries).field("leases", &self.leases).finish()
    }
}

impl Default for MockNet {
    fn default() -> Self {
        Self::new()
    }
}

/// Build an Ethernet/IPv4/UDP frame.
#[allow(clippy::too_many_arguments)]
fn udp_frame(
    src_mac: [u8; 6],
    dst_mac: EthernetAddress,
    src: Ipv4Addr,
    dst: Ipv4Addr,
    sport: u16,
    dport: u16,
    payload_len: usize,
    fill: impl FnOnce(&mut [u8]),
) -> Vec<u8> {
    let caps = ChecksumCapabilities::default();
    let udp = UdpRepr { src_port: sport, dst_port: dport };
    let ip = Ipv4Repr {
        src_addr: src,
        dst_addr: dst,
        next_header: IpProtocol::Udp,
        payload_len: udp.header_len() + payload_len,
        hop_limit: 64,
    };
    let eth = EthernetRepr { src_addr: EthernetAddress(src_mac), dst_addr: dst_mac, ethertype: EthernetProtocol::Ipv4 };
    let mut buf = vec![0u8; eth.buffer_len() + ip.buffer_len() + ip.payload_len];
    let mut frame = EthernetFrame::new_unchecked(&mut buf[..]);
    eth.emit(&mut frame);
    let mut ipp = Ipv4Packet::new_unchecked(frame.payload_mut());
    ip.emit(&mut ipp, &caps);
    let mut udpp = UdpPacket::new_unchecked(ipp.payload_mut());
    udp.emit(&mut udpp, &IpAddress::Ipv4(src), &IpAddress::Ipv4(dst), payload_len, fill, &caps);
    buf
}

/// The end of a DNS message's first question (uncompressed name).
fn question_end(msg: &[u8]) -> Option<usize> {
    let mut i = 12;
    loop {
        match *msg.get(i)? {
            0 => return Some(i + 5).filter(|&e| e <= msg.len()),
            n @ 1..=63 => i += 1 + usize::from(n),
            _ => return None,
        }
    }
}

/// The answer to a DNS query (`None`: not a query we understand).
fn dns_answer(q: &[u8], table: &[(String, Ipv4Addr)]) -> Option<(String, Vec<u8>)> {
    if q.len() < 12 || q[2] & 0x80 != 0 || u16::from_be_bytes([q[4], q[5]]) != 1 {
        return None;
    }
    let mut i = 12;
    let mut labels = Vec::new();
    loop {
        let n = *q.get(i)? as usize;
        i += 1;
        if n == 0 {
            break;
        }
        if n > 63 {
            return None;
        }
        labels.push(String::from_utf8_lossy(q.get(i..i + n)?).to_ascii_lowercase());
        i += n;
    }
    let qtype = u16::from_be_bytes([*q.get(i)?, *q.get(i + 1)?]);
    let question = q.get(12..i + 4)?;
    let name = labels.join(".");
    let hits: Vec<Ipv4Addr> = table.iter().filter(|(n, _)| *n == name).map(|(_, ip)| *ip).collect();
    let mut r = Vec::with_capacity(q.len() + 16 * hits.len());
    r.extend_from_slice(&q[0..2]);
    let rcode = if hits.is_empty() { 3 } else { 0 };
    r.extend_from_slice(&[0x81, 0x80 | rcode]);
    let answers = if qtype == 1 { hits } else { Vec::new() };
    let count = u16::try_from(answers.len()).ok()?;
    r.extend_from_slice(&[0, 1]);
    r.extend_from_slice(&count.to_be_bytes());
    r.extend_from_slice(&[0, 0, 0, 0]);
    r.extend_from_slice(question);
    for ip in answers {
        r.extend_from_slice(&[0xc0, 0x0c, 0, 1, 0, 1, 0, 0, 0, 60, 0, 4]);
        r.extend_from_slice(&ip.octets());
    }
    Some((name, r))
}

impl MockNet {
    /// The LAN, with `test.sovereign.internal` at [`SERVER`].
    pub fn new() -> Self {
        Self::with_listeners(POOL)
    }

    /// The LAN, its server host keeping `n` listening sockets per service
    /// (as many connections at once).
    pub fn with_listeners(n: usize) -> Self {
        Self {
            to_client: VecDeque::new(),
            host: ServerHost::new(n),
            queries: Vec::new(),
            query_wire: Vec::new(),
            truncated: 0,
            lose_queries: 0,
            leases: 0,
            outside: Vec::new(),
            syns: Vec::new(),
        }
    }

    /// Also answer `name` with `ip`.
    pub fn add_name(&mut self, name: &str, ip: Ipv4Addr) {
        self.host.names.push((name.to_ascii_lowercase(), ip));
    }

    /// DNS queries the server answered over TCP.
    pub fn tcp_queries(&self) -> u32 {
        self.host.tcp_queries
    }

    /// A frame from the client's NIC.
    pub fn from_client(&mut self, frame: &[u8]) {
        let Ok(eth) = EthernetFrame::new_checked(frame) else { return };
        match eth.ethertype() {
            EthernetProtocol::Arp => self.arp(&eth, frame),
            EthernetProtocol::Ipv4 => self.ipv4(&eth, frame),
            _ => {}
        }
    }

    fn arp(&mut self, eth: &EthernetFrame<&[u8]>, frame: &[u8]) {
        let Ok(p) = ArpPacket::new_checked(eth.payload()) else { return };
        let Ok(ArpRepr::EthernetIpv4 {
            operation,
            source_hardware_addr,
            source_protocol_addr,
            target_protocol_addr,
            ..
        }) = ArpRepr::parse(&p)
        else {
            return;
        };
        if target_protocol_addr == SERVER {
            self.host.dev.rx.push_back(frame.to_vec());
        } else if operation == ArpOperation::Request && [GATEWAY, DNS_SERVER].contains(&target_protocol_addr) {
            let reply = ArpRepr::EthernetIpv4 {
                operation: ArpOperation::Reply,
                source_hardware_addr: EthernetAddress(ROUTER_MAC),
                source_protocol_addr: target_protocol_addr,
                target_hardware_addr: source_hardware_addr,
                target_protocol_addr: source_protocol_addr,
            };
            let er = EthernetRepr {
                src_addr: EthernetAddress(ROUTER_MAC),
                dst_addr: source_hardware_addr,
                ethertype: EthernetProtocol::Arp,
            };
            let mut buf = vec![0u8; er.buffer_len() + reply.buffer_len()];
            let mut f = EthernetFrame::new_unchecked(&mut buf[..]);
            er.emit(&mut f);
            reply.emit(&mut ArpPacket::new_unchecked(f.payload_mut()));
            self.to_client.push_back(buf);
        }
    }

    fn ipv4(&mut self, eth: &EthernetFrame<&[u8]>, frame: &[u8]) {
        let caps = ChecksumCapabilities::default();
        let Ok(ipp) = Ipv4Packet::new_checked(eth.payload()) else { return };
        let Ok(ip) = Ipv4Repr::parse(&ipp, &caps) else { return };
        let payload = ipp.payload();
        let ports = |p: &[u8]| if p.len() >= 4 { u16::from_be_bytes([p[2], p[3]]) } else { 0 };
        if ip.next_header == IpProtocol::Tcp
            && payload.len() >= 14
            && payload[13] & 0x02 != 0
            && payload[13] & 0x10 == 0
        {
            self.syns.push((ip.dst_addr, ports(payload)));
        }
        if ip.dst_addr == SERVER {
            self.host.dev.rx.push_back(frame.to_vec());
            return;
        }
        if ip.dst_addr == DNS_SERVER && ip.next_header == IpProtocol::Tcp {
            // DNS over TCP: the server host holds 10.0.2.3 too (the client
            // addressed the router's MAC, as ARP told it).
            let mut f = frame.to_vec();
            f[..6].copy_from_slice(&SERVER_MAC);
            self.host.dev.rx.push_back(f);
            return;
        }
        if ip.next_header != IpProtocol::Udp {
            if !in_lan(ip.dst_addr) {
                self.outside.push((ip.dst_addr, ports(payload)));
            }
            return;
        }
        let Ok(udpp) = UdpPacket::new_checked(payload) else { return };
        let Ok(udp) = UdpRepr::parse(&udpp, &IpAddress::Ipv4(ip.src_addr), &IpAddress::Ipv4(ip.dst_addr), &caps) else {
            return;
        };
        if udp.dst_port == 67 {
            self.dhcp(udpp.payload());
        } else if ip.dst_addr == DNS_SERVER && udp.dst_port == 53 {
            if let Some((name, mut answer)) = dns_answer(udpp.payload(), &self.host.names) {
                self.queries.push(name);
                self.query_wire.push(udpp.payload().to_vec());
                if self.lose_queries > 0 {
                    self.lose_queries -= 1;
                    return;
                }
                // As a real server: an answer larger than the query's UDP
                // size goes out as header + question with TC set.
                let limit = crate::stack::dns_udp_payload(udpp.payload()).unwrap_or(512);
                if answer.len() > usize::from(limit) {
                    answer.truncate(question_end(&answer).unwrap_or(12));
                    answer[2] |= 0x02;
                    answer[6..12].fill(0);
                    self.truncated += 1;
                }
                let f = udp_frame(
                    ROUTER_MAC,
                    eth.src_addr(),
                    DNS_SERVER,
                    ip.src_addr,
                    53,
                    udp.src_port,
                    answer.len(),
                    |b| b.copy_from_slice(&answer),
                );
                self.to_client.push_back(f);
            }
        } else if !in_lan(ip.dst_addr) && !ip.dst_addr.is_broadcast() {
            self.outside.push((ip.dst_addr, udp.dst_port));
        }
    }

    fn dhcp(&mut self, payload: &[u8]) {
        let Ok(p) = DhcpPacket::new_checked(payload) else { return };
        let Ok(req) = DhcpRepr::parse(&p) else { return };
        let reply_type = match req.message_type {
            DhcpMessageType::Discover => DhcpMessageType::Offer,
            DhcpMessageType::Request => DhcpMessageType::Ack,
            _ => return,
        };
        let mut dns = heapless::Vec::new();
        let _ = dns.push(DNS_SERVER);
        let reply = DhcpRepr {
            message_type: reply_type,
            transaction_id: req.transaction_id,
            secs: 0,
            client_hardware_address: req.client_hardware_address,
            client_ip: Ipv4Addr::UNSPECIFIED,
            your_ip: CLIENT,
            server_ip: GATEWAY,
            router: Some(GATEWAY),
            subnet_mask: Some(Ipv4Addr::new(255, 255, 255, 0)),
            relay_agent_ip: Ipv4Addr::UNSPECIFIED,
            broadcast: false,
            requested_ip: None,
            client_identifier: None,
            server_identifier: Some(GATEWAY),
            parameter_request_list: None,
            dns_servers: Some(dns),
            max_size: None,
            lease_duration: Some(86400),
            renew_duration: None,
            rebind_duration: None,
            additional_options: &[],
        };
        let len = reply.buffer_len();
        let f = udp_frame(ROUTER_MAC, EthernetAddress::BROADCAST, GATEWAY, Ipv4Addr::BROADCAST, 67, 68, len, |b| {
            let _ = reply.emit(&mut DhcpPacket::new_unchecked(b));
        });
        if reply_type == DhcpMessageType::Ack {
            self.leases += 1;
        }
        self.to_client.push_back(f);
    }

    /// Run the server host; the next frame for the client, if any.
    pub fn to_client(&mut self) -> Option<Vec<u8>> {
        if self.to_client.is_empty() {
            self.host.poll();
            self.to_client.append(&mut self.host.dev.tx);
        }
        self.to_client.pop_front()
    }
}

/// A NIC wired to a [`MockNet`].
#[derive(Debug, Default)]
pub struct SimLink {
    /// The far end.
    pub net: MockNet,
}

impl FrameLink for SimLink {
    fn mac(&self) -> [u8; 6] {
        CLIENT_MAC
    }

    fn send(&mut self, frame: &[u8]) -> io::Result<()> {
        if !(14..=MAX_FRAME).contains(&frame.len()) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "frame size"));
        }
        self.net.from_client(frame);
        Ok(())
    }

    fn recv(&mut self) -> Option<Vec<u8>> {
        self.net.to_client()
    }
}
