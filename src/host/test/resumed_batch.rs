//! A resumed session's pending batch against a real turn loop and a scripted upstream
//! (docs/resumption.md): the loop enters the batch as soon as the session starts, a
//! question or a gate is open again at once and unannounced, and anything else waits at
//! the resume hold for a person.

use super::capture::verdict;
use super::runtime::{boot, started, workdir};
use super::*;
use crate::curation::spotter::StaticSpotter;
use crate::host::runtime::{SessionBoot, SessionRuntime};
use crate::inference::testing::upstream::{Canned, ScriptedUpstream, end_turn};
use crate::record::log::{
    AssistantOutput, CallId, MomentKind, RawResult, Resumed, Spot, Stance, Telemetry, WireState,
};
use crate::session::submitted::SubmittedTurn;
use tempfile::TempDir;
use trillium_tokio::Swansong;

mod ask;
mod gate;
mod hold;

/// The phase a session waits in at the resume hold.
const HELD: LoopPhase = LoopPhase::Blocked {
    reason: BlockedReason::ResumeHeld,
};

fn call(id: &str, command: &str) -> ToolCall {
    ToolCall::new(
        crate::record::names::tools::BASH,
        id,
        serde_json::json!({ "command": command }),
    )
}

fn question(id: &str, text: &str) -> ToolCall {
    ToolCall::new(
        crate::record::names::tools::ASK,
        id,
        serde_json::json!({ "question": text }),
    )
}

/// A log stopped mid-batch: an earlier call that ran and was answered, so the log has
/// the `CallStarted` markers a current host writes; then a completion calling `calls`,
/// their outcomes in `extra`, and the `Resumed` entry naming `pending`.
fn stopped_log(calls: Vec<ToolCall>, pending: &[&str], extra: impl FnOnce(&mut Log)) -> Log {
    stopped_log_at(calls, pending, None, extra)
}

/// [`stopped_log`] whose `Resumed` entry records `stopped_at`.
fn stopped_log_at(
    calls: Vec<ToolCall>,
    pending: &[&str],
    stopped_at: Option<crate::record::log::StoppedAt>,
    extra: impl FnOnce(&mut Log),
) -> Log {
    let mut log = Log::in_memory();
    log.append(1, user("go")).unwrap();
    log.append(
        1,
        Payload::assistant(AssistantOutput::from_legacy_messages(
            vec![],
            vec![],
            vec![call("c0", "printf zero")],
        )),
    )
    .unwrap();
    log.append(1, Payload::Telemetry(Telemetry::call_started("c0")))
        .unwrap();
    log.append(
        1,
        Payload::tool_result("c0", RawResult::text("zero"), WireState::Raw),
    )
    .unwrap();
    log.append(
        2,
        Payload::assistant(AssistantOutput::from_legacy_messages(vec![], vec![], calls)),
    )
    .unwrap();
    extra(&mut log);
    log.append(
        2,
        Payload::Resumed(
            Resumed::new(60_000)
                .with_pending_calls(pending.iter().map(|id| CallId((*id).into())).collect())
                .with_stopped_at(stopped_at),
        ),
    )
    .unwrap();
    log
}

/// A call that ran before the stop and left `output` waiting for its verdict.
fn captured(log: &mut Log, id: &str, output: &str) -> u64 {
    log.append(2, Payload::Telemetry(Telemetry::call_started(id)))
        .unwrap();
    log.append(
        2,
        Payload::tool_result(id, RawResult::text(output), WireState::Pending),
    )
    .unwrap()
}

/// A call held at the gate when the host stopped, with the spotter's recorded read.
fn gated(log: &mut Log, id: &str) {
    log.append(
        2,
        Payload::Spot(Spot::new(id, Stance::Gate, "out of scope")),
    )
    .unwrap();
}

/// The answer a question had before the stop.
fn answered(log: &mut Log, id: &str, answer: &str) {
    log.append(
        2,
        Payload::tool_result(id, RawResult::text(answer), WireState::Raw),
    )
    .unwrap();
}

