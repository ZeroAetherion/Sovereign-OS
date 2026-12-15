// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: GPL-2.0-only
//! `cargo xtask web-serve` (internal): one plain HTTP/1.1 exchange on
//! stdin/stdout. The smoke test's QEMU runs it for every guest connection
//! to [`ADDR`]:[`PORT`] (`guestfwd=...-cmd:`): Sovereign Browser on the
//! desktop loads [`TEST_PATH`] from it through `gabriel-net-angel` on the real
//! virtio NIC. The page is the pinned browser release's own `test.html`
//! (verified with the release), so the host's reference render of it is
//! the same page.
//!
//! Also the HTTP helpers `tls-serve` shares.

use std::io::{self, BufRead, BufReader, Write};

use crate::{Result, browser};

/// The guest address QEMU forwards to this server.
pub const ADDR: &str = "10.0.2.103";
/// Its port.
pub const PORT: u16 = 80;
/// The browser's test page, over plain HTTP here.
pub const TEST_PATH: &str = "/test.html";
/// The same page over HTTPS from `tls-serve`.
pub const HTTPS_PATH: &str = "/browser/test.html";

/// The pinned release's `test.html`.
pub fn test_page() -> Option<Vec<u8>> {
    std::fs::read(browser::dir().join("test.html")).ok()
}

/// A response: status line, content type, body.
pub type Response = (&'static str, &'static str, Vec<u8>);

/// `404`.
pub fn not_found() -> Response {
    ("404 Not Found", "text/plain", b"not found\n".to_vec())
}

/// The request's method and path, its headers skipped (`None`: the
/// stream ended first).
pub fn read_request(r: &mut impl BufRead) -> io::Result<Option<(String, String)>> {
    let mut request = String::new();
    if r.read_line(&mut request)? == 0 {
        return Ok(None);
    }
    loop {
        let mut line = String::new();
        let n = r.read_line(&mut line)?;
        if n == 0 || line == "\r\n" || line == "\n" {
            break;
        }
    }
    let mut parts = request.split_whitespace();
    Ok(Some((parts.next().unwrap_or_default().to_string(), parts.next().unwrap_or_default().to_string())))
}

/// The answer to `method path`, `answer` deciding for a `GET`.
pub fn respond(method: &str, path: &str, answer: impl FnOnce(&str) -> Response) -> Response {
    match method {
        "GET" => answer(path),
        _ => ("400 Bad Request", "text/plain", b"bad request\n".to_vec()),
    }
}

/// The response's bytes (`Connection: close`).
pub fn encode((status, ctype, body): &Response) -> Vec<u8> {
    let mut out = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    )
    .into_bytes();
    out.extend_from_slice(body);
    out
}

fn answer(path: &str) -> Response {
    match (path, test_page()) {
        (TEST_PATH, Some(page)) => ("200 OK", "text/html; charset=utf-8", page),
        _ => not_found(),
    }
}

/// Serve one exchange on stdin/stdout (errors go to stderr, which QEMU
/// shows on the host).
pub fn run() -> Result {
    serve(io::stdin(), io::stdout())
}

/// Serve one exchange: the request from `input`, the answer to `output`.
pub fn serve(input: impl io::Read, mut output: impl Write) -> Result {
    let mut input = BufReader::new(input);
    let Some((method, path)) = read_request(&mut input).map_err(|e| format!("web-serve: request: {e}"))? else {
        return Ok(());
    };
    output
        .write_all(&encode(&respond(&method, &path, answer)))
        .and_then(|()| output.flush())
        .map_err(|e| format!("web-serve: write: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_and_responses() {
        let mut r = io::Cursor::new(b"GET /x HTTP/1.1\r\nHost: a\r\n\r\nrest".to_vec());
        assert_eq!(read_request(&mut r).expect("read"), Some(("GET".into(), "/x".into())));
        assert_eq!(read_request(&mut io::Cursor::new(Vec::new())).expect("read"), None);
        assert_eq!(respond("POST", "/x", |_| not_found()).0, "400 Bad Request");
        let bytes = encode(&("200 OK", "text/html", b"hi".to_vec()));
        assert!(bytes.starts_with(b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 2\r\n"));
        assert!(bytes.ends_with(b"\r\n\r\nhi"));
        assert_eq!(answer("/nothing").0, "404 Not Found");
    }
}
