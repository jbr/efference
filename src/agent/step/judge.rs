//! The permission cascade for one call (docs/permissions.md): the fast path, the
//! spotter, and the human gate.

use super::*;
use crate::curation::spotter::{Circumstances, Read, Spotting};
use crate::record::names::tools::BASH;
use crate::session::needs_login::LoginWait;

/// The permission cascade for one call (docs/permissions.md). `bound` is the leaf
/// action an allowing `agents__decide` authorizes, when the call is one: a granted
/// `agents__decide` clears blind, and otherwise the leaf, not the handle, is what the
/// fast-path, the spotter, and the human gate judge. Returns the decision; the caller
/// commits any `ConfigEdit` it carries.
///
/// `restored` is what the log records for a call of a resumed session's pending batch
/// (docs/resumption.md): the deterministic rungs judge it against current policy as any
/// call, and the spotter's recorded read is used in place of a second spotter request.
// One production caller, `run_call`, which passes the loop's collaborators and the call's
// inputs as separate borrows, each once.
#[allow(clippy::too_many_arguments)]
pub(in crate::agent) async fn judge<F: Frontend, S: Spotter>(
    frontend: &mut F,
    shared: &Arc<Session>,
    spotter: &S,
    toolbox: &Toolbox,
    turn: Turn,
    call: &ToolCall,
    bound: Option<&crate::protocol::agents::BoundAction>,
    restored: &Restored,
) -> Result<Approval, Error> {
    // Classify against the *effective* policy — base role plus the fold of every
    // grant so far: a prior amendment can promote this very call into the
    // fast-path, and the spotter sees the same scope.
    let role = shared.effective_config();
    // A granted `agents__decide` clears blind (docs/permissions.md): the doc
    // states that as trust in the coordinator, so the child's leaf is not
    // re-litigated on this path.
    if bound.is_some() && policy::tool_granted(&role, &call.name) {
        return Ok(Approval::Approve);
    }
    // A successor archiving its own predecessor is the hand-off's completion
    // (docs/permissions.md): the host wrote the link at `hand_off`, so the call clears on
    // the fast path, before the spotter or the human is asked. A denial or an escalation
    // at a child's gate authorizes nothing, and a supervisor archiving a session it
    // supervises is ending work it oversees; both clear the same way.
    if bound.is_none()
        && (toolbox.completes_hand_off(call)
            || toolbox.authorizes_nothing(call)
            || archives_supervisee(shared, call))
    {
        return Ok(Approval::Approve);
    }
    // The judged call: the child's leaf when bound, else the parent's own call.
    // The id stays the parent's, so the `Spot` audit entry and the gate correlate
    // to the call actually held. The leaf's own directories classify it; the parent's are used otherwise.
    let leaf;
    let (judged, dirs): (&ToolCall, policy::Directories) = match bound {
        Some(bound) => {
            leaf = ToolCall::new(bound.name.clone(), call.id.clone(), bound.input.clone());
            (&leaf, bound.directories())
        }
        None => (call, shared.directories()),
    };
    match policy::classify(&dirs, &role, judged) {
        Verdict::Clear => Ok(Approval::Approve),
        // A `[commands]` deny (docs/permissions.md): the operator already wrote the answer
        // for this prefix, so the spotter is not asked — the move goes straight to whoever
        // gates. Autonomous has no synchronous human, so it takes the same redirect a
        // spotter `Gate` takes there, carrying the reason the config gave it.
        Verdict::Deny => {
            // No grant is offered: the operator's deny is the answer, which an offer
            // would reverse (docs/permissions.md).
            if shared.autonomous() {
                Ok(shared.review_redirect(&call.id, denied_gate_message(shared.config_path())))
            } else {
                Ok(frontend
                    .approve(
                        call,
                        GateOptions::default()
                            .with_bound(bound)
                            .reopened(restored.stopped_at),
                    )
                    .await)
            }
        }
        // HumanOnly (docs/permissions.md): the human takes the spotter's role
        // *entirely* — skip the spotter (pay no tokens, log no `Spot`) and gate
        // straight to the human, who both decides this call and grows the allowlist by
        // committing the grant the gate offers.
        Verdict::Gate if shared.review_level() == ReviewLevel::HumanOnly => {
            let grant = gate_grant(shared, &role, call, bound);
            Ok(frontend
                .approve(
                    call,
                    GateOptions::default()
                        .with_bound(bound)
                        .with_grant(grant)
                        .reopened(restored.stopped_at),
                )
                .await)
        }
        Verdict::Gate => {
            // A call judged before a restart keeps that judgement (docs/resumption.md): its
            // recorded read, with no second spotter request and no second `Spot`. A gate
            // held on that read is the one that was open at the stop; one held after a new
            // spotter request was never opened.
            let (Read { stance, reason }, reopened) = match &restored.spot {
                Some(read) => (read.clone(), restored.stopped_at),
                None => {
                    let Some(read) =
                        ask_spotter(shared, spotter, toolbox, turn, call, &role, judged, bound)
                            .await?
                    else {
                        // An interrupt ended a wait before the request: this call does not
                        // run, and the latch stays set for the junctures that end the turn.
                        return Ok(Approval::Abort);
                    };
                    (read, false)
                }
            };
            match stance {
                // Clear (and its promotion refinement) auto-approve the move, no human.
                Stance::Clear | Stance::ClearAlways => Ok(Approval::Approve),
                // The autonomous flip (docs/permissions.md): with no synchronous human,
                // don't block on an absent gate — redirect the model to its config file,
                // the one policy interface it has. (The config write itself still gates
                // for the orchestrator-above.) Supervised: route to the human gate.
                Stance::Watch | Stance::Gate => {
                    if shared.autonomous() {
                        // A structured call whose missing grants the fast path can name
                        // gets the diagnosis, not just the verdict (docs/permissions.md).
                        Ok(shared.review_redirect(
                            &call.id,
                            match policy::missing_grants(&dirs, &role, judged) {
                                Some(missing) => {
                                    missing_grant_message(shared.config_path(), &reason, &missing)
                                }
                                None => autonomous_gate_message(shared.config_path(), &reason),
                            },
                        ))
                    } else {
                        // Asked after the `Spot` and its vote are recorded, so the probe
                        // this very call carried is evidence for the grant it offers.
                        let grant = gate_grant(shared, &role, call, bound);
                        Ok(frontend
                            .approve(
                                call,
                                GateOptions::default()
                                    .with_bound(bound)
                                    .with_grant(grant)
                                    .reopened(reopened),
                            )
                            .await)
                    }
                }
            }
        }
    }
}

