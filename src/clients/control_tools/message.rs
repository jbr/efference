//! The `message` session-control verb (docs/tools.md).

use super::args::{NamedAgent, optional_handle, turn_source};
use super::executor::{MountIdentity, state_of, status_in};
use super::verb::{ControlVerb, VerbCall};
use super::{ClientExecutor, HostExecutor};
use crate::clients::client::{Client, ParticipantDirectSend, StaleParticipant};
use crate::protocol::rooms::DirectSent;
use crate::protocol::turns::{Landing, mint_submission_id};
use crate::record::log::Notification;
use crate::record::names::sources::is_mount_address;
use crate::session::status::answers;
use anyhow::{Result, anyhow};
use mcplease::{traits::ToolMeta, types::ToolAnnotations};
use serde::{Deserialize, Serialize};
use std::time::Duration;

/// How long an eligible send waits for a registration already in flight before
/// registering on demand (docs/rooms.md).
const IDENTITY_WAIT: Duration = Duration::from_secs(2);

/// Send an agent a message; its body is the `text` argument — not `decide`'s
/// `message`, which is the note an agent goes on under when its call is denied.
/// From a session that drives it — the one that created it, its supervisor, or the
/// operator — the message is its next user message, and an empty one continues it;
/// from anyone else it is a note the agent may set aside. While the agent is asking
/// a question, a message naming the question with `reply_to` is its answer, and one
/// naming none is refused — except from a mount with a registered room identity,
/// whose message is left as a note in the agent's inbox with the question staying
/// pending. A mount's public address (shown in room presence and on its posts) sends
/// it a direct message instead. The answer says which happened.
#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema, clap::Args)]
#[serde(rename = "message")]
pub struct Message {
    #[command(flatten)]
    pub agent: NamedAgent,
    /// The message body. Empty continues an agent you drive.
    #[arg(skip)]
    pub text: String,
    /// The message's words, joined with spaces. Command-line only; an MCP or
    /// in-session call sends `text`.
    #[serde(skip)]
    #[schemars(skip)]
    #[arg(num_args = 0..)]
    pub words: Vec<String>,
    /// The seq of the question this answers, as the agent's status gives it — an
    /// intentional answer only.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_handle"
    )]
    #[arg(long)]
    pub reply_to: Option<String>,
}

impl ToolMeta for Message {
    fn title() -> Option<&'static str> {
        Some("Message an agent")
    }

    fn annotations() -> Option<ToolAnnotations> {
        Some(ToolAnnotations {
            read_only_hint: Some(false),
            destructive_hint: Some(false),
            // Two identical messages are two messages.
            idempotent_hint: Some(false),
            open_world_hint: Some(false),
            ..Default::default()
        })
    }
}

impl Message {
    /// The message as sent: the command line's words, else `text`.
    fn text(&self) -> String {
        match self.words.is_empty() {
            true => self.text.clone(),
            false => self.words.join(" "),
        }
    }
}

