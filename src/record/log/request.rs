//! The durable half of an upstream request's lifecycle (docs/log-and-projection.md).
//!
//! A request is one HTTP exchange with the provider that streams a completion: a
//! turn, a peek, a spotter assessment, a title ask, a keepalive ping. Each leaves a
//! few [`RequestStage`] entries as it passes the stages a reader waiting on it can
//! tell apart. They answer "what was it doing, and since when" after the fact and
//! feed the `current_operations` state topic live (docs/control-api.md). Streaming
//! sub-stages (thinking, text, a tool call) are not recorded; the ephemeral `output`
//! class distinguishes them.
//!
//! None of this reaches the wire: [`Telemetry::RequestStage`] projects to nothing, like
//! [`Telemetry::Tool`], and the entry's own `at` is the stage's time, so no
//! clock reading is stored here.
//!
//! [`Telemetry::RequestStage`]: crate::record::log::Telemetry::RequestStage
//! [`Telemetry::Tool`]: crate::record::log::Telemetry::Tool

use serde::{Deserialize, Serialize};

/// Which request shape spent the tokens (docs/log-and-projection.md) — the tag on each
/// persisted usage line, so per-shape spend is a query over `usage.jsonl` rather than a
/// reconstruction from the canonical log.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum RequestOrigin {
    /// An agent-loop completion (docs/README.md).
    Turn,
    /// A triage round-trip (docs/triage.md): the one riding a completion's tool
    /// results, retries included, or the standalone idle triage that rides none
    /// (docs/process-monitor.md).
    Triage,
    /// A title peek (docs/session-title.md) — the triage model asked, off the
    /// cached prefix, what the session is for.
    Title,
    /// A spotter assessment (docs/permissions.md) — its own prefix, its own lineage.
    Spot,
    /// A cache keepalive ping (docs/log-and-projection.md).
    Keepalive,
    /// A triage-lineage primer (docs/transport.md): the turn's own
    /// input replayed on the own triage's client so the result triage resumes where
    /// the main request ended. Never main-prefix evidence: it plants a resume point on
    /// the triage lineage, not the loop's.
    TriagePrimer,
    /// A keepalive ping on the triage lineage: the stored request re-sent — the last
    /// primer, or the last result triage's request ending at its last breakpoint
    /// (docs/transport.md). It refreshes the triage lineage's cached prefix and is never
    /// main-prefix evidence.
    TriageKeepalive,
    /// The model writing a compaction's summary (docs/summary.md): its own prompt, so
    /// it does not touch the main prefix.
    Compaction,
    /// A continuation of the main envelope considering a completed working span.
    Consolidation,
    /// A retried attempt the loop recorded and re-sent — an unfinalized stream
    /// (all-zero usage) or one that finalized unparseable (real usage;
    /// docs/transport.md). Persisted as its own origin so it is not read as a
    /// real main-loop request: only its non-zero usage is priced
    /// (`Session::spawn_cost_fetch`) and it never counts as prefix evidence
    /// (`ColdStreak::observe`).
    AbortedAttempt,
    /// An origin this build does not recognize — a forward-compat catch-all so a
    /// `usage.jsonl` line written by a newer build still parses here (and, per
    /// serde's `#[serde(other)]` contract, round-trips as this variant's own name
    /// rather than the original one if ever re-serialized).
    #[serde(other)]
    Unknown,
}

impl RequestOrigin {
    /// Whether every request of this origin read the main loop's own cached prefix, and
    /// so refreshed it. Turns, keepalive pings and consolidations do. A triage may run on the agent's own
    /// client (it reads the main prefix) or on a separate triage client with a prefix of
    /// its own; the origin does not say which, so the triage's line carries
    /// [`UsageLine::main_prefix`](crate::session::UsageLine) when it ran on the agent's client. Title and triage
    /// requests are left out, which can only make the cache look colder than it is.
    pub fn touches_main_prefix(self) -> bool {
        matches!(self, Self::Turn | Self::Keepalive | Self::Consolidation)
    }

