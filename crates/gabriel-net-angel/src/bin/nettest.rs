// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! `/bin/nettest`: drive `gabriel-net-angel` on a running system (the smoke
//! test runs it on the QEMU guest, whose NIC is QEMU's user-mode network).
//!
//! ```text
//! nettest status [--wait SECONDS]        link, lease, counters (waits for a lease)
//! nettest resolve NAME                   the IPv4 addresses of NAME
//! nettest connect HOST PORT              open a TCP connection, then close it
//! nettest echo HOST PORT BYTES           send BYTES to an echo server, compare what comes back
//! nettest http HOST PORT PATH [--out F]  plain HTTP GET (body size and checksum; the body to F)
//! nettest https HOST PORT NAME PATH      HTTP GET over TLS 1.3, certificate checked for NAME
//!                                        against the TEST-ONLY CA (sovereign-net testing)
//! nettest inet-resolve NAME              the addresses of NAME as any program gets them
//!                                        (the C library: /etc/hosts, then the DNS stub on 127.0.0.53)
//! nettest inet HOST PORT BYTES           `echo` through the kernel's AF_INET (std::net): beyond
//!                                        loopback the net angel carries it as Aetherion's provider
//! nettest policy                         the kernel's blackhole rules (/dev/aetherion-net)
//! nettest test-ca DIR ADDR               write the TEST-ONLY CA (DIR/ca.pem) and a hosts file
//!                                        (DIR/hosts) naming its server at ADDR, for other programs
//! ```
//!
//! Every line it prints starts with `nettest: `; the exit code is 0 on
//! success, 1 on a failure, 2 on bad arguments.

#![forbid(unsafe_code)]

use std::io::{Read, Write};
use std::process::ExitCode;
use std::time::{Duration, Instant};

use sovereign_net::tls::TlsConfig;
use sovereign_net::{LinkState, Net, Status};
use sovereign_sdk::net::NetDevice;

const USAGE: &str = "usage: nettest status [--wait S] | resolve NAME | connect HOST PORT | echo HOST PORT BYTES | http HOST PORT PATH [--out FILE] | https HOST PORT NAME PATH | inet-resolve NAME | inet HOST PORT BYTES | policy | test-ca DIR ADDR";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let result = match args.as_slice() {
        ["status"] => status(None),
        ["status", "--wait", s] => match s.parse() {
            Ok(secs) => status(Some(Duration::from_secs(secs))),
            Err(_) => return usage(),
        },
        ["resolve", name] => resolve(name),
        ["connect", host, port] => match port.parse() {
            Ok(port) => connect(host, port),
            Err(_) => return usage(),
        },
        ["echo", host, port, bytes] => match (port.parse(), bytes.parse()) {
            (Ok(port), Ok(bytes)) => echo(host, port, bytes),
            _ => return usage(),
        },
        ["http", host, port, path] => match port.parse() {
            Ok(port) => http(host, port, path, None),
            Err(_) => return usage(),
        },
        ["http", host, port, path, "--out", file] => match port.parse() {
            Ok(port) => http(host, port, path, Some(file)),
            Err(_) => return usage(),
        },
        ["https", host, port, name, path] => match port.parse() {
            Ok(port) => https(host, port, name, path),
            Err(_) => return usage(),
        },
        ["inet-resolve", name] => inet_resolve(name),
        ["inet", host, port, bytes] => match (port.parse(), bytes.parse()) {
            (Ok(port), Ok(bytes)) => inet(host, port, bytes),
            _ => return usage(),
        },
        ["policy"] => policy(),
        ["test-ca", dir, addr] => match addr.parse::<std::net::Ipv4Addr>() {
            Ok(addr) => test_ca(dir, addr),
            Err(_) => return usage(),
        },
        _ => return usage(),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        // A refusal has been printed already (`Refused`).
        Err(Failure::Refused) => ExitCode::FAILURE,
        Err(Failure::Other(e)) => {
            say(&format!("FAILED: {e}"));
            ExitCode::FAILURE
        }
    }
}

/// Why a command did not succeed.
enum Failure {
    /// The net angel refused, and the refusal is printed (a test may expect it).
    Refused,
    /// Anything else.
    Other(String),
}

