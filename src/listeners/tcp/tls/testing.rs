//! A self-signed certificate for `box.example.ts.net`, its key, and a key that does not
//! match it, for the tests that need a pair the listener accepts and one it refuses.
//! Test-only: the key protects nothing.

/// The certificate, PEM.
pub(crate) const CERT: &str = include_str!("fixtures/cert.pem");
/// The certificate's private key, PEM.
pub(crate) const KEY: &str = include_str!("fixtures/key.pem");
/// A private key of the same kind that does not match [`CERT`].
pub(crate) const OTHER_KEY: &str = include_str!("fixtures/other-key.pem");
