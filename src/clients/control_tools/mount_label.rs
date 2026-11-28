//! A mount's readable label (docs/rooms.md): the harness a client reports, joined to a
//! word pair — `claude-code/quiet-otter` — so mounts read apart in rooms and direct
//! messages.
//!
//! The pair is random per mount, except that a Claude Code mount derives it from its
//! session id, so one session keeps one label across reconnects. The id is hashed locally
//! and never sent or logged. The pair is a label, not an identity: two mounts can share it,
//! and the public address beside it is what tells them apart.

use crate::host::slug;
use crate::protocol::rooms::{PARTICIPANT_LABEL_MAX_CHARS, participant_label};
use sha2::{Digest, Sha256};

/// The `clientInfo.name` Claude Code reports.
const CLAUDE_CODE: &str = "claude-code";

/// The variable Claude Code sets to the session id a mount derives its pair from.
pub(super) const SESSION_VAR: &str = "CLAUDE_CODE_SESSION_ID";

/// The label a mount registers under: `<harness>/<pair>`. The reported name is owned so a
/// caller that has just read it from the handshake does not keep a borrowed copy.
pub(super) fn label(reported: Option<String>) -> String {
    name(reported, session_id().as_deref())
}

/// The label for a reported client name and, for Claude Code, its session id. Pure so a
/// test injects the id instead of mutating the process environment.
// The name is owned so the handshake path can pass what it already holds; borrowing it
// would make every caller keep a binding only to satisfy the lint.
#[allow(clippy::needless_pass_by_value)]
pub(super) fn name(reported: Option<String>, session: Option<&str>) -> String {
    let harness = reported
        .as_deref()
        .map(participant_label)
        .map(|name| harness_part(&name));
    let harness = harness.filter(|name| !name.is_empty());
    let pair = match session.filter(|id| !id.trim().is_empty()) {
        Some(id) if harness.as_deref() == Some(CLAUDE_CODE) => slug::pair_from_digest(&digest(id)),
        _ => slug::random_pair(),
    };
    match harness {
        Some(harness) => fit(&harness, &pair),
        // A client that reported no name still gets a pair, so every mount has a label.
        None => pair,
    }
}

/// The harness part in the label alphabet: lowercase ASCII letters, digits and single
/// hyphens. A reported name of "Claude Code" reads as `claude-code`, and a space never
/// reaches the label, where it would be indistinguishable from the address separator
/// (docs/rooms.md).
fn harness_part(reported: &str) -> String {
    let mut out = String::with_capacity(reported.len());
    for ch in reported.chars() {
        let ch = ch.to_ascii_lowercase();
        if ch.is_ascii_alphanumeric() {
            out.push(ch);
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
    }
    out.trim_end_matches('-').to_string()
}

/// The Claude Code session id from the environment, when it is set and nonempty.
pub(super) fn session_id() -> Option<String> {
    std::env::var(SESSION_VAR)
        .ok()
        .filter(|id| !id.trim().is_empty())
}

fn digest(session: &str) -> [u8; 32] {
    Sha256::digest(session.as_bytes()).into()
}

/// `<harness>/<pair>` within the host's label bound, with the pair intact: a long harness
/// name gives way, since the pair is the part that tells mounts apart.
fn fit(harness: &str, pair: &str) -> String {
    let room = PARTICIPANT_LABEL_MAX_CHARS.saturating_sub(pair.len() + 1);
    let harness: String = harness.chars().take(room).collect();
    if harness.is_empty() {
        pair.to_string()
    } else {
        format!("{harness}/{pair}")
    }
}

#[cfg(test)]
mod test;