/// Ask the spotter about `judged` and record its answer (the `Spot` entry, the probe's
/// vote), returning the read the move is decided on. A resumed session's spotter request
/// waits at the resume hold first (docs/resumption.md). `None` when the operator's
/// interrupt ended that wait or the wait for a login.
// One caller, `judge`, which holds each input as a separate borrow.
#[allow(clippy::too_many_arguments)]
async fn ask_spotter<S: Spotter>(
    shared: &Session,
    spotter: &S,
    toolbox: &Toolbox,
    turn: Turn,
    call: &ToolCall,
    role: &crate::config::Config,
    judged: &ToolCall,
    bound: Option<&crate::protocol::agents::BoundAction>,
) -> std::io::Result<Option<Read>> {
    if shared.await_resume_release().await == HoldWait::Interrupted {
        return Ok(None);
    }
    let probe = promotion_probe(shared, role, judged, bound);
    let Some(spotting) = spot_after_login(
        shared,
        spotter,
        toolbox,
        role,
        judged,
        bound,
        probe.as_deref(),
    )
    .await
    else {
        return Ok(None);
    };
    record_spot(shared, turn, call, role, spotting, probe.as_deref()).map(Some)
}

/// Whether `call` is an `agents__archive` of a session this one supervises, by the
/// host's supervisor pointer (docs/permissions.md). Any other target, including a
/// session this one created whose supervisor the operator moved elsewhere, goes through
/// the ladder.
fn archives_supervisee(shared: &Session, call: &ToolCall) -> bool {
    crate::protocol::agents::archive_target(call).is_some_and(|target| shared.supervises(target))
}

/// Prefix-promotion probe (docs/permissions.md): on a bash move, observe
/// its recurrence and pick the shortest prefix worth asking the spotter to
/// vouch for *for all arguments*. The spotter answers via the stance
/// (`clear_always`), so the probe rides the one spot call. A bound leaf's
/// command belongs to the child's own ledger, so no probe rides an approval.
fn promotion_probe(
    shared: &Session,
    role: &crate::config::Config,
    judged: &ToolCall,
    bound: Option<&crate::protocol::agents::BoundAction>,
) -> Option<String> {
    if bound.is_none() && judged.name == BASH {
        judged
            .input
            .get("command")
            .and_then(Value::as_str)
            .and_then(|command| policy::bash_tokens(&shared.directories(), role, command))
            .and_then(|tokens| shared.observe_and_pick_probe(role, &tokens))
    } else {
        None
    }
}

/// Ask the spotter about `judged` ([`consult_spotter`]), waiting for a login while the
/// rung's connection needs one (docs/transport.md): a verdict that failed closed because
/// nothing could be sent is not the rung's answer, so the loop waits in the phase
/// `blocked` and asks again once the login clears. `None` when the operator's interrupt
/// ended the wait.
async fn spot_after_login<S: Spotter>(
    shared: &Session,
    spotter: &S,
    toolbox: &Toolbox,
    role: &crate::config::Config,
    judged: &ToolCall,
    bound: Option<&crate::protocol::agents::BoundAction>,
    probe: Option<&str>,
) -> Option<Spotting> {
    loop {
        let spotting = consult_spotter(shared, spotter, toolbox, role, judged, bound, probe).await;
        let Some(auth) = spotter
            .auth_value()
            .filter(|auth| spotting.origin == Origin::Fallback && auth.needs_login().is_some())
        else {
            return Some(spotting);
        };
        // The usage of the discarded verdict's requests, sent before the state was entered.
        if let Some(usage) = spotting.usage {
            shared.record_request(RequestOrigin::Spot, usage);
        }
        match shared.await_login(auth, LoopPhase::Executing).await {
            LoginWait::LoggedIn => {}
            LoginWait::Interrupted => return None,
        }
    }
}

