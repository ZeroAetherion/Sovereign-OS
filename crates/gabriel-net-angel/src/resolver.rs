// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! DNS queries and answers, as bytes (no I/O): what the stack sends to the
//! leased DNS servers and how it reads their answers.
//!
//! Aetherion's mesh drops every IPv4 fragment before a lane sees it
//! (`power-net-mesh` `proto::classify`), so an answer larger than one frame
//! never arrives. Each query therefore carries an EDNS0 OPT record (RFC 6891)
//! advertising [`UDP_PAYLOAD_MAX`] = 1232 bytes (DNS Flag Day 2020: it fits
//! any path with an MTU of 1280), and an answer the server could not fit
//! comes back truncated (`TC`); the stack then asks again over TCP
//! (RFC 7766), where [`Reply::Truncated`] never applies.
//!
//! Only `A` records are asked for (the net angel is IPv4-only); a `CNAME`
//! chain in the answer section is followed, as a stub resolver does.

/// The largest UDP payload a query advertises.
pub const UDP_PAYLOAD_MAX: u16 = 1232;
/// The most addresses kept from one answer: what one `sovereign-net`
/// `Resolved` reply carries.
pub const MAX_ADDRESSES: usize = sovereign_net::proto::MAX_ADDRS;
/// The most `CNAME` links followed in one answer.
const MAX_CNAMES: usize = 8;
const TYPE_A: u16 = 1;
const TYPE_CNAME: u16 = 5;
const TYPE_OPT: u16 = 41;
const CLASS_IN: u16 = 1;

/// A host name as lowercase labels, or `None` if it is not one DNS can
/// carry (empty labels, a label over 63 bytes, over 255 bytes encoded).
pub fn labels(name: &str) -> Option<Vec<Vec<u8>>> {
    let name = name.strip_suffix('.').unwrap_or(name);
    let labels: Vec<Vec<u8>> = name.split('.').map(|l| l.as_bytes().to_ascii_lowercase()).collect();
    let encoded: usize = labels.iter().map(|l| l.len() + 1).sum::<usize>() + 1;
    (labels.iter().all(|l| (1..=63).contains(&l.len())) && encoded <= 255).then_some(labels)
}

/// An `A` query for `name` with transaction id `id`, recursion desired and an
/// EDNS0 OPT record advertising [`UDP_PAYLOAD_MAX`].
pub fn query(id: u16, name: &[Vec<u8>]) -> Vec<u8> {
    let mut q = Vec::with_capacity(12 + 256 + 4 + 11);
    q.extend_from_slice(&id.to_be_bytes());
    // RD; one question, one additional record (the OPT).
    q.extend_from_slice(&[0x01, 0x00, 0, 1, 0, 0, 0, 0, 0, 1]);
    for l in name {
        q.push(l.len() as u8);
        q.extend_from_slice(l);
    }
    q.push(0);
    q.extend_from_slice(&TYPE_A.to_be_bytes());
    q.extend_from_slice(&CLASS_IN.to_be_bytes());
    // OPT: root owner, CLASS = UDP payload size, TTL = extended RCODE 0,
    // version 0, DO clear; no options.
    q.push(0);
    q.extend_from_slice(&TYPE_OPT.to_be_bytes());
    q.extend_from_slice(&UDP_PAYLOAD_MAX.to_be_bytes());
    q.extend_from_slice(&[0, 0, 0, 0, 0, 0]);
    q
}

/// The UDP payload size a query advertises: its EDNS0 OPT record's CLASS
/// (RFC 6891, at least 512), or 512 without one (RFC 1035). `None`: not a
/// well-formed query (truncated, a response, an OPT outside the additional
/// section or two of them, names out of bounds).
pub fn udp_payload(msg: &[u8]) -> Option<u16> {
    if msg.len() < 12 || msg[2] & 0x80 != 0 {
        return None;
    }
    let (qd, an, ns, ar) = (be16(msg, 4)?, be16(msg, 6)?, be16(msg, 8)?, be16(msg, 10)?);
    let mut i = 12;
    for _ in 0..qd {
        i = read_name(msg, i)?.1 + 4;
    }
    let mut opt = None;
    let before_additional = u32::from(an) + u32::from(ns);
    for r in 0..before_additional + u32::from(ar) {
        i = read_name(msg, i)?.1;
        let (type_, class, len) = (be16(msg, i)?, be16(msg, i + 2)?, be16(msg, i + 8)?);
        i += 10 + usize::from(len);
        if type_ == TYPE_OPT {
            if r < before_additional || opt.is_some() {
                return None;
            }
            opt = Some(class.max(512));
        }
    }
    (i <= msg.len()).then_some(opt.unwrap_or(512))
}

