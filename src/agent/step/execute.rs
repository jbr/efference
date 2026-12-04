//! Running an approved call (docs/tools.md): the tool run, its process-monitor
//! bookkeeping, the result cap, and the interrupt's *after* juncture
//! (docs/control-channel.md). Reached from [`run_call`] once the permission cascade
//! has said yes.

use super::*;
use crate::record::log::Telemetry;
use crate::record::names::tools::BASH;

/// Run `call` and capture what it produced as a [`Decision`]. `config_write` marks the
/// call that writes the session's own config file, whose effect is decided after it
/// runs (docs/permissions.md).
pub(super) async fn run_approved<F: Frontend>(
    frontend: &mut F,
    shared: &Arc<Session>,
    toolbox: &Toolbox,
    turn: Turn,
    call: &ToolCall,
    config_write: bool,
    primer_go: Option<&tokio::sync::watch::Sender<bool>>,
) -> Result<Decision, Error> {
    // From here the call may touch the world, so the log says so before it
    // does (docs/log-and-projection.md): a call with this marker and no
    // result is the one a resumed session drops rather than reruns.
    shared.append(
        turn,
        Payload::Telemetry(Telemetry::call_started(call.id.clone())),
    )?;
    // Approved, so a result triage handles will follow short of an
    // interrupt — fire the primer over the execution window
    // (docs/transport.md).
    if let Some(go) = primer_go {
        let _ = go.send(true);
    };
    // The telemetry clock starts here, after the cascade: a call that
    // waited at a human gate did not *run* for that long (docs/tools.md).
    let started = std::time::Instant::now();
    let Acquired {
        result,
        handoff,
        process_handle,
        harness_error,
    } = acquire_result(frontend, shared, toolbox, call).await;
    let elapsed = started.elapsed();
    // A config write is the one call whose *effect* is decided after it runs
    // (docs/permissions.md): the file must always parse, so we re-read it here —
    // synchronously, before the result is logged — and either adopt the edit or
    // revert it. Reverting turns the result into an error carrying the parse
    // failure, so the author learns its edit didn't take *in the tool result it's
    // already reading*, rather than believing an approved write took effect and
    // thrashing against a wall it thinks it cleared.
    let result = if config_write {
        config_write_outcome(shared, result)
    } else {
        result
    };
    // Measured on the call's full output, after the config-write re-read: the
    // audit row describes the call, and the retention record describes what
    // the entry holds — an oversized result is captured as a preview of the
    // whole (docs/triage.md).
    let telemetry = Box::new(telemetry::observe(
        call,
        &result,
        elapsed,
        harness_error,
        process_handle,
    ));
    // The interrupt's *after* juncture (docs/control-channel.md). The
    // operator just discarded this output, so the cap applies here: the
    // withheld entry holds a hard error rather than megabytes nobody asked
    // for, exactly as it did before retention took over the captured path.
    if shared.take_interrupt() {
        let result = cap_tool_result(shared, call, result);
        let interruption = shared.interruption_after(elapsed, &result);
        return Ok(Decision::Withheld(withheld(call, result, interruption)));
    }
    Ok(Decision::Ran {
        result,
        telemetry,
        handoff,
        reply: None,
    })
}

/// What acquiring a call's result left beside the result itself.
struct Acquired {
    result: RawResult,
    /// The operator's note from a foreground→background handoff, delivered as a user
    /// turn after the step's results (docs/process-monitor.md).
    handoff: Option<String>,
    /// The `p#<n>` the process monitor minted for this call, if it reached a
    /// spawn — recorded on the telemetry row so a reader can join the
    /// call to the process namespace (docs/process-monitor.md).
    process_handle: Option<String>,
    /// Set where the harness constructs the failure, so the
    /// outcome class can tell "the harness could not run this" from "the
    /// tool ran and declined" (`telemetry::observe`).
    harness_error: bool,
}

impl Acquired {
    /// A result with nothing beside it.
    fn of(result: RawResult) -> Self {
        Self {
            result,
            handoff: None,
            process_handle: None,
            harness_error: false,
        }
    }

    /// A failure the harness itself constructed.
    fn harness_failure(result: RawResult) -> Self {
        Self {
            harness_error: true,
            ..Self::of(result)
        }
    }
}