    /// Whether a request of this origin sends **the loop's own prompt** — the bytes the
    /// next turn will extend, byte for byte.
    ///
    /// Turns and keepalive pings do: a ping re-sends the turn's envelope verbatim, which
    /// is what makes it refresh the same cache entry rather than write a new one. A triage
    /// appends its own question before sending, so it rides the same *prefix* without
    /// carrying the same prompt — the distinction [`Self::touches_main_prefix`] does not
    /// draw, because for the touch clock a triage's read refreshes the prefix it read.
    /// Cache diagnostics turns on this one: naming a response the loop never sent as the
    /// previous one has the next turn compared against a body that differs in `messages`,
    /// and reported as a divergence (docs/transport.md).
    pub fn sends_the_loop_prompt(self) -> bool {
        matches!(self, Self::Turn | Self::Keepalive)
    }

    /// Whether every request of this origin read the triage lineage's own cached prefix
    /// (docs/transport.md): the primer and the triage keepalive do, and a result-triage
    /// triage does only when it ran on its own client, which the origin does not say, so
    /// `Session::record_triage` decides for it.
    pub fn touches_triage_prefix(self) -> bool {
        matches!(self, Self::TriagePrimer | Self::TriageKeepalive)
    }
}

/// One stage of one upstream request (docs/log-and-projection.md).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct RequestStage {
    /// The request's id, unique within the session: minted by the host when the
    /// request starts, because the provider's generation id arrives late or never.
    /// Entries of one request share it; concurrent requests interleave by it.
    pub request: u64,
    pub origin: RequestOrigin,
    pub stage: RequestStageKind,
    /// On `Ended`: the provider's own word for why the output ended (`end_turn`,
    /// `tool_calls`, `incomplete:max_output_tokens`, …), as the dialect spelled it
    /// (`api::Finish`). Absent on other stages and on a stream that named none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finish: Option<String>,
    /// On `Sent`: the output limit in the request body, after shaping and any
    /// retry at a lower one. Absent on other stages, on a request to a route that takes
    /// no limit, and in a log written before the field existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_limit: Option<OutputLimit>,
}

/// The output limit one request was sent with ([`RequestStage::output_limit`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum OutputLimit {
    /// The body had no limit in it, so the provider's own applied.
    Omitted,
    /// The limit in the body, in tokens.
    Tokens(u32),
}

impl From<Option<u32>> for OutputLimit {
    /// The limit of a body whose limit field is `field`.
    fn from(field: Option<u32>) -> Self {
        field.map_or(Self::Omitted, Self::Tokens)
    }
}

impl RequestStage {
    /// A stage with no finish word and no output limit.
    pub fn new(request: u64, origin: RequestOrigin, stage: RequestStageKind) -> Self {
        Self {
            request,
            origin,
            stage,
            finish: None,
            output_limit: None,
        }
    }

    /// The `Sent` stage of a request sent with `output_limit`; `None` on a route that
    /// takes no limit.
    pub fn sent(request: u64, origin: RequestOrigin, output_limit: Option<OutputLimit>) -> Self {
        Self {
            output_limit,
            ..Self::new(request, origin, RequestStageKind::Sent)
        }
    }
}

/// Where a request is, in the order a request passes them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum RequestStageKind {
    /// The request was handed to the transport. Recorded again under the same id when
    /// the request is sent at a lower output limit after a refusal, at open or inside
    /// the stream (docs/transport.md).
    Sent,
    /// An attempt got a non-success status; the transport may re-send it. `attempt`
    /// is 1-based within the request. The request stays open until the next stage.
    AttemptFailed { attempt: u32, status: u16 },
    /// An attempt ended with no response: the connection was refused, dropped, or timed
    /// out. `cause` is the error's text with its source chain, `attempt` counts with
    /// `AttemptFailed`'s, and the transport may re-send it as it may a refused one.
    AttemptUnanswered { attempt: u32, cause: String },
    /// The stream opened and its first event arrived, which was not an error.
    FirstByte,
    /// The stream finalized.
    Ended,
    /// The request ended without a finalized stream: an open failure, a stream that
    /// died or ran past its ceiling, or `interrupted` (an interrupt, or
    /// the request's future dropped).
    Failed { reason: String },
}

impl RequestStageKind {
    /// Whether the request is over after this stage.
    pub fn closes(&self) -> bool {
        matches!(self, Self::Ended | Self::Failed { .. })
    }
}
