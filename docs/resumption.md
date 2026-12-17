# Session resumption

A persisted session can be reopened under its existing id, directory and sequence space.
A resumed session is the same session, not a successor: its `config.toml`, attachments,
title and log addresses carry over, and new entries continue the old `seq` and turn
numbering. Opening it sends no model request and runs no tool call or `[context]`
command until the operator acts; a session the host stopped in the middle of a batch is
back where it stopped, with a question or a gate open again (below).

## What a log must record

Resumption reads only the log ([log-and-projection.md](log-and-projection.md)):

- **The v1 header** on line 1 carries the session's id, cwd, model selections and
  generation parameters (`SessionMetadata`), never credentials. A log migrated from
  before the header has `metadata: null`.
- **The boot `Preamble`**, whose `identity` line and `body` the resumed session reuses
  byte for byte (the line is replaced only by a main-model switch, below) and whose
  `context` re-renders the triage prompt, so no context command reruns. A log
  without one can't be resumed.
- **Result capture.** A call's result is appended `Pending` as soon as the call returns,
  and its decision lands later as a `ResultVerdict`
  ([triage.md](triage.md), "Capture, then verdict").
- **Arrived notifications.** A notification without a slot is an `Ambient` entry from its
  arrival, carrying its must-wake flag, and each `Triage` records `shown_through`, the
  last arrival its rider showed. Together they say which notifications are still unshown
  ([inbox.md](inbox.md)).
- **`CallStarted`**, a non-projecting entry appended after the permission cascade clears
  a call and before the tool runs (never for `ask`). It records which calls may have
  touched the world: a call with it and no result is the one case that rolls back.

## The loader

`boot::resume` (`src/host/boot/resume.rs`) rebuilds a session from its directory, sharing
the boot steps a creation uses (`src/host/boot/{scaffold,env,model,parts}.rs`) and replacing
the ones that mint:

- **Inference** comes from the header metadata (spotter and triage from the latest
  preamble's `roles` when it records any, then any switch in the request), mapped field for field onto
  `SessionOptions`. With `metadata: null`, the main model comes from the `Preamble`, and
  the spotter and triage models from the host's defaults. The options it inferred are
  returned to the host, so a `hand_off` from a resumed session passes on the model it is
  running.
- **Config** is the session's own `config.toml`, the live policy, not the template.
- **Environment and scratch** are established fresh; neither is persisted.
- **MCP servers** are mounted from config, as at creation. The `tools[]` that results is
  compared with the last one the log recorded (`Telemetry::Tools`, recorded at boot): the
  resume proceeds on a difference, and the reopen notice the operator transcripts show
  names the tools added, removed or changed. The new array is then recorded, so the next
  resume compares with it; a
  resume with an equal array records nothing, and a log that never recorded one has
  nothing to compare with. The cache is cold on a resume with a difference, since the
  prefix moved.
- **The log** is opened with `Log::open` (writer lock, torn-tail repair), as the last
  fallible step. Everything before it reads without writing, so a resume that fails
  leaves the directory byte-identical, and rollback removes only the scratch directory
  this attempt made.
- **State**: the turn counter continues from the last entry's turn; the title is the
  last `Title`; `p#` handles are minted above the highest one the log mentions.

**Per-call classification** (`src/record/recovery.rs`, read by the loader and by the agent loop).
Each call of the log's last live completion is in one of four states:

- **Decided**: a `ToolResult` that is not `Pending`, or is `Pending` with a `ResultVerdict`.
- **Captured, undecided**: a `Pending` result with no verdict. Triage runs on the stored
  result; the call does not run again.
- **Never started**: no result and no `CallStarted` (a call held at an approval gate, or
  an `ask` with no reply). It goes through the permission cascade again, judged against
  current policy rather than the approval context the log recorded, and a recorded
  spotter read is used in place of a second spotter request (below).
- **Started, no result**: `CallStarted` and no result. The call may have touched the
  world and its outcome is unknown.

The marker alone separates the last two states: a resultless call with no `CallStarted`
entry never started, whatever else the log holds. A session that has not run a call yet
has no marker in its log, and an `ask` never has one, so both resume at the call. A log
written before the marker existed is read the same way. No released version wrote one; in
such a log a call that did run is judged again and waits at the resume hold for a person.

**The resume point.** A log ends cleanly when its last completion has no calls or every
call is decided; it resumes after its last entry. A completion with undecided calls and no
started call is a **pending batch**: the session resumes at it, with nothing rolled back,
and the `Resumed` entry records the calls still to come back in `pending_calls`. A
completion with any started call rolls back: the resume continues from just before that
completion's assistant entry, `resumes_after` is the seq of the last entry before it, and
the same check runs on the log up to there, walking back until it finds one of the first
two. Nothing in the skipped batch is kept, rerun or re-triaged, and the entries stay on
disk. A log with nothing before the unfinished completion can't be resumed. The skipped
completion was only ever in triage requests, so the main wire's cached prefix does not
change. Ownership is checked twice: `Host::adopt_with` refuses a second hosting of an id,
and `Log::open`'s file lock refuses a second writer, in-process included.

The loader appends one **`Resumed`** entry, recording what the restart changed and what
the loader set aside: how long the session sat, which background processes are no longer
monitored (handles with a `Spawned` event and no `Exited`, over the whole log, skipped
entries included), when the tools differ from the recorded ones (by name, as `added`,
`removed`, `changed`), when it resumed at a pending batch, the calls still to come back (`pending_calls`) and
where the batch stood (`stopped_at`, below), and, when entries were skipped, that the
session did not end cleanly and N entries after seq S were not restored. The entry
itself projects nothing to the wire: a restart alone does not imply the workspace
changed, so no reopen notice reaches the model, and nothing narrower takes its place.
Its contents reach the operator only — the TUI transcript, the control transcript and
the web client render them from the entry (`render_resumed`, and `ui/resumed.ts`, which
uses the same words).

**Where the batch stood.** `stopped_at` is derived from the log by
`recovery::stopped_at`, over the entries up to the point the resume continues from, and
written by the loader. It names the first call of the batch that never started, since
calls run in call order: `question` when it is an `ask`; `gate` when the latest `Spot`
entry for it has the stance `gate` or `watch`; `call` otherwise. `gate` and `call` carry
a label for the call in the form a held call's status line uses (the tool's name and its
command or arguments). When no call is left that never started, it is `results`, with the
count of captured results that have no verdict. A log that ends cleanly has none, and an
entry written before the field existed reads as having none.

