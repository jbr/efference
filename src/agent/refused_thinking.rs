//! The loop's side of a refusal of earlier thinking (docs/transport.md): the client
//! recovers from it, the loop records it, and a resumed session on the same main model
//! reads that record back.

use super::*;
use crate::record::log::LogEntry;

/// The refusal in effect at the end of `entries`: one recorded while the session ran the
/// main model it runs now. Which model a refusal belongs to is the latest preamble's
/// before it. After a switch of the main model the new one is asked afresh, and one it
/// refuses gets an entry of its own.
fn refusal_in_effect(entries: &[LogEntry]) -> Option<&str> {
    let current = crate::record::log::recorded_inference(entries).map(|main| &main.model);
    let mut model = None;
    let mut in_effect = None;
    for entry in entries {
        match &entry.payload {
            Payload::Preamble { inference, .. } => {
                model = inference.as_ref().map(|main| &main.model);
            }
            Payload::ThinkingRefused { refusal } if model == current => {
                in_effect = Some(refusal.as_str());
            }
            _ => {}
        }
    }
    in_effect
}

/// Restore a refusal recorded before a restart, so the resumed session's first request
/// is not refused again.
pub(super) fn restore_thinking_refusal(shared: &Session, client: &Client) {
    let recorded = shared.with_entries(|entries| refusal_in_effect(entries).map(str::to_string));
    if let Some(refusal) = recorded {
        client.drop_refused_thinking(refusal);
    }
}

/// Append the record of a refusal the client recovered from and the log does not hold.
/// Checked after every main-loop request, so one a clone met first (the keepalive, the
/// shared triage) is recorded at the next.
pub(super) fn record_thinking_refusal(
    shared: &Session,
    client: &Client,
    turn: Turn,
) -> std::io::Result<()> {
    let Some(refusal) = client.thinking_refused() else {
        return Ok(());
    };
    if shared.with_entries(|entries| refusal_in_effect(entries).is_some()) {
        return Ok(());
    }
    shared.append(
        turn,
        Payload::ThinkingRefused {
            refusal: refusal.to_string(),
        },
    )?;
    Ok(())
}
