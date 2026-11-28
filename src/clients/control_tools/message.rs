//! The `message` session-control verb (docs/tools.md).

use super::args::{NamedAgent, optional_handle, turn_source};
use super::executor::{state_of, status_in};
use super::verb::{ControlVerb, VerbCall};
use super::{ClientExecutor, HostExecutor};
use crate::protocol::turns::mint_submission_id;
use crate::record::log::Notification;
use crate::record::names::sources::is_mount_address;
use crate::session::status::answers;
use anyhow::{Result, anyhow};
use mcplease::{traits::ToolMeta, types::ToolAnnotations};
use serde::{Deserialize, Serialize};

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
    // A mount registers at the MCP handshake; a reply that starts before that registration
    // lands waits briefly rather than being sent as the operator.
    let identity = state
        .await_mount_identity(std::time::Duration::from_secs(2))
        .await;
    let client = state.host_client()?;
    let sent = match (identity, state.expects_mount()) {
        (Some(identity), _) => {
            client
                .room_participant_send_direct(&identity.credential, agent, text)
                .await?
        }
        (None, true) => return Err(registration_refusal()),
        (None, false) => client.room_operator_send_direct(agent, text).await?,
    };
    Ok(Some(format!(
        "direct message queued for {} (seq {})",
        sent.to, sent.seq
    )))
}

/// The refusal when a mount's registration has not landed within the bound: a room
/// verb registers it (docs/rooms.md).
fn registration_refusal() -> anyhow::Error {
    anyhow!(
        "this mount's room identity is not registered yet; retry after a room verb \
         registers it"
    )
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
        // An eligible send — a mount's nonblank message naming no answer — waits
        // briefly for the identity the MCP handshake registers, so a call racing that
        // registration is still proven instead of sent unproven; every other send
        // reads the identity without waiting (docs/rooms.md). The helper returns at
        // once for an executor that is not a mount.
        let eligible = !blank && self.reply_to.is_none();
        let identity = if eligible {
            state
                .await_mount_identity(std::time::Duration::from_secs(2))
                .await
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
        // An eligible send carries the mount's private participant id, so the host
        // proves the sender and decides under the ask lock whether the message is a
        // turn or a note; no status is read for that here (docs/tools.md). A mount
        // whose registration never landed refuses instead of sending unproven, and a
        // CLI holds no identity and sends none, so its sends keep the ordinary turn
        // path.
        let participant = match (identity, state.expects_mount()) {
            (Some(identity), _) if eligible => Some(identity.credential),
            (None, true) if eligible => return Err(registration_refusal()),
            _ => None,
        };
        let turn = crate::session::submitted::SubmittedTurn::new(text, mint_submission_id())
            .sourced(source);
        let sent = client
            .submit(&turn, self.reply_to.as_deref(), participant.as_deref())
            .await?;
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