/// A resumed session over `log` whose spotter gates every call it is asked about with a
/// reason of its own, pointed at `upstream`, its boot changed by `adjust`, in a working
/// directory of its own that goes when the returned guard drops. Returned as soon as the
/// runtime starts: a loop over a pending batch enters it rather than going idle, so each
/// test waits for the point it stops at.
fn launch(
    upstream: &ScriptedUpstream,
    log: Log,
    adjust: impl FnOnce(&mut SessionBoot<StaticSpotter>),
) -> (Swansong, SessionRuntime, TempDir) {
    let (cwd, dir) = workdir("resumed");
    let mut boot = boot(&cwd);
    boot.client = Client::new(
        upstream.endpoint(crate::record::log::Provider::Anthropic, "/v1/messages"),
        "m",
        "sys",
    );
    boot.spotter = StaticSpotter {
        stance: Stance::Gate,
        reason: "asked again".into(),
    };
    boot.log = log;
    adjust(&mut boot);
    let host = Swansong::new();
    let runtime = SessionRuntime::start(boot, &host);
    // A moment the session announces goes to a stand-in for the push services.
    runtime
        .session()
        .set_push_transport(Arc::new(|_message| Box::pin(async { Vec::new() })));
    (host, runtime, dir)
}

/// A resumed session over `log` with no pending batch, returned once its loop has gone
/// idle (`durable_inbox.rs`).
pub(super) async fn start(
    upstream: &ScriptedUpstream,
    log: Log,
) -> (Swansong, SessionRuntime, TempDir) {
    let (cwd, dir) = workdir("resumed");
    let mut boot = boot(&cwd);
    boot.client = Client::new(
        upstream.endpoint(crate::record::log::Provider::Anthropic, "/v1/messages"),
        "m",
        "sys",
    );
    boot.log = log;
    let host = Swansong::new();
    let runtime = started(boot, &host).await;
    (host, runtime, dir)
}

/// Wait until the loop has run the batch to the end of its trajectory and sent `requests`
/// model requests.
async fn finished(session: &Session, upstream: &ScriptedUpstream, requests: usize) {
    session
        .wait_until_with(upstream, "the trajectory finishes", || {
            upstream.count() >= requests && session.loop_phase() == LoopPhase::Idle
        })
        .await;
}

fn results_of(log: &[LogEntry], id: &str) -> Vec<LogEntry> {
    log.iter()
        .filter(|e| matches!(&e.payload, Payload::ToolResult { call_id, .. } if call_id.0 == id))
        .cloned()
        .collect()
}

fn started_calls(log: &[LogEntry], id: &str) -> usize {
    log.iter()
        .filter(|e| matches!(&e.payload, Payload::Telemetry(Telemetry::CallStarted { call_id }) if call_id.0 == id))
        .count()
}

fn spots_of(log: &[LogEntry], id: &str) -> usize {
    log.iter()
        .filter(|e| matches!(&e.payload, Payload::Spot(spot) if spot.call_id.0 == id))
        .count()
}

/// The push moments of `kind` the log records: one per announcement, to the operator or
/// to a supervisor (docs/web-push.md).
fn moments(log: &[LogEntry], kind: MomentKind) -> std::collections::BTreeSet<u64> {
    log.iter()
        .filter_map(|e| match &e.payload {
            Payload::Telemetry(Telemetry::Push(record)) if record.kind == kind => {
                Some(record.moment)
            }
            _ => None,
        })
        .collect()
}

fn verdicts(log: &[LogEntry]) -> usize {
    log.iter()
        .filter(|e| matches!(e.payload, Payload::ResultVerdict { .. }))
        .count()
}

/// The seq of the last entry `matches` accepts.
fn last_seq(log: &[LogEntry], matches: impl Fn(&LogEntry) -> bool) -> Option<u64> {
    log.iter().rev().find(|e| matches(e)).map(|e| e.seq)
}

/// Whether `entry` is a `User` entry saying `text`.
fn says(entry: &LogEntry, text: &str) -> bool {
    matches!(&entry.payload, Payload::User(blocks) if format!("{blocks:?}").contains(text))
}
