//! The pair check the launch and setup share (docs/web-bind.md): a pair the listener can
//! use is accepted and builds both acceptors; a file it cannot parse, or a key that does
//! not match the certificate, is an error rather than a panic at bind.

use super::testing::pems;
use super::*;

const GARBAGE_CERT: &str = "-----BEGIN CERTIFICATE-----\nx\n-----END CERTIFICATE-----\n";
const GARBAGE_KEY: &str = "-----BEGIN PRIVATE KEY-----\nx\n-----END PRIVATE KEY-----\n";

#[test]
fn a_matching_pair_builds_both_listeners() {
    let pems = pems();
    let pem = TlsPem::parse(pems.cert.as_bytes(), pems.key.as_bytes()).unwrap();
    // Each listener's configuration is its own copy, with its own protocols.
    drop(pem.acceptor());
    drop(pem.quic());
    assert!(pem.config.alpn_protocols.is_empty());
}

#[test]
fn a_garbage_body_is_refused_with_which_file() {
    let pems = pems();
    let error = certificates(GARBAGE_CERT.as_bytes()).unwrap_err();
    assert!(error.contains("not a readable PEM certificate"), "{error}");
    let error = private_key(GARBAGE_KEY.as_bytes()).unwrap_err();
    assert!(error.contains("not a readable PEM private key"), "{error}");
    let error = certificates(b"not a pem").unwrap_err();
    assert!(error.contains("has no certificate"), "{error}");
    // A certificate given as the key has no key in it.
    let error = private_key(pems.cert.as_bytes()).unwrap_err();
    assert!(error.contains("has no private key"), "{error}");
    assert!(TlsPem::parse(GARBAGE_CERT.as_bytes(), pems.key.as_bytes()).is_err());
    assert!(TlsPem::parse(pems.cert.as_bytes(), GARBAGE_KEY.as_bytes()).is_err());
}

#[test]
fn a_key_that_does_not_match_the_certificate_is_refused() {
    let pems = pems();
    let Err(error) = TlsPem::parse(pems.cert.as_bytes(), pems.other_key.as_bytes()) else {
        panic!("a mismatched pair was accepted");
    };
    assert_eq!(error, "the private key does not match the certificate");
}

/// Reading names the file each failure is about, so the launch's error points at it.
#[test]
fn reading_names_the_file() {
    let pems = pems();
    let dir = crate::platform::testing::temp_dir("tls-read");
    let cert = dir.path().join("box.crt");
    let key = dir.path().join("box.key");
    let other = dir.path().join("other.key");
    std::fs::write(&cert, &pems.cert).unwrap();
    std::fs::write(&key, &pems.key).unwrap();
    std::fs::write(&other, &pems.other_key).unwrap();
    assert!(TlsPem::read(&cert, &key).is_ok());
    let Err(error) = TlsPem::read(&cert, &other) else {
        panic!("a mismatched pair was read");
    };
    assert!(error.contains(&other.display().to_string()), "{error}");
    assert!(error.contains("does not match"), "{error}");
    let Err(error) = TlsPem::read(&key, &key) else {
        panic!("a key read as a certificate");
    };
    assert!(
        error.starts_with(&format!("tls-cert {}", key.display())),
        "{error}"
    );
    let Err(error) = TlsPem::read(&dir.path().join("missing.crt"), &key) else {
        panic!("a missing file was read");
    };
    assert!(error.starts_with("could not read tls-cert"), "{error}");
}
