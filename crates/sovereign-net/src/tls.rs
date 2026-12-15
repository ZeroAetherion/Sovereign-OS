// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MIT OR Apache-2.0
//! TLS 1.3 client, in the calling process.
//!
//! `rustls` with the pure-Rust RustCrypto provider (`rustls-rustcrypto`)
//! behind its `CryptoProvider`; no TLS 1.2, no C. The handshake, the keys
//! and the plaintext stay in the program: the net angel only carries ciphertext.
//! Certificates are checked against the public roots (`webpki-roots`), or,
//! in tests, against a given CA.

use std::io::{self, Read, Write};
use std::sync::Arc;

use rustls::pki_types::{CertificateDer, ServerName};
use rustls::{ClientConfig, ClientConnection, RootCertStore, StreamOwned};

/// A TLS client stream over any byte stream.
pub type TlsStream<S> = StreamOwned<ClientConnection, S>;

/// The crypto provider: RustCrypto, pure Rust.
pub fn provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls_rustcrypto::provider())
}

/// Trust and protocol settings for client connections.
#[derive(Debug, Clone)]
pub struct TlsConfig {
    inner: Arc<ClientConfig>,
}

impl TlsConfig {
    fn build(roots: RootCertStore) -> io::Result<Self> {
        let config = ClientConfig::builder_with_provider(provider())
            .with_protocol_versions(&[&rustls::version::TLS13])
            .map_err(|e| io::Error::other(format!("TLS setup: {e}")))?
            .with_root_certificates(roots)
            .with_no_client_auth();
        Ok(Self { inner: Arc::new(config) })
    }

    /// Trust the public web roots (Mozilla's list, via `webpki-roots`).
    pub fn public_roots() -> io::Result<Self> {
        Self::build(RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned()))
    }

    /// Trust exactly these CA certificates (DER).
    pub fn with_roots(ders: &[&[u8]]) -> io::Result<Self> {
        let mut roots = RootCertStore::empty();
        for der in ders {
            roots
                .add(CertificateDer::from(der.to_vec()))
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, format!("bad CA certificate: {e}")))?;
        }
        Self::build(roots)
    }

    /// Start a TLS session with `host` over `io` and finish the handshake
    /// (the certificate is verified for `host`).
    pub fn connect<S: Read + Write>(&self, io: S, host: &str) -> io::Result<TlsStream<S>> {
        let name = ServerName::try_from(host.to_string())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, format!("not a server name: {host:?}")))?;
        let conn = ClientConnection::new(self.inner.clone(), name)
            .map_err(|e| io::Error::other(format!("TLS with {host}: {e}")))?;
        let mut stream = StreamOwned::new(conn, io);
        while stream.conn.is_handshaking() {
            stream.conn.complete_io(&mut stream.sock).map_err(|e| {
                // rustls reports a verification failure as InvalidData.
                io::Error::new(e.kind(), format!("TLS handshake with {host}: {e}"))
            })?;
        }
        Ok(stream)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing;
    use rustls::{ServerConfig, ServerConnection};
    use sovereign_sdk::unix::Stream;

    fn serve(config: Arc<ServerConfig>, sock: Stream) -> std::thread::JoinHandle<io::Result<Vec<u8>>> {
        std::thread::spawn(move || {
            let conn = ServerConnection::new(config).map_err(io::Error::other)?;
            let mut tls = StreamOwned::new(conn, sock);
            let mut got = vec![0u8; 5];
            tls.read_exact(&mut got)?;
            tls.write_all(b"pong:")?;
            tls.write_all(&got)?;
            tls.conn.send_close_notify();
            tls.flush()?;
            Ok(got)
        })
    }

    #[test]
    fn verified_tls13_round_trip() {
        let (c, s) = Stream::pair().expect("pair");
        let server = serve(testing::server_config(), s);
        let cfg = TlsConfig::with_roots(&[testing::CA_DER]).expect("config");
        let mut tls = cfg.connect(c, testing::HOST).expect("handshake");
        assert_eq!(tls.conn.protocol_version(), Some(rustls::ProtocolVersion::TLSv1_3));
        tls.write_all(b"hello").expect("write");
        let mut back = Vec::new();
        tls.read_to_end(&mut back).expect("read to close_notify");
        assert_eq!(back, b"pong:hello");
        assert_eq!(server.join().expect("join").expect("server"), b"hello");
    }

    #[test]
    fn untrusted_issuer_and_wrong_name_are_refused() {
        for (roots, host) in [(testing::OTHER_CA_DER, testing::HOST), (testing::CA_DER, "api.anthropic.com")] {
            let (c, s) = Stream::pair().expect("pair");
            let _server = serve(testing::server_config(), s);
            let cfg = TlsConfig::with_roots(&[roots]).expect("config");
            let err = cfg.connect(c, host).expect_err("must not verify");
            assert!(err.to_string().contains("TLS handshake with"), "{err}");
        }
    }

    #[test]
    fn tls12_only_servers_are_refused() {
        let (c, s) = Stream::pair().expect("pair");
        let config = ServerConfig::builder_with_provider(provider())
            .with_protocol_versions(&[&rustls::version::TLS12])
            .expect("versions")
            .with_no_client_auth()
            .with_single_cert(vec![testing::server_cert()], testing::server_key())
            .expect("cert");
        let _server = serve(Arc::new(config), s);
        let cfg = TlsConfig::with_roots(&[testing::CA_DER]).expect("config");
        assert!(cfg.connect(c, testing::HOST).is_err(), "TLS 1.2 must not be negotiated");
    }

    #[test]
    fn public_roots_load() {
        TlsConfig::public_roots().expect("webpki roots");
    }
}
