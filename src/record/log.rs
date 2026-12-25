//! The append-only annotated log — the source of truth (docs/README.md, docs/log-and-projection.md).
//!
//! [`Payload`] is the whole vocabulary of what may be recorded; [`WireState`] is
//! the whole vocabulary of what a recorded tool result may show the model.
//! Everything downstream reads these two types, so a new kind of fact about a
//! session is a variant here before it is anything else.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::record::names::tools::INTENT;

mod curation;
pub use curation::{AwaitingVerdicts, result_verdicts};

mod approval;
mod assistant;
pub mod attachment;
mod cold;
mod completions;
mod config_edit;
mod construct;
pub mod context;
mod exclusion;
mod keepalive;
mod preamble;
mod process;
mod provider;
mod push;
mod reference;
mod request;
mod result;
mod spot;
pub mod stops;
mod summary;
mod telemetry;
mod tool_telemetry;
mod tools;
mod triage;
mod upstream;
mod user;
mod wire_state;
mod worktree;

#[cfg(test)]
mod test;
pub use approval::Approval;
pub use assistant::{
    AssistantOutput, MessagesOutputBlock, ResponsesMessageContent, ResponsesOutputItem,
    ResponsesPhase, ResponsesReasoningSummary, ResponsesReasoningText,
};
pub use cold::{ColdEvent, ColdReason, ReleasedBy, UnparkCause};
pub use completions::CompletionsMessage;
pub(crate) use completions::could_be_encrypted_reasoning;
pub use config_edit::{ConfigChange, ConfigEdit, EditState};
pub use exclusion::Exclusion;
pub use keepalive::{KeepaliveStop, KeepaliveStopReason};
pub use preamble::{
    LoggedInference, RecordedRoles, TriageModel, recorded_inference, recorded_roles,
};
pub use process::{ExitOutcome, ProcessEvent, ProcessEventKind, ProcessExit, ProcessSpawn};
pub use provider::{Provider, WireDialect};
pub use push::{
    AttentiveClient, DeliveryOutcome, DeviceDelivery, MomentKind, PushCancel, PushEvent, PushRecord,
};
pub use reference::{
    ReferenceAccess, ReferenceDefinition, ReferenceTarget, ReferenceTargetKind, SubmittedReference,
    SubmittedTarget,
};
pub use request::{OutputLimit, RequestOrigin, RequestStage, RequestStageKind};
pub use result::{ContentElision, RawResult, ResultImage, Retained, SaveOutcome};
pub use spot::{Axes, QuestionReading, Spot, Stance};
pub use stops::Stop;
pub use summary::{Audience, MadeBy, Summary};
pub use telemetry::{ContinueOrigin, Escalation, GateDecision, InterruptOrigin, Telemetry};
pub use tool_telemetry::{BashTelemetry, EditTelemetry, ToolOutcome, ToolTelemetry};
pub use tools::{ToolsChange, recorded_tools};
pub use triage::{Origin, Triage};
pub use upstream::{
    CAPTURED_HEADERS, FRAME_CAPTURE_CAP, StreamDiagnostics, UpstreamFailureRecord,
    is_captured_header,
};
pub use user::{UserContent, UserSegment};
pub use wire_state::{Interruption, Keep, Triaged, WireState};
pub use worktree::{Checkout, WorktreeEvent, WorktreeEventKind};

/// Monotonic per-entry sequence number; the address space [`project`] reads over.
///
/// [`project`]: crate::record::project::project
pub type Seq = u64;

/// Which agent turn produced an entry. Metadata only — never projected.
pub type Turn = u32;

/// Wall-clock millis since the Unix epoch. **Log metadata only**: timestamps are
/// never projected onto the wire, so their non-determinism cannot affect cache
/// stability (docs/log-and-projection.md).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct Timestamp(pub u64);

impl Timestamp {
    /// The wall clock, now. The single place a wall-clock reading enters the process, so
    /// the non-determinism has one door rather than several. It must not reach the wire
    /// projection, where any per-process variation breaks the cache prefix
    /// (docs/log-and-projection.md).
    pub fn now() -> Self {
        Self(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("system clock before Unix epoch")
                .as_millis() as u64,
        )
    }
}