impl From<String> for Failure {
    fn from(e: String) -> Self {
        Self::Other(e)
    }
}

impl From<&str> for Failure {
    fn from(e: &str) -> Self {
        Self::Other(e.to_string())
    }
}

/// Print the net angel's refusal: `<what>: <Kind> (<message>)`.
fn refused(what: &str, e: &sovereign_net::Error) -> Failure {
    match e {
        sovereign_net::Error::Net { kind, message } => {
            say(&format!("{what}: {kind:?} ({message})"));
            Failure::Refused
        }
        other => Failure::Other(format!("{what}: {other}")),
    }
}

fn usage() -> ExitCode {
    eprintln!("{USAGE}");
    ExitCode::from(2)
}

/// One output line in one `write` (the net angel shares the console).
fn say(line: &str) {
    let _ = std::io::stdout().write_all(format!("nettest: {line}\n").as_bytes());
}

fn status(wait: Option<Duration>) -> Result<(), Failure> {
    let net = Net::new();
    let start = Instant::now();
    let st = loop {
        let st = net.status().map_err(|e| format!("status: {e}"))?;
        match wait {
            Some(w) if st.state != LinkState::Up && start.elapsed() < w => {
                std::thread::sleep(Duration::from_millis(200))
            }
            _ => break st,
        }
    };
    print_status(&st);
    if wait.is_some() && st.state != LinkState::Up {
        return Err(format!("no lease after {} s", start.elapsed().as_secs()).into());
    }
    Ok(())
}

fn print_status(st: &Status) {
    let link = if st.link.is_empty() { "none" } else { st.link.as_str() };
    say(&format!("link {link}"));
    match st.address {
        Some((addr, prefix)) => {
            let gw = st.gateway.map_or_else(|| "none".to_string(), |g| g.to_string());
            let dns: Vec<String> = st.dns.iter().map(ToString::to_string).collect();
            say(&format!("lease {addr}/{prefix} gateway {gw} dns {}", dns.join(",")));
        }
        None => say(&format!("no lease ({:?})", st.state)),
    }
    say(&format!(
        "frames in {} out {}, kernel-blocked {}, names sinkholed {}",
        st.frames_in, st.frames_out, st.kernel_blocked, st.blocked
    ));
    say(&format!(
        "sends lost: {} dropped in Ring 3 (no free transmit slot), {} kernel busy (EAGAIN), {} kernel rejected \
         (EINVAL/EMSGSIZE); {} receive slots refused",
        st.send_dropped, st.send_busy, st.send_rejected, st.recycle_failed
    ));
    let l = &st.load;
    say(&format!(
        "load: sessions {} (peak {}), tcp {} (peak {}), lookups {} (peak {})",
        l.sessions, l.sessions_peak, l.tcp, l.tcp_peak, l.lookups, l.lookups_peak
    ));
    say(&format!(
        "busy refusals: sessions {}, tcp {}, lookups {}; waited {}; dns cached {}, shared {}; send retries {}",
        l.busy_sessions, l.busy_tcp, l.busy_lookups, l.waited, l.dns_cached, l.dns_shared, l.send_retries
    ));
}

fn resolve(name: &str) -> Result<(), Failure> {
    match Net::new().resolve(name) {
        Ok(addrs) => {
            let list: Vec<String> = addrs.iter().map(ToString::to_string).collect();
            say(&format!("resolved {name}: {}", list.join(" ")));
            Ok(())
        }
        Err(e) => Err(refused(&format!("resolve {name}"), &e)),
    }
}

fn connect(host: &str, port: u16) -> Result<(), Failure> {
    match Net::new().connect(host, port) {
        Ok(s) => {
            say(&format!("connected to {}:{}", s.peer.0, s.peer.1));
            Ok(())
        }
        Err(e) => Err(refused(&format!("connect {host}:{port}"), &e)),
    }
}

/// The addresses of `host:port` from the C library's resolver (as a
/// foreign program gets them); the error printed as a refusal.
fn libc_resolve(host: &str, port: u16) -> Result<Vec<std::net::SocketAddr>, Failure> {
    use std::net::ToSocketAddrs;
    match (host, port).to_socket_addrs() {
        Ok(addrs) => Ok(addrs.filter(std::net::SocketAddr::is_ipv4).collect()),
        Err(e) => {
            say(&format!("inet-resolve {host}: {e}"));
            Err(Failure::Refused)
        }
    }
}