The transcript line says "session resumed after 8m." and then one sentence for the stop
point: "Its question is open again.", "The held call is waiting for a decision again.",
"It stopped before running <call>; nothing runs until it is continued or sent a message."
or "It stopped with N results awaiting triage; nothing runs until it is continued or sent
a message." An entry with pending calls and no `stopped_at` reads "The session stopped with
N tool calls pending; nothing runs until the operator acts."

**Skipped entries.** `Resumed.resumes_after` is present only when entries were skipped;
projection (`project_semantic`, which both wire dialects, the triage and title asks and
`dev wire` encode from) drops every entry after it and before the `Resumed` entry, and a
`Summary` entry inside the range replaces nothing. A log may hold several `Resumed`
entries, each with its own range; a completion inside an earlier range is not the
"last completion" at the next resume, so resuming twice does not roll back twice. The
rest of what the log contains is read whole, so numbering stays monotonic: the turn
counter continues from the log's last entry, `p#` handles are minted above every
mention, the title is the latest `Title`, and grants, probes and triage retention fold
entries that happened whether or not they are on the wire. The TUI transcript, the
control transcript and the web client still list skipped entries, since they are on disk;
the rolled-back range reaches no wire message — the reopen notice, which names it, goes to
the operator transcripts only.

**A pending batch after a resume.** When a session resumed mid-batch, its completion's
`tool_use` blocks project with their results absent, exactly as at a live gate, until the
remaining results land. The loop enters the batch as the session starts (below); the
`Resumed` entry contributes nothing to the wire before, during or after it.

## Nothing runs before the operator's first action