/// An Anthropic tool-use id (`toolu_…`) and its matching `tool_result` id.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct CallId(pub String);

impl From<&str> for CallId {
    fn from(id: &str) -> Self {
        Self(id.into())
    }
}

impl From<&String> for CallId {
    fn from(id: &String) -> Self {
        Self(id.clone())
    }
}

impl From<String> for CallId {
    fn from(id: String) -> Self {
        Self(id)
    }
}

/// One immutable, ordered record in the log.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct LogEntry {
    pub seq: Seq,
    pub turn: Turn,
    pub at: Timestamp,
    /// The submission id of the `POST /v1/turns` this entry realized
    /// (docs/control-api.md): client-minted when the body carried one,
    /// daemon-minted otherwise, `None` on entries the loop originates itself
    /// (redirects, handoff notes). **Log metadata only** — never projected,
    /// like `at` and `turn` (docs/log-and-projection.md). Clients key delivery
    /// reconciliation on it; it also records which socket submission produced
    /// the entry, for audit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub submission_id: Option<String>,
    /// Who submitted this entry, when that is not the operator
    /// (docs/control-api.md): the client's self-chosen label — `web`,
    /// a mount's `<harness>/<pair>`, or `session[<id>]`. `None` on operator turns and on every
    /// entry the loop originates itself. Unlike `submission_id`, this **is**
    /// projected: a `User` entry with a source opens its wire block with a
    /// `source:` line (docs/log-and-projection.md). Skipped when `None`, so
    /// unsourced entries and pre-existing logs read back and serialize
    /// unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    pub payload: Payload,
}

