// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! Just enough HTTP/1.1 for model APIs: one request per connection
//! (`Connection: close`), a JSON body, a response read as a stream
//! (`Content-Length`, chunked, or until close).

use std::fmt;
use std::io::{self, BufRead, BufReader, Read};

/// Longest response head.
const MAX_HEAD: usize = 64 << 10;

/// `http` or `https` URL with a host, port and path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Url {
    /// Whether TLS is used.
    pub tls: bool,
    /// Host name or dotted IPv4 address.
    pub host: String,
    /// Port.
    pub port: u16,
    /// Path and query, starting with `/`.
    pub path: String,
}

impl Url {
    /// Parse `http[s]://host[:port][/path]`.
    pub fn parse(s: &str) -> Result<Self, String> {
        let (tls, rest) = if let Some(r) = s.strip_prefix("https://") {
            (true, r)
        } else if let Some(r) = s.strip_prefix("http://") {
            (false, r)
        } else {
            return Err("the URL must start with http:// or https://".into());
        };
        let (authority, path) = match rest.find('/') {
            Some(i) => (&rest[..i], &rest[i..]),
            None => (rest, "/"),
        };
        let (host, port) = match authority.rsplit_once(':') {
            Some((h, p)) => (h, p.parse::<u16>().map_err(|_| "bad port in the URL")?),
            None => (authority, if tls { 443 } else { 80 }),
        };
        if host.is_empty() || port == 0 || authority.contains('@') {
            return Err("bad host in the URL".into());
        }
        Ok(Self { tls, host: host.to_ascii_lowercase(), port, path: path.to_string() })
    }

    /// The same server with another path.
    pub fn with_path(&self, path: &str) -> Self {
        Self { path: path.to_string(), ..self.clone() }
    }
}

impl fmt::Display for Url {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let scheme = if self.tls { "https" } else { "http" };
        let default = if self.tls { 443 } else { 80 };
        if self.port == default {
            write!(f, "{scheme}://{}{}", self.host, self.path)
        } else {
            write!(f, "{scheme}://{}:{}{}", self.host, self.port, self.path)
        }
    }
}

/// A POST, by default with a JSON body and asking for an event stream
/// (a `Content-Type` or `Accept` in `headers` replaces the default).
#[derive(Debug, Clone)]
pub struct Request {
    /// Where.
    pub url: Url,
    /// Extra headers (authentication among them).
    pub headers: Vec<(String, String)>,
    /// The JSON body.
    pub body: String,
}

impl Request {
    /// The bytes on the wire.
    pub fn encode(&self) -> Vec<u8> {
        let has = |n: &str| self.headers.iter().any(|(k, _)| k.eq_ignore_ascii_case(n));
        let mut head = format!(
            "POST {} HTTP/1.1\r\nHost: {}\r\nUser-Agent: sovereign-ai/{}\r\nContent-Length: {}\r\nConnection: close\r\n",
            self.url.path,
            self.url.host,
            env!("CARGO_PKG_VERSION"),
            self.body.len()
        );
        if !has("content-type") {
            head.push_str("Content-Type: application/json\r\n");
        }
        if !has("accept") {
            head.push_str("Accept: text/event-stream\r\n");
        }
        for (k, v) in &self.headers {
            head.push_str(k);
            head.push_str(": ");
            head.push_str(v);
            head.push_str("\r\n");
        }
        head.push_str("\r\n");
        let mut out = head.into_bytes();
        out.extend_from_slice(self.body.as_bytes());
        out
    }
}

/// A response: status, headers, and the body as a reader.
pub struct Response {
    /// Status code.
    pub status: u16,
    /// Headers (names lower-case).
    pub headers: Vec<(String, String)>,
    /// The body.
    pub body: Body,
}

impl fmt::Debug for Response {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Response").field("status", &self.status).finish()
    }
}

impl Response {
    /// A header's value.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
    }

    /// Read the head from `stream`.
    pub fn read(stream: Box<dyn Read + Send>) -> io::Result<Self> {
        let bad = |m: &str| io::Error::new(io::ErrorKind::InvalidData, format!("HTTP: {m}"));
        let mut r = BufReader::new(stream);
        let mut line = String::new();
        let mut head_len = 0;
        let mut read_line = |r: &mut BufReader<Box<dyn Read + Send>>, line: &mut String| -> io::Result<()> {
            line.clear();
            let n = r.read_line(line)?;
            head_len += n;
            if n == 0 {
                return Err(bad("connection closed in the response head"));
            }
            if head_len > MAX_HEAD {
                return Err(bad("response head too long"));
            }
            Ok(())
        };
        read_line(&mut r, &mut line)?;
        let mut parts = line.trim_end().splitn(3, ' ');
        let version = parts.next().unwrap_or("");
        let status = parts.next().and_then(|s| s.parse::<u16>().ok()).ok_or_else(|| bad("bad status line"))?;
        if !version.starts_with("HTTP/1.") {
            return Err(bad("not HTTP/1.x"));
        }
        let mut headers = Vec::new();
        loop {
            read_line(&mut r, &mut line)?;
            let l = line.trim_end();
            if l.is_empty() {
                break;
            }
            let (k, v) = l.split_once(':').ok_or_else(|| bad("bad header"))?;
            headers.push((k.trim().to_ascii_lowercase(), v.trim().to_string()));
        }
        let get = |n: &str| headers.iter().find(|(k, _)| k == n).map(|(_, v)| v.clone());
        let kind = if get("transfer-encoding").is_some_and(|v| v.to_ascii_lowercase().contains("chunked")) {
            Framing::Chunked { left: 0, done: false }
        } else if let Some(n) = get("content-length") {
            Framing::Length(n.parse().map_err(|_| bad("bad Content-Length"))?)
        } else {
            Framing::Close
        };
        Ok(Self { status, headers, body: Body { r, kind } })
    }
}