/// Acquire the result. A backgrounded bash spawn returns immediately — the child
/// runs on under the process monitor and its output surfaces at later triages
/// (docs/process-monitor.md); everything else runs to completion through the toolbox.
async fn acquire_result<F: Frontend>(
    frontend: &mut F,
    shared: &Arc<Session>,
    toolbox: &Toolbox,
    call: &ToolCall,
) -> Acquired {
    if bash::is_background_call(call) {
        spawn_background(shared, call)
    } else if let Some(r) = toolbox.read_resources(call).await {
        // Virtual resources (docs/context.md) resolve before filesystem tools.
        // The response is an ordinary `RawResult` on an ordinary `tool_result`, so triage, the log, and `project` never learn it was
        // served from anywhere unusual.
        Acquired::of(r)
    } else if let Some(r) = process_monitor_tool_result(shared, call).await {
        // A process-monitor/inbox read/act tool (docs/process-monitor.md) — resolves against
        // daemon state; `wait` yields on the inbox signal while the other tools return.
        Acquired::of(r)
    } else {
        run_foreground(frontend, shared, toolbox, call).await
    }
}

/// Spawn a backgrounded bash command. The spawning `tool_use` id rides along, so the
/// process and the transcript entry can each find the other (docs/process-monitor.md).
fn spawn_background(shared: &Arc<Session>, call: &ToolCall) -> Acquired {
    let Some(command) = background_command(call) else {
        return Acquired::harness_failure(RawResult::error("background bash requires a `command`"));
    };
    match shared.spawn_background(command, Some(call.id.0.clone())) {
        Ok(handle) => {
            // The async pattern is stated here, where the shape gets
            // chosen — the watch_process result says it too, but that
            // is read only after a compressed start→watch→kill turn
            // has already been attempted, and a short process can exit
            // before the turn composing follow-up calls reaches it
            // (docs/process-monitor.md).
            let content = format!(
                "backgrounded as {handle}. its recent output will surface in \
                         your inbox at each step, and you'll get a notification when \
                         it exits. to react to specific output, register a \
                         watch_process and end your turn — the match arrives in your \
                         inbox, and a short process can exit before further calls \
                         composed this turn reach it."
            );
            Acquired {
                process_handle: Some(handle),
                ..Acquired::of(RawResult::text(content))
            }
        }
        Err(e) => Acquired::harness_failure(RawResult::error(format!("failed to background: {e}"))),
    }
}

/// Run a call through the toolbox, joining a foreground bash command to the process
/// namespace for as long as it runs.
async fn run_foreground<F: Frontend>(
    frontend: &mut F,
    shared: &Arc<Session>,
    toolbox: &Toolbox,
    call: &ToolCall,
) -> Acquired {
    if call.name == BASH {
        // A detach request that never found a running tool must not label this
        // fresh command's (potential) handoff — drop any stale note first.
        shared.take_detach_note();
    }
    // A foreground bash command joins the process namespace the moment it
    // spawns (docs/process-monitor.md): the spawn hook mints its id, and the
    // chunk sink feeds the process monitor's capture alongside the live stream —
    // which is what lets `GET /processes/:id/output` seed a cold-opened
    // client mid-run, and what makes the handoff below a property flip
    // rather than a re-registration.
    let fg = ForegroundEntry::new(shared);
    let command = call
        .input
        .get("command")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let spawning_call = call.id.0.clone();
    // Tool output streams to the control stream's `output` class chunk-by-chunk as it
    // runs (bash; the MCP tools resolve whole), tagged by call id. `interrupted()`
    // resolves on a `POST /loop/interrupt` — the tool's kill trigger (kills the
    // process group).
    let outcome = toolbox
        .run(
            call,
            frontend.interrupted(),
            |cmd| {
                let (child, id) =
                    shared.begin_foreground(cmd, command.clone(), Some(spawning_call.clone()))?;
                fg.hold(id);
                Ok(child)
            },
            |chunk| {
                if let Some(id) = fg.id() {
                    shared.push_process_chunk(id, chunk);
                }
                shared.publish_delta(StreamDelta::ToolOutput {
                    call_id: call.id.0.clone(),
                    chunk: String::from_utf8_lossy(chunk).into_owned(),
                });
            },
            // A connected server's async speech (docs/inbox.md):
            // the same enqueue every other notification source
            // uses, superseding on the server's slot.
            |notification| {
                shared.notify(notification);
            },
        )
        .await;
    match outcome {
        bash::Outcome::Done(result) => {
            // The paired `tool_result` is the canonical output now; the
            // registry entry has done its job. Its handle stays on the
            // telemetry row, which is where a foreground process's
            // ordinal survives the removal (docs/process-monitor.md).
            let mut process_handle = None;
            if let Some(id) = fg.release() {
                process_handle = Some(process_monitor::handle(id));
                // The tool's owned wait removed the host registry record before
                // returning `Done`; this only drops the monitor entry and its
                // non-owning kill handle.
                shared.conclude_foreground(id);
            }
            Acquired {
                process_handle,
                ..Acquired::of(result)
            }
        }
        // The foreground→background handoff (docs/process-monitor.md): the operator
        // detached the running command, so flip its registry entry to
        // background — the capture already spans the whole run — and pair the
        // `tool_use` with a handoff result (`is_error: false`; unlike Ctrl-C, the
        // command wasn't lost, it moved).
        bash::Outcome::Detached(detached) => {
            let id = fg
                .release()
                .expect("a detach only reaches a spawned (registered) command");
            let auto_after = detached.auto_after;
            let handle = shared.adopt_background(*detached, id);
            let handoff = shared.take_detach_note();
            Acquired {
                handoff,
                process_handle: Some(handle.clone()),
                ..Acquired::of(RawResult::text(detach_message(auto_after, &handle)))
            }
        }
    }
}

