//! Certificate checks for servers with a self-signed certificate.
//!
//! When the first certificate the server shows is one that the system does not
//! trust, it is remembered. From then on only that one is accepted, so nobody
//! else can pose as the server.

use std::sync::{Arc, OnceLock};

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::aws_lc_rs;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, Error, SignatureScheme};
use rustls_platform_verifier::Verifier;
use sha2::{Digest, Sha256};

/// Part of the error for a certificate that is not the remembered one.
pub(crate) const CHANGED: &str = "not the remembered certificate";

/// Which certificates are accepted.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Trust {
    /// Only what the system trusts.
    #[default]
    System,
    /// Like `Pinned` with the first certificate that the server shows, or like
    /// `System` if the system trusts that one.
    FirstUse,
    /// Only the certificate with this SHA-256 fingerprint, in lower-case hex.
    Pinned(String),
}

/// What the first connection decided: the fingerprint of the only accepted
/// certificate, or `None` to rely on the system.
pub(crate) type Pin = Arc<OnceLock<Option<String>>>;

#[derive(Debug)]
struct PinVerifier {
    system: Verifier,
    pin: Pin,
}

/// `system` is the system's opinion on the certificate with fingerprint `shown`.
fn decide(pin: &Pin, shown: &str, system: Result<(), Error>) -> Result<(), Error> {
    match pin.get_or_init(|| system.is_err().then(|| shown.to_owned())) {
        None => system,
        Some(known) if known == shown => Ok(()),
        Some(_) => Err(Error::General(CHANGED.to_owned())),
    }
}

fn fingerprint(certificate: &CertificateDer<'_>) -> String {
    Sha256::digest(certificate)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

impl ServerCertVerifier for PinVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        let system = self.system.verify_server_cert(
            end_entity,
            intermediates,
            server_name,
            ocsp_response,
            now,
        );
        decide(&self.pin, &fingerprint(end_entity), system.map(drop))
            .map(|()| ServerCertVerified::assertion())
    }

    // These prove that the server owns the key of the certificate. Without them
    // anyone could replay the remembered certificate.
    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        self.system.verify_tls12_signature(message, cert, dss)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        self.system.verify_tls13_signature(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.system.supported_verify_schemes()
    }
}

/// The TLS setup for `trust`, and where it stores the accepted certificate.
/// `None` means that the default setup is right.
pub(crate) fn config(trust: Trust) -> Result<Option<(ClientConfig, Pin)>, Error> {
    let pin = Pin::default();
    match trust {
        Trust::System => return Ok(None),
        Trust::FirstUse => {}
        Trust::Pinned(fingerprint) => {
            let _ = pin.set(Some(fingerprint));
        }
    }
    let provider = Arc::new(aws_lc_rs::default_provider());
    let verifier = PinVerifier {
        system: Verifier::new(provider.clone())?,
        pin: pin.clone(),
    };
    let config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(verifier))
        .with_no_client_auth();
    Ok(Some((config, pin)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustls::CertificateError;

    fn refused() -> Result<(), Error> {
        Err(CertificateError::UnknownIssuer.into())
    }

    #[test]
    fn the_first_certificate_decides() {
        // Self-signed first: only that one, even if the system trusts another.
        let pin = Pin::default();
        assert_eq!(decide(&pin, "a", refused()), Ok(()));
        assert_eq!(decide(&pin, "a", refused()), Ok(()));
        for system in [refused(), Ok(())] {
            let error = decide(&pin, "b", system).unwrap_err();
            assert!(error.to_string().contains(CHANGED), "{error}");
        }
        // Trusted first: a self-signed one is never accepted later.
        let pin = Pin::default();
        assert_eq!(decide(&pin, "a", Ok(())), Ok(()));
        assert_eq!(decide(&pin, "b", refused()), refused());
        assert_eq!(decide(&pin, "c", Ok(())), Ok(()));
        assert_eq!(pin.get(), Some(&None));
    }
}