#[derive(Debug)]
enum Framing {
    Length(u64),
    Chunked { left: u64, done: bool },
    Close,
}

/// A response body (de-chunked).
pub struct Body {
    r: BufReader<Box<dyn Read + Send>>,
    kind: Framing,
}

impl fmt::Debug for Body {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Body").field("kind", &self.kind).finish()
    }
}

impl Body {
    /// Read the whole body, at most `limit` bytes (the rest is dropped).
    pub fn read_limited(&mut self, limit: usize) -> io::Result<Vec<u8>> {
        let mut out = Vec::new();
        let mut buf = [0u8; 4096];
        loop {
            let n = self.read(&mut buf)?;
            if n == 0 {
                return Ok(out);
            }
            let take = n.min(limit.saturating_sub(out.len()));
            out.extend_from_slice(&buf[..take]);
        }
    }
}

impl Read for Body {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let bad = |m: &str| io::Error::new(io::ErrorKind::InvalidData, format!("HTTP: {m}"));
        match &mut self.kind {
            Framing::Close => self.r.read(buf),
            Framing::Length(left) => {
                if *left == 0 || buf.is_empty() {
                    return Ok(0);
                }
                let want = buf.len().min(usize::try_from(*left).unwrap_or(usize::MAX));
                let n = self.r.read(&mut buf[..want])?;
                if n == 0 {
                    return Err(bad("connection closed in the body"));
                }
                *left -= n as u64;
                Ok(n)
            }
            Framing::Chunked { left, done } => {
                if *done {
                    return Ok(0);
                }
                if *left == 0 {
                    let mut line = String::new();
                    self.r.read_line(&mut line)?;
                    if line.trim().is_empty() {
                        // The CRLF after the previous chunk.
                        line.clear();
                        self.r.read_line(&mut line)?;
                    }
                    let size = line.trim().split(';').next().unwrap_or("");
                    let size = u64::from_str_radix(size, 16).map_err(|_| bad("bad chunk size"))?;
                    if size == 0 {
                        *done = true;
                        return Ok(0);
                    }
                    *left = size;
                }
                let want = buf.len().min(usize::try_from(*left).unwrap_or(usize::MAX));
                let n = self.r.read(&mut buf[..want])?;
                if n == 0 {
                    return Err(bad("connection closed in a chunk"));
                }
                *left -= n as u64;
                Ok(n)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn response(bytes: &[u8]) -> Response {
        Response::read(Box::new(io::Cursor::new(bytes.to_vec()))).expect("head")
    }

    #[test]
    fn urls() {
        let u = Url::parse("https://api.anthropic.com/v1/messages").expect("url");
        assert_eq!((u.tls, u.host.as_str(), u.port, u.path.as_str()), (true, "api.anthropic.com", 443, "/v1/messages"));
        let u = Url::parse("http://192.168.1.20:11434/v1").expect("url");
        assert_eq!((u.tls, u.port, u.to_string().as_str()), (false, 11434, "http://192.168.1.20:11434/v1"));
        assert_eq!(Url::parse("https://api.x.ai").expect("url").path, "/");
        for bad in ["ftp://x", "https://", "https://a:0/", "https://u:p@host/", "https://h:99999/"] {
            assert!(Url::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn requests_and_bodies() {
        let req = Request {
            url: Url::parse("https://api.x.ai/v1/chat/completions").expect("url"),
            headers: vec![("Authorization".into(), "Bearer k".into())],
            body: "{}".into(),
        };
        let text = String::from_utf8(req.encode()).expect("utf8");
        assert!(text.starts_with("POST /v1/chat/completions HTTP/1.1\r\nHost: api.x.ai\r\n"));
        assert!(text.contains("Content-Length: 2\r\n") && text.ends_with("Authorization: Bearer k\r\n\r\n{}"));
        assert!(text.contains("Content-Type: application/json\r\nAccept: text/event-stream\r\n"));
        let form = Request {
            headers: vec![("Content-Type".into(), "application/x-www-form-urlencoded".into())],
            ..req.clone()
        };
        let text = String::from_utf8(form.encode()).expect("utf8");
        assert!(!text.contains("application/json") && text.contains("Accept: text/event-stream"));

        let mut r = response(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nX-A: b\r\n\r\nhelloEXTRA");
        assert_eq!((r.status, r.header("x-a")), (200, Some("b")));
        assert_eq!(r.body.read_limited(100).expect("body"), b"hello");

        let mut r = response(
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n7;ext=1\r\n, world\r\n0\r\n\r\n",
        );
        assert_eq!(r.body.read_limited(100).expect("chunked"), b"hello, world");

        let mut r = response(b"HTTP/1.0 401 Unauthorized\r\n\r\n{\"error\":1}");
        assert_eq!(r.status, 401);
        assert_eq!(r.body.read_limited(4).expect("close-delimited"), b"{\"er");

        assert!(Response::read(Box::new(io::Cursor::new(b"SSH-2.0\r\n\r\n".to_vec()))).is_err());
        assert!(Response::read(Box::new(io::Cursor::new(b"HTTP/1.1 200 OK\r\n".to_vec()))).is_err(), "cut head");
    }
}