/// Send `text` to a mount address (docs/rooms.md), from this mount's private credential
/// or, for a CLI, as the operator. `Ok(None)` when `agent` is not a mount address, so the
/// caller falls through to the session verbs.
async fn direct_message(
    state: &ClientExecutor,
    agent: &str,
    text: &str,
    answers_a_question: bool,
) -> Result<Option<String>> {
    // A mount's address holds a `/`, which a session id never does (`plain_id`), so the
    // shape decides between the two and no session can shadow an address.
    if !is_mount_address(agent) {
        return Ok(None);
    }
    if answers_a_question {
        return Err(anyhow!(
            "a direct message answers no question; drop `reply_to`"
        ));
    }
    if text.trim().is_empty() {
        return Err(anyhow!("a direct message needs text"));
    }
    let client = state.host_client()?;
    // A CLI holds no identity and sends as the operator. A mount registers at the MCP
    // handshake; a send that starts with no identity registers on demand rather than
    // refusing (docs/rooms.md).
    if !state.expects_mount() {
        let sent = client.room_operator_send_direct(agent, text).await?;
        return Ok(Some(queued(&sent)));
    }
    let identity = state.ensure_mount_identity(IDENTITY_WAIT).await?;
    let sent = match client
        .room_participant_send_direct(&identity.credential, agent, text)
        .await?
    {
        ParticipantDirectSend::Sent(sent) => sent,
        ParticipantDirectSend::UnknownParticipant { .. } => {
            // The host refused this credential before delivery: register once and resend.
            // An ambiguous failure, or a recipient no live mount holds, is an error that
            // is not resent (docs/rooms.md).
            let renewed = state.renew_mount_identity(&identity.credential).await?;
            match client
                .room_participant_send_direct(&renewed.credential, agent, text)
                .await?
            {
                ParticipantDirectSend::Sent(sent) => sent,
                ParticipantDirectSend::UnknownParticipant { message } => {
                    return Err(anyhow!(
                        "direct message not delivered after renewing this mount's room \
                         identity: {message}"
                    ));
                }
            }
        }
    };
    Ok(Some(queued(&sent)))
}

/// The line a queued direct send answers with.
fn queued(sent: &DirectSent) -> String {
    format!("direct message queued for {} (seq {})", sent.to, sent.seq)
}

/// An eligible send from a mount to a hosted session: register on demand, then submit
/// carrying the private participant id. If the host refuses that credential before
/// delivery, register once more and resend; a second refusal, or any other failure, is
/// returned. Never sends as the operator (docs/rooms.md).
async fn mount_turn(
    state: &ClientExecutor,
    client: &Client,
    call: &VerbCall<'_>,
    text: &str,
) -> Result<std::result::Result<Landing, String>> {
    let identity = state.ensure_mount_identity(IDENTITY_WAIT).await?;
    match submit_with(client, call, text, &identity).await {
        Err(error) if error.downcast_ref::<StaleParticipant>().is_some() => {
            let renewed = state.renew_mount_identity(&identity.credential).await?;
            match submit_with(client, call, text, &renewed).await {
                Err(error) if error.downcast_ref::<StaleParticipant>().is_some() => Err(anyhow!(
                    "not delivered after renewing this mount's room identity: {error}"
                )),
                other => other,
            }
        }
        other => other,
    }
}

/// Submit `text` to a hosted session carrying `identity`, attributed to its address.
async fn submit_with(
    client: &Client,
    call: &VerbCall<'_>,
    text: &str,
    identity: &MountIdentity,
) -> Result<std::result::Result<Landing, String>> {
    let source = turn_source(call.context, Some(identity.address.as_str()));
    let turn =
        crate::session::submitted::SubmittedTurn::new(text.to_string(), mint_submission_id())
            .sourced(source);
    client.submit_mount(&turn, &identity.credential).await
}

impl ControlVerb for Message {
    type Output = String;

