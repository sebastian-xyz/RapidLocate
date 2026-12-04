//! Certificate checks: the system's trust store first (rustls-platform-verifier, as reqwest
//! uses it), then – only if the user confirmed it – one exact certificate by its SHA-256
//! fingerprint. The certificate a server presents is remembered, so a rejected one can be
//! shown to the user.

use std::fmt;
use std::str::FromStr;
use std::sync::{Arc, Mutex};

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, SignatureScheme};
use sha2::{Digest, Sha256};

/// SHA-256 of a certificate (DER), written as 32 hex pairs separated by colons.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fingerprint([u8; 32]);

impl Fingerprint {
    pub fn of(certificate: &[u8]) -> Self {
        Fingerprint(Sha256::digest(certificate).into())
    }
}

impl fmt::Display for Fingerprint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let hex: Vec<String> = self.0.iter().map(|b| format!("{b:02X}")).collect();
        f.write_str(&hex.join(":"))
    }
}

impl FromStr for Fingerprint {
    type Err = ();

    /// Accepts colons, spaces or nothing between the pairs, in any case.
    fn from_str(text: &str) -> Result<Self, ()> {
        let hex: String = text.chars().filter(char::is_ascii_hexdigit).collect();
        let separators_only = text
            .chars()
            .all(|c| c.is_ascii_hexdigit() || c == ':' || c == ' ');
        if hex.len() != 64 || !separators_only {
            return Err(());
        }
        let mut bytes = [0u8; 32];
        for (i, byte) in bytes.iter_mut().enumerate() {
            *byte = u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).map_err(|_| ())?;
        }
        Ok(Fingerprint(bytes))
    }
}

/// What the last handshake saw.
#[derive(Debug, Clone, Default)]
pub(super) struct Seen {
    pub fingerprint: Option<Fingerprint>,
    /// The system did not trust it (and it was not the pinned one).
    pub rejected: bool,
}

#[derive(Debug)]
struct PinningVerifier {
    system: Arc<dyn ServerCertVerifier>,
    pinned: Option<Fingerprint>,
    seen: Arc<Mutex<Seen>>,
}

impl ServerCertVerifier for PinningVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let fingerprint = Fingerprint::of(end_entity);
        let pinned = self.pinned == Some(fingerprint);
        let result = if pinned {
            // The user confirmed exactly this certificate; its signatures are still checked.
            Ok(ServerCertVerified::assertion())
        } else {
            self.system.verify_server_cert(
                end_entity,
                intermediates,
                server_name,
                ocsp_response,
                now,
            )
        };
        if let Ok(mut seen) = self.seen.lock() {
            *seen = Seen {
                fingerprint: Some(fingerprint),
                rejected: result.is_err(),
            };
        }
        result
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.system.verify_tls12_signature(message, cert, dss)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.system.verify_tls13_signature(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.system.supported_verify_schemes()
    }
}

/// A TLS client configuration with the system's trust store plus an optional pinned
/// certificate, for HTTP/1.1.
pub(super) fn client_config(
    pinned: Option<Fingerprint>,
    seen: Arc<Mutex<Seen>>,
) -> Result<ClientConfig, rustls::Error> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let system = Arc::new(rustls_platform_verifier::Verifier::new(provider.clone())?);
    let verifier = Arc::new(PinningVerifier {
        system,
        pinned,
        seen,
    });
    let mut config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .dangerous() // only to install the verifier above, which still verifies
        .with_custom_certificate_verifier(verifier)
        .with_no_client_auth();
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(config)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fingerprints_read_as_written() {
        let fp = Fingerprint::of(b"certificate");
        let text = fp.to_string();
        assert_eq!(text.len(), 32 * 3 - 1);
        assert_eq!(text.parse::<Fingerprint>(), Ok(fp));
        assert_eq!(
            text.replace(':', "").to_lowercase().parse::<Fingerprint>(),
            Ok(fp)
        );
        assert!("AB:CD".parse::<Fingerprint>().is_err());
        assert!(format!("{text}; rm").parse::<Fingerprint>().is_err());
    }
}
