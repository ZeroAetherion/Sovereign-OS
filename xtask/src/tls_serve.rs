// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: GPL-2.0-only
//! `cargo xtask tls-serve` (internal): one TLS 1.3 HTTPS exchange on
//! stdin/stdout with the TEST-ONLY certificate for `test.sovereign.internal`
//! (`sovereign_net::testing`). The smoke test's QEMU runs it for every
//! guest connection to [`ADDR`]:443 (`guestfwd=...-cmd:`), so `nettest
//! https` checks TLS through `gabriel-net-angel` on the real virtio NIC without
//! the internet.
//!
//! `GET /hello` answers [`HELLO`]; `GET /bytes/N` answers N bytes of
//! [`pattern`] (N <= 16 MiB); `GET /browser/test.html` the browser
//! release's test page ([`web_serve::HTTPS_PATH`]); `POST
//! /oauth/token` the stand-in CLI's token endpoint
//! ([`oauth_serve::TOKEN_PATH`]); anything else 404.

use std::io::{self, BufReader, Read, Write};

use rustls::{ServerConnection, StreamOwned};

use crate::oauth_serve;
use crate::web_serve::{self, Request, Response};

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

const BINARY: &str = "application/octet-stream";

fn answer(path: &str) -> Response {
    if path == "/hello" {
        return ("200 OK", BINARY, HELLO.as_bytes().to_vec());
    }
    if path == web_serve::HTTPS_PATH {
        return web_serve::test_page().map_or_else(web_serve::not_found, |p| ("200 OK", "text/html; charset=utf-8", p));
    }
    match path.strip_prefix("/bytes/").and_then(|n| n.parse::<usize>().ok()) {
        Some(n) if n <= MAX_BYTES => ("200 OK", BINARY, bytes_body(n)),
        _ => web_serve::not_found(),
    }
}

/// The answer to `req`: `POST` only for the token endpoint.
fn route(req: &Request) -> Response {
    if req.method == "POST" && req.path == oauth_serve::TOKEN_PATH {
        return oauth_serve::token(&req.content_type, &req.body);
    }
    web_serve::respond(&req.method, &req.path, answer)
}

/// Serve one exchange on stdin/stdout (errors go to stderr, which QEMU
/// shows on the host).
pub fn run() -> crate::Result {
    serve(Stdio { input: io::stdin(), output: io::stdout() })
}

/// Serve one exchange on `stream`.
pub fn serve<S: Read + Write>(stream: S) -> crate::Result {
    let conn = ServerConnection::new(sovereign_net::testing::server_config()).map_err(|e| format!("TLS: {e}"))?;
    let tls = StreamOwned::new(conn, stream);
    let mut reader = BufReader::new(tls);
    let request = web_serve::read_request(&mut reader).map_err(|e| format!("tls-serve: request: {e}"))?;
    let Some(req) = request else { return Ok(()) };
    let mut tls = reader.into_inner();
    tls.write_all(&web_serve::encode(&route(&req))).map_err(|e| format!("tls-serve: write: {e}"))?;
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
        assert_eq!(answer("/hello"), ("200 OK", BINARY, HELLO.as_bytes().to_vec()));
        assert_eq!(answer("/bytes/3").2, vec![0, 1, 2]);
        assert_eq!(answer("/bytes/99999999").0, "404 Not Found");
        assert_eq!(answer("/x").0, "404 Not Found");
        assert_eq!(fnv1a(b""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(fnv1a(b"a"), 0xaf63_dc4c_8601_ec8c);
    }

    /// The stand-in sign-in end to end on the host: the consent page from
    /// `web-serve`, then the code exchanged with `tls-serve` over a real
    /// socket in TLS 1.3 against the TEST-ONLY CA, as the guest's client
    /// will once it has loopback (PUI-27).
    #[test]
    fn token_endpoint_over_tls() {
        use sovereign_net::testing::{CA_DER, HOST};
        use sovereign_net::tls::TlsConfig;
        use std::net::{TcpListener, TcpStream};

        let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        let redirect = "http://localhost:43123/callback";
        let authorize = format!(
            "{}?response_type=code&client_id={}&redirect_uri={}&state=st&code_challenge=\
             E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM&code_challenge_method=S256",
            oauth_serve::AUTHORIZE_PATH,
            oauth_serve::CLIENT_ID,
            sovereign_bridge::encode(redirect)
        );
        let mut page = Vec::new();
        web_serve::serve(format!("GET {authorize} HTTP/1.1\r\n\r\n").as_bytes(), &mut page).expect("web-serve");
        let page = String::from_utf8(page).expect("utf-8");
        let href = page.split("id=\"authorize\" href=\"").nth(1).and_then(|r| r.split('"').next()).expect("link");
        let code = sovereign_bridge::query_param(&href.replace("&amp;", "&"), "code").expect("code");

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");
        let server = std::thread::spawn(move || {
            let (sock, _) = listener.accept().expect("accept");
            serve(sock)
        });
        let body = format!(
            "grant_type=authorization_code&code={}&redirect_uri={}&client_id={}&code_verifier={verifier}",
            sovereign_bridge::encode(&code),
            sovereign_bridge::encode(redirect),
            oauth_serve::CLIENT_ID
        );
        let tls = TlsConfig::with_roots(&[CA_DER]).expect("roots");
        let mut stream = tls.connect(TcpStream::connect(addr).expect("connect"), HOST).expect("tls");
        write!(
            stream,
            "POST {} HTTP/1.1\r\nHost: {HOST}\r\nContent-Type: application/x-www-form-urlencoded\r\n\
             Content-Length: {}\r\n\r\n{body}",
            oauth_serve::TOKEN_PATH,
            body.len()
        )
        .expect("send");
        let mut answer = String::new();
        let _ = stream.read_to_string(&mut answer);
        server.join().expect("server thread").expect("serve");
        assert!(answer.starts_with("HTTP/1.1 200 OK\r\n"), "{answer}");
        assert!(answer.contains("Cache-Control: no-store\r\n"));
        let json = answer.split("\r\n\r\n").nth(1).expect("body");
        let v: serde_json::Value = serde_json::from_str(json).expect("json");
        assert_eq!(v["access_token"], oauth_serve::access_token(&code));
    }
}
