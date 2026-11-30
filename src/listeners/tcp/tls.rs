//! The certificate a TLS bind serves (docs/web-bind.md): a PEM chain and private key,
//! parsed and checked as a pair before anything is bound. The launch builds its
//! acceptors from the checked pair, so a file it cannot use is an error at flag
//! resolution rather than a panic at bind, and setup refuses such a file with the
//! same functions.

use std::path::Path;
use std::sync::Arc;

use rustls::pki_types::pem::{self, PemObject as _};
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use trillium_rustls::rustls::{self, ServerConfig};

/// A PEM certificate chain and the private key that matches it, read by the CLI so a
/// bad path or a bad pair fails at flag resolution rather than mid-boot.
pub struct TlsPem {
    /// The checked pair, with no ALPN: each listener sets its own.
    config: ServerConfig,
}

impl TlsPem {
    /// Read and check the pair at `cert` and `key`. The error names the file it is about.
    pub fn read(cert: &Path, key: &Path) -> Result<Self, String> {
        let read = |what: &str, path: &Path| {
            std::fs::read(path)
                .map_err(|e| format!("could not read {what} {}: {e}", path.display()))
        };
        let (cert_pem, key_pem) = (read("tls-cert", cert)?, read("tls-key", key)?);
        let chain =
            certificates(&cert_pem).map_err(|why| format!("tls-cert {}: {why}", cert.display()))?;
        let private =
            private_key(&key_pem).map_err(|why| format!("tls-key {}: {why}", key.display()))?;
        Self::pair(chain, private).map_err(|why| {
            format!(
                "tls-cert {} and tls-key {}: {why}",
                cert.display(),
                key.display()
            )
        })
    }

    /// Check `cert` and `key` as the listener would use them.
    pub fn parse(cert: &[u8], key: &[u8]) -> Result<Self, String> {
        Self::pair(certificates(cert)?, private_key(key)?)
    }

    /// The server configuration for the pair: the provider and protocol versions the
    /// `trillium-rustls` and `trillium-quinn` single-certificate constructors use, which
    /// refuse a key that does not match the end-entity certificate.
    fn pair(
        chain: Vec<CertificateDer<'static>>,
        key: PrivateKeyDer<'static>,
    ) -> Result<Self, String> {
        let config = ServerConfig::builder_with_provider(provider())
            .with_safe_default_protocol_versions()
            .map_err(|e| e.to_string())?
            .with_no_client_auth()
            .with_single_cert(chain, key)
            .map_err(|error| match error {
                rustls::Error::InconsistentKeys(rustls::InconsistentKeys::KeyMismatch) => {
                    "the private key does not match the certificate".to_string()
                }
                rustls::Error::InvalidCertificate(why) => {
                    format!("the certificate cannot be used: {why}")
                }
                other => other.to_string(),
            })?;
        Ok(Self { config })
    }

    /// The TLS acceptor, offering HTTP/2 and HTTP/1.1.
    pub(crate) fn acceptor(&self) -> trillium_rustls::RustlsAcceptor {
        let mut config = self.config.clone();
        config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
        config.into()
    }

    /// The QUIC listener's configuration, offering HTTP/3.
    pub(crate) fn quic(&self) -> trillium_quinn::QuicConfig {
        let mut config = self.config.clone();
        config.alpn_protocols = vec![b"h3".to_vec()];
        trillium_quinn::QuicConfig::from_rustls_server_config(config)
    }
}

/// The certificates in a PEM chain; at least one, of which the first is the server's.
pub fn certificates(pem: &[u8]) -> Result<Vec<CertificateDer<'static>>, String> {
    let chain = CertificateDer::pem_slice_iter(pem)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| unreadable("certificate", &error))?;
    if chain.is_empty() {
        return Err("has no certificate (no -----BEGIN CERTIFICATE----- section)".to_string());
    }
    Ok(chain)
}

/// The private key in a PEM file, in a form the listener's provider can sign with.
pub fn private_key(pem: &[u8]) -> Result<PrivateKeyDer<'static>, String> {
    let key = PrivateKeyDer::from_pem_slice(pem).map_err(|error| match error {
        pem::Error::NoItemsFound => {
            "has no private key (no -----BEGIN … PRIVATE KEY----- section)".to_string()
        }
        other => unreadable("private key", &other),
    })?;
    provider()
        .key_provider
        .load_private_key(key.clone_key())
        .map_err(|error| format!("has a private key that cannot be used: {error}"))?;
    Ok(key)
}

/// The provider `trillium-rustls` and `trillium-quinn` build with under their default
/// features.
fn provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::aws_lc_rs::default_provider())
}

/// A PEM file that does not parse, said without the byte dump the error's own text has.
fn unreadable(what: &str, error: &pem::Error) -> String {
    let why = match error {
        pem::Error::MissingSectionEnd { .. } => "a section has no END line".to_string(),
        pem::Error::IllegalSectionStart { .. } => "a BEGIN line is malformed".to_string(),
        pem::Error::Base64Decode(_) => "a section is not valid base64".to_string(),
        other => other.to_string(),
    };
    format!("is not a readable PEM {what} file: {why}")
}

#[cfg(test)]
mod test;
#[cfg(test)]
pub(crate) mod testing;
