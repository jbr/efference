//! The thinking a summary leaves unusable (docs/log-and-projection.md, *Thinking in the
//! turns a summary keeps*). Claude binds each signed block to the text before it, so a
//! turn that stays on the wire after a summary's range, minted before the summary, has
//! blocks that no longer match. They are left out here rather than sent to be refused or
//! dropped (docs/transport.md).

use std::borrow::Cow;

use super::Boundary;
use crate::record::log::{AssistantOutput, LogEntry, MessagesOutputBlock, Payload, Seq};

/// What the fold has passed that bears on the next assistant turn's thinking: the model
/// the session runs, and the last entry known to be in the log when the turn's request
/// was projected.
#[derive(Default)]
pub(super) struct KeptThinking {
    on_claude: bool,
    /// The last entry the loop writes between requests, the one being folded included.
    latest: Option<Seq>,
    /// The one before the entry being folded.
    before: Option<Seq>,
}

impl KeptThinking {
    /// Pass `entry`, in log order, before it is folded. An entry a resume rolled back is
    /// not passed.
    pub(super) fn pass(&mut self, entry: &LogEntry) {
        // The id is the one record of which vendor's model wrote the turn: every
        // Messages connection can serve another vendor's.
        if let Payload::Preamble { inference, .. } = &entry.payload {
            self.on_claude = inference
                .as_ref()
                .is_some_and(|main| main.model.contains("claude"));
        }
        self.before = self.latest;
        if between_requests(&entry.payload) {
            self.latest = Some(entry.seq);
        }
    }

    /// The assistant turn at `seq`, the entry last passed, as it is sent, or `None` when
    /// nothing of it is left.
    ///
    /// A request is projected once and those turns are sent on every attempt of its retry
    /// schedule, so when an attempt went out says nothing of what it contained. The loop
    /// writes no entry of [`between_requests`] from the projection to the answer, so a
    /// summary recorded after the last of them may have been adopted under the request,
    /// and the turn is treated as minted before it. Where the summary was in fact in the
    /// request, the turn's thinking is left out from the next request on, never having
    /// been replayed, and nothing later is bound to it.
    pub(super) fn sendable<'a>(
        &self,
        seq: Seq,
        output: &'a AssistantOutput,
        boundaries: &[Boundary],
    ) -> Option<Cow<'a, AssistantOutput>> {
        let minted = self.before.unwrap_or(seq);
        let AssistantOutput::Messages(blocks) = output else {
            return Some(Cow::Borrowed(output));
        };
        let outdated = self.on_claude
            && boundaries
                .iter()
                .any(|summary| summary.upto < seq && minted < summary.seq);
        if !outdated || !blocks.iter().any(is_thinking) {
            return Some(Cow::Borrowed(output));
        }
        let rest: Vec<_> = blocks.iter().filter(|b| !is_thinking(b)).cloned().collect();
        // Blank text alone is no message: the API refuses one with nothing in it.
        let says_something = rest.iter().any(|block| match block {
            MessagesOutputBlock::Text(text) => !text.trim().is_empty(),
            _ => true,
        });
        says_something.then_some(Cow::Owned(AssistantOutput::Messages(rest)))
    }
}

/// Whether the loop writes `payload` only while no request of its own is out: what a
/// request answers (a user turn, a result and its verdict, a triage), a settled turn, and
/// the entries a boot writes. A failed attempt's record-only turn is written between two
/// sends of the same turns, so it is not one.
fn between_requests(payload: &Payload) -> bool {
    matches!(
        payload,
        Payload::User(_)
            | Payload::Assistant { excluded: None, .. }
            | Payload::ToolResult { .. }
            | Payload::ResultVerdict { .. }
            | Payload::Triage(_)
            | Payload::Preamble { .. }
            | Payload::Resumed(_)
    )
}

fn is_thinking(block: &MessagesOutputBlock) -> bool {
    matches!(
        block,
        MessagesOutputBlock::Thinking { .. } | MessagesOutputBlock::RedactedThinking { .. }
    )
}
