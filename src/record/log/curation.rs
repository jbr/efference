//! Resolving captured results from their appended verdicts (docs/triage.md).

use std::collections::{HashMap, HashSet};

use super::{LogEntry, Payload, Seq, WireState};

/// Final verdicts for pending results. The first final verdict wins: a later
/// record cannot change a result already accepted into the cached prefix.
/// Verdicts never replace the state of results captured with a final state.
/// Lookup order cannot affect serialization (docs/log-and-projection.md).
pub fn result_verdicts(entries: &[LogEntry]) -> HashMap<Seq, &WireState> {
    let mut awaiting = AwaitingVerdicts::default();
    let mut verdicts = HashMap::new();
    for entry in entries {
        if let (Some(for_result), Payload::ResultVerdict { wire, .. }) =
            (awaiting.observe(entry), &entry.payload)
        {
            verdicts.insert(for_result, wire);
        }
    }
    verdicts
}

/// The results captured `Pending` that have no verdict applied yet, built up one entry at
/// a time in log order. It is the rule [`result_verdicts`] applies, held as state so a
/// fold that consumes the log in chunks resolves verdicts as the projection does
/// (docs/log-and-projection.md): a verdict applies to a result captured earlier in
/// the log, a verdict that is itself `Pending` applies to nothing, and the first final verdict
/// for a result wins.
#[derive(Debug, Default)]
pub struct AwaitingVerdicts(HashSet<Seq>);

impl AwaitingVerdicts {
    /// Take in the next log entry. Returns the result seq the entry applies to when it
    /// is the winning verdict for that result, and `None` for every other entry.
    pub fn observe(&mut self, entry: &LogEntry) -> Option<Seq> {
        match &entry.payload {
            Payload::ToolResult {
                wire: WireState::Pending,
                ..
            } => {
                self.0.insert(entry.seq);
                None
            }
            Payload::ResultVerdict { for_result, wire }
                if !matches!(wire, WireState::Pending) && self.0.remove(for_result) =>
            {
                Some(*for_result)
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod test;
