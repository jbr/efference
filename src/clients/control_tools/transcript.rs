//! The `transcript` session-control verb (docs/tools.md).

use super::args::{NamedAgent, optional_handle, reader_name};
use super::executor::state_of;
use super::verb::{ControlVerb, VerbCall};
use super::{ClientExecutor, HostExecutor};
use crate::protocol::transcript::{Handle, ReadPlan, TranscriptRead};
use anyhow::{Result, anyhow};
use mcplease::{traits::ToolMeta, types::ToolAnnotations};
use serde::{Deserialize, Serialize};

/// Read what an agent said and did: its messages in full, and each call on one line
/// with what became of it. Reads are pages of at most 40 conversation lines or 4 KiB,
/// whichever comes first: the first read is the newest page, later reads page forward
/// from your last one. A page whose header ends with `since: <seq>` — or
/// `since: <seq.n>`, when the page cut inside a turn of parallel calls — has a next
/// page; pass that handle to `since` to read on. `seq` reads one entry in full.
#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema, clap::Args)]
#[serde(rename = "transcript")]
pub struct Transcript {
    #[command(flatten)]
    pub agent: NamedAgent,
    /// One entry in full, by its seq (`8`, or `8.2` for one of several calls).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_handle"
    )]
    #[arg(long, conflicts_with_all = ["since", "tail"])]
    pub seq: Option<String>,
    /// Read forward from here: the seq a page's header named (`40`), or the call it
    /// named when the page cut inside a turn of parallel calls (`40.13`) — still one
    /// page, and the header names the one after it when there is one.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_handle"
    )]
    #[arg(long, conflicts_with = "tail")]
    pub since: Option<String>,
    /// Read only the newest conversation lines — at most this many, still within a
    /// page's caps (a call and its outcome are one line). `audit` counts log entries
    /// and is not paged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub tail: Option<u64>,
    /// Read entry by entry, the mechanism included, instead of the conversation; a
    /// window with neither `--since` nor `--tail` is the whole log. Command-line only.
    #[serde(skip)]
    #[schemars(skip)]
    #[arg(long, conflicts_with = "seq")]
    pub audit: bool,
}

impl ToolMeta for Transcript {
    fn title() -> Option<&'static str> {
        Some("Read an agent's transcript")
    }

    fn annotations() -> Option<ToolAnnotations> {
        Some(ToolAnnotations {
            read_only_hint: Some(true),
            destructive_hint: Some(false),
            // A default read moves the reader's cursor, so the next one differs.
            idempotent_hint: Some(false),
            open_world_hint: Some(false),
            ..Default::default()
        })
    }
}

impl Transcript {
    /// The handle of the one entry to read in full (the zoom), refused beside a window
    /// bound, after refusing a window with both bounds.
    fn zoom(&self) -> Result<Option<Handle>> {
        if self.since.is_some() && self.tail.is_some() {
            return Err(anyhow!(
                "since and tail are mutually exclusive; pass one, or neither for what is new"
            ));
        }
        let Some(seq) = &self.seq else {
            return Ok(None);
        };
        if self.since.is_some() || self.tail.is_some() {
            return Err(anyhow!(
                "seq reads one entry in full, so it takes no since or tail; read a window with \
                 since or tail alone"
            ));
        }
        Handle::parse(seq)
            .map(Some)
            .map_err(|reason| anyhow!("{reason}"))
    }

    /// The position to read forward from: the seq or `seq.n` handle `since` names,
    /// as a page's header carries it.
    fn since_handle(&self) -> Result<Option<Handle>> {
        match &self.since {
            Some(text) => Handle::parse(text)
                .map(Some)
                .map_err(|reason| anyhow!("{reason}")),
            None => Ok(None),
        }
    }
}

impl ControlVerb for Transcript {
    type Output = String;

    async fn client(self, state: &ClientExecutor, call: &VerbCall<'_>) -> Result<String> {
        let zoom = self.zoom()?;
        let client = state.client(Some(self.agent.id())).await?;
        // The reader's address, which `source_name` reads back out of its turns' source
        // (an older turn's `mcp[…]` label yields the name instead), so they read "you"
        // (docs/control-api.md).
        let me = reader_name(call.context, state.mount_address().as_deref());
        // A zoom sends the handle as given; `zoom` has checked it parses.
        if zoom.is_some() {
            let read = TranscriptRead {
                seq: self.seq.as_deref(),
                me: me.as_deref(),
                ..Default::default()
            };
            return client.transcript(read).await;
        }
        if self.audit {
            let read = TranscriptRead {
                since: self.since_handle()?,
                tail: self.tail,
                audit: true,
                ..Default::default()
            };
            let text = client.transcript(read).await?;
            return Ok(match text.is_empty() {
                true => "(no entries)".to_string(),
                false => text,
            });
        }
        let state_now = state_of(&client).await?;
        let id = state_now["session_identity"]["id"]
            .as_str()
            .unwrap_or(self.agent.id())
            .to_string();
        let last = state_now["last_seq"].as_u64();
        let cursor = state.cursor(&id);
        let plan = ReadPlan::new(cursor, self.since_handle()?, self.tail, last);
        let read = TranscriptRead {
            since: plan.since,
            window_start: plan.window_start,
            before: plan.before,
            tail: plan.tail,
            me: me.as_deref(),
            page: true,
            ..Default::default()
        };
        let text = client.transcript(read).await?;
        // The page says where it stopped; the cursor moves through it, not through the
        // whole window (docs/tools.md).
        if let Some(seq) = plan.cursor_after(&text, cursor) {
            state.set_cursor(&id, seq);
        }
        Ok(plan.framed(&title(&id), text))
    }

    async fn host(self, state: &HostExecutor, _call: &VerbCall<'_>) -> Result<String> {
        let zoom = self.zoom()?;
        let (target, id) = state.resolve(Some(self.agent.id()))?;
        let caller = state.caller();
        if let Some(handle) = zoom {
            return target
                .transcript_zoom(handle, Some(caller))
                .map_err(|reason| anyhow!("{reason}"));
        }
        // The host holds the cursor per reader and target (docs/tools.md).
        let host = state.host()?;
        let cursor = host.read_cursor(&id, caller);
        let since = self.since_handle()?;
        let plan = ReadPlan::new(cursor, since, self.tail, target.last_committed_seq());
        // The same page render the route serves a remote reader, so the two cannot
        // drift (docs/control-api.md).
        let text = target
            .transcript_page(
                plan.since,
                plan.window_start,
                plan.before,
                plan.tail,
                caller,
            )
            .map_err(|reason| anyhow!("{reason}"))?;
        // The page says where it stopped; the cursor moves through it, not through the
        // whole window (docs/tools.md).
        if let Some(seq) = plan.cursor_after(&text, cursor) {
            host.set_read_cursor(&id, caller, seq);
        }
        Ok(plan.framed(&title(&id), text))
    }
}

/// The header a transcript of `id` opens with.
fn title(id: &str) -> String {
    match id.is_empty() {
        true => "transcript".to_string(),
        false => format!("transcript of {id}"),
    }
}