/// A foreground command's process-monitor entry, killed and removed unless the call
/// concludes or adopts it (docs/process-monitor.md).
///
/// Dropping this with the entry still held kills the command's process group and
/// removes the entry. That is what ends the command when the loop's future is dropped
/// mid-call: ending a session cancels the loop, and a future dropped mid-flight never
/// runs the `Done` or `Detached` arm of [`run_foreground`]. A running entry left in the
/// registry would keep teardown's `reap_all_bg` waiting for a reap that no drain task is
/// there to report. The `Mutex` (not a `Cell`) keeps the loop future `Send`.
struct ForegroundEntry<'a> {
    shared: &'a Session,
    id: std::sync::Mutex<Option<u64>>,
}

impl<'a> ForegroundEntry<'a> {
    fn new(shared: &'a Session) -> Self {
        Self {
            shared,
            id: std::sync::Mutex::new(None),
        }
    }

    /// Hold the id the spawn hook minted.
    fn hold(&self, id: u64) {
        *self.id.lock().unwrap() = Some(id);
    }

    /// The held id, once the command has spawned.
    fn id(&self) -> Option<u64> {
        *self.id.lock().unwrap()
    }

    /// Stop managing the entry, for a call that concludes or adopts it itself.
    fn release(&self) -> Option<u64> {
        self.id.lock().unwrap().take()
    }
}

impl Drop for ForegroundEntry<'_> {
    fn drop(&mut self) {
        let id = self
            .id
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some(id) = id {
            self.shared.kill_process(id);
            // Dropping the owned child (when the tool future is dropped) kills
            // and reaps the group; this only removes the monitor entry.
            self.shared.conclude_foreground(id);
        }
    }
}

/// What a handoff tells the agent. The two detaches read differently to it. An operator
/// detach is something that happened *to* the call; an auto-detach is the deadline the
/// call itself ran past, and is the one moment `background_after` is worth knowing about
/// (docs/process-monitor.md).
fn detach_message(auto_after: Option<std::time::Duration>, handle: &str) -> String {
    match auto_after {
        Some(after) => format!(
            "this command was still running after {}s, so it moved to \
                     the background on its own as {handle}. nothing was killed \
                     and no output was lost. if you expected it to run this \
                     long, pass `background_after` (seconds) on calls like it, \
                     or `background: true` to skip blocking altogether; if you \
                     expected it to finish, read_process {handle} to see what \
                     it is doing. note that starting a process with a shell \
                     `&` inside the command keeps this call's output open, so \
                     the call cannot return on its own.",
            after.as_secs()
        ),
        None => format!(
            "the user moved this command to the background as {handle}. \
                     it is still running: its recent output will surface in your \
                     inbox at each step, you'll get a notification when it exits, \
                     and you can read_process/kill_process it like any background \
                     process."
        ),
    }
}
