//! The `wait` session-control verb (docs/tools.md).

use super::args::reader_name;
use super::executor::{state_of, status_in};
use super::status::operator_reader;
use super::verb::{ControlVerb, VerbCall};
use super::watch::Next;
use super::{ClientExecutor, HostExecutor};
use crate::clients::client::Client;
use crate::session::status::{answers, render};
use anyhow::{Result, anyhow};
use mcplease::{traits::ToolMeta, types::ToolAnnotations};
use serde::{Deserialize, Serialize};
use std::time::Duration;

/// How long a `wait` without `timeout_s` waits, in seconds (docs/operating.md).
const DEFAULT_TIMEOUT_S: u64 = 100;

/// How long a waiting mount's non-destructive inbox read holds open before it asks again
/// (docs/rooms.md). The peek does not consume, so a status winning the wait never strands a
/// destructive read in flight; the take follows only a peek that answered non-empty.
const DIRECT_WAIT: Duration = Duration::from_secs(30);

/// Wait for a status you have not seen from the agents you created or named with
/// `agent`, and answer with every new one: a gate, a question, its turn ending, a stop,
/// or its end. A mount also answers with any direct message sent to it, and a mount
/// watching no agents waits for direct messages rather than refusing. Returns at once
/// when a status or a message is unread; an agent working is never new.
#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename = "wait")]
pub struct Wait {
    /// An agent to watch from now on, beside the ones you created.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// Seconds to wait for a new status before answering with where each agent is
    /// now; 100 when omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_s: Option<u64>,
}

impl ToolMeta for Wait {
    fn title() -> Option<&'static str> {
        Some("Wait for a new status")
    }

    fn annotations() -> Option<ToolAnnotations> {
        Some(ToolAnnotations {
            read_only_hint: Some(true),
            destructive_hint: Some(false),
            idempotent_hint: Some(true),
            open_world_hint: Some(false),
            ..Default::default()
        })
    }
}

/// The status half of a wait: what the watched set came to, rendered. `Nothing` keeps the
/// refusal for a caller with no participant; a mount's combined wait handles it separately.
async fn render_next(
    next: Next,
    state: &ClientExecutor,
    me: Option<&str>,
    seconds: u64,
) -> Result<String> {
    match next {
        Next::Nothing => Err(anyhow!(
            "you watch no agents: create one, or name one with `agent`"
        )),
        Next::New(views) => {
            let now = super::now();
            Ok(views
                .iter()
                .map(|view| render(view, &operator_reader(view, me), now))
                .collect::<Vec<_>>()
                .join("\n\n"))
        }
        Next::Unchanged(agents) => {
            let now = super::now();
            let mut lines = Vec::new();
            for (id, latest) in agents {
                // A follower that has read nothing yet: the status now, read once.
                let view = match latest {
                    Some(view) => Ok(view),
                    None => async { status_in(&state_of(&state.hosted(&id)?).await?) }.await,
                };
                lines.push(match view {
                    Ok(view) => answers::first_line(&view, &operator_reader(&view, me), now),
                    Err(e) => format!("{id}: its status could not be read: {e:#}"),
                });
            }
            Ok(answers::unchanged(seconds, lines))
        }
    }
}

/// Take the messages a peek saw, in an unopposed read (docs/rooms.md). A competing
/// consumer may have taken them first; `Ok(None)` then, and the caller keeps waiting.
async fn take_direct(client: &Client, participant: &str) -> Result<Option<String>> {
    let inbox = client.room_participant_direct(participant, None).await?;
    Ok((!inbox.messages.is_empty()).then(|| inbox.render()))
}

impl ControlVerb for Wait {
    type Output = String;

    async fn client(self, state: &ClientExecutor, call: &VerbCall<'_>) -> Result<String> {
        if let Some(agent) = self.agent.as_deref() {
            state.watch_named(agent).await?;
        }
        let seconds = self.timeout_s.unwrap_or(DEFAULT_TIMEOUT_S);
        let duration = Duration::from_secs(seconds);
        let me = reader_name(call.context, state.mount_address().as_deref());
        let me = me.as_deref();

        // A mount's `wait` also hands over its direct messages (docs/rooms.md). A CLI has
        // no identity, so its wait stays status-only, refusal included.
        let identity = state.await_mount_identity(Duration::from_millis(250)).await;
        let Some(identity) = identity else {
            let next = state.watched().next(duration).await;
            return render_next(next, state, me, seconds).await;
        };
        let client = state.host_client()?;
        // A queued message goes first, so it is not held behind a status wait. The peek
        // does not consume; the take that follows is unopposed.
        if let Ok(inbox) = client
            .room_participant_peek(&identity.credential, None)
            .await
            && !inbox.messages.is_empty()
            && let Some(answer) = take_direct(&client, &identity.credential).await?
        {
            return Ok(answer);
        }

        let status = state.watched().next(duration);
        tokio::pin!(status);
        let mut status_done = false;
        let deadline = tokio::time::Instant::now() + duration;
        loop {
            // The long peek is what races the status and the deadline: it returns when a
            // message arrives or its bound expires, so an idle wait holds no polling loop.
            // Only a peek that answered non-empty is followed by a take, and that take never
            // waits.
            let peeked = client.room_participant_peek(&identity.credential, Some(DIRECT_WAIT));
            tokio::pin!(peeked);
            tokio::select! {
                next = &mut status, if !status_done => {
                    status_done = true;
                    if !matches!(next, Next::Nothing) {
                        return render_next(next, state, me, seconds).await;
                    }
                    // Nothing is watched: the inbox is the only source, so wait it out
                    // rather than refusing (docs/operating.md).
                }
                inbox = &mut peeked => match inbox {
                    Ok(inbox) if !inbox.messages.is_empty() => {
                        if let Some(answer) = take_direct(&client, &identity.credential).await? {
                            return Ok(answer);
                        }
                    }
                    // A host that cannot be read is the status path's problem; a short
                    // pause keeps a broken inbox from spinning the wait.
                    Err(_) => tokio::time::sleep(Duration::from_millis(500)).await,
                    Ok(_) => {}
                },
                _ = tokio::time::sleep_until(deadline) => {
                    if !status_done {
                        let next = (&mut status).await;
                        return render_next(next, state, me, seconds).await;
                    }
                    return Ok(format!("no new direct messages after {seconds}s"));
                }
            }
        }
    }

    // Only the MCP set lists `wait`: a session hears its agents through its inbox, and the
    // command line holds no mount to watch from (docs/tools.md).
    async fn host(self, _state: &HostExecutor, _call: &VerbCall<'_>) -> Result<String> {
        Err(anyhow!(
            "`wait` is served by `efference mcp`; a session hears its agents through its \
             inbox"
        ))
    }
}
