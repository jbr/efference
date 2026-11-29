//! How much of what triage saw survives onto the wire (docs/triage.md).
//!
//! One rule, one place. What triage saw and what it kept are counted together,
//! against the same [`selection`] the transcript renders in its gutter — so these
//! are the numbers the gutter shows rather than a second, drifting definition of
//! "kept".
//!
//! A result's verdict is not always on the result: a result awaiting its triage
//! has [`WireState::Pending`] until a [`Payload::ResultVerdict`] entry
//! is appended for it (docs/triage.md). The fold counts a result from whichever
//! of the two carries a final wire — its own entry or the verdict naming it.
//!
//! **The fold resolves a result as [`project`](crate::record::project::project) does,
//! and takes both rules from the code the projection runs** (docs/log-and-projection.md):
//!
//! - *First verdict wins.* [`AwaitingVerdicts`], the state behind
//!   [`result_verdicts`](crate::record::log::result_verdicts), determines which verdict
//!   entry applies to a result; a later verdict for the same result is not counted.
//! - *Rolled-back spans are absent.* A result in a span a [`Payload::Resumed`] entry
//!   skipped ([`skipped_seqs`]) is not counted, whichever wire it carries.
//!
//! So each result is counted at most once, whichever shape wrote it and whatever the
//! log holds, and the ratio is computed over the results the wire contains.
//!
//! **Withheld results are not low retention.** A [`WireState::TriageFailed`] result
//! retained nothing because nothing was *recorded* (docs/triage.md), not
//! because triage was aggressive; folding it into the ratio would make a failed triage
//! read as excellent compression. It counts as [`Retention::withheld`] instead, and
//! stays out of both sides of the ratio.
//!
//! [`RetentionFold`] consumes the log from a cursor, so a caller polling a growing log
//! folds only the entries appended since its last call. The decided-verdict state it
//! keeps is the only thing carried between calls. The skipped set is computed when the
//! fold first reads a [`Payload::Resumed`] entry and held from then on; the next
//! `Resumed` entry to arrive restarts the fold from the start of the log, since it can
//! skip entries already counted. Both are one pass over the log when they happen —
//! `Resumed` is written when a session resumes (docs/resumption.md), not in steady
//! state — and neither adds work to a poll that appended no `Resumed`.

use std::collections::HashSet;

use super::{selection, skipped_seqs};
use crate::record::log::{AwaitingVerdicts, LogEntry, Payload, RawResult, Seq, WireState};

/// Lines kept vs. lines triage was shown, plus the count of results whose output was
/// withheld outright. Cumulative over some span of the log.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct Retention {
    /// Lines surviving on the wire, summed over triaged results.
    pub kept_lines: u64,
    /// Lines triage was shown, summed over the same results — the triage, so already
    /// capped at `TRIAGE_LINE_CAP`. Lines the cap dropped before triage ever saw them
    /// are neither shown nor kept, and are counted in [`Self::truncated_lines`].
    pub shown_lines: u64,
    /// Lines the triage cap dropped before triage saw them. Reported separately: they
    /// are not a decision anyone made, so they belong in neither side of the ratio.
    pub truncated_lines: u64,
    /// Results whose output was withheld because the triage failed
    /// ([`WireState::TriageFailed`]).
    pub withheld: u64,
}

impl Retention {
    /// The retention of a whole log, in one pass.
    pub fn of(log: &[LogEntry]) -> Self {
        RetentionFold::default().advance(log)
    }

    /// Kept as a fraction of shown, or `None` before the first triaged result —
    /// which is *unknown*, not zero, and renders as absent rather than as 0%.
    pub fn ratio(&self) -> Option<f64> {
        (self.shown_lines > 0).then_some(self.kept_lines as f64 / self.shown_lines as f64)
    }

    /// Count one result under the wire it was decided with.
    fn count(&mut self, raw: &RawResult, wire: &WireState) {
        match wire {
            WireState::Triaged(verdict) => {
                let d = selection(&raw.content, &verdict.keep);
                self.kept_lines += d
                    .ranges
                    .iter()
                    .map(|&(s, e)| (e + 1 - s) as u64)
                    .sum::<u64>();
                self.shown_lines += d.shown.len() as u64;
                self.truncated_lines += d.dropped as u64;
            }
            WireState::TriageFailed { .. } => self.withheld += 1,
            // Awaiting triage (the captured result's own state until its verdict
            // lands), bypassed (the known-shape rule, docs/triage.md — never
            // shown to triage) and elided results are not verdicts about line-level
            // relevance, so none of them counts.
            WireState::Pending | WireState::Raw | WireState::Elided | WireState::Interrupted(_) => {
            }
        }
    }
}

/// Incremental [`Retention`] over a growing log: the totals so far, a cursor into the
/// log, and the state that resolves verdicts and rolled-back spans as the projection
/// does (docs/log-and-projection.md). `RetentionFold::default()` is the fold of an
/// empty log.
#[derive(Debug, Default)]
pub struct RetentionFold {
    totals: Retention,
    /// Entries before this index are folded into `totals`.
    cursor: usize,
    awaiting: AwaitingVerdicts,
    /// The seqs [`Payload::Resumed`] entries rolled back, over `log[..cursor]`.
    skipped: HashSet<Seq>,
}

impl RetentionFold {
    /// Fold the entries of `log` appended since the previous call and return the totals.
    /// `log` is the whole log, from its first entry: a verdict is counted against the
    /// bytes at its result's own address, which the verdict does not contain. The result
    /// is the same as [`Retention::of`] over `log`, however the log was split across calls.
    pub fn advance(&mut self, log: &[LogEntry]) -> Retention {
        let fresh = log.get(self.cursor..);
        let rolled_back = fresh.is_none_or(|fresh| {
            fresh
                .iter()
                .any(|entry| matches!(entry.payload, Payload::Resumed(_)))
        });
        if rolled_back {
            *self = Self {
                skipped: skipped_seqs(log),
                ..Self::default()
            };
        }
        for entry in &log[self.cursor..] {
            self.take(entry, log);
        }
        self.cursor = log.len();
        self.totals
    }

    fn take(&mut self, entry: &LogEntry, log: &[LogEntry]) {
        let decided = self.awaiting.observe(entry);
        match &entry.payload {
            Payload::ToolResult { raw, wire, .. } if !self.skipped.contains(&entry.seq) => {
                self.totals.count(raw, wire);
            }
            Payload::ResultVerdict { wire, .. } => {
                if let Some(seq) = decided.filter(|seq| !self.skipped.contains(seq))
                    && let Some(raw) = captured_at(log, seq)
                {
                    self.totals.count(raw, wire);
                }
            }
            _ => {}
        }
    }
}

/// The bytes of the tool result at `seq` — where a `seq` is the result's own address in
/// the log (docs/README.md).
fn captured_at(log: &[LogEntry], seq: Seq) -> Option<&RawResult> {
    match &log.get(seq as usize)?.payload {
        Payload::ToolResult { raw, .. } => Some(raw),
        _ => None,
    }
}

#[cfg(test)]
mod test;
