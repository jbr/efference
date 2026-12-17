//! A resumed session's pending batch (docs/resumption.md): the calls of the last
//! completion that never started go through the permission cascade now, and the results
//! captured before the restart join them at the triage. Nothing that ran is run again.

use super::*;
use crate::curation::spotter::Read;
use crate::record::recovery::{CallState, Completion};

/// Run what `pending` left undone and return the batch in call order. A call that never
/// started runs as it would have in the first place, filed under the completion's turn:
/// the deterministic rungs judge it against current policy, a `Spot` the log already
/// holds for it is used in place of a spotter request, and an `ask` among them is
/// numbered against all of the completion's calls. A captured result keeps the entry it
/// was logged at and only waits for the verdict.
pub(super) async fn run_pending_batch<F: Frontend, S: Spotter>(
    frontend: &mut F,
    shared: &Arc<Session>,
    spotter: &S,
    toolbox: &Toolbox,
    pending: &Completion,
) -> Result<Batch, Error> {
    let all: Vec<ToolCall> = pending.calls.iter().map(|(call, _)| call.clone()).collect();
    let never: Vec<BatchCall<'_>> = pending
        .calls
        .iter()
        .enumerate()
        .filter(|(_, (_, state))| *state == CallState::NeverStarted)
        .enumerate()
        .map(|(position, (index, (call, _)))| BatchCall {
            call,
            ask_at: AskPosition::of_call(&all, index),
            restored: Restored {
                spot: shared.latest_spot(&call.id).map(|spot| Read {
                    stance: spot.stance,
                    reason: spot.reason,
                }),
                // Calls run in call order, so the first that never started is where the
                // loop was when the host stopped.
                stopped_at: position == 0,
            },
        })
        .collect();
    let Batch {
        steps: ran,
        abort_turn,
        redirect,
        primer,
        tools_end,
    } = run_batch(
        frontend,
        shared,
        spotter,
        toolbox,
        pending.turn,
        &never,
        None,
    )
    .await?;
    let mut ran = ran.into_iter();
    let mut steps = Vec::new();
    for (call, state) in &pending.calls {
        match state {
            CallState::Decided | CallState::Started => {}
            CallState::NeverStarted => steps.extend(ran.next()),
            CallState::Captured { result_seq } => {
                let Some(Payload::ToolResult { raw, .. }) =
                    shared.entry_at(*result_seq).map(|entry| entry.payload)
                else {
                    log::error!("the result captured at seq {result_seq} is not in the log");
                    return Err(Box::new(std::io::Error::other(
                        "a result captured before the restart is missing from the log",
                    )));
                };
                steps.push(Step::Ran {
                    call: call.clone(),
                    result_seq: *result_seq,
                    result: Box::new(raw),
                    handoff: None,
                });
            }
        }
    }
    Ok(Batch {
        steps,
        abort_turn,
        redirect,
        primer,
        tools_end,
    })
}