/// The content of a log entry. Immutable once appended; curation never mutates
/// a payload's `raw`, only flips a [`WireState`] (docs/README.md).
#[derive(Clone, Debug, Serialize, Deserialize, strum::IntoStaticStr)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
// The `kind` of the log frame an entry rides in is its variant's name, a telemetry
// entry's that of its `Telemetry` variant (docs/log-and-projection.md).
#[strum(serialize_all = "snake_case")]
pub enum Payload {
    /// Prose (and, later, richer blocks) authored by the user / operator.
    User(Vec<ContentBlock>),
    /// One model turn in its provider dialect's ordered output vocabulary.
    ///
    /// Both Messages content blocks and Responses output items are ordered arrays on
    /// their native wires. Keeping that order in the record makes projection a copy of
    /// provider-authored structure rather than a reconstruction from grouped fields
    /// (docs/log-and-projection.md).
    Assistant {
        output: AssistantOutput,
        /// `Some` = the entry is **record-only**, and why ([`Exclusion`]): the upstream
        /// produced no usable turn (its `why` the provider's error verbatim when one
        /// arrived, a harness-written note for a silent close; a stream that finalizes
        /// empty also carries [`StreamDiagnostics`], because nothing else about it
        /// survives anywhere), or the model finalized with neither prose nor a call.
        /// The content (often the only copy anywhere) stays in the log for audit, but
        /// [`project`] skips the entry entirely, so the loop's next request re-sends the
        /// same bytes. The assistant-side analogue of a [`WireState`] verdict: the mark
        /// lives in the entry because projection is deterministic over the log alone
        /// (docs/log-and-projection.md). `None` (the default; skipped when serializing,
        /// so finalized entries are byte-identical) = a finalized turn, projected as
        /// always.
        ///
        /// [`project`]: crate::record::project::project
        #[serde(default, skip_serializing_if = "Option::is_none")]
        excluded: Option<Exclusion>,
    },
    /// The result of running one tool call. `raw` is immutable; curation only
    /// flips `wire`.
    ToolResult {
        call_id: CallId,
        raw: RawResult,
        wire: WireState,
    },
    /// The wire decision for a `Pending` result, recorded after capture.
    /// Raw output stays on the referenced entry (docs/triage.md).
    ResultVerdict { for_result: Seq, wire: WireState },
    /// A fact about how the session ran rather than what it said (the
    /// [`Telemetry`] family): projects to nothing, and every reader that renders a
    /// session skips it (docs/log-and-projection.md).
    #[strum(transparent)]
    Telemetry(Telemetry),
    /// The session was reopened from its log by a later host process: [`Resumed`]
    /// (docs/log-and-projection.md).
    Resumed(Resumed),
    /// The session was archived on purpose: the counterpart of [`Resumed`], so a host
    /// restart can tell a deliberate archive from a session interrupted by the host's
    /// loss (docs/resumption.md). Projects to nothing, like [`Telemetry`].
    ///
    /// `source` is who archived it, spelled as a turn's `source` is (`web`,
    /// a mount's `<harness>/<pair>`, `session[<id>]`); client-asserted and
    /// unverified, and absent when the caller named none.
    ///
    /// [`Telemetry`]: Payload::Telemetry
    Archived {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        source: Option<String>,
    },
    /// Text that replaces a range of the transcript, made by the agent's
    /// `consolidate` call or by the harness's compaction (docs/summary.md).
    /// Projects the text where the range ends and elides the range
    /// (docs/log-and-projection.md).
    Summary(Summary),
    /// A triage verdict (docs/triage.md) — the durable record of a throwaway triage's
    /// decision. Projects as audit only, except a block per **pinned** notification
    /// (its `inbox`) at this entry's tail-ward position (docs/inbox.md).
    Triage(Triage),
    /// An out-of-band notification (docs/inbox.md), logged at **arrival** — or, for one
    /// bound to a slot, when a triage first shows it. Pure audit on the canonical
    /// wire (it projects to nothing); a *pinned* one is emitted by its resolving
    /// [`Triage`], at that entry's position. Its `seq` is its durable id (the handle
    /// the `retain` inbox verdict references).
    Ambient(Notification),
    /// A spotter verdict (docs/permissions.md) — the durable record of the
    /// independent permission rung's decision on one gated tool call. Like
    /// [`Triage`], the deciding round-trip is throwaway but its *verdict* is logged:
    /// the audit answer to "why did this call get through (or stop)?" and the corpus
    /// for any future triaged approval model. Projects to nothing — it is audit
    /// only, never on the canonical wire. Fast-path clears are deliberately *not*
    /// logged; the spotter is the first permission rung that earns an entry.
    Spot(Spot),
    /// One lifecycle fact about a background process — its mint or its exit
    /// (docs/process-monitor.md). The process monitor's registry is ephemeral, but a
    /// `p#<n>` handle appears in prose that outlives it, so these entries are what a
    /// reader of a recorded session — or a restarted daemon — resolves the handle
    /// against. Metadata only; a process's *output* is deliberately not recorded here.
    ///
    /// Projects to nothing, like [`Telemetry`] — the exit still reaches the
    /// model as an [`Ambient`] notification, and this is the audit record beside
    /// it, not a second copy on the wire (docs/log-and-projection.md).
    ///
    /// [`Telemetry`]: Payload::Telemetry
    /// [`Ambient`]: Payload::Ambient
    ProcessEvent(ProcessEvent),
    /// A config edit — the durable record of one change to the policy table
    /// (docs/permissions.md). Effective policy = base config + the fold of these
    /// (see [`effective_config`]), and the fold is **replace-at-key**
    /// (last-write-wins, order-defined). Audit-only on the wire: it projects to nothing,
    /// like [`Spot`]; a **session-visible** edit (`scope`, `paths`) *also* surfaces as an
    /// [`Ambient`] notification so the session learns its perimeter moved
    /// (see [`crate::session`]).
    ///
    /// [`effective_config`]: crate::config::policy::effective_config
    /// [`Ambient`]: Payload::Ambient
    ConfigEdit(ConfigEdit),
    /// The boot preamble snapshot (docs/context.md): the system prompt exactly as this
    /// session's requests carry it, appended **once at boot** and again by a resume that
    /// changes a role or the main model (docs/resumption.md). The preamble folds in
    /// `[context]` file contents that drift on disk between boots, so it is not
    /// reconstructable from `config + current files` — this entry makes the log the
    /// complete record of the wire (docs/log-and-projection.md). Audit/replay only: it
    /// projects to nothing; the `wire` dev view reads it back instead of re-resolving
    /// files from disk.
    ///
    /// The prompt is held as two strings that concatenate to the wire's `system`:
    /// `identity`, the line naming the model ("You are gpt-6.1-sol."; empty where the
    /// prompt has no such line), and `body`, everything after it, frozen at boot.
    /// A resume on another main model replaces `identity` and repeats `body` byte for
    /// byte ([`Payload::preamble_system`] assembles them).
    ///
    /// `context` carries the **structured** `[context]` listing (name / `path` / description
    /// per item) the `body` was rendered from, snapshotted **additively** so the
    /// listing survives as a fold over the log — the source `project` re-renders a surfaced
    /// context item from (docs/triage.md), the same way it looks up pinned
    /// notification bodies. `identity` and `body` stay the byte-exact wire truth; `context`
    /// never touches the wire. `#[serde(default)]`: logs predating the field read back an
    /// empty listing.
    Preamble {
        identity: String,
        body: String,
        #[serde(default)]
        context: context::Resolved,
        /// The fixed main inference identity chosen when this session booted:
        /// connection, provider, and provider-native model id. It is log metadata
        /// only — an offline reader uses it to derive the historical dialect and
        /// projection placements, while `project` emits nothing for it
        /// (docs/log-and-projection.md). `None` on pre-identity logs.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        inference: Option<LoggedInference>,
        /// The spotter and triage selections, written only by a resume that changed
        /// one; absent means the header's stand (docs/resumption.md).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        roles: Option<RecordedRoles>,
    },
    /// The session's title — one line saying what the session is for
    /// (docs/session-title.md). The latest entry is the current title; an entry is
    /// appended even when the triage kept the previous text, so the log records that
    /// the question was asked. Log metadata: it projects to nothing, like [`Telemetry`],
    /// and never touches the wire or the cached prefix (docs/log-and-projection.md).
    ///
    /// [`Telemetry`]: Payload::Telemetry
    Title(Title),
    /// The session's own git worktree was created at boot: path, branch, base commit, and
    /// git's output and exit status, which carry the project's `post-checkout` hook's
    /// result (docs/control-channel.md). Projects to nothing, like [`Telemetry`]; appended
    /// right after the boot [`Preamble`].
    ///
    /// [`Preamble`]: Payload::Preamble
    Worktree(WorktreeEvent),
    /// The endpoint refused a request carrying images, and the same request with
    /// them withheld succeeded (docs/transport.md). From here the session's requests
    /// carry a placeholder in each image's place and the tool layer refuses new
    /// images; a resumed session reads this entry back to restore both. `refusal`
    /// is the provider's error. Projects to nothing, like [`Telemetry`]: the placeholder
    /// is the client's encoding, not this entry's projection.
    ///
    /// [`Telemetry`]: Payload::Telemetry
    ImagesRefused { refusal: String },
    /// Claude refused a request because the text before the session's signed thinking had
    /// changed, and the client sent it again asking for the thinking that no longer
    /// matches to be dropped (docs/transport.md). From here every request asks for that; a
    /// resumed session on the same main model reads this entry back. `refusal` is the
    /// provider's error. Projects to nothing, like [`Telemetry`]: the setting is a request
    /// field, not part of the conversation.
    ///
    /// [`Telemetry`]: Payload::Telemetry
    ThinkingRefused { refusal: String },
}