fn inet_resolve(name: &str) -> Result<(), Failure> {
    let addrs = libc_resolve(name, 0)?;
    let list: Vec<String> = addrs.iter().map(|a| a.ip().to_string()).collect();
    say(&format!("inet-resolved {name}: {}", list.join(" ")));
    Ok(())
}

/// `echo` over a plain `std::net::TcpStream`: the kernel's `AF_INET`, and
/// beyond loopback the net angel as its provider.
fn inet(host: &str, port: u16, bytes: usize) -> Result<(), Failure> {
    const CHUNK: usize = 16 * 1024;
    let addr = *libc_resolve(host, port)?.first().ok_or("no IPv4 address")?;
    let mut s = match std::net::TcpStream::connect_timeout(&addr, Duration::from_secs(20)) {
        Ok(s) => s,
        Err(e) => {
            say(&format!("inet {addr}: {e}"));
            return Err(Failure::Refused);
        }
    };
    let local = s.local_addr().map_err(|e| format!("local address: {e}"))?;
    s.set_read_timeout(Some(Duration::from_secs(20))).map_err(|e| e.to_string())?;
    let start = Instant::now();
    let mut back = vec![0u8; CHUNK];
    let mut done = 0;
    while done < bytes {
        let n = CHUNK.min(bytes - done);
        let out: Vec<u8> = (done..done + n).map(pattern).collect();
        s.write_all(&out).map_err(|e| format!("inet write: {e}"))?;
        s.read_exact(&mut back[..n]).map_err(|e| format!("inet read: {e}"))?;
        if back[..n] != out[..] {
            return Err(format!("inet: bytes {done}..{} came back different", done + n).into());
        }
        done += n;
    }
    s.shutdown(std::net::Shutdown::Write).map_err(|e| format!("inet shutdown: {e}"))?;
    let mut rest = Vec::new();
    s.read_to_end(&mut rest).map_err(|e| format!("inet read to end: {e}"))?;
    if !rest.is_empty() {
        return Err(format!("inet: {} bytes too many came back", rest.len()).into());
    }
    say(&format!(
        "inet echo {bytes} bytes intact to {addr} from {local} in {} ms (AF_INET)",
        start.elapsed().as_millis()
    ));
    Ok(())
}

/// Byte `i` of the test pattern.
fn pattern(i: usize) -> u8 {
    (i % 251) as u8
}

fn echo(host: &str, port: u16, bytes: usize) -> Result<(), Failure> {
    const CHUNK: usize = 16 * 1024;
    let mut s = Net::new().connect(host, port).map_err(|e| format!("connect {host}:{port}: {e}"))?;
    let start = Instant::now();
    let mut back = vec![0u8; CHUNK];
    let mut done = 0;
    // Lock step, a chunk out and the same chunk back, so no buffer on the
    // way has to hold more than one chunk.
    while done < bytes {
        let n = CHUNK.min(bytes - done);
        let out: Vec<u8> = (done..done + n).map(pattern).collect();
        s.write_all(&out).map_err(|e| format!("write at {done}: {e}"))?;
        s.read_exact(&mut back[..n]).map_err(|e| format!("read at {done}: {e}"))?;
        if back[..n] != out[..] {
            return Err(format!("the echo differs in bytes {done}..{}", done + n).into());
        }
        done += n;
    }
    s.shutdown_write().map_err(|e| format!("shutdown: {e}"))?;
    let mut rest = Vec::new();
    s.read_to_end(&mut rest).map_err(|e| format!("read after FIN: {e}"))?;
    if !rest.is_empty() {
        return Err(format!("{} unexpected bytes after the echo", rest.len()).into());
    }
    say(&format!("echo {bytes} bytes intact in {} ms", start.elapsed().as_millis()));
    Ok(())
}

/// FNV-1a, 64 bits: a checksum xtask computes the same way.
fn fnv1a(data: &[u8]) -> u64 {
    data.iter().fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ u64::from(*b)).wrapping_mul(0x0000_0100_0000_01b3))
}

