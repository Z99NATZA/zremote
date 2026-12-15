//! TLS for QUIC.
//!
//! The host uses a fresh self-signed certificate. The client accepts any certificate:
//! trust comes from the PIN-based PAKE in `auth.rs`, which is bound to this exact TLS session
//! (keying-material exporter), so a man-in-the-middle with its own certificate fails auth.

use std::sync::Arc;

use quinn::crypto::rustls::{QuicClientConfig, QuicServerConfig};
use rustls::DigitallySignedStruct;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::CryptoProvider;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime};

use crate::NetError;

/// ring instead of aws-lc-rs: builds with a plain C compiler on Linux and for Windows
/// (aws-lc-rs needs cmake). We lose only post-quantum key exchange.
#[allow(deprecated)]
fn provider() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

pub fn server_config(alpn: &[u8]) -> Result<QuicServerConfig, NetError> {
    let ck = rcgen::generate_simple_self_signed(vec!["zremote".to_owned()])
        .map_err(|e| NetError::Protocol(format!("certificate: {e}")))?;
    let cert = ck.cert.der().clone();
    let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(ck.signing_key.serialize_der()));

    let mut cfg = rustls::ServerConfig::builder_with_provider(provider())
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .with_no_client_auth()
        .with_single_cert(vec![cert], key)?;
    cfg.alpn_protocols = vec![alpn.to_vec()];
    QuicServerConfig::try_from(cfg).map_err(|e| NetError::Protocol(e.to_string()))
}

pub fn client_config(alpn: &[u8]) -> Result<QuicClientConfig, NetError> {
    let provider = provider();
    let mut cfg = rustls::ClientConfig::builder_with_provider(provider.clone())
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(PakeVerified(provider)))
        .with_no_client_auth();
    cfg.alpn_protocols = vec![alpn.to_vec()];
    QuicClientConfig::try_from(cfg).map_err(|e| NetError::Protocol(e.to_string()))
}

/// Accepts any certificate but still checks the handshake signatures, so the peer must own
/// the key of the certificate it presented (that is what the exporter binding relies on).
#[derive(Debug)]
struct PakeVerified(Arc<CryptoProvider>);

impl ServerCertVerifier for PakeVerified {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(
            message,
            cert,
            dss,
            &self.0.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &self.0.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}