/// What an answer to our query says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reply {
    /// The name's IPv4 addresses (at most [`MAX_ADDRESSES`]).
    Addresses(Vec<std::net::Ipv4Addr>),
    /// `NXDOMAIN`.
    NoSuchName,
    /// The name exists but has no `A` record.
    NoAddress,
    /// The answer did not fit the UDP payload: ask again over TCP.
    Truncated,
    /// The server failed (`SERVFAIL`, `REFUSED`, ...): its RCODE.
    Failed(u8),
}

/// Reads `msg` as the answer to query `id` for `name`. `None`: not an
/// answer to that query (another id, not a response, another question,
/// malformed), to be ignored. Over TCP (`tcp`) the `TC` bit is ignored.
pub fn parse_reply(msg: &[u8], id: u16, name: &[Vec<u8>], tcp: bool) -> Option<Reply> {
    if msg.len() < 12 || be16(msg, 0)? != id || msg[2] & 0x80 == 0 || (msg[2] >> 3) & 0x0f != 0 {
        return None;
    }
    if be16(msg, 4)? != 1 {
        return None;
    }
    let (qname, mut i) = read_name(msg, 12)?;
    if qname != name || be16(msg, i)? != TYPE_A || be16(msg, i + 2)? != CLASS_IN {
        return None;
    }
    i += 4;
    if !tcp && msg[2] & 0x02 != 0 {
        return Some(Reply::Truncated);
    }
    match msg[3] & 0x0f {
        0 => {}
        3 => return Some(Reply::NoSuchName),
        rcode => return Some(Reply::Failed(rcode)),
    }
    let mut want = name.to_vec();
    let mut cnames = 0;
    let mut addrs = Vec::new();
    for _ in 0..be16(msg, 6)? {
        let (owner, at) = read_name(msg, i)?;
        let (type_, class, len) = (be16(msg, at)?, be16(msg, at + 2)?, usize::from(be16(msg, at + 8)?));
        let data = at + 10;
        let rdata = msg.get(data..data + len)?;
        i = data + len;
        if owner != want || class != CLASS_IN {
            continue;
        }
        match type_ {
            TYPE_A if len == 4 && addrs.len() < MAX_ADDRESSES => {
                addrs.push(std::net::Ipv4Addr::new(rdata[0], rdata[1], rdata[2], rdata[3]));
            }
            TYPE_CNAME if cnames < MAX_CNAMES => {
                cnames += 1;
                want = read_name(msg, data)?.0;
            }
            _ => {}
        }
    }
    Some(if addrs.is_empty() { Reply::NoAddress } else { Reply::Addresses(addrs) })
}

/// A query framed for TCP (a two-byte length first, RFC 1035 4.2.2).
pub fn tcp_frame(q: &[u8]) -> Vec<u8> {
    let mut f = Vec::with_capacity(q.len() + 2);
    f.extend_from_slice(&(q.len() as u16).to_be_bytes());
    f.extend_from_slice(q);
    f
}

/// The first whole message in bytes received over TCP, once it is there.
pub fn tcp_message(buf: &[u8]) -> Option<&[u8]> {
    let len = usize::from(be16(buf, 0)?);
    buf.get(2..2 + len)
}

fn be16(msg: &[u8], i: usize) -> Option<u16> {
    Some(u16::from_be_bytes([*msg.get(i)?, *msg.get(i + 1)?]))
}

