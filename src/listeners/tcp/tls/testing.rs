//! A self-signed certificate for `box.example.ts.net`, its key, and a key that does not
//! match it, for the tests that need a pair the listener accepts and one it refuses.
//! Generated per call, so no private key is committed to the source.

/// A certificate, its private key, and a private key of the same kind that does not
/// match it, all PEM.
pub(crate) struct Pems {
    pub(crate) cert: String,
    pub(crate) key: String,
    pub(crate) other_key: String,
}

/// A fresh certificate for `box.example.ts.net`, its key, and an unrelated key.
pub(crate) fn pems() -> Pems {
    let pair = rcgen::generate_simple_self_signed(["box.example.ts.net".to_string()])
        .expect("generate a certificate");
    Pems {
        cert: pair.cert.pem(),
        key: pair.signing_key.serialize_pem(),
        other_key: rcgen::KeyPair::generate()
            .expect("generate a key")
            .serialize_pem(),
    }
}