A resumed session sends no model request of its own and runs no call until the operator
acts, whether the cache is believed warm or cold, and whether the resume was by hand or at
host start. The only thing that runs is the keepalive for a cache believed warm
([transport.md](transport.md)). A session whose log ends cleanly waits at idle: the idle
loop in `agent::run` waits on a user turn, an inbox wake or a continue. One whose log ends
at a pending batch enters the batch at once and waits inside it (below). A notification
that arrived without a slot is a log entry, so
the loader restores the unshown ones with the rest of the log (`inbox::unshown`,
[inbox.md](inbox.md)): nothing is dropped as stale, and the next triage offers them all,
whatever their age. The idle wake does not count them: it looks only at a notification
that arrived after the session was built (a seq at or past the log's length when the
session was constructed) and at the in-memory slot queue, which a resume starts empty. So
no idle triage runs over what was restored, no title ask follows it, and no status is sent to
a subscriber (a status is posted when a trajectory ends into idle, and none has run). A
notification arriving after the resume wakes the idle loop as it would any session, subject
to the cold hold, and the triage it starts offers the restored ones with it; a restored
must-wake notification is pinned at its first show as any is. What gets the agent going
again is an interaction: a turn, an empty turn, a continue. A slot notification was only
ever in memory and is lost, as are subscriptions, which are host state; keepalive waits on
clocks only a real request sets. The kickoff fires only on a log with no `User` entry,
which a resume reaches only if the host stopped between submitting the kickoff and
appending it.

**A pending batch is entered at once.** When the loop starts, it derives the pending batch
from the log (`recovery::pending_batch`), with no flag to drift, and enters it without
waiting for a wake (`src/agent/pending_batch.rs`). The batch's never-started calls go
through the permission cascade in call order under the completion's turn, the
captured-undecided results are rebuilt as steps from the log's masked bytes, and one
triage covers them all, as at the end of any batch. A call judged before the stop keeps
that judgement: the stance and reason of its `Spot` entry are used in place of the
spotter, so no second spotter request is sent and no second `Spot` is written. The deterministic rungs
before the spotter still classify it against current policy, and a gate's grant offer is
computed again. An `ask` is numbered against the completion's whole call list, so a
question keeps the number it had before the stop. The next pass then projects and
requests as usual.

**The resume hold.** A question or a gate is a wait on a person, so the loop reaches it at
once: a question that was unanswered is open again, and a call held at the gate is held
again. Anything else that would send a request or run a call waits for a person first, at
the resume hold (`src/session/resume_hold.rs`): a spotter request, an approved call's run,
the triage of what the batch captured, and the model request after the batch, which an
autonomous session reaches with no person involved when its permission review redirects a
call. While it waits, the loop is `blocked` with reason `resume_held`, a decision point.
The hold is one flag, set when the session is built over a log that ends at a pending
batch. A person's first action clears it for good: a turn (an answer included), a
continue, or a decision at the gate. An abort at the gate clears it too: the abort ends
the turn, and the results the batch captured before the stop are triaged then, as after a
live abort. `POST /loop/continue` is
accepted while the hold is set at any phase but a gate or a question, so a continue sent
before the loop first runs releases the hold and starts nothing more; a second continue
in that moment is the one the loop takes as it enters the batch. The hold also clears when
the trajectory that entered the batch ends, so it never stands over the idle loop. An
interrupt while the loop waits at the hold ends the turn: a call that has not run gets the
stand-in an interrupt before a call leaves, and captured results are withheld as an
interrupted triage withholds them, with no request sent.

Clients state the stop point from the session's latest `Resumed` entry. The status line
for the hold (`Block::ResumeHeld`, which carries `stopped_at`) reads "<id>: resumed,
stopped before running <call>; a continue or a message runs it" for a `call`, "<id>:
resumed with N results awaiting triage; a continue or a message goes on" for `results`,
and "<id>: resumed; nothing runs until it is continued or sent a message" otherwise. The
web client's turn-state readout reads "resumed · send to run <call>" for a `call` and
"resumed · send to continue" otherwise, and its overview card says "is waiting to
continue" ([web-client.md](web-client.md)).

A turn submitted while the batch is in progress waits in the queue and is delivered after
the batch's results, as any turn submitted mid-trajectory is; a `User` entry ahead of the
unanswered `tool_use` blocks would break the wire. While the batch is in progress the loop
is not idle, so an inbox wake runs no idle triage: the notification waits, and the
batch's triage or a later one offers it.

