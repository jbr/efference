//! The bytes of the local file store's `store` file (docs/secrets.md).
//!
//! The first line names the format and its version. The second is base64 of a random
//! nonce followed by the items, a JSON object from name to value, and their SHA-256, both
//! XORed with a keystream: SHA-256 over [`LABEL`], the nonce and a block counter. The label
//! is fixed in this source and there is no key or password, so every build reads what any
//! build wrote. The transform keeps values out of plaintext searches and off a screen
//! that shows the file; anyone who reads this source can reverse it. The checksum is what
//! tells a damaged file from one that holds no such item.

use std::collections::BTreeMap;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use sha2::{Digest, Sha256};

/// Every item in the store, by name.
pub(super) type Items = BTreeMap<String, String>;

/// The first line of this format.
const HEADER: &[u8] = b"efference-secrets 1\n";

/// What the first line of every version of the format starts with.
const FAMILY: &[u8] = b"efference-secrets ";

/// The keystream's label. A different label reads every existing file as damaged, so a
/// change to it is a new format version.
const LABEL: &[u8] = b"efference local secret store, format 1";

const NONCE: usize = 16;
const DIGEST: usize = 32;

/// The file for `items`, under a fresh random nonce, so two writes of the same items
/// differ.
pub(super) fn encode(items: &Items) -> Vec<u8> {
    let mut nonce = [0u8; NONCE];
    rand::fill(&mut nonce);
    encode_with(items, nonce)
}

/// The file for `items` under `nonce`.
pub(super) fn encode_with(items: &Items, nonce: [u8; NONCE]) -> Vec<u8> {
    let mut body = serde_json::to_vec(items).expect("a map of strings serializes");
    let digest = Sha256::digest(&body);
    body.extend_from_slice(&digest);
    mask(&nonce, &mut body);
    let mut sealed = nonce.to_vec();
    sealed.extend(body);
    let mut bytes = HEADER.to_vec();
    bytes.extend(STANDARD.encode(sealed).into_bytes());
    bytes.push(b'\n');
    bytes
}

/// The items in a file [`encode`] wrote, or why it cannot be one. The reason describes
/// the file's shape and never quotes its contents.
pub(super) fn decode(bytes: &[u8]) -> Result<Items, String> {
    let Some(rest) = bytes.strip_prefix(HEADER) else {
        return Err(if bytes.starts_with(FAMILY) {
            "its first line names a format version this build does not read".to_string()
        } else {
            "it does not start with the store's first line".to_string()
        });
    };
    let text = rest
        .strip_suffix(b"\n")
        .ok_or("it is cut short: its last line has no line break")?;
    let sealed = STANDARD
        .decode(text)
        .map_err(|_| "its second line is not base64".to_string())?;
    let Some((nonce, masked)) = sealed
        .split_first_chunk::<NONCE>()
        .filter(|(_, masked)| masked.len() >= DIGEST)
    else {
        return Err("it is too short to hold a checksum".to_string());
    };
    let mut body = masked.to_vec();
    mask(nonce, &mut body);
    let digest = body.split_off(body.len() - DIGEST);
    if Sha256::digest(&body).as_slice() != digest.as_slice() {
        return Err("its checksum does not match its contents".to_string());
    }
    serde_json::from_slice(&body)
        .map_err(|_| "its contents are not a map of names to values".to_string())
}

/// XOR `bytes` with the keystream for `nonce`: one SHA-256 block per 32 bytes. Its own
/// inverse.
fn mask(nonce: &[u8; NONCE], bytes: &mut [u8]) {
    for (counter, chunk) in (0u64..).zip(bytes.chunks_mut(DIGEST)) {
        let block = Sha256::new()
            .chain_update(LABEL)
            .chain_update(nonce)
            .chain_update(counter.to_be_bytes())
            .finalize();
        for (byte, key) in chunk.iter_mut().zip(block.iter()) {
            *byte ^= key;
        }
    }
}
