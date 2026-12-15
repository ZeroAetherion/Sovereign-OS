// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MIT OR Apache-2.0
//! TEST ONLY: a CA and a server certificate for `test.sovereign.internal`
//! (`testdata/README.md`), for tests and `gabriel-net-angel --selftest`'s
//! simulated network. Nothing trusts them unless asked to
//! ([`crate::tls::TlsConfig::with_roots`]).

use std::sync::Arc;

use rustls::ServerConfig;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};

/// The test server's name.
pub const HOST: &str = "test.sovereign.internal";
/// The test CA (DER).
pub const CA_DER: &[u8] = include_bytes!("../testdata/ca.der");
/// An unrelated CA (DER), which did not sign the server certificate.
pub const OTHER_CA_DER: &[u8] = include_bytes!("../testdata/other-ca.der");
const SERVER_DER: &[u8] = include_bytes!("../testdata/server.der");
const SERVER_KEY_DER: &[u8] = include_bytes!("../testdata/server.key.der");

/// `der` as a PEM `CERTIFICATE` block (base64, 64 columns).
pub fn pem(der: &[u8]) -> String {
    const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut b64 = String::new();
    for c in der.chunks(3) {
        let n = c.iter().enumerate().fold(0u32, |n, (i, &b)| n | u32::from(b) << (16 - 8 * i));
        for i in 0..4 {
            b64.push(if i <= c.len() { char::from(ABC[(n >> (18 - 6 * i) & 63) as usize]) } else { '=' });
        }
    }
    let mut out = String::from("-----BEGIN CERTIFICATE-----\n");
    for line in b64.as_bytes().chunks(64) {
        out.push_str(&String::from_utf8_lossy(line));
        out.push('\n');
    }
    out.push_str("-----END CERTIFICATE-----\n");
    out
}

/// The server certificate.
pub fn server_cert() -> CertificateDer<'static> {
    CertificateDer::from(SERVER_DER.to_vec())
}

/// The server's private key.
pub fn server_key() -> PrivateKeyDer<'static> {
    PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(SERVER_KEY_DER.to_vec()))
}

/// A TLS 1.3 server configuration with the test certificate.
pub fn server_config() -> Arc<ServerConfig> {
    #[allow(clippy::expect_used)]
    let config = ServerConfig::builder_with_provider(crate::tls::provider())
        .with_protocol_versions(&[&rustls::version::TLS13])
        .expect("TLS 1.3 is supported")
        .with_no_client_auth()
        .with_single_cert(vec![server_cert()], server_key())
        .expect("the test key matches the test certificate");
    Arc::new(config)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pem_blocks() {
        assert_eq!(pem(b""), "-----BEGIN CERTIFICATE-----\n-----END CERTIFICATE-----\n");
        assert_eq!(pem(b"Man"), "-----BEGIN CERTIFICATE-----\nTWFu\n-----END CERTIFICATE-----\n");
        assert_eq!(pem(b"Ma"), "-----BEGIN CERTIFICATE-----\nTWE=\n-----END CERTIFICATE-----\n");
        assert_eq!(pem(b"M"), "-----BEGIN CERTIFICATE-----\nTQ==\n-----END CERTIFICATE-----\n");
        let ca = pem(CA_DER);
        assert!(ca.lines().all(|l| l.len() <= 64));
        assert_eq!(ca.lines().count(), 2 + CA_DER.len().div_ceil(3).div_ceil(16));
    }
}