**No second announcement.** The question or gate the loop was at when the host stopped —
the first call of the batch that never started, since calls run in order — was announced
then. Opened again, it makes no push moment ([web-push.md](web-push.md)), and the status
watcher does not post it to subscribers (`Session::restored_by_resume`,
[tools.md](tools.md)), so a supervisor's idle triage is not woken over a condition nothing
in the session changed; the resume hold is not posted either. A gate counts as reopened
only when the loop reaches it without a new spotter request: a call the spotter had not
judged was not at its gate when the host stopped. A question or gate later in the batch
was never put, and is announced as any is. The `ask` and `gate` topics and the loop phase
show a reopened one as they show any other, so every client shows it.

## Archived and interrupted

Two non-projecting entries record the lifecycle. `Resumed` is appended on a reopen;
`Archived` is appended when a session is archived on purpose: `DELETE /sessions/:id`,
`PATCH {"state": "archived"}`, a child that ends with its creator, and an island's exit
(below). It is the last append of the archive, after the worktree outcome, under the
turn of the log's last entry. A host shutdown stops its sessions without appending it,
and so does a session whose loop ends on its own.

The later of the two is the session's lifecycle. A log whose last lifecycle entry is not
`Archived` (including one with neither) was open when its host stopped, and the dormant
listing marks its row `interrupted` (`src/host/inventory.rs`).

**An island's exit** (`src/host/island_exit.rs`). An island is a host whose life
is bound to the client that launched it by an owner watch ([operating.md](operating.md)).
When the owner goes, the island archives every session it hosts, starting or hosted,
then shuts down. Each session takes `Host::end`, the path `DELETE` takes: one mid-turn is
stopped as `DELETE` stops it, the managed worktree it works in is retired when it was the
tree's last occupant ([worktrees.md](worktrees.md)), and one that never had a turn is
discarded (below). A non-detached child is left to the
cascade its creator's end runs, so each session is archived once; a session that
arrives while the archive runs is taken in another round. The shutdown starts only when
every session has left the host's map, because `Host::end` archives only while the host
is running: a session it processed after the shutdown began would be stopped without
`Archived`, as a host shutdown stops it. The entry's `source` is `standalone exit`, so
the log distinguishes the standalone closing from an operator's archive, and a client whose
stream ended says "archived by standalone exit" ([tui.md](tui.md)); a child archived by
its creator's cascade has none, as any child ending with its creator does. A crash, a
signal, or `kill -9` takes none of this, and the island's sessions are left interrupted.

## Sessions that never had a turn

A log is *empty* when it holds no `User` and no `Assistant` entry: the preamble,
telemetry, the `Ambient` and `Triage` entries of an idle triage, `Worktree` and
`Archived` are the harness's own record, so a session with only those has lost nothing
the operator wrote or the agent did (`is_empty` in `src/record/log.rs`). Such a session is
discarded (`src/host/discard.rs`), not archived:

