//! A mount's proposed public address (docs/rooms.md): the harness a client reports, joined
//! to a word pair — `claude-code/quiet-otter` — so mounts read apart in rooms and direct
//! messages.
//!
//! The pair is random per mount, except that a Claude Code mount derives it from its
//! session id, so one session proposes the same address across reconnects. The id is hashed
//! locally and never sent or logged. The address is a proposal: the host claims it, and
//! gives the next free pair when a live mount already holds it.

use crate::host::slug;
use crate::protocol::rooms::{harness_part, mount_address};
use crate::record::names::sources::MOUNT_HARNESS_FALLBACK;
use sha2::{Digest, Sha256};

/// The `clientInfo.name` Claude Code reports.
const CLAUDE_CODE: &str = "claude-code";

/// The variable Claude Code sets to the session id a mount derives its pair from.
pub(super) const SESSION_VAR: &str = "CLAUDE_CODE_SESSION_ID";

/// The address a mount proposes: `<harness>/<pair>`. The reported name is owned so a caller
/// that has just read it from the handshake does not keep a borrowed copy.
pub(super) fn propose(reported: Option<String>) -> String {
    propose_with(reported, session_id().as_deref())
}

/// The address for a reported client name and, for Claude Code, its session id. Pure so a
/// test injects the id instead of mutating the process environment.
// The name is owned so the handshake path can pass what it already holds; borrowing it
// would make every caller keep a binding only to satisfy the lint.
#[allow(clippy::needless_pass_by_value)]
pub(super) fn propose_with(reported: Option<String>, session: Option<&str>) -> String {
    let harness = reported
        .as_deref()
        .map(harness_part)
        .filter(|harness| !harness.is_empty())
        .unwrap_or_else(|| MOUNT_HARNESS_FALLBACK.to_string());
    let pair = match session.filter(|id| !id.trim().is_empty()) {
        Some(id) if harness == CLAUDE_CODE => slug::pair_from_digest(&digest(id)),
        _ => slug::random_pair(),
    };
    mount_address(&harness, &pair)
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

#[cfg(test)]
mod test;