/// A session reopened from its log (docs/log-and-projection.md): what the loader
/// knows changed across the restart, and what it set aside to continue.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct Resumed {
    /// Milliseconds between the last entry before the restart and this one.
    pub gap_ms: u64,
    /// Background handles (`p#<n>`) spawned with no recorded exit: their output is
    /// not captured, and whether they still run is unknown.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lost_processes: Vec<String>,
    /// Present only when the log ended uncleanly: the seq of the last entry this session
    /// builds on. Entries after it and before this one stay on disk but are not
    /// restored, and projection skips them (docs/resumption.md). Absent reads as `None`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resumes_after: Option<Seq>,
    /// Present only when the session resumed at an unfinished batch rather than past it:
    /// Calls from the last live completion that have not run or whose results are
    /// still undecided. Recovery replays these calls on the operator's next action.
    /// Absent reads as empty.
    // Recovery and operator rendering are independent of projection (docs/resumption.md).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pending_calls: Vec<CallId>,
    /// How the tools the resumed session advertises differ from the last `tools[]` the
    /// log recorded (docs/resumption.md). Empty (and absent from the entry) when they are
    /// the same, or when the log never recorded one.
    #[serde(default, skip_serializing_if = "ToolsChange::is_empty")]
    pub tools_changed: ToolsChange,
    /// Present only when the session resumed at a pending batch: where the batch stood
    /// when the host stopped (docs/resumption.md). Absent reads as `None`, as it does for
    /// an entry written before this field existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stopped_at: Option<StoppedAt>,
}

