//! A turn submitted over the control channel (docs/control-api.md): the id that names
//! it, where it went, and how a turn still waiting in the queue reads.

use serde::{Deserialize, Serialize};

use crate::protocol::answers::StatusWord;
use crate::record::log::UserContent;
use crate::record::log::attachment::Arrival;

/// Mint a submission id for a `POST /v1/turns` whose body didn't carry one, so
/// every submitted turn is identified in the log regardless of client
/// (docs/control-api.md). Public because a client that wants its submission
/// addressable — for the delivery echo, or to recall it — mints its own with
/// the same scheme rather than inventing a second one (docs/tui.md).
pub fn mint_submission_id() -> String {
    use rand::Rng;
    let mut bytes = [0u8; 16];
    rand::rng().fill_bytes(&mut bytes);
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// The machine-readable `detail.reason` on a `409 not_delivered` whose cause is the
/// host's registry refusing a mount's participant credential before delivery — the
/// one refusal a mount may recover from by registering again (docs/control-api.md).
/// No other refusal carries this reason.
pub(crate) const UNKNOWN_PARTICIPANT: &str = "unknown_participant";

/// Where a submitted turn went: the `delivery` a `POST /turns` answer carries
/// (docs/control-api.md), and the one the `verbs` topic says a turn would get now.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "lowercase")]
pub enum Landing {
    /// It answered the question it named.
    Answered,
    /// The loop takes it at once.
    Now,
    /// It waits in the queue for the loop's next juncture.
    Queued,
    /// An agent's turn, queued behind the operator's pace hold until it is released
    /// (docs/control-channel.md).
    Held,
    /// It was left as a note in the target's inbox: a mount's message that named no
    /// answer arrived while an ask was pending, so it waits for the next triage point
    /// and the ask stays pending.
    // docs/inbox.md
    Noted,
}

impl Landing {
    /// The landing a `delivery` string names.
    pub fn parse(delivery: &str) -> Option<Self> {
        match delivery {
            "answered" => Some(Self::Answered),
            "now" => Some(Self::Now),
            "queued" => Some(Self::Queued),
            "held" => Some(Self::Held),
            "noted" => Some(Self::Noted),
            _ => None,
        }
    }
}

/// A turn submitted and not yet taken by the loop, as the `queued` topic lists it
/// (docs/control-api.md). The same shape names the turns a recall or a question
/// withdrew and a failed start handed back, so a client puts each back in its composer.
/// A pending turn is never logged: this is the only place it is readable.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct QueuedTurn {
    /// The id the turn was submitted under, which a recall addresses.
    pub submission_id: String,
    pub text: String,
    /// The files its composer attached; absent when there are none, so a text-only turn
    /// reads as it always has.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<Arrival>,
    /// The turn's structured document, present whenever the turn carries
    /// references — attachment-only included, so inline order survives a
    /// recall (docs/control-api.md). `text` is that document's readable flat
    /// form, derived for display. A client with reference support holds this
    /// document beside the recalled text and submits it unchanged; an edit is
    /// refused and the held text restored, because splicing `text` alone would
    /// submit without the references.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub document: Option<UserContent>,
}

/// The answer to `POST /turns`: the turn is enqueued, under the id it will be addressed by.
/// The id is informational: the turn's effects can arrive on the stream before this body
/// resolves.
// docs/control-api.md
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct TurnAccepted {
    /// `accepted`.
    pub status: StatusWord,
    /// The id the client sent, or the one the host minted.
    pub submission_id: String,
    /// Where the turn went.
    pub delivery: Landing,
}

/// The answer to `DELETE /turns/:submission_id`: the turns the recall popped, in the order they
/// were submitted. Empty when the loop had already taken them.
// docs/control-api.md
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct WithdrawnTurns {
    pub withdrawn: Vec<QueuedTurn>,
}

#[cfg(test)]
mod test;
