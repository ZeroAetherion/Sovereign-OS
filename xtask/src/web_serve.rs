// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: GPL-2.0-only
//! `cargo xtask web-serve` (internal): one plain HTTP/1.1 exchange on
//! stdin/stdout. The smoke test's QEMU runs it for every guest connection
//! to [`ADDR`]:[`PORT`] (`guestfwd=...-cmd:`): Sovereign Browser on the
//! desktop loads [`TEST_PATH`] from it through `gabriel-net-angel` on the real
//! virtio NIC. The page is the pinned browser release's own `test.html`
//! (verified with the release), so the host's reference render of it is
//! the same page. Beside it, the click test's own pages ([`CLICK_PATH`]
//! and what its links open), written here: an ordinary link, a
//! `target="_blank"` link and a `window.open` popup that reports back to
//! its opener, each a large block at a fixed place ([`ClickTarget`]).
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

/// The click test's page.
pub const CLICK_PATH: &str = "/click.html";

/// The click page's targets, in page pixels (CSS pixels: the browser
/// renders at scale 1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClickTarget {
    /// An ordinary link to `/clicked.html`.
    Link,
    /// A `target="_blank"` link to `/blank.html`.
    Blank,
    /// A button running `window.open('/popup.html')`.
    Popup,
}

impl ClickTarget {
    /// The middle of the target on the page.
    pub const fn point(self) -> (i32, i32) {
        let top = match self {
            Self::Link => 40,
            Self::Blank => 140,
            Self::Popup => 240,
        };
        (40 + 360 / 2, top + 64 / 2)
    }
}

/// The click page: three 360x64 blocks at x 40, y 40 / 140 / 240.
const CLICK_PAGE: &str = r#"<!DOCTYPE html>
<html><head><meta charset="utf-8"><title>Click test</title>
<style>
body { margin: 0; background: #f6f7fb; color: #1d222e; font: 16px sans-serif; }
a, button { position: absolute; left: 40px; width: 360px; height: 64px; box-sizing: border-box;
  margin: 0; padding: 0; border: 0; color: #ffffff; font: 20px sans-serif; line-height: 64px;
  text-align: center; text-decoration: none; display: block; }
#link { top: 40px; background: #2b4c9c; }
#blank { top: 140px; background: #2e7d32; }
#popup { top: 240px; background: #9c2b6b; }
#status { position: absolute; left: 40px; top: 330px; margin: 0; }
</style></head><body>
<a id="link" href="/clicked.html">Ordinary link</a>
<a id="blank" href="/blank.html" target="_blank">target=_blank link</a>
<button id="popup" onclick="window.open('/popup.html', 'popup', 'width=480,height=360')">window.open popup</button>
<p id="status">No popup has reported back.</p>
<script>
window.addEventListener("message", function (e) {
  if (e.data === "signed-in") {
    document.title = "Click test: the popup reported back";
    document.getElementById("status").textContent = "The popup reported back through window.opener.";
  }
});
</script>
</body></html>
"#;

/// A plain page: `title` as title and heading, `text` below.
fn plain(title: &str, text: &str, script: &str) -> Vec<u8> {
    format!(
        "<!DOCTYPE html>\n<html><head><meta charset=\"utf-8\"><title>{title}</title>\n\
         <style>body {{ margin: 0; padding: 40px; background: #f6f7fb; color: #1d222e; font: 20px sans-serif; }}</style>\n\
         </head><body><h1 id=\"h\">{title}</h1><p>{text}</p>{script}</body></html>\n"
    )
    .into_bytes()
}

/// The popup: its title says whether it has `window.opener`, and it
/// reports back through it, as a sign-in popup does.
const POPUP_SCRIPT: &str = r#"<script>
var kept = !!window.opener;
document.title = kept ? "Popup: window.opener kept" : "Popup: no window.opener";
document.getElementById("h").textContent = document.title;
if (kept) { window.opener.postMessage("signed-in", "*"); }
</script>"#;

/// The click test's pages by path.
fn click_page(path: &str) -> Option<Vec<u8>> {
    Some(match path {
        CLICK_PATH => CLICK_PAGE.as_bytes().to_vec(),
        "/clicked.html" => plain("Clicked: an ordinary link", "The ordinary link was followed.", ""),
        "/blank.html" => plain("Opened: a target=_blank link", "This tab was opened by a target=_blank link.", ""),
        "/popup.html" => plain("Popup", "This tab was opened by window.open.", POPUP_SCRIPT),
        _ => return None,
    })
}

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
    if let Some(page) = click_page(path) {
        return ("200 OK", "text/html; charset=utf-8", page);
    }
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
        for p in [CLICK_PATH, "/clicked.html", "/blank.html", "/popup.html"] {
            assert_eq!(answer(p).0, "200 OK", "{p}");
        }
        let page = String::from_utf8(answer(CLICK_PATH).2).expect("utf-8");
        assert!(page.contains(r#"href="/clicked.html""#) && page.contains(r#"target="_blank""#));
        assert_eq!(ClickTarget::Link.point(), (220, 72));
        assert!(String::from_utf8(answer("/popup.html").2).expect("utf-8").contains("window.opener.postMessage"));
    }
}