/// Where a pending batch stood when a session was reopened at it: the first call of the
/// batch that never started, since calls run in call order, or the captured results when
/// every call has started (docs/resumption.md). `call` is the operator-facing label of
/// the call, as a status names a held call.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum StoppedAt {
    /// The call is an `ask`: the question is open again.
    Question { call_id: CallId },
    /// The call has a `Spot` entry with the stance `gate` or `watch`: it is held at the
    /// gate again.
    Gate { call_id: CallId, call: String },
    /// Any other call: it has not run, and waits at the resume hold.
    Call { call_id: CallId, call: String },
    /// No call is left to run; `count` captured results have no verdict yet.
    Results { count: usize },
}

impl Resumed {
    /// The entries a `Resumed` entry at `at` skips: every seq after `resumes_after`
    /// and before `at`. Empty when nothing was skipped.
    pub fn skipped(&self, at: Seq) -> std::ops::Range<Seq> {
        match self.resumes_after {
            Some(after) if after + 1 < at => after + 1..at,
            _ => 0..0,
        }
    }
}

/// One title decision (docs/session-title.md): the text and who wrote it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct Title {
    pub text: String,
    pub author: TitleAuthor,
}

/// Who set a [`Title`]: the triage model's title ask, or an operator over the control
/// channel (docs/session-title.md).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum TitleAuthor {
    Triage,
    Operator,
}

/// The rooms a session's log says it is subscribed to (docs/rooms.md): a fold over the
/// successful [`Telemetry::RoomJoined`] and [`Telemetry::RoomLeft`] records, in log order.
/// The default join is an ordinary `RoomJoined`, so a left default stays left and nothing
/// here re-adds it.
pub fn room_memberships(entries: &[LogEntry]) -> std::collections::BTreeSet<String> {
    let mut rooms = std::collections::BTreeSet::new();
    for entry in entries {
        if let Payload::Telemetry(Telemetry::RoomJoined { room }) = &entry.payload {
            rooms.insert(room.clone());
        } else if let Payload::Telemetry(Telemetry::RoomLeft { room }) = &entry.payload {
            rooms.remove(room);
        }
    }
    rooms
}

/// Whether the watcher adopted a change to the session's config file at any point in
/// `entries` ([`Telemetry::ConfigFileChanged`], docs/log-and-projection.md). A log without
/// the entry may still have had its file edited offline, or before the entry existed.
pub fn config_file_changed(entries: &[LogEntry]) -> bool {
    entries.iter().any(|entry| {
        matches!(
            entry.payload,
            Payload::Telemetry(Telemetry::ConfigFileChanged { .. })
        )
    })
}

/// The current title: the text of the last [`Payload::Title`] in `entries`, or
/// `None` before any was written (docs/session-title.md).
pub fn latest_title(entries: &[LogEntry]) -> Option<&str> {
    entries.iter().rev().find_map(|e| match &e.payload {
        Payload::Title(t) => Some(t.text.as_str()),
        _ => None,
    })
}