/// Ask the spotter about `judged`, with the context its rung weighs.
async fn consult_spotter<S: Spotter>(
    shared: &Session,
    spotter: &S,
    toolbox: &Toolbox,
    role: &crate::config::Config,
    judged: &ToolCall,
    bound: Option<&crate::protocol::agents::BoundAction>,
    probe: Option<&str>,
) -> Spotting {
    // What the turn's whole `tools[]` knows about this tool — providers
    // plus the loop-owned family (docs/permissions.md). `None` for bash,
    // whose command text is its own description. Built from the leaf's name
    // when bound, so the spotter reads the child's tool.
    let brief = brief(toolbox, &judged.name);
    let chain: &[String] = bound.map_or(&[], |b| b.chain.as_slice());
    // Where this session sits among the host's sessions, read now: a supervised
    // session's status moves between calls (docs/permissions.md). The spotter is given it
    // only for a session-control move: no other move turns on it, and a supervisor's
    // messages are already labelled with its id among the utterances. A bound leaf is
    // judged with this session's place, the approver's, not the leaf holder's, and only
    // when the leaf is itself a session-control move.
    let supervision = if toolbox.is_session_control(&judged.name) {
        shared.supervision()
    } else {
        None
    };
    // What was said in this session: for a bound leaf, the approver's conversation, which
    // is where the approval was asked for (docs/permissions.md).
    let utterances = shared.utterances();
    let circumstances = Circumstances::default()
        .with_brief(brief)
        .with_chain(chain)
        .with_probe(probe)
        .with_supervision(supervision.as_ref())
        .with_utterances(Some(&utterances));
    spotter.assess(role, judged, &circumstances).await
}

/// Record what the spotter answered: its request's usage and the `Spot` entry, then the
/// vote the probe casts. Returns the read the move is decided on.
fn record_spot(
    shared: &Session,
    turn: Turn,
    call: &ToolCall,
    role: &crate::config::Config,
    spotting: Spotting,
    probe: Option<&str>,
) -> std::io::Result<Read> {
    // What actually answered, read off the response rather than the
    // configured id (docs/permissions.md). Taken before the usage moves
    // into the ledger; `None` when no request happened at all.
    let model = spotting.usage.as_ref().and_then(|u| u.model.clone());
    if let Some(u) = spotting.usage {
        shared.record_request(RequestOrigin::Spot, u);
    }
    let Read { stance, reason } = spotting.read;
    let origin = spotting.origin;
    shared.append(
        turn,
        Payload::Spot(Spot {
            call_id: call.id.clone(),
            stance,
            reason: reason.clone(),
            origin,
            model,
            probed_prefix: probe.map(str::to_string),
            axes: spotting.axes,
        }),
    )?;
    // The probe's answer *is* the stance: `clear_always` is the safe-vote for
    // the probed prefix, any other stance is not-safe (a fail-closed fallback
    // didn't judge, so it casts no vote). When the safe-votes cross the
    // consensus threshold, file a non-blocking `Proposed(Command)` — inert
    // until an orchestrator-above commits it. Nothing rides along: the proposal
    // can't clear anything until committed, and this very call is still decided
    // by the caller.
    if let Some(prefix) = probe
        && origin == Origin::Model
        && shared.record_probe_vote(prefix, stance == Stance::ClearAlways)
        && let Some(command) = policy::promotable_command(role, prefix)
    {
        shared.append(
            turn,
            Payload::ConfigEdit(
                ConfigEdit::new(EditState::Proposed, ConfigChange::Command { command }).with_note(
                    format!(
                        "spotter: `{prefix}` judged safe for all arguments — \
                         proposed for the allowlist"
                    ),
                ),
            ),
        )?;
    }
    Ok(Read { stance, reason })
}

/// The grant a gate on `call` offers (docs/permissions.md). A bound gate offers none:
/// what a supervisor's grant should cover is not settled, and the leaf's policy is the
/// child's, not this session's.
fn gate_grant(
    shared: &Session,
    role: &crate::config::Config,
    call: &ToolCall,
    bound: Option<&crate::protocol::agents::BoundAction>,
) -> Option<policy::GateGrant> {
    bound
        .is_none()
        .then(|| shared.gate_grant(role, call))
        .flatten()
}
