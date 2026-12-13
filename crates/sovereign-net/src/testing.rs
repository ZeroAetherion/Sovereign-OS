//! TEST ONLY: a CA and a server certificate for `test.sovereign.internal`
//! (`testdata/README.md`), for tests and `sovereign-netd --selftest`'s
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
