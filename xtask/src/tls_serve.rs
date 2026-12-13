// SPDX-License-Identifier: GPL-2.0-only
//! `cargo xtask tls-serve` (internal): one TLS 1.3 HTTPS exchange on
//! stdin/stdout with the TEST-ONLY certificate for `test.sovereign.internal`
//! (`sovereign_net::testing`). The smoke test's QEMU runs it for every
//! guest connection to [`ADDR`]:443 (`guestfwd=...-cmd:`), so `nettest
//! https` checks TLS through `sovereign-netd` on the real virtio NIC without
//! the internet.
//!
//! `GET /hello` answers [`HELLO`]; `GET /bytes/N` answers N bytes of
//! [`pattern`] (N <= 16 MiB); anything else 404.

use std::io::{self, BufRead, BufReader, Read, Write};

use rustls::{ServerConnection, StreamOwned};

/// The guest address QEMU forwards to this server.
pub const ADDR: &str = "10.0.2.101";
/// The body of `/hello`.
pub const HELLO: &str = "sovereign tls-serve ok\n";
const MAX_BYTES: usize = 16 << 20;

/// Byte `i` of `/bytes/N` (the same as `nettest`'s echo pattern).
pub fn pattern(i: usize) -> u8 {
    (i % 251) as u8
}

/// FNV-1a, 64 bits (what `nettest https` prints).
pub fn fnv1a(data: &[u8]) -> u64 {
    data.iter().fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ u64::from(*b)).wrapping_mul(0x0000_0100_0000_01b3))
}

/// The body for `/bytes/n`, as the guest should receive it.
pub fn bytes_body(n: usize) -> Vec<u8> {
    (0..n).map(pattern).collect()
}

struct Stdio {
    input: io::Stdin,
    output: io::Stdout,
}

impl Read for Stdio {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.input.read(buf)
    }
}

impl Write for Stdio {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.output.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.output.flush()
    }
}

fn respond(path: &str) -> (&'static str, Vec<u8>) {
    if path == "/hello" {
        return ("200 OK", HELLO.as_bytes().to_vec());
    }
    match path.strip_prefix("/bytes/").and_then(|n| n.parse::<usize>().ok()) {
        Some(n) if n <= MAX_BYTES => ("200 OK", bytes_body(n)),
        _ => ("404 Not Found", b"not found\n".to_vec()),
    }
}

/// Serve one exchange on stdin/stdout (errors go to stderr, which QEMU
/// shows on the host).
pub fn run() -> crate::Result {
    let conn = ServerConnection::new(sovereign_net::testing::server_config()).map_err(|e| format!("TLS: {e}"))?;
    let tls = StreamOwned::new(conn, Stdio { input: io::stdin(), output: io::stdout() });
    let mut reader = BufReader::new(tls);
    let mut request = String::new();
    reader.read_line(&mut request).map_err(|e| format!("tls-serve: request: {e}"))?;
    loop {
        let mut line = String::new();
        let n = reader.read_line(&mut line).map_err(|e| format!("tls-serve: header: {e}"))?;
        if n == 0 || line == "\r\n" || line == "\n" {
            break;
        }
    }
    let mut parts = request.split_whitespace();
    let (status, body) = match (parts.next(), parts.next()) {
        (Some("GET"), Some(path)) => respond(path),
        _ => ("400 Bad Request", b"bad request\n".to_vec()),
    };
    let mut tls = reader.into_inner();
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    tls.write_all(head.as_bytes()).and_then(|()| tls.write_all(&body)).map_err(|e| format!("tls-serve: write: {e}"))?;
    tls.conn.send_close_notify();
    tls.flush().map_err(|e| format!("tls-serve: flush: {e}"))?;
    while tls.conn.wants_write() {
        tls.conn.write_tls(&mut tls.sock).map_err(|e| format!("tls-serve: close: {e}"))?;
    }
    tls.sock.flush().map_err(|e| format!("tls-serve: flush: {e}"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bodies() {
        assert_eq!(respond("/hello"), ("200 OK", HELLO.as_bytes().to_vec()));
        assert_eq!(respond("/bytes/3").1, vec![0, 1, 2]);
        assert_eq!(respond("/bytes/99999999").0, "404 Not Found");
        assert_eq!(respond("/x").0, "404 Not Found");
        assert_eq!(fnv1a(b""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(fnv1a(b"a"), 0xaf63_dc4c_8601_ec8c);
    }
}
