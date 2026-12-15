// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! How requests reach a provider.
//!
//! [`NetTransport`]: TCP through `gabriel-net-angel`, then TLS 1.3 in this
//! process (the net angel sees only ciphertext); plain HTTP only to a private LAN
//! address (a local model server). [`MockTransport`]: canned answers, for
//! tests and `--selftest`.

use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::sync::{Arc, Mutex};

use sovereign_net::Net;
use sovereign_net::tls::TlsConfig;

use crate::config::check_local_url;
use crate::http;

/// Sends a request; returns the raw response stream.
pub trait Transport: Send {
    /// Open a connection, send `req`, return what comes back.
    fn open(&mut self, req: &http::Request) -> io::Result<Box<dyn Read + Send>>;
}

/// Through the net angel, TLS in this process.
#[derive(Debug)]
pub struct NetTransport {
    net: Net,
    tls: TlsConfig,
}

impl NetTransport {
    /// The net angel at its standard socket, the public web roots.
    pub fn new() -> io::Result<Self> {
        Ok(Self { net: Net::new(), tls: TlsConfig::public_roots()? })
    }

    /// The net angel at `net`, trusting `tls`.
    pub fn with(net: Net, tls: TlsConfig) -> Self {
        Self { net, tls }
    }
}

impl Transport for NetTransport {
    fn open(&mut self, req: &http::Request) -> io::Result<Box<dyn Read + Send>> {
        let url = &req.url;
        let tcp = self.net.connect(&url.host, url.port)?;
        if url.tls {
            let mut s = self.tls.connect(tcp, &url.host)?;
            s.write_all(&req.encode())?;
            s.flush()?;
            Ok(Box::new(s))
        } else {
            check_local_url(url).map_err(|e| io::Error::new(io::ErrorKind::PermissionDenied, e))?;
            let mut s = tcp;
            s.write_all(&req.encode())?;
            Ok(Box::new(s))
        }
    }
}

/// Canned responses, in order; records what was sent.
#[derive(Debug, Default, Clone)]
pub struct MockTransport {
    /// Every request sent (bytes as they would go on the wire).
    pub sent: Arc<Mutex<Vec<Vec<u8>>>>,
    responses: Arc<Mutex<VecDeque<Vec<u8>>>>,
}

impl MockTransport {
    /// No responses yet.
    pub fn new() -> Self {
        Self::default()
    }

    /// Queue a whole HTTP response.
    pub fn push(&self, response: Vec<u8>) {
        if let Ok(mut r) = self.responses.lock() {
            r.push_back(response);
        }
    }

    /// Queue a `200` event stream.
    pub fn push_sse(&self, events: &[&str]) {
        let mut body = String::new();
        for e in events {
            body.push_str("data: ");
            body.push_str(e);
            body.push_str("\n\n");
        }
        self.push(format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n{body}").into_bytes());
    }

    /// The requests sent so far, as text.
    pub fn sent_text(&self) -> Vec<String> {
        self.sent
            .lock()
            .map(|s| s.iter().map(|b| String::from_utf8_lossy(b).into_owned()).collect())
            .unwrap_or_default()
    }
}

impl Transport for MockTransport {
    fn open(&mut self, req: &http::Request) -> io::Result<Box<dyn Read + Send>> {
        if let Ok(mut s) = self.sent.lock() {
            s.push(req.encode());
        }
        let next = self.responses.lock().ok().and_then(|mut r| r.pop_front());
        let resp = next.ok_or_else(|| io::Error::new(io::ErrorKind::ConnectionRefused, "no canned response left"))?;
        Ok(Box::new(io::Cursor::new(resp)))
    }
}
