//! Earlier thinking refused for the text before it (docs/transport.md). On models that
//! bind signed thinking to its prefix, a request whose earlier text changed is a 400.
//! It is sent once more asking the API to drop the blocks that fail the check, and the
//! client sends that setting from then on. The thinking-off recovery
//! (`thinking_off.rs`) is a different refusal: there the endpoint refuses the request's
//! `thinking` type.

use std::pin::Pin;
use std::sync::Arc;

use super::*;
use crate::inference::api::thinking::DROP_BLOCK;
use tokio::sync::futures::Notified;

/// The words that identify the refusal. Anthropic documents this phrase as the one to
/// match: the error has no code of its own, and the rest of the message can change.
const REFUSAL: &str = "The block is bound to a different conversation";

/// The beta that defines `thinking.block_binding`. The setting without it is a 400.
pub(super) const BINDING_BETA: &str = "thinking-binding-controls-2026-08-01";

/// Whether an answer of `status` with `body` is the refusal of earlier thinking.
fn refuses_thinking(status: Option<u16>, body: &str) -> bool {
    status == Some(400) && body.contains(REFUSAL)
}

impl Client {
    /// Claude's refusal of this session's earlier thinking, as recorded by this client or
    /// a clone of it; `None` while thinking is sent with no setting. The agent loop
    /// records it in the log (docs/log-and-projection.md).
    pub fn thinking_refused(&self) -> Option<&str> {
        self.thinking_refused.get().map(String::as_str)
    }

    /// Ask for mismatched thinking to be dropped on every later request, citing
    /// `refusal`: what a resumed session restores from its log. A second call keeps the
    /// first refusal.
    pub fn drop_refused_thinking(&self, refusal: impl Into<String>) {
        let _ = self.thinking_refused.set(refusal.into());
    }

    /// Whether a request can carry the setting: the direct Anthropic connection, since
    /// whether a gateway passes the beta header through is unverified, and adaptive
    /// thinking, since the setting beside thinking off is a 400.
    fn takes_block_binding(&self, tool_choice: &ToolChoice) -> bool {
        self.endpoint.provider == Provider::Anthropic
            && matches!(
                self.request_thinking_effort(tool_choice).0,
                Thinking::Adaptive { .. }
            )
    }

    /// Whether a request built now carries the setting and its beta header. The record is
    /// only ever set, so a header decided after the body is present whenever the body's
    /// setting is.
    pub(super) fn drops_mismatched_thinking(&self, tool_choice: &ToolChoice) -> bool {
        self.thinking_refused().is_some() && self.takes_block_binding(tool_choice)
    }

    /// `thinking`, with the drop setting where this request carries it.
    pub(super) fn with_block_binding(
        &self,
        thinking: Thinking,
        tool_choice: &ToolChoice,
    ) -> Thinking {
        match thinking {
            Thinking::Adaptive { display, .. } if self.drops_mismatched_thinking(tool_choice) => {
                Thinking::Adaptive {
                    display,
                    block_binding: Some(DROP_BLOCK),
                }
            }
            thinking => thinking,
        }
    }

    /// This client with the setting on, and a record of its own: what the one resend goes
    /// out on, so that a resend the API rejects leaves this client as it was.
    fn dropping_mismatched_thinking(&self, refusal: &str) -> Client {
        let mut client = self.clone();
        client.thinking_refused = Arc::default();
        client.drop_refused_thinking(refusal);
        client
    }

    /// Set the recovered form for this client and its clones.
    fn learn_thinking_refusal(&self, refusal: String) {
        log::debug!(
            "{} refused earlier thinking ({refusal}); this client asks for mismatched \
             thinking to be dropped from here on",
            self.model
        );
        self.drop_refused_thinking(refusal);
    }

    /// [`Self::send_request`], and on a refusal of earlier thinking (docs/transport.md)
    /// one resend with the drop setting, over the same turns.
    ///
    /// The refusal's wording is the diagnosis, so the setting is kept unless the API
    /// rejects the resend too: a resend that dies in its stream or meets an overloaded
    /// server is no evidence against it. A resend refused in the same words returns marked
    /// ([`mark_recovery_retried`]), which keeps the image recovery above from sending the
    /// refused thinking again. Any other rejection returns as it is, for the recovery it
    /// belongs to.
    pub(super) async fn send_with_thinking_dropped(
        &self,
        turns: &[WireTurn],
        tools: &[ToolDefinition],
        tool_choice: ToolChoice,
        cap: Option<u32>,
        mut abort: Pin<&mut Notified<'_>>,
        mut on_delta: impl FnMut(Streamed),
    ) -> Result<Completion, Error> {
        let refused = |e: &Error| refuses_thinking(error_status(e), &e.to_string());
        let sent_dropping = self.drops_mismatched_thinking(&tool_choice);
        let refusal = match self
            .send_request(
                turns,
                tools,
                tool_choice,
                cap,
                abort.as_mut(),
                &mut on_delta,
            )
            .await
        {
            Err(e) if refused(&e) && self.takes_block_binding(&tool_choice) => {
                if sent_dropping {
                    return Err(mark_recovery_retried(e));
                }
                e.to_string()
            }
            answered => return answered,
        };
        let answered = self
            .dropping_mismatched_thinking(&refusal)
            .send_request(turns, tools, tool_choice, cap, abort, on_delta)
            .await;
        match answered {
            Err(e) if refused(&e) => Err(mark_recovery_retried(e)),
            Err(e) if is_request_rejection(&e) => Err(e),
            answered => {
                self.learn_thinking_refusal(refusal);
                answered
            }
        }
    }

    /// The same recovery on the keepalive's own send path: `ping` sends one ping on the
    /// client it is given.
    pub(super) async fn ping_with_thinking_dropped(
        &self,
        origin: RequestOrigin,
        turns: &[WireTurn],
        tools: &[ToolDefinition],
        tool_choice: ToolChoice,
    ) -> Result<RequestUsage, KeepaliveError> {
        let sent_dropping = self.drops_mismatched_thinking(&tool_choice);
        let refusal = match self.messages_ping(origin, turns, tools, tool_choice).await {
            Err(KeepaliveError::Status { status, body })
                if refuses_thinking(status, &body)
                    && !sent_dropping
                    && self.takes_block_binding(&tool_choice) =>
            {
                body
            }
            answered => return answered,
        };
        let answered = self
            .dropping_mismatched_thinking(&refusal)
            .messages_ping(origin, turns, tools, tool_choice)
            .await;
        if !answered.as_ref().is_err_and(KeepaliveError::is_permanent) {
            self.learn_thinking_refusal(refusal);
        }
        answered
    }
}