- **At archive.** Each archive path (`DELETE`, `PATCH {"state": "archived"}`, a child
  ending with its creator, an island's exit) removes the session directory and releases
  the id's row in the `session_ids` register ([session-title.md](session-title.md)), so
  the id can be minted again, and appends no `Archived`. The response says `"state": "discarded"`.
  Removal refuses anything that is not a real directory directly under the project's
  `.efference`; if it fails, the session is archived as usual. A host shutdown discards
  nothing.
- **Worktree.** The managed worktree the session works in is considered first
  ([worktrees.md](worktrees.md)): when this session was the tree's last occupant, a
  clean one is removed and the discard goes on, the response carrying
  `worktree: {"removed": true, ...}`. One that is kept or whose removal failed makes the
  session an ordinary archive.
- **Not at host start.** A host removes no log when it starts, so it cannot take the
  directory of a session another host is running. An empty session a crashed or stopped
  host left reads as interrupted: a host that is not an island reopens it at its next
  start like any interrupted session (below), and the archive that ends it discards it.
  A configured `first-turn` is submitted when such a session is reopened, since the log
  holds no `User` entry ([context.md](context.md), "The kickoff").

## The session as a resource

`PATCH /sessions/:id` with `{"state": "active"}` revives a session
([control-api.md](control-api.md); `src/routes/host_http/patch.rs` for the route,
`src/host/resume.rs` for the reopening). `state` is the
lifecycle, `active` or `archived`, separate from the `status` a listing reports for what
a live session is doing. `DELETE /sessions/:id` is the same transition as
`{"state": "archived"}`. The body carries `cwd`, since the path alone can't locate a
dormant session's directory, plus the inputs a revival needs (`env`, `reauth`),
and no option for effort or temperature: a resume reads them from the header. It may carry
a **model switch**, below. The header also holds
`detached`, which determines whether the resumed session ends with its creator when
the header's `created_by` names a session this host still runs; a creator that is
gone is dropped.

**Switching models.** The body may carry `connection` and `model` (the main model),
`spotter_connection` and `spotter_model`, and `triage`, in the shapes creation takes. A
role left out keeps its recorded selection; naming either field of a model's pair
replaces that selection as a whole. The selections resolve through the registry creation
uses (`InferenceRegistry::resolve_options`, then `prepare`), so a selection creation
would refuse refuses the resume with the same reason, and the directory is left as
found. `QUERY /sessions` runs that resolution on the same fields, so a client previews a
switch's issues before sending it; the preview takes the full selection, since it has
no session to read the unnamed ones from.

A client offering the switches reads what to prefill and what a main switch would cost
from the dormant session's own row (`GET /sessions/:id`, [control-api.md](control-api.md)).
Its `selections` are the recorded ones in the patch's shapes, read as the resume reads
them (`boot::recorded_selections`: the latest preamble's `inference` and `roles`, else
the header's), and its `context_tokens` is the prompt size of the last `turn` line in
the session's `usage.jsonl` (`last_turn_usage`), the number the `cold` topic reports for a
hosted session and the size of the uncached read a main switch begins with. The archived
listing contains neither, so a scan over every root reads no log whole and no usage
record.

**Where a client offers it.** The switch is a page reached from a session's details —
in the web client, the tab hover card and the overview card's menu — where it sits
beside archiving. A running session is archived and resumed on the chosen models in one
action. The same page opens from an archived row's menu, and there it only resumes,
reading that session's `GET /sessions/:id` first for the roles and the context size. A
resume incurs no cost by itself, so neither verb is gated on a cost warning: the page
states the first send's size once, and the composer's cold notice states it again in the
session, where the send is made ([web-client.md](web-client.md)).

When a switch changes what the session runs, the resume appends a `Preamble` that
repeats the frozen one with the new `roles` ([log-and-projection.md](log-and-projection.md)),
after the `Resumed` entry; a switch that names what is already recorded appends nothing.
The main model resolves from the latest preamble's `inference`, and the spotter and
triage from its `roles`, each else from the header, so a later resume without a switch
keeps the switched values. The projection is untouched.

*Spotter and triage.* The `system` text and the main cache are untouched. Switching
triage starts a new triage lineage: the triager is built at resume and holds no state
from the old one (the triage keepalive's last request and the primer are in-memory, set
by the first triage after the resume), so the first triage reads cold and the primer or
the keepalive take over from there. Moving between shared and separate triage needs
nothing more.

*Main model.* A switch keeps the session's id and log; a new identity is the hand-off's.
The appended `Preamble` carries the new model's identity line (`You are <model>.`) over
the old `body` byte for byte, so no `[context]` command reruns and no file is re-read,
and the next request's `system` differs from the last one's in that line alone. The
model must speak the wire dialect the log's assistant turns are recorded in; one that
does not is refused naming both dialects (`check_dialect`), and so is a log whose
prompt has no identity line to replace (written before the line existed). The session
starts cold: usage-record requests from before the switch cached the old model's
prefix, so they seed no cache-touch clock (the keepalive has nothing to ping) and the
`cold` topic reports the session cold from the moment of the resume
(`Session::mark_cache_lost`) until a request on the new prefix is made, which is a
person's action ([control-api.md](control-api.md); a compaction before it also ends the
belief). Effort is the header's, so a model that refuses the recorded effort refuses
the resume. A temperature recorded before the launch control was retired is the
header's too: a model that accepts it keeps it, and the resume does not rewrite the
header. A temperature recorded on the direct Anthropic connection is not refused — its
requests leave it out, and the model samples at its default
([transport.md](transport.md), *The Messages API version*).

The PATCH answers once the session is reserved as **starting**
([control-api.md](control-api.md), "A starting session"): the environment and
`boot::resume` run after the answer, the session is listed as `starting` meanwhile, and a
turn sent then is the first it runs. A resume that fails there leaves the session
dormant: the starting entry leaves the host's map, its stream ends with the reason, and
the dormant listing contains the reason as the row's `resume_failure` until a resume starts
the session. That is not a `problem`: the session reads fine and stays resumable, and a
retry is the same PATCH. Archiving a session while it is starting cancels the resume and
ends its log in `Archived` unless that is already its last lifecycle entry, so it reads as
archived rather than interrupted.

**The resume at boot.** After the host-start pass that registers ids, a background task
(`Host::resume_open_sessions`, `src/host/boot_resume.rs`) reads the remembered
roots and resumes every session whose row is `interrupted` and has no `problem`, through
the same `Host::resume` the PATCH reaches: each is reserved as `starting` and prepared
in the background while the host serves, with `refuse_authorization` set so a server that
asks for authorization fails that session's resume instead of opening a browser for each. At most four sessions prepare at once
(`BOOT_PREPARING`); the next starts when one has started or failed. A session that fails
stays dormant with its `resume_failure`, and nothing in the pass stops the host. One that
failed because a role uses a connection that needs login ([transport.md](transport.md))
is resumed again once that connection's state clears, through the same `Host::resume`,
while it is still dormant with that failure (`Host::reopen_after_login`); a retry that
meets a connection needing login again waits again. No other failure is retried. The pass
runs creators before the children that end with them: a session whose header's
`created_by` names another session in the pass waits until that one is hosted, not merely
starting, because `recorded_lineage` keeps a creator only while it is hosted. A creator
that failed leaves its child standing on its own, as one whose creator was archived does,
and a creator chain that loops back on itself is broken. `detached` is read from the
header, so a non-detached child ends with its creator again. Session ids are unique
across roots (the register), so a session is resumed from one root only. The supervisor
pointer and succession are host state and start again from the creator
(`Hosted.supervisor`), as after any resume.

An island runs no pass: `resume_open_sessions` returns at once on a host the owner watch
has adopted, which it does before the pass is spawned (`Host::is_island`). Since an
island's exit archives its sessions, what an island would find interrupted is a crashed
island's sessions or those of a host that is not an island, stopped by a reboot or an
upgrade, and the island's exit would archive any it reopened. An interrupted session is
resumed from a client's resume list (below), or by the next start of a host that is not
an island.

The PATCH is idempotent. On a live or starting session it returns `200` with
`resumed: false`; the revival itself returns `resumed: true`. The same id live under a different root is `409`
(`state_mismatch`), and so is a dormant directory whose id the `session_ids` register holds
under another root ([session-title.md](session-title.md)); an id the register does not hold yet
is registered under this root.

`GET /sessions?state=archived` lists the dormant sessions under a root, or under every
remembered root, from a scan of each log's header, first and last entries and last title
(`src/host/inventory.rs`; [log-and-projection.md](log-and-projection.md), "Inventory of dormant
sessions"). A directory that can't be resumed is listed with a `problem`; a session
whose last resume on this host failed is listed with its `resume_failure`.
`GET /sessions/:id` returns one session's row, the hosted listing's for a hosted session
and this listing's for a dormant one, so a dormant session is addressable by id.

## Clients

- **Bare `efference`**: the picker's "resume an archived session…" entry opens a list of
  this directory's resumable sessions, filtered by title or id as you type. A pick
  revives the session and attaches; with no host running, it resumes into a terminal
  island ([operating.md](operating.md)).
- **The TUI's session switcher**: `r` opens the same page (`src/clients/tui/resume_list.rs`) as a
  modal, and a pick switches to the revived session while it starts ([tui.md](tui.md)).
- **Web client**: dormant sessions surface on the overview across four continuum bands:
  active cards, recently archived cards (< 1h, capped), compact listed rows (< 1w),
  and a full-screen filterable picker (`?resume=picker&cwd=...`). A top-bar `Resume…`
  action opens workspace selection (`?resume=location`) before landing on the picker
  ([web-client.md](web-client.md)). Every card and row has a `⋯` menu whose
  **Switch model…** opens the switch page, so a session can resume on other models
  without being resumed as it is first.
- **Scripts** send the PATCH over HTTP. There is no `resume` control tool: the control
  tool set is also mounted into every session's `tools[]`, and reviving a session is not
  a step the main agent needs.
- An archived `--name` is refused, as before.