fn test_ca(dir: &str, addr: std::net::Ipv4Addr) -> Result<(), Failure> {
    let dir = std::path::Path::new(dir);
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let (ca, hosts) = (dir.join("ca.pem"), dir.join("hosts"));
    std::fs::write(&ca, sovereign_net::testing::pem(sovereign_net::testing::CA_DER))
        .map_err(|e| format!("{}: {e}", ca.display()))?;
    std::fs::write(&hosts, format!("{addr} {}\n", sovereign_net::testing::HOST))
        .map_err(|e| format!("{}: {e}", hosts.display()))?;
    say(&format!("test CA in {}, {} at {addr} in {}", ca.display(), sovereign_net::testing::HOST, hosts.display()));
    Ok(())
}

fn https(host: &str, port: u16, name: &str, path: &str) -> Result<(), Failure> {
    let tls = TlsConfig::with_roots(&[sovereign_net::testing::CA_DER]).map_err(|e| e.to_string())?;
    let tcp = Net::new().connect(host, port).map_err(|e| format!("connect {host}:{port}: {e}"))?;
    let start = Instant::now();
    let mut s = tls.connect(tcp, name).map_err(|e| e.to_string())?;
    if s.conn.protocol_version() != Some(rustls::ProtocolVersion::TLSv1_3) {
        return Err("not TLS 1.3".into());
    }
    let body = get(&mut s, name, path)?;
    say(&format!(
        "https {name}{path}: TLS 1.3 verified, 200, {} bytes, fnv1a {:016x}, {} ms",
        body.len(),
        fnv1a(&body),
        start.elapsed().as_millis()
    ));
    Ok(())
}

fn http(host: &str, port: u16, path: &str, out: Option<&str>) -> Result<(), Failure> {
    let mut s = Net::new().connect(host, port).map_err(|e| format!("connect {host}:{port}: {e}"))?;
    let start = Instant::now();
    let body = get(&mut s, host, path)?;
    if let Some(f) = out {
        std::fs::write(f, &body).map_err(|e| format!("{f}: {e}"))?;
    }
    say(&format!(
        "http {host}:{port}{path}: 200, {} bytes, fnv1a {:016x}, {} ms",
        body.len(),
        fnv1a(&body),
        start.elapsed().as_millis()
    ));
    Ok(())
}

/// `GET path` on `s` (`Connection: close`): the body of a `200` with a
/// matching `Content-Length`.
fn get(s: &mut (impl Read + Write), host: &str, path: &str) -> Result<Vec<u8>, Failure> {
    s.write_all(format!("GET {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n").as_bytes())
        .map_err(|e| format!("write: {e}"))?;
    let mut resp = Vec::new();
    s.read_to_end(&mut resp).map_err(|e| format!("read: {e}"))?;
    let split = resp.windows(4).position(|w| w == b"\r\n\r\n").ok_or("no end of the HTTP header")?;
    let head = String::from_utf8_lossy(&resp[..split]);
    let body = resp[split + 4..].to_vec();
    let status = head.lines().next().unwrap_or_default();
    if !status.starts_with("HTTP/1.1 200") {
        return Err(format!("HTTP status {status:?}").into());
    }
    let length = head
        .lines()
        .find_map(|l| l.strip_prefix("Content-Length: "))
        .and_then(|v| v.trim().parse::<usize>().ok())
        .ok_or("no Content-Length")?;
    if length != body.len() {
        return Err(format!("Content-Length {length}, body {} bytes", body.len()).into());
    }
    Ok(body)
}

fn policy() -> Result<(), Failure> {
    let dev = NetDevice::open().map_err(|e| format!("{}: {e}", sovereign_sdk::net::DEVICE))?;
    let rules = dev.policy().map_err(|e| format!("policy list: {e}"))?;
    let builtin = rules.iter().filter(|r| r.builtin).count();
    say(&format!("kernel policy: {} rules, {builtin} built-in", rules.len()));
    for r in &rules {
        say(&format!("  {r}"));
    }
    let st = dev.status().map_err(|e| format!("status: {e}"))?;
    say(&format!("kernel: {} NICs, {} streams, {} blocked", st.nics, st.streams, st.blocked));
    Ok(())
}
