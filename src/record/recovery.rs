//! What a log's last completion left undone (docs/resumption.md).
//!
//! One reading of the log, shared by the loader (`boot::resume`, which decides where a
//! reopened session continues from) and the agent loop (which enters a pending batch as
//! a resumed session starts). Both derive the answer from the entries each time rather
//! than from a flag that could drift.
//!
//! Each call of the last live completion is in one state ([`CallState`]). A call
//! that **started and has no result** may have touched the world, so the session rolls
//! back past the whole completion. Any other unfinished completion is a **pending batch**:
//! its undecided calls have not run, and the session resumes at it.

use crate::record::log::Telemetry;
use crate::record::log::{
    CallId, LogEntry, Payload, Seq, Stance, StoppedAt, ToolCall, Turn, WireState,
};
use crate::record::names::tools::ASK;
use crate::record::project::skipped_seqs;

/// Where one call of a completion stands in the log.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CallState {
    /// A result with its decision: nothing left to do.
    Decided,
    /// A `Pending` result with no `ResultVerdict`: triaged at the resumed triage, the call
    /// does not run again.
    Captured { result_seq: Seq },
    /// No result and no sign it ran: goes through the permission cascade again.
    NeverStarted,
    /// `CallStarted` and no result: the crash case, whose outcome is unknown.
    Started,
}

/// The last live completion that carried calls, with the state of each call in call order.
#[derive(Clone, Debug)]
pub struct Completion {
    pub seq: Seq,
    pub turn: Turn,
    pub calls: Vec<(ToolCall, CallState)>,
}

impl Completion {
    /// Whether any call started without a result: the case that rolls back.
    pub fn has_started(&self) -> bool {
        self.calls.iter().any(|(_, s)| *s == CallState::Started)
    }

    /// Whether every call is decided (vacuously true for no calls).
    pub fn is_clean(&self) -> bool {
        self.calls.iter().all(|(_, s)| *s == CallState::Decided)
    }

    /// The calls a resume at this batch brings back: captured and never started.
    pub fn pending_ids(&self) -> Vec<CallId> {
        self.calls
            .iter()
            .filter(|(_, s)| matches!(s, CallState::Captured { .. } | CallState::NeverStarted))
            .map(|(call, _)| call.id.clone())
            .collect()
    }
}

/// Where a reopened session continues from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Resumption {
    /// `Some(seq)` of the last entry before a rolled-back completion; `None` when nothing
    /// is skipped.
    pub resumes_after: Option<Seq>,
    /// The calls of the last live completion that are still to come back, in call order;
    /// empty when the log ends cleanly or rolled back past its batch.
    pub pending: Vec<CallId>,
}

/// The index in `live` of the last completion that is live and not record-only.
fn last_completion(live: &[LogEntry], is_live: &impl Fn(&LogEntry) -> bool) -> Option<usize> {
    live.iter().rposition(|e| {
        is_live(e) && matches!(&e.payload, Payload::Assistant { excluded: None, .. })
    })
}

/// Classify the calls of the assistant entry at `live[index]` against the live entries
/// after it. A resultless call is started iff a `CallStarted` entry names it. An `ask`
/// has no such entry, and neither has a call held at a gate, so both are never started.
fn classify(
    live: &[LogEntry],
    index: usize,
    is_live: &impl Fn(&LogEntry) -> bool,
) -> Result<Option<Completion>, String> {
    let completion = &live[index];
    let Payload::Assistant { output, .. } = &completion.payload else {
        return Ok(None);
    };
    let calls = output
        .tool_calls()
        .map_err(|e| format!("the last completion's calls do not parse: {e}"))?;
    let after = || live[index + 1..].iter().filter(|e| is_live(e));
    let classified = calls
        .into_iter()
        .map(|call| {
            let result = after().find_map(|entry| match &entry.payload {
                Payload::ToolResult { call_id, wire, .. } if *call_id == call.id => {
                    Some((entry.seq, wire))
                }
                _ => None,
            });
            let state = match result {
                Some((seq, wire)) => {
                    let decided = !matches!(wire, WireState::Pending)
                        || after().any(|entry| {
                            matches!(&entry.payload, Payload::ResultVerdict { for_result, .. } if *for_result == seq)
                        });
                    if decided {
                        CallState::Decided
                    } else {
                        CallState::Captured { result_seq: seq }
                    }
                }
                None => {
                    let started = after().any(|entry| {
                        matches!(&entry.payload, Payload::Telemetry(Telemetry::CallStarted { call_id }) if *call_id == call.id)
                    });
                    if started {
                        CallState::Started
                    } else {
                        CallState::NeverStarted
                    }
                }
            };
            (call, state)
        })
        .collect();
    Ok(Some(Completion {
        seq: completion.seq,
        turn: completion.turn,
        calls: classified,
    }))
}