    async fn client(self, state: &ClientExecutor, call: &VerbCall<'_>) -> Result<String> {
        let text = self.text();
        // A mount address is not a session: it is routed to the mount's inbox before any
        // session resolution (docs/rooms.md).
        if let Some(answer) =
            direct_message(state, self.agent.id(), &text, self.reply_to.is_some()).await?
        {
            return Ok(answer);
        }
        let blank = text.trim().is_empty();
        let now = super::now();
        // An operator client drives every session (docs/tools.md).
        let client = state.client(Some(self.agent.id())).await?;
        let view = status_in(&state_of(&client).await?).ok();
        let id = view
            .as_ref()
            .map_or_else(|| self.agent.id().to_string(), |view| view.id.clone());
        // An eligible send is a nonblank message naming no answer. From a mount it carries
        // the private participant id, so the host proves the sender and decides under the
        // ask lock whether the message is a turn or a note (docs/tools.md, docs/rooms.md).
        let eligible = !blank && self.reply_to.is_none();
        if eligible && state.expects_mount() {
            return match mount_turn(state, &client, call, &text).await? {
                Ok(landing) => Ok(answers::sent(&id, landing, view.as_ref(), now)),
                Err(refusal) => Err(anyhow!(refusal)),
            };
        }
        // Every other send reads the identity without waiting; a CLI holds none and sends
        // none, so its sends keep the ordinary turn path.
        let identity = if eligible {
            state.await_mount_identity(IDENTITY_WAIT).await
        } else {
            state.mount_identity()
        };
        let source = turn_source(
            call.context,
            identity.as_ref().map(|identity| identity.address.as_str()),
        );
        if blank && self.reply_to.is_none() {
            return match client.continue_loop(source.as_deref()).await? {
                crate::clients::client::ContinueOutcome::Accepted => Ok(answers::continuing(&id)),
                crate::clients::client::ContinueOutcome::Declined { message } => {
                    Err(anyhow!("not continued: {message}"))
                }
            };
        }
        let turn = crate::session::submitted::SubmittedTurn::new(text, mint_submission_id())
            .sourced(source);
        let sent = client.submit(&turn, self.reply_to.as_deref(), None).await?;
        match sent {
            Ok(landing) => Ok(answers::sent(&id, landing, view.as_ref(), now)),
            Err(refusal) => Err(anyhow!(refusal)),
        }
    }

    async fn host(self, state: &HostExecutor, _call: &VerbCall<'_>) -> Result<String> {
        let text = self.text();
        // A mount's address holds a `/`, which a session id never does (`plain_id`), so
        // the shape alone decides between a session and a mount (docs/rooms.md).
        let to_mount = is_mount_address(self.agent.id());
        if to_mount {
            if self.reply_to.is_some() {
                return Err(anyhow!(
                    "a direct message answers no question; drop `reply_to`"
                ));
            }
            if text.trim().is_empty() {
                return Err(anyhow!("a direct message needs text"));
            }
            let host = state.host()?;
            let (seq, to) = host
                .session_send_direct(state.caller(), self.agent.id(), &text)
                .map_err(|error| anyhow!("not queued: {error}"))?;
            return Ok(format!("direct message queued for {to} (seq {seq})"));
        }
        let blank = text.trim().is_empty();
        let now = super::now();
        let (target, id) = state.resolve(Some(self.agent.id()))?;
        if !state.drives(&id)? {
            if self.reply_to.is_some() {
                return Err(anyhow!(answers::reply_from_a_peer(&id)));
            }
            if blank {
                return Err(anyhow!(answers::empty_from_a_peer(&id)));
            }
            // A note from a session that does not drive the target, under the caller's
            // id, and its project when that is another (docs/inbox.md).
            target.notify(Notification::new(
                state.note_source_for(&target),
                text,
                None,
            ));
            return Ok(answers::left_in_inbox(&id));
        }
        if blank && self.reply_to.is_none() {
            let origin = crate::record::log::ContinueOrigin::default()
                .with_source(Some(state.source_for(&target)));
            return match target.request_continue(origin) {
                Ok(()) => Ok(answers::continuing(&id)),
                Err(why) => Err(anyhow!("not continued: {}", why.message())),
            };
        }
        let view = target.status_view(&id, &target.status());
        let source = state.source_for(&target);
        let turn = crate::session::submitted::SubmittedTurn::new(text, mint_submission_id())
            .sourced(Some(source.clone()));
        // A hosted sender never notes: a supervisor answers explicitly with
        // `reply_to`, and a non-driving peer's message is already a note
        // (docs/tools.md).
        match target.submit_named_turn(turn, self.reply_to.as_deref(), None) {
            Ok(landing) => Ok(answers::sent(&id, landing, Some(&view), now)),
            Err(refusal) => Err(anyhow!(refusal.message(&id, Some(state.caller())))),
        }
    }
}