/// Whether `entries` hold no operator turn and no agent turn: no `User` and no
/// `Assistant` entry (docs/resumption.md).
pub fn is_empty(entries: &[LogEntry]) -> bool {
    !entries
        .iter()
        .any(|entry| matches!(entry.payload, Payload::User(_) | Payload::Assistant { .. }))
}

/// A content block authored by the model or user. `Thinking` / `RedactedThinking`
/// carry the extended-thinking payload (docs/transport.md): `signature` is the opaque
/// per-block token the API requires echoed **verbatim** on replay. Images are not blocks
/// here — a tool result's images live on [`RawResult`].
///
/// `Attachment` is a file the operator's composer attached to a `User` turn: name, path,
/// and triage signals, never its bytes (docs/inbox.md). It projects as a notice, and the
/// model pulls the file with `read` / `read_image` if it wants it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub enum ContentBlock {
    Text(String),
    Thinking {
        text: String,
        signature: String,
    },
    RedactedThinking {
        data: String,
    },
    Attachment(attachment::Arrival),
    /// A structured user document — prose and reference occurrences plus their
    /// definitions ([`user::UserContent`]). The sole block of a `User` entry
    /// that carries references (docs/log-and-projection.md); flat entries keep
    /// their `Text`/`Attachment` blocks and their rendering exactly.
    Document(UserContent),
}

/// A tool invocation emitted by the model. `input` is a [`serde_json::Value`],
/// whose object maps serialize with sorted keys — deterministic, sidestepping
/// the `HashMap`-key-order cache hazard (docs/log-and-projection.md).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct ToolCall {
    pub id: CallId,
    pub name: String,
    pub input: Value,
}

impl ToolCall {
    /// A call by tool name, call id, and input. The one way to construct a call,
    /// in production and in tests alike, so a field added later lands in one place.
    pub fn new(name: impl Into<String>, id: impl Into<CallId>, input: Value) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            input,
        }
    }

    /// Set the harness-injected `intent` inside `input`, where the wire carries it
    /// (docs/tools.md). Builds; it does not amend a recorded call.
    pub fn with_intent(mut self, intent: impl Into<String>) -> Self {
        if let Value::Object(map) = &mut self.input {
            map.insert(INTENT.into(), Value::String(intent.into()));
        }
        self
    }

    /// The harness-injected `intent` (docs/tools.md): why this call was made, in the
    /// model's words, written before it ran. `None` for a call with none: the model
    /// omitted it, the tool declares its own `intent`, or the log predates the
    /// field — no reader may assume it is present.
    ///
    /// It stays in `input` rather than becoming a field of its own: the wire carries
    /// it as part of the `tool_use` block, so it is already in the projection and in
    /// every recorded log, and lifting it out would move the pinned wire bytes
    /// (docs/log-and-projection.md). Only the dispatch path removes it.
    pub fn intent(&self) -> Option<&str> {
        self.input
            .get(INTENT)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|intent| !intent.is_empty())
    }
}

/// What the agent chose to do with one notification at a triage (docs/inbox.md).
/// "Leave" (bump to the next triage) is the *absence* of an entry, so it isn't a variant.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub enum Disposition {
    /// Promote into canonical working context (projects at the [`Triage`] position).
    Pin,
    /// Clear from the inbox (logged for audit, never reaches the wire).
    Dismiss,
}

/// An out-of-band notification (docs/inbox.md): freeform `body` + `source`, optionally
/// bound to a logical `slot` (a later notification on it supersedes this one while queued).
/// Immutable; once logged as a [`Payload::Ambient`] its arrival `seq` is its id.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct Notification {
    pub source: String,
    pub body: String,
    pub slot: Option<String>,
    /// Must-wake (docs/inbox.md): the loop pins this at its first show whatever the
    /// triage decides. Recorded on the arrival entry so a restart keeps it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub wake: bool,
}

impl Notification {
    pub fn new(source: impl Into<String>, body: impl Into<String>, slot: Option<String>) -> Self {
        Self {
            source: source.into(),
            body: body.into(),
            slot,
            wake: false,
        }
    }

    /// This notification as must-wake.
    pub fn waking(mut self) -> Self {
        self.wake = true;
        self
    }
}
