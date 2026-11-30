//! What the conversation and the zoom look up across the whole log
//! (docs/control-api.md): each call by its id, with its handle, and what became of it —
//! its result, the verdict that decided a captured result, the gate's recorded
//! decision, the spotter's verdict — wherever in the log those landed. A window may be
//! cut anywhere, so these lookups never stop at its edges.

use super::*;
use crate::record::log::{Approval, ContentBlock, Escalation, GateDecision, Seq, Spot, Telemetry};

/// One call, as the log issued it.
pub(super) struct Call {
    /// The assistant entry that issued it.
    pub(super) seq: Seq,
    /// `seq`, or `seq.n` when the entry issued several ([`call_label`]).
    pub(super) handle: String,
    /// Its place among the entry's calls, 1-based: the `n` of its `seq.n` handle.
    pub(super) n: usize,
    pub(super) call: ToolCall,
    /// The question and its place among the entry's asks, when the call is an `ask`
    /// (`process_monitor::ask_of_call`).
    pub(super) ask: Option<(String, usize, usize)>,
}

/// The lookups, built in one pass over the log.
#[derive(Default)]
pub(super) struct Index<'a> {
    log: &'a [LogEntry],
    calls: HashMap<String, Call>,
    results: HashMap<String, &'a LogEntry>,
    /// Each captured result's deciding verdict, keyed by the result's seq, with the
    /// entry that records it — the entry a page-bound merge checks against.
    verdicts: HashMap<Seq, (Seq, &'a WireState)>,
    decisions: HashMap<String, (Seq, &'a GateDecision)>,
    /// Each call's escalations, in log order, with the entries that record them.
    escalations: HashMap<String, Vec<(Seq, &'a Escalation)>>,
    spots: HashMap<String, &'a Spot>,
    /// The loop-appended `User` entry that carries a redirect's message, by its seq,
    /// to the redirected call's id. The decision names who wrote the message; the
    /// entry carries no submission, and carries its decider's source when that is an
    /// agent's or a client's.
    steers: HashMap<Seq, String>,
    /// The `User` entry that carries an allow's note, by its seq, to the allowed
    /// call's id: the entry whose submission id the decision records
    /// (`GateDecision::note_submission`).
    notes: HashMap<Seq, String>,
    /// The `User` entry each decision's note is, by the call it allowed.
    note_entries: HashMap<String, &'a LogEntry>,
}

impl<'a> Index<'a> {
    pub(super) fn new(log: &'a [LogEntry]) -> Self {
        let mut index = Self {
            log,
            ..Self::default()
        };
        // Redirects whose message has not yet landed as its user turn, in order.
        let mut redirects: Vec<(&'a str, String)> = Vec::new();
        let mut submitted: HashMap<&'a str, &'a LogEntry> = HashMap::new();
        for entry in log {
            if let (Payload::User(_), Some(id)) = (&entry.payload, &entry.submission_id) {
                submitted.insert(id, entry);
            }
            match &entry.payload {
                // A record-only turn was never dispatched; its calls have no outcome.
                Payload::Assistant {
                    output,
                    excluded: None,
                } => {
                    let (_, calls) = assistant(output);
                    for (i, call) in calls.iter().enumerate() {
                        let ask = crate::tools::process_monitor::ask_of_call(&calls, i);
                        let indexed = Call {
                            seq: entry.seq,
                            handle: call_label(entry.seq, i, calls.len()),
                            n: i + 1,
                            call: call.clone(),
                            ask,
                        };
                        index.calls.insert(call.id.0.clone(), indexed);
                    }
                }
                Payload::ToolResult { call_id, .. } => {
                    index.results.insert(call_id.0.clone(), entry);
                }
                Payload::ResultVerdict { for_result, wire } => {
                    index.verdicts.insert(*for_result, (entry.seq, wire));
                }
                Payload::Spot(spot) => {
                    index.spots.insert(spot.call_id.0.clone(), spot);
                }
                Payload::Telemetry(Telemetry::GateDecision(decision)) => {
                    if let Approval::Redirect(message) = &decision.decision {
                        redirects.push((message, decision.call_id.0.clone()));
                    }
                    index
                        .decisions
                        .insert(decision.call_id.0.clone(), (entry.seq, decision));
                }
                Payload::Telemetry(Telemetry::Escalation(escalation)) => {
                    index
                        .escalations
                        .entry(escalation.call_id.0.clone())
                        .or_default()
                        .push((entry.seq, escalation));
                }
                // The loop appends a redirect's message as a user turn of its own, with
                // no submission (`agent/landing.rs`).
                Payload::User(blocks) if entry.submission_id.is_none() => {
                    if let [ContentBlock::Text(text)] = blocks.as_slice()
                        && let Some(at) = redirects.iter().position(|(message, _)| message == text)
                    {
                        let (_, call_id) = redirects.remove(at);
                        index.steers.insert(entry.seq, call_id);
                    }
                }
                _ => {}
            }
        }
        // A note lands after its decision, so the entries are matched once the log is read.
        for (call_id, (_, decision)) in &index.decisions {
            if let Some(entry) = decision
                .note_submission
                .as_deref()
                .and_then(|id| submitted.get(id))
            {
                index.notes.insert(entry.seq, call_id.clone());
                index.note_entries.insert(call_id.clone(), entry);
            }
        }
        index
    }

    pub(super) fn call(&self, id: &str) -> Option<&Call> {
        self.calls.get(id)
    }

    /// The call's result entry.
    pub(super) fn result(&self, id: &str) -> Option<&'a LogEntry> {
        self.results.get(id).copied()
    }

    /// A result entry's final wire: its own, or for a captured result the verdict that
    /// decided it; `None` while nothing has (docs/triage.md).
    pub(super) fn wire(&self, result: &'a LogEntry) -> Option<&'a WireState> {
        self.verdict_of(result)
            .map(|(_, wire)| wire)
            .or_else(|| Self::raw_wire(result))
    }

    /// The verdict that decided `result`, with the entry that records it, wherever in
    /// the log it landed.
    pub(super) fn verdict_of(&self, result: &'a LogEntry) -> Option<(Seq, &'a WireState)> {
        if !matches!(Self::raw_wire(result)?, WireState::Pending) {
            return None;
        }
        self.verdicts.get(&result.seq).copied()
    }

    /// The result's own wire.
    fn raw_wire(result: &'a LogEntry) -> Option<&'a WireState> {
        match &result.payload {
            Payload::ToolResult { wire, .. } => Some(wire),
            _ => None,
        }
    }

    /// The gate's recorded decision on the call, with the entry that records it.
    pub(super) fn decision(&self, id: &str) -> Option<(Seq, &'a GateDecision)> {
        self.decisions.get(id).copied()
    }

    /// The call's escalations, in order, with the entries that record them.
    pub(super) fn escalations(&self, id: &str) -> &[(Seq, &'a Escalation)] {
        self.escalations.get(id).map_or(&[], Vec::as_slice)
    }

    /// The text of the note sent with the allow of call `id`, once it has landed in the
    /// log: what a call's line shows beside the decision.
    pub(super) fn note(&self, id: &str) -> Option<String> {
        let entry = self.note_entry(id)?;
        let Payload::User(blocks) = &entry.payload else {
            return None;
        };
        let text = text_of(blocks);
        (!text.is_empty()).then_some(text)
    }

    /// The entry that carries the note sent with the allow of call `id`.
    pub(super) fn note_entry(&self, id: &str) -> Option<&'a LogEntry> {
        self.note_entries.get(id).copied()
    }

    /// The allowed call whose note the user entry at `seq` carries.
    pub(super) fn note_for(&self, seq: Seq) -> Option<&str> {
        self.notes.get(&seq).map(String::as_str)
    }

    /// Whether the call's recorded decision refused it.
    pub(super) fn refused(&self, id: &str) -> bool {
        self.decision(id).is_some_and(|(_, d)| refused(d))
    }

    /// The spotter's latest verdict on the call.
    pub(super) fn spot(&self, id: &str) -> Option<&'a Spot> {
        self.spots.get(id).copied()
    }

    /// The call whose redirect message the user entry at `seq` carries.
    pub(super) fn steer(&self, seq: Seq) -> Option<&str> {
        self.steers.get(&seq).map(String::as_str)
    }

    /// The entry at `seq`.
    pub(super) fn entry(&self, seq: Seq) -> Option<&'a LogEntry> {
        let at = self.log.partition_point(|entry| entry.seq < seq);
        self.log.get(at).filter(|entry| entry.seq == seq)
    }
}