/// Where the session continues from: after the last entry when the log ends cleanly or
/// at a pending batch, else from just before the completion holding a started call, and
/// the same check runs on the log up to there until it ends in one of the first two
/// (docs/resumption.md). Entries a `Resumed` skipped are not live: they are
/// neither the completion nor the rollback point. The error is the reason a log has
/// nothing to continue from.
pub fn resume_point(entries: &[LogEntry]) -> Result<Resumption, String> {
    let mut end = entries.len();
    let mut rolled_back = None;
    loop {
        let live = &entries[..end];
        let skipped = skipped_seqs(live);
        let is_live = |e: &LogEntry| !skipped.contains(&e.seq);
        let Some(index) = last_completion(live, &is_live) else {
            return Ok(Resumption {
                resumes_after: rolled_back,
                pending: Vec::new(),
            });
        };
        let completion = classify(live, index, &is_live)?
            .expect("an assistant entry classifies as a completion");
        if !completion.has_started() {
            return Ok(Resumption {
                resumes_after: rolled_back,
                pending: completion.pending_ids(),
            });
        }
        let Some(before) = live[..index].iter().rposition(is_live) else {
            return Err("the log ends mid-batch with nothing before it to resume from".into());
        };
        rolled_back = Some(live[before].seq);
        end = before + 1;
    }
}

/// The last live completion with each call's state, or `None` for a log with no
/// completion in it.
pub fn last_live_completion(entries: &[LogEntry]) -> Result<Option<Completion>, String> {
    let skipped = skipped_seqs(entries);
    let is_live = |e: &LogEntry| !skipped.contains(&e.seq);
    let Some(index) = last_completion(entries, &is_live) else {
        return Ok(None);
    };
    classify(entries, index, &is_live)
}

/// The last live completion when it is a pending batch: it has calls still to come back
/// and none that started without a result. What the agent loop enters as a resumed
/// session starts, and what keeps a continue from declining on an unanswered `tool_use`.
/// `None` for a log that ends cleanly, or for a started call (which a resume rolls back
/// and a live session never leaves behind).
pub fn pending_batch(entries: &[LogEntry]) -> Option<Completion> {
    let completion = last_live_completion(entries).ok().flatten()?;
    (!completion.has_started() && !completion.is_clean()).then_some(completion)
}

/// Where the pending batch of `resumption` stood when the host stopped, for the `Resumed`
/// entry (docs/resumption.md): the first call that never started, which is a question
/// when it is an `ask`, a held call when its latest `Spot` entry has the stance `gate` or
/// `watch`, and a call to run otherwise; with no such call, the captured results that
/// have no verdict. `None` when `resumption` has no pending calls. `entries` are the
/// log [`resume_point`] read; the batch is read from the entries up to the one it rolled
/// back to. `label` names a call for the operator.
pub fn stopped_at(
    entries: &[LogEntry],
    resumption: &Resumption,
    label: impl Fn(&ToolCall) -> String,
) -> Option<StoppedAt> {
    if resumption.pending.is_empty() {
        return None;
    }
    let live = match resumption.resumes_after {
        Some(after) => {
            let end = entries.iter().position(|e| e.seq == after)? + 1;
            &entries[..end]
        }
        None => entries,
    };
    let batch = pending_batch(live)?;
    let first = batch
        .calls
        .iter()
        .find(|(_, state)| *state == CallState::NeverStarted);
    let Some((call, _)) = first else {
        let count = batch
            .calls
            .iter()
            .filter(|(_, state)| matches!(state, CallState::Captured { .. }))
            .count();
        return Some(StoppedAt::Results { count });
    };
    let call_id = call.id.clone();
    if call.name == ASK {
        return Some(StoppedAt::Question { call_id });
    }
    let judged = live.iter().rev().find_map(|entry| match &entry.payload {
        Payload::Spot(spot) if spot.call_id == call_id => Some(spot.stance),
        _ => None,
    });
    let call = label(call);
    Some(match judged {
        Some(Stance::Gate | Stance::Watch) => StoppedAt::Gate { call_id, call },
        _ => StoppedAt::Call { call_id, call },
    })
}