/// The (possibly compressed) name at `at`, as lowercase labels, and where
/// the record continues after it. Pointers must point backwards, so a loop
/// cannot be built.
fn read_name(msg: &[u8], at: usize) -> Option<(Vec<Vec<u8>>, usize)> {
    let (mut labels, mut i, mut next, mut encoded) = (Vec::new(), at, None, 1);
    loop {
        let n = *msg.get(i)?;
        match n {
            0 => return Some((labels, next.unwrap_or(i + 1))),
            1..=63 => {
                let n = usize::from(n);
                encoded += n + 1;
                if encoded > 255 {
                    return None;
                }
                labels.push(msg.get(i + 1..i + 1 + n)?.to_ascii_lowercase());
                i += 1 + n;
            }
            0xc0.. => {
                let target = usize::from(be16(msg, i)? & 0x3fff);
                if target >= i {
                    return None;
                }
                next.get_or_insert(i + 2);
                i = target;
            }
            _ => return None,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::net::Ipv4Addr;

    use super::*;

    fn name(s: &str) -> Vec<Vec<u8>> {
        labels(s).expect("a valid name")
    }

    /// An answer to `q` from a server: `records` (owner pointer to the
    /// question, or a CNAME target) appended, `flags`/`rcode` set.
    fn answer(q: &[u8], tc: bool, rcode: u8, records: &[Vec<u8>]) -> Vec<u8> {
        let qend = 12 + read_name(q, 12).map(|(_, e)| e - 12).unwrap_or(0) + 4;
        let mut r = q[..qend].to_vec();
        r[2] = 0x81 | if tc { 0x02 } else { 0 };
        r[3] = 0x80 | rcode;
        r[6..8].copy_from_slice(&(records.len() as u16).to_be_bytes());
        r[8..12].fill(0);
        for rec in records {
            r.extend_from_slice(rec);
        }
        r
    }

    fn a_record(owner: &[u8], ip: [u8; 4]) -> Vec<u8> {
        let mut r = owner.to_vec();
        r.extend_from_slice(&[0, 1, 0, 1, 0, 0, 0, 60, 0, 4]);
        r.extend_from_slice(&ip);
        r
    }

    #[test]
    fn queries_advertise_at_most_1232_bytes() {
        let q = query(0x1234, &name("Test.Sovereign.Internal."));
        // The encoded EDNS0 payload size, read back the way a server does.
        let advertised = udp_payload(&q).expect("a well-formed query");
        assert_eq!(advertised, UDP_PAYLOAD_MAX);
        assert!(advertised <= 1232);
        // And the bytes themselves: the OPT record closes the message.
        let opt = &q[q.len() - 11..];
        assert_eq!(opt[..3], [0, 0, 41]);
        assert!(u16::from_be_bytes([opt[3], opt[4]]) <= 1232);
        assert_eq!(&q[..2], &[0x12, 0x34]);
        assert_eq!(q[2] & 0x01, 0x01, "recursion desired");
        // The longest name still makes a query that fits one 512-byte UDP payload.
        let long = vec!["a".repeat(63); 3].join(".") + "." + &"b".repeat(61);
        let q = query(1, &name(&long));
        assert!(q.len() < 512, "{}", q.len());
    }

    #[test]
    fn the_payload_check_reads_what_servers_read() {
        let mut q = query(7, &name("test.sovereign.internal"));
        assert_eq!(udp_payload(&q), Some(1232));
        // Without the OPT record: the classic 512.
        let plain = {
            let mut p = q[..q.len() - 11].to_vec();
            p[11] = 0;
            p
        };
        assert_eq!(udp_payload(&plain), Some(512));
        // The common 4096 is seen (and would fail the selftest's check).
        let n = q.len();
        q[n - 8..n - 6].copy_from_slice(&4096u16.to_be_bytes());
        assert_eq!(udp_payload(&q), Some(4096));
        q[n - 8..n - 6].copy_from_slice(&100u16.to_be_bytes());
        assert_eq!(udp_payload(&q), Some(512), "RFC 6891: below 512 means 512");
        // Not a query: a response, cut short.
        let mut resp = plain.clone();
        resp[2] |= 0x80;
        assert_eq!(udp_payload(&resp), None);
        assert_eq!(udp_payload(&q[..q.len() - 1]), None);
    }

    #[test]
    fn names_are_checked() {
        assert!(labels("").is_none());
        assert!(labels("a..b").is_none());
        assert!(labels(&"a".repeat(64)).is_none());
        assert!(labels(&vec!["a".repeat(63); 4].join(".")).is_none(), "over 255 bytes");
        assert_eq!(labels("Example.COM."), Some(vec![b"example".to_vec(), b"com".to_vec()]));
    }

    #[test]
    fn answers_cnames_and_failures() {
        let n = name("www.example.com");
        let q = query(42, &n);
        let ptr = [0xc0, 0x0c];
        let a = answer(&q, false, 0, &[a_record(&ptr, [192, 0, 2, 1]), a_record(&ptr, [192, 0, 2, 2])]);
        assert_eq!(
            parse_reply(&a, 42, &n, false),
            Some(Reply::Addresses(vec![Ipv4Addr::new(192, 0, 2, 1), Ipv4Addr::new(192, 0, 2, 2)]))
        );
        // A CNAME to cdn.example.net, then its A record (owner = a pointer
        // to the CNAME's target).
        let qlen = 12 + read_name(&q, 12).map(|(_, e)| e - 12).unwrap_or(0) + 4;
        let mut cname = ptr.to_vec();
        cname.extend_from_slice(&[0, 5, 0, 1, 0, 0, 0, 60, 0, 17]);
        cname.extend_from_slice(b"\x03cdn\x07example\x03net\x00");
        let target = (qlen + 12) as u16 | 0xc000;
        let a = answer(&q, false, 0, &[cname, a_record(&target.to_be_bytes(), [198, 51, 100, 7])]);
        assert_eq!(parse_reply(&a, 42, &n, false), Some(Reply::Addresses(vec![Ipv4Addr::new(198, 51, 100, 7)])));
        // An A record for another owner is not ours.
        let a = answer(&q, false, 0, &[a_record(b"\x05other\x00", [192, 0, 2, 9])]);
        assert_eq!(parse_reply(&a, 42, &n, false), Some(Reply::NoAddress));
        assert_eq!(parse_reply(&answer(&q, false, 3, &[]), 42, &n, false), Some(Reply::NoSuchName));
        assert_eq!(parse_reply(&answer(&q, false, 2, &[]), 42, &n, false), Some(Reply::Failed(2)));
        // Not an answer to this query: another id, another name, the query itself.
        let a = answer(&q, false, 0, &[a_record(&ptr, [192, 0, 2, 1])]);
        assert_eq!(parse_reply(&a, 43, &n, false), None);
        assert_eq!(parse_reply(&a, 42, &name("www.example.org"), false), None);
        assert_eq!(parse_reply(&q, 42, &n, false), None);
        // A record running past the end is malformed.
        assert_eq!(parse_reply(&a[..a.len() - 1], 42, &n, false), None);
    }

    #[test]
    fn truncated_over_udp_means_tcp() {
        let n = name("many.sovereign.internal");
        let q = query(9, &n);
        let tc = answer(&q, true, 0, &[]);
        assert_eq!(parse_reply(&tc, 9, &n, false), Some(Reply::Truncated));
        // Over TCP the bit is ignored and the records are read.
        let full = answer(&q, true, 0, &[a_record(&[0xc0, 0x0c], [10, 0, 2, 10])]);
        assert_eq!(parse_reply(&full, 9, &n, true), Some(Reply::Addresses(vec![Ipv4Addr::new(10, 0, 2, 10)])));
        // TCP framing round trip, whole and in pieces.
        let f = tcp_frame(&full);
        assert_eq!(tcp_message(&f), Some(&full[..]));
        assert_eq!(tcp_message(&f[..f.len() - 1]), None);
        assert_eq!(tcp_message(&f[..1]), None);
    }

    #[test]
    fn compression_loops_and_forward_pointers_are_refused() {
        let mut m = vec![0u8; 12];
        m.extend_from_slice(&[0xc0, 0x0c]); // points at itself
        assert!(read_name(&m, 12).is_none());
        let mut m = vec![0u8; 12];
        m.extend_from_slice(&[0xc0, 0x10, 0, 0, 0]); // points forward
        assert!(read_name(&m, 12).is_none());
    }

    #[test]
    fn at_most_max_addresses_are_kept() {
        let n = name("many.sovereign.internal");
        let q = query(5, &n);
        let recs: Vec<Vec<u8>> = (0..40).map(|i| a_record(&[0xc0, 0x0c], [10, 0, 3, i])).collect();
        let a = answer(&q, false, 0, &recs);
        match parse_reply(&a, 5, &n, true) {
            Some(Reply::Addresses(v)) => assert_eq!(v.len(), MAX_ADDRESSES),
            other => panic!("{other:?}"),
        }
    }
}
