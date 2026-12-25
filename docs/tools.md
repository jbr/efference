# Tools

## Design boundary: in-process for the built-ins

efference's own primitives run in-process behind a `Provider` enum aggregated
by a `Toolbox`, not as MCP subprocesses. The reason is iteration velocity: an
in-process call incurs neither JSON-RPC round-trip overhead nor process
lifecycle management. A new backend is a single enum variant; dispatch stays
static with no `async-trait` boxing.

The boundary is *additive*, not exclusive: third-party servers mount as
**connected providers** (a `Provider` variant speaking the MCP wire — see
below) without dissolving the typed in-process hook the built-ins earn —
gating, staleness checks, and line-numbered fork rendering all want direct
access to the result structs.

## The `Tool` trait and progressive reveal

The `Tool` trait (realized as the `Provider` enum in `src/tools.rs`) has
the metadata progressive reveal needs: name, input schema, and when-relevant
hints. Whether a tool definition appears in the preamble (hot, always present)
or surfaces later in the session (cold, behind a discovery hint) is a property
of how `src/record/project.rs` chooses which definitions to emit — not a separate
subsystem. Mid-session reveals land at cache breakpoints so they do not
invalidate the established prefix (see [log-and-projection.md](log-and-projection.md) on the
cache-prefix invariant). The real cost to watch is discoverability failure: a
capability that never fires because its hint did not trigger — hints deserve
the same iteration as the tools themselves.

The triage policy is the most-iterated knob; see `triage.md`. It is
one concrete type (`Triager`), not a trait: the single-implementation
`Triager` bound it was built behind was threaded through three signatures for
a polymorphism nothing exercised, and the swap the backlog names — a smaller
model behind the same triage — is a field and a different client, not a second
implementation.

## The `intent` property

Every tool the toolbox advertises carries one property the tool did not declare:
`intent`, a required string holding one line on why the call is being made and what
in the output would settle it. It is
injected once in `Toolbox::definitions` over the flattened set, so a built-in tool
and a connected server's tool get the same field on the same terms; the guidance for
writing it is in the session preamble (`assets/prompts/session.md`), and the schema
`description` is a pointer to that guidance.

The split is deliberate. The **declaration** has to be in each schema: a property the
schema does not declare may not be emittable at all under constrained decoding, and a
preamble-only instruction is a soft constraint that decays across a long mechanical
run — the regime where the field is most wanted. The **guidance** is prose stated
once, because repeating a paragraph across every mounted tool costs prefix tokens per
tool for no added signal.

`Toolbox::run` removes `intent` from `input` before dispatch (`Provider::without_intent`),
so no tool receives it. The logged `ToolCall` keeps it, which is what puts it on the
wire and in reach of `ToolCall::intent`. It stays inside `input` rather than becoming a
field of its own: the wire already carries it as part of the `tool_use` block, so
lifting it out would move the pinned projection bytes for no gain
([log-and-projection.md](log-and-projection.md)).

**Collision.** A tool whose own schema already declares `intent` is skipped — not
injected, and not stripped, since the field is the tool's own. The check reads the
mounted table, which is fixed for the session, so a name has the same result at
definition time and at dispatch time; the injection and strip checks cannot differ. The
preamble says this happens, so a session meeting such a tool reads its description
rather than assuming the harness meaning.

**Determinism.** `serde_json::Map` is a `BTreeMap`, so the injected property lands in
sorted key position — an identical mounted set yields byte-identical definitions, which
the `tools[]` array sitting in the cached prefix requires. That sorted order is a
serde_json *cargo feature* (`preserve_order` swaps in an `IndexMap`), unified across the
whole runtime graph, so it is pinned by a test in `src/record/project.rs` rather than assumed;
see [log-and-projection.md](log-and-projection.md).

A consequence: the schema cannot put `intent` first, because key order is not the
schema's to choose (it falls after `command` for bash, before `paths` for `read`).
Whether the model *emits* it before the other arguments is the difference between a
reasoning slot and a label on a call the model already decided on, and the levers for that are the
preamble instruction — the one being relied on — and prepending `intent` to `required`,
which is free but not a known mechanism, since `required` is semantically a set. Which
of these does anything is a reading to take off real calls, and the split sort position
across tools is a natural A/B.

**What the guidance asks for.** The preamble states the indirection as a fact about
how tools work here — the agent does not read tool output directly; a reader between
it and the tool keeps the part that resolves this line's question — and frames `intent` as the
prompt to that reader: a question, plus what in the output would settle it. Every
prior a model carries says "I run the call and read the output", under which the
field reads as a caption, and a caption is what gets written for a reader that is
invisible; naming the reader is the lever, not asking for better captions. When what
is wanted is already obvious from the arguments, the guidance requires the *why*
instead, since the reason is the part nobody can reconstruct from the record; for a
call that produces rather than reads — a write, an edit — the why is the whole field,
and the guidance describes that as expected rather than a shortfall. So the field is never
legitimately empty, which is consistent with it staying required. The preamble also
tells the agent that triage may answer with a request for a better question
(`intent_feedback`, [triage.md](triage.md)) and that this is about
the intent, not the task. Collision is stated in one sentence: a tool that declares
its own `intent` keeps it.

**Readers.** The TUI leads a call entry's body with it. The triage's `result_view`
puts it in the result header so the triage `note` addresses it rather than restating
what the tool did ([triage.md](triage.md)); the two halves are written
at different times by different requests, so they can be inconsistent, and a `note` that does
not address its `intent` is the signal that the call went sideways. When triage runs on
a separate model, the intent is the only place the agent's reasoning for a call
is available to it: the triage model reads the transcript but not the agent's thinking
blocks. Showing it to triage creates no persuasion incentive, because triage runs
after the call and cannot change whether it ran; what it can do is ask for a better
intent next time, through `intent_feedback`. The spotter is the case where the
persuasion concern does hold, and it does not see the field —
[permissions.md](permissions.md).

## Which tools a session mounts

The config's `[tools]` table determines this by `enabled` ([permissions.md](permissions.md) for
the table's shape and its `granted` half). Boot builds the whole toolbox — bash, the
embedded crates, the `agents` provider on a host, each declared server — and then
`Toolbox::retain_enabled` drops every tool `Config::tool_enabled` refuses, before the first
projection, so `tools[]` is fixed from turn one ([log-and-projection.md](log-and-projection.md)).
Filtering keeps mount order, so a session that enables everything sends the same `tools[]`
it would unfiltered; a provider left with no tools is dropped.

The defaults are where the opt-in lives. efference's own namespaces (`efference`, `agents`,
`lsp`) are off unless an entry enables them, so a built-in that ships later in a namespace of its
own is mounted in no session that did not request it. A declared server is on, since declaring it
is the request, and so is its resource tool (`resources__<server>`, below); an entry can turn a
namespace or one tool off. The scaffolded config and the
setup guide enable `efference` (granted) and `agents` (reviewed).

The loop-owned tools — `consolidate`, the process-monitor/inbox family, `ask`, and the two
triage tools — are not toolbox providers and are always mounted (`config::always_present`):
the loop asks for `consolidate` under pressure, a backgrounded command is read through the
process tools, and the triage tools stand in every array for cache lineage. `enabled` on one
fails the config; `granted` works as on any tool.

`agent::tool_definitions` builds each turn's array: `retain` and `triage` first, then the
mounted toolbox, then `consolidate` and the process-monitor/inbox family. The triage tools
lead because a model reading a long `tools[]` has answered a triage believing `retain` was
not among its tools; filtering keeps mount order only for the toolbox that follows.

A tool that is not mounted is unknown to the loop: a call naming it gets the unknown-tool
correction (below), which points at `bash` only when `bash` is mounted.

## Tool taxonomy

Not everything belongs behind the in-process trait.

**Built-in (in-process):** the generic, language-agnostic primitives — `fs`
(read / list / search / write), structured edit (`edit` /
`retarget_edit` / `undo_edit`), and `read_image`. These justify the typed hook:
gating, staleness checks, and line-numbered rendering for the fork all require
direct access to the result structure.

### `read_image`

`read_image` (`src/tools/read_image.rs` over the engine in `src/tools/vision.rs`)
pulls an on-disk image into context as a `tool_result` image block
([log-and-projection.md](log-and-projection.md)) — the pull half of the
attachments design: an image enters the transcript only when the model asks,
at the resolution it asks for. The tool reads a `path` (resolved against the
session cwd, gated by the same read-path grants as `read`), decodes, optionally
crops to a requested `region`, sizes to the provider's own rule
(`vision::resized_size`), encodes, and returns a text header
(`{w}×{h} {media_type}, {n} visual tokens`, plus a parenthetical describing what
was read) followed by the image.

**Two limits bound the realized size**, and the header names which one bound,
because only one of them leaves a re-read worth trying. `long_edge` (default
1568, ceiling 2576) is the request's own cap; the visual-token budget (4784
patches on the high-resolution tier) is the provider's, and it binds first on
any frame past roughly 1930×1930 — a 2400×2400 source asked for at 2576
is realized at 1932×1932 no matter what edge was requested. `read_image` derives which
by re-running `resized_size` with one limit relaxed at a time: if the size at
the maximum `long_edge` differs from the realized size, the request's
`long_edge` bound (advise a larger one); if it does not, dropping the token cap
tells the budget apart from the 2576-px edge ceiling. Naming the budget matters
because the alternative — advising a larger `long_edge` at the ceiling — costs a
read to learn that no such value exists.

**The region read is the way to more detail once a ceiling limit binds.** `region`
(`x`, `y`, `w`, `h`, in source pixels — the header reports the source frame's
dimensions to address into) crops **before** the sizing pass, so `long_edge` and
the budget bound the crop rather than the frame: a region small enough to fit is
encoded at 1:1 source resolution, sharper than any whole-frame downscale and
usually cheaper. The header echoes the realized rectangle and its origin
(`region 1200×900 at 100,200 of 4608×2592`) so coordinates inside the crop can
be offset back to the full frame.

Region validation splits on whether the request has a cogent reading. A shape
failure (non-object, a missing or non-integer field, a negative coordinate) and
a zero-area or wholly-outside-the-frame rectangle are `is_error` results — the
request was malformed. A rectangle that *overlaps* the frame but runs off its
far edge is **clamped**, and the header appends `clamped to the frame`: the
model is addressing from coordinates it remembers against a frame that may have
changed size, so the overlap is the answer to the question it asked, and the
echoed rectangle identifies exactly what it got. Erroring there would spend a
round trip to deliver information the header already carries.

Encoding policy: fitting API-native bytes pass through
verbatim; a crop, resize, or transcode re-encodes — JPEG stays JPEG (quality 85),
everything else becomes lossless WebP (the pure-Rust WebP encoder is
lossless-only). The tier limits are hardcoded to the high-resolution tier
until provider awareness supplies the session model's own; a standard-tier
provider downscales further server-side, costing bytes, never correctness.

**Per-language tooling → bash or MCP, not built-in — provisionally.** `cargo`,
`rustc` / `ferritin`, test runners, and similar language-specific tools are
shelled out via `bash` or mounted over MCP rather than baked into the harness.
This takes cargo-mcp off the critical path — it becomes a later optional MCP
mount, not a blocker. Held as the current resolution, not settled doctrine: the
longer-term position is that language support ("adding python support") needs a
deeper extension contract than MCP tool calls or LSP
(see [positions.md](positions.md)); nothing built so far commits against that.

**`CLAUDE.md` / configurable frontmatter (skills): deferred.** "Read this
file" covers the need until there is a concrete reason for richer
progressive-reveal config.

## MCP integration: in-process reuse of the generated `Tools` enum

fs-mcp and semantic-edit-mcp are integrated in-process. The open question of
whether to reuse the generated `mcplease` `Tools` enum or re-wrap the
underlying state methods resolved toward reuse: the tool logic lives on the
per-tool param structs' `execute`, so the enum is the smallest integration
surface.

Each crate gets one additive `lib.rs` (the binary and tests are untouched,
fully reversible) that exposes its modules, `Tools` enum, and state struct, whose
`new(root)` constructor takes the session's cwd.

This section is about efference *consuming* MCP servers. It also serves one: the
session-control verbs are declared once as mcplease tools (`src/clients/control_tools.rs`) and
listed by three tool sets, each its own `tools!` enum: `control_tools::in_session`,
mounted inside a hosted session's own toolbox; `control_tools::mcp`, served by the stdio
server `efference mcp`; and `control_tools::cli`, the `efference control <verb>`
subcommands ([operating.md](operating.md)). A verb is a tool struct in a file of its own
— its arguments, its title and behaviour hints, and a `ControlVerb` impl with a method
per executor (`client` over the control channel, `host` in-process; below) — and a row
of the verb table, which names the struct, the name it is advertised under, and the sets
that list it. From the table, `verbs!` (`src/clients/control_tools/verb.rs`) writes each
struct's mcplease `Tool` impl, which hands the call to the method for the executor its
mount holds, and the three enums, each in table order. A verb the in-session set does
not list writes no `host` method: the trait's default answers that it is an operator
verb, not mounted in a session. `status` has a struct per set: the MCP set's
(`McpStatus`) adds `follow`, so `follow` is in that set's schema alone, and the command
line's repeats `--agent` and prints JSON on request. A set is an allow-list: the stdio
mount serves its whole enum, and mcplease has no way to hide a tool from it.

The `agent` argument is declared once for each form it takes
(`src/clients/control_tools/args.rs`): required (`message`, `decide`, `interrupt`,
`transcript`), optional with the one session live in the command's directory as the
default (the operator's route verbs), and optional with every agent in view as the
default (`status` in a session and over MCP). Each form is a newtype that serde reads as
the bare id, that the schema describes from the form's own field — its description
included — and that the command line flattens in as `--agent`; the verb holds it as its
`agent` field, which deserializes exactly as a plain `String` or `Option<String>` field
does. A form `#[serde(flatten)]`ed in instead would be read after the verb's own fields,
so a call missing several arguments would be told about another one first — a `decide`
with no arguments about `seq` rather than `agent` — and the newtype keeps the plain
field's reading while sharing its declaration. `archive`, whose command line takes the
id positionally, and `settle`, `wait`, `supervisor` and the command line's `status`,
whose descriptions or shapes differ, declare their own.

The bytes each set advertises are pinned whole (`src/clients/control_tools/test/tool_bytes.rs`):
the in-session set as a session's `tools[]` contains it and as its tool table holds it,
and `efference mcp`'s `tools/list`; the command line's `--help` for each verb is pinned
in `src/bin/efference/control/help.txt`. The tool definitions sit in the cached prefix
of every session that mounts them ([log-and-projection.md](log-and-projection.md)), so a
change that moves them fails there before it moves a cache; one that means to updates
the pins with `EFFERENCE_WRITE_PINS=1`.

| set | verbs |
|---|---|
| in-session (`agents__<verb>`) | `create`, `message`, `decide`, `interrupt`, `archive`, `status`, `transcript`, `hand_off` |
| `efference mcp` | `create`, `message`, `decide`, `interrupt`, `archive`, `status`, `transcript`, `wait` |
| `efference control` | the agent verbs but `wait`, and `settle`, then the operator's route verbs: `state`, `pace`, `title`, `background`, `proposal`, `review-level`, `supervisor`, `notify`, `entries`, `image` |

Other sessions are named to a model as agents: the in-session namespace is `agents__`,
and every verb's target parameter is `agent`. "Session" stays the word for the record —
the log, resume, archive — and each agent is a session on its host, with one id for both.
The agent verbs answer in plain text with no output schema; `state`, `settle`, and
`entries` print JSON for scripts. `wait` is the MCP set's alone: it answers from the
mount's watched set, which only a mount that outlives its calls can hold, while the
command line keeps `settle`, which waits on one agent per call ([operating.md](operating.md)).

#### The `sessions` provider

A session created on a host mounts the in-session set as `Provider::Sessions`, wrapping
`control_tools::in_session::Tools` in the in-process `McpServer`, when its `[tools]` table
enables `agents` (or one of its verbs). The toolbox takes the set through a trait of its
own, `SessionControl` (`src/tools/session_control.rs`): the verbs to mount, and the two
answers the permission path takes from the host before it classifies one of their calls,
a hand-off's completion and a decision's bound action ([permissions.md](permissions.md)).
`control_tools::Control` implements it with the in-session set as its verbs. The host
does not name `control_tools` either: the process that serves it installs a
`MountSessionControl` (`Host::set_session_control`, `src/host/session_control.rs`;
the binary installs `control_tools::in_session_server`), and boot asks the host for the
server it mounts. A host with none installed boots sessions without the `agents__*` tools.
The toolbox holds the server over the verbs as a `ControlServer` trait object, the one
provider whose calls go through a boxed future.

The room verbs (`rooms__list`, `rooms__join`, `rooms__leave`, `rooms__post`,
`rooms__history`) are a second such set, under `Provider::Rooms`
(`src/tools/rooms.rs`, docs/rooms.md). Unlike the agents verbs they are always mounted for
a hosted session, not gated by the `[tools]` table: an ungranted room call reaches the
spotter like any other action, with the room name in its input. `control_tools::RoomState`
implements the `RoomsControl` trait both for a session's own toolbox (the host in-process)
and for an `efference mcp` mount (the participant routes over the control channel); the
host installs `control_tools::in_session_rooms_server` as its `MountRoomControl`. On a
mount, `rooms__history` takes `follow`, which answers with a loopback WebSocket URL for
the room's new posts and presence events — a session says that stream is served by a mount
— and `rooms__list` takes `follow` for the combined Monitor and answers
`you are <harness>/<pair>`, the mount's own public address
([rooms.md](rooms.md), `src/clients/control_tools/rooms/stream.rs`).
 The session's model reaches its project's other
sessions by tool call, under namespaced wire names (`agents__message`, `agents__status`,
`agents__create`). None is granted by default, so the spotter judges each call, apart from three kinds that clear on the fast path: a denying or escalating `decide`, a successor's `archive` of its predecessor, and a supervisor's `archive` of a session it supervises ([permissions.md](permissions.md)). The spotter's request includes the session's supervisor and the sessions it supervises. Acting verbs never block: an in-session caller hears its
children through its inbox (below) rather than through a waiting call. What a supervising
session is told about this surface is the guide document `efference://guide/supervising`
(`assets/guide/supervising.md`, [context.md](context.md)).

The provider's executor is `Executor::Host`, which holds the host and the calling
session's id and calls the same `Session` methods the HTTP handlers call — never a
round trip over the socket. The calling identity is what makes three rules
enforceable, and they are enforced by the executor rather than by config:

- **The caller is never its own target.** A call naming the caller, or naming no
  agent (which defaults to it), is refused on every verb. The refusal includes an instruction to name
  another agent, as `agents__status` lists them.
- **A driving verb targets the sessions the caller drives.** A session *drives* another
  when the other is its descendant (its `created_by` chain includes the caller), when the
  host's supervisor pointer identifies the caller ([permissions.md](permissions.md)), or when
  the other is the caller's own predecessor, which handed its work to the caller.
  `interrupt` and `archive` require it; supervision is not transitive, so a session given
  another to supervise does not reach that one's descendants through it. `status`,
  `transcript`, and `message` from a session that does not drive its target can target any
  session on the host, by its id.
- **`decide` targets the sessions the caller supervises.** In-session, only the session the
  host's supervisor pointer names ([permissions.md](permissions.md)) — its creator, until
  the operator sets another — decides a session's gates, wherever the review dial routes
  them; the operator can decide any through their surfaces. A session a held call was escalated to decides
  that call, and no other gate of its holder. Creating a session or succeeding its creator
  does not by itself confer it: a session driving a grandchild through the creation chain,
  a creator whose child the operator gave to another supervisor, and a successor driving
  its predecessor are refused. The refusal identifies who decides and what the caller can still do to the
  target: `refused: you don't supervise "c", so its gates are not yours to decide — its
  supervisor, "q", and the operator decide them; agents__message and agents__interrupt
  still reach it` (`it has no supervisor, so the operator decides them` for a session with
  none; `agents__message leaves it a note` to a caller that does not drive it). The
  other refusals end the same way, in what would work: a driving verb on a session the
  caller does not drive says that `agents__status` and `agents__transcript` still read it
  and `agents__message` leaves it a note, and none cites a doc, since the reading agent
  may not have this repository.

`message` behaves according to the relation. From a driver it is the target's next user
message, carrying `source: session[<caller id>]`, which the projection opens as
`<caller id> (agent):` ([log-and-projection.md](log-and-projection.md)) — or, when the
caller works in another project than the target, `session[<caller id> in <place>]`, opening
as `<caller id> (agent in <place>):`, `<place>` the caller's project directory with the
home directory written as `~`. Decisions, interrupts and archives have the same
label. An empty one is
a continue, with the continue route's own precondition (`Session::continue_verdict`)
and its refusal as the answer where it refuses. From any other session it is a note in
the target's inbox under the caller's id — from another project, under the
`session[<caller id> in <place>]` label, which a pinned note opens as
`⟢ <caller id> (agent in <place>):` — which the target's triage may set aside. The
answer always says which happened: `delivered: <id> is working on it`, ``queued: <id>
reads this after its current step (running bash `cargo test` for 40s)``, `queued: <id>
is waiting for a decision on 8.2 (…); it reads this after the decision`, `held: <id> is
held by its operator; it reads this when the operator releases the hold` (an agent's
message waits behind the operator's pace hold, docs/control-channel.md), `left in
<id>'s inbox; it may set it aside (you don't drive it)`, or `left as a note in <id>'s
inbox; it is asking (3.1) "Which branch?" — reply with reply_to: "3.1" to answer that.
It reads the note at its next triage point` (a registered mount's message while the
target asks, below). A message never resolves a gate:
sent to a session holding a call, it waits in the queue.

A `message` whose `agent` has the shape of a mount's public address
(`<harness>/<pair>`) is a **direct message**, not a session turn: the host resolves the
address to a live participant and fills that mount's inbox, attributed
`session[<caller id>]`, the sender's own address, or `operator` ([rooms.md](rooms.md)). A
session, another mount, and the stateless CLI may all send; the CLI acquires no inbox. An
address that names no live mount is refused as not queued, and a full inbox is refused
with the mount's address rather than dropping the message.
`reply_to` is refused (a direct message answers no question), and an empty message is
refused. The recipient reads it through `wait` or the combined Monitor.

A message queued while the target was working, and returned undelivered when the
target asked a question, is said to its sender in the asking status: `returned: your
message "…" was returned undelivered; answer first, then resend it if it still applies`
(docs/process-monitor.md).

While the target is asking a question (docs/process-monitor.md), a driver's message
must name it with `reply_to` — the asking call's transcript handle — and one that does
is its answer. A message naming no question is refused with the question and its handle; a
`reply_to` naming a question that is no longer pending is refused, saying who answered
it and how, and is never delivered as a new message, since a stale "yes, delete them"
read as a new turn reads as consent. Only a driver answers, and a blank reply is
refused. The check and the answer are one step under the session's ask lock
(`Session::submit_named_turn`, `src/session/named_turns.rs`), so no question can start
between them.

A registered `efference mcp` mount's message is the one exception to the refusal. An
eligible send — a mount's nonblank message that names no answer, carrying the private
participant id its registration minted — is left in the target's inbox as a durable
`Ambient` note attributed to the address the host derived from that registration, not a
`source` the client claimed ([rooms.md](rooms.md)). The question stays pending, the
note opens no user turn and wakes nothing, and the target reads the note at its next
triage point ([inbox.md](inbox.md)); the answer names the question's handle, so a
sender that meant to answer still can. The decision and the append are one step under
the same ask lock, so no question can start between them. A note the log cannot record
is refused as not recorded — never a success, and nothing held — and a sender that
cannot prove a registration keeps the refusal.

`decide(agent, seq, decision, message?)` resolves the call the target holds: `seq` is
the held call's handle, mapped to its call id, and a handle that is not the pending gate
is refused with what the session holds now (`gate moved: …`). `allow` approves, and a
message is then sent as the decider's own turn, which the target reads with the call's
result, and the decision's record names that turn's submission id (`note_submission`), so
the transcript prints the note on the call's line; `deny` with a message rejects the call and steers the turn
(`Approval::Redirect`); a bare `deny` aborts it. The decider is recorded on the
`GateDecision` as `session[<caller id>]`.

With `escalate` no decision is made: the call stays held and goes to whoever decides above the
caller, with the message as a note to them ([permissions.md](permissions.md)). In-session
that is the caller's own supervisor while it is hosted, else the operator, and only the
session the gate is routed to may escalate it; a supervisor reading a gate routed elsewhere
is refused, naming whom it is routed to. Over `efference mcp` and the command line it is
the operator (`POST /approvals/:call_id/escalate`, docs/control-api.md). The answer identifies
who decides now: ``escalated to g: c still holds bash `curl -sI https://example.com` until
g decides it and reads your note``.

`status(agent?)` is the status renderer's answer (below) for one session, read in the
caller's relation to it; with no agent it is one line per session in the caller's
project — each status's first line — the sessions the caller drives marked `(yours)`.
`transcript(agent, seq?, since?, tail?)` is the conversation grain
(docs/control-api.md): `seq` reads one entry in full (the zoom). Reads are pages of at
most 40 conversation items or 4 KiB, whichever comes first; a turn whose own lines run
past a page — a batch of parallel calls — pages within its own sequence, the header
naming the call that opens the next page (`since: <seq.n>`). With neither `since` nor
`tail` a first read is the
newest page and a later one is what is new since this reader's last read. The host holds
that read cursor per reader and target as control state on the target's hosted entry,
never logged (`src/host/agents.rs`). `tail` counts conversation items as the transcript
prints them, not log entries (docs/control-api.md). When a page's header ends with
`since: <seq>` or `since: <seq.n>`, more follows it, and the cursor moves through what
the page delivered — not through the whole window — so the next read continues the
page, in the same run of pages and its fixed window (docs/control-api.md), as does an
explicit `since` naming that handle; an explicit `tail`, a `since` past the cursor
and a `seq` read move the cursor not at all
(`src/protocol/transcript.rs`). `interrupt` returns what it stopped, read from
the status just before it signals, and signals nothing at an idle session. `archive`
returns the sessions that ended with it, its non-detached descendants
(`Host::ending_with`).

While the target's state shows the `cold` topic, a message or an allow is
followed by a request that reads the whole context uncached (`context_tokens`). Both go
through; a driver that would rather not pay can compact first (`POST /loop/compact`). A turn
or decision is also the person action that releases a loop parked at its cold check
([control-api.md](control-api.md)).

`created_by` is per-session host control state: never logged, never projected, and
absent on a human root. It is also what the child's identity line names as its
creator, so a delegated session has its return address without being told one in
the task text ([context.md](context.md)). `create` from a session runs in the caller's
working directory — the caller's worktree, when it has one — unless `worktree: true`
gives the child its own checkout and branch ([worktrees.md](worktrees.md)); it takes the
caller's child environment as the new session's base, records the caller as the
child's `created_by` — and so as its supervisor, until the operator sets another
([permissions.md](permissions.md)) — subscribes the caller to the child's status (below), and defaults the child's review level to `supervisor` — so a call the child's spotter holds comes back to the caller as a gate to answer with `decide`. It waits out the child's preparation, and an optional `message` is the child's first turn. The answer names the id, the resolved `<connection>/<model>`, the working directory and its own worktree and branch when it has one, where its gates go, and its status. A model the host cannot run is refused with what the host offers: its connections and the first ids of each one's held listing ([model-catalog.md](model-catalog.md)). A caller can address a session by id in any project on the host; only
the overview is bounded, to the sessions whose `.efference/` storage base is the
caller's, so a session in another project is addressed by an id the caller was given
rather than one it listed. `create` stays inside the project: a `cwd` whose
`.efference/` base is not the caller's is refused before anything is minted, since a
child runs under its own project's `efference.toml`, and a child minted elsewhere would
let a session work under another project's rules by commissioning there.
The mount is unconditional for a hosted session today; which verbs a config mounts is
later work.

Over `efference mcp` and the command line the executor is `Executor::Client`, an
operator client: it drives every session the host holds. A message from it is a turn
sourced by the mount's own `<harness>/<pair>` address over MCP, and unsourced from the
command line; `decide`
maps the seq through the target's `status` topic, which carries both the handle and the
call id; the read cursor is the mount's own, per target, shared by its clones;
`status` with no agent is every session on the host; `create` waits for the starting
session to start or fail (`GET /state?wait=settled`), and its gates come to the
operator. A gate a status shows is the reader's to decide when it is routed to the
operator. Over MCP, `create` also adds the new session to the mount's watched set, and
`wait` returns each status of a watched session the mount has not shown, by the same
decision points a subscription posts ([operating.md](operating.md),
`src/clients/control_tools/watch.rs`). It also hands over any direct message addressed to
the mount, and `rooms__list(follow: true)` gives the combined Monitor URL for messages and
rooms ([rooms.md](rooms.md)). The MCP set's `status(agent?, follow?)` takes `follow`:
with `follow: true` the answer is the agent's status and a last line,
`follow: ws://127.0.0.1:<port>/<token> — …`, the URL of the agent's status stream on the
mount, the same URL on every request for that agent. `follow` names one agent: on a mount
with no default session, a call without `agent` is refused. `create`'s answer over MCP
carries the same line for the new agent. The in-session and command-line `status` take
no `follow`, and nothing the in-session set advertises or returns identifies the stream
([operating.md](operating.md), `src/clients/control_tools/stream.rs`).

##### Subscriptions: a session's status in another's inbox

Waiting on another session is a subscription, not a blocking call. A session's
**status** — what it is doing at a decision point — is delivered to each subscriber's inbox
as a notification (docs/inbox.md) with the session's id as `source` and the slot
`session:<id>`, so a subscriber's pending inbox holds the latest condition rather
than a pile. The statuses posted are the decision points: **gated**, **asking**,
**idle** after a turn completed, **stalled** (docs/transport.md), **parked** (the loop
stopped at its cold check mid-turn: the cache is believed expired, so continuing incurs
the cost of the context uncached; docs/control-api.md), **blocked** (a held pace, or a config file a
human must repair), and **ended** or **failed** once the runtime has returned. The
status is read off the loop phase. `running` is observed to detect the transitions and
never posted; the boot idle is not posted either, nor the return to idle of an idle
triage that pinned nothing — an idle is posted when a trajectory ended into it. Nor is a
condition a resume restored (docs/resumption.md): a question or a gate a resumed session
opens again, posted before the host stopped, and the resume hold the session waits at. The
status is the current condition; of the child's prose it carries only the closing
message of a completed turn, since prose on every child turn would grow the parent's
cached prefix.

**The body is the status view, rendered for its reader.** The host builds one view per
status — the `status` state topic (docs/control-api.md, `src/session/status/view.rs`) —
and one renderer prints it (`src/session/status/render.rs`). The first line names the
session, its condition, and what it needs; every later line opens with a label
(`intent:`, `held because:`, `question:`, `said:`, `cut:`, `next:`), and none relies on
indentation, since a stream consumer trims leading whitespace. Instants print as
durations ("3m"), and senders as plain names: `you`, `operator`, or an id. The renderer
takes the reader's relation and a table of the mount's moves (`Moves`,
`src/session/status/moves.rs`), so the calls it names are the mount's: `agents__<verb>`
in-session, the bare verb over `efference mcp` and the command line, each written with
its arguments filled in. The verbs' own answers are rendered beside it
(`src/session/status/answers.rs`). What each relation reads:

- **Reviewer** — the session a gate is routed to (below, and docs/permissions.md), or
  an operator client for a gate routed to the operator: the held call by tool, command
  or arguments, and transcript handle (`seq`, or `seq.n` when it shared its entry), its
  intent, why it was held in plain words, the `decide` call that answers it with its
  seq filled in, and the `escalate:` call that passes it up instead.

  Every reader of an escalated gate reads one `escalated:` line per escalation, before
  the intent: `escalated: by p to you: "<note>"`, the escalator and the session it went to
  named for the reader (`the operator` when it went there).
- **May decide** — the session's supervisor, reading a gate routed to someone else (the
  operator, under a dial that sends the gates there): the gate as a driver reads it, its
  first line `waiting for a decision from the operator or you`, and a `decide:` line saying
  the operator is asked, with the call the supervisor may make as well.
- **Driver** — a `wake` subscriber, which is the creator or the supervisor, and any
  session or client reading a status it drives: every status with the moves that answer
  it. A gate it is not routed reads as waiting for a decision from the operator or the
  named supervisor. A question includes its place (`question 2 of 3`) and the `message`
  call with `reply_to` that answers it. An idle includes the whole closing message up to
  about 4 KB, and lists `message` for the next message and `archive`; past the cap, a
  `cut:` line shows how much was left out and which `transcript` read has it. A stop or
  a pause names the empty message, which continues it.
- **Observer** — a subscriber without wake, or a session reading one it does not drive:
  the same conditions without moves, and an idle's closing message cut to its first
  line, with a `cut:` line showing how many lines remain.

A notification opens without the session's id, which is its `source` and which the
pinned block (`⟢ <source>: <body>`) shows first; the status's first line names the id in
a read (`post_status`, `src/host/subscriptions.rs`). A notification leaves out the footer a read of the status contains (the model, context
fill, cost, background processes, and queued turns by sender), and a config repair's
parse error, for which the notification lists the `status` read.

Two kinds of subscription, differing only in whether the notification must wake the
subscriber (docs/inbox.md — must-wake):

- **A creator's, made by `create`, with wake** — and a supervisor's, made when the
  operator sets one ([permissions.md](permissions.md)), on the same terms. Delegation must wake: the parent gets
  a turn to act at each of the child's decision points even if it then decides
  nothing needs doing. In particular a child's turn ending — a report, a question,
  a refusal — hands control back to the parent without the child sending anything.
  The exceptions are a gate the review dial routes to the operator, and an escalated
  gate: someone else is the one asked, so it is delivered to a `wake` subscriber without wake,
  and the supervisor reads it in the may-decide form above.
- **Any other, without wake.** Observation may not: the subscriber's triage may dismiss
  or leave a peer's status. The host's `subscribe` and `unsubscribe` keep both kinds;
  no agent verb makes or drops one.

The subscriber set is host control state on the target — never logged, never
projected — and the host runs one watcher per session that reads its status on
every control-state change and posts it when it moves (`src/host/subscriptions.rs`,
`src/session/status.rs`). A subscribed session counts as something that may wake
the subscriber, so its `wait` tool is not refused while one exists
(docs/process-monitor.md).

##### Lifecycle: children end with their creator

A session ends when the session that created it ends, unless `create` passed
`detached: true`; the end is posted to the ending session's subscribers first, then
its own subscriptions are dropped and its non-detached children are ended, each
running the same teardown. Cascade is the default because the keepalive re-warms an
orphan's prefix every interval until its idle cap ([transport.md](transport.md));
`detached` exists for a session meant to outlive its creator. The human sees every
session in the session list either way.

##### Hand-off: a successor in the caller's place

`hand_off { brief }` gives the caller's work to a new session in the caller's own working
directory (its worktree, if it has one; a successor never gets a new one),
which resolves the project's config afresh — its grants, its preamble, its MCP servers — and
takes the caller's place (`Host::hand_off`, `src/host.rs`). It is `create` with the
placement changed rather than a `create` flag, because nearly everything that makes a child a
child is inverted:

- **Placement.** The successor's creator is the caller's creator, and it is detached exactly
  when the caller was: a successor of a human root is a human root, reviewing as
  `spotter_human` with its gates reaching the operator, where a child would default to
  `supervisor` and answer to its creator. The caller is not subscribed to it.
- **Inference.** The successor is created with the options the caller was created with —
  model, spotter, triage, effort — and resolves them as the caller did, so a
  model named at creation carries across and one that came from the host's defaults or
  the project's `[transport]` comes from there again. A supervisor on a large model that
  hands off must not leave everything it supervises answering to the host's default.
- **The brief** is the successor's first turn, under the reserved source
  `handoff[<predecessor>]`: the clients draw it as the predecessor's brief rather than the
  operator's turn, and `POST /turns` refuses the prefix from a client.
- **Clients follow.** The predecessor's `session_identity` gains `successor`, and a client
  attached to it moves to the successor.
- **The successor drives its predecessor.** Its `message` to the predecessor is a turn, so
  a question the brief leaves open is answered rather than set aside by an idle
  predecessor's triage, and its `archive` of the predecessor is the one way the
  predecessor is ended by a session that did not create it. The successor's identity
  line includes this ([context.md](context.md)). That archive is the hand-off's completion and
  clears on the fast path, with no spotter request, because the host's succession record
  names the predecessor ([permissions.md](permissions.md)); the record is not restored
  after a host restart.
- **Always the operator's call.** `agents__hand_off` bypasses the fast path and the spotter
  to the human gate, as a write to the session's own config does (docs/permissions.md).

`hand_off` is in the in-session set alone: a client has no session to hand off.

An allowing `agents__decide` is bound before it is classified (docs/permissions.md): the
loop asks the provider for the target's pending gate and gets the child's held action —
tool, input, intent, cwd, and the chain of sessions down to the leaf. The parent's
fast-path, spotter brief, and human gate read that action rather than the handle, and the
gate view includes it as `acting_on` (docs/control-api.md). A held call that is itself an
allowing `agents__decide` is followed through the host to the leaf; a stale seq refuses
with "gate moved" before any rung is consulted. A denying or escalating `agents__decide`
authorizes nothing, so it is not bound and clears on the fast path. An `agents__archive` of
a session the caller supervises clears there too, with no spotter request
([permissions.md](permissions.md)); it still ends that session's non-detached descendants.

`McpServer<State, ToolEnum>` in `src/tools.rs` is generic over the
instantiations (fs-mcp, semantic-edit-mcp, and the session-control server). It holds
state in a `Mutex` — `mcplease`'s `Dispatch::call` is synchronous, so the lock never
spans an `.await`, and the loop it runs in is `Send`
([control-channel.md](control-channel.md)). Dispatching a call wraps
the name and arguments as `{"name", "arguments"}`, deserializes to the typed
`ToolEnum` via `serde_json::from_value`, and calls `Dispatch::call` against the
shared state with a `RequestContext` naming efference and declaring no client
capabilities (no wire, so the context that would be in a request's `_meta` is
handed over directly). The resulting `CallToolResult` is folded by the same
renderer the connected providers use (`render_result` in `src/tools/mcp.rs`): text
blocks land verbatim; image blocks are realized through the `src/tools/vision.rs`
engine at `read_image`'s default long edge — sized, encoded once, and stored in
the result's `images` alongside a header line reporting realized size and
visual-token cost; audio and binary-resource blocks land as placeholders naming
what was withheld, as does an image that fails to decode. So an embedded tool
that grows a structured or multimodal result reads the same way as a remote
one. Any failure
(bad input or tool error) becomes an `is_error` result so the `tool_use` always
gets exactly one paired `tool_result` — the API rejects orphans.

#### A name no tool owns

`tools::unknown_tool_message` is what a call naming no tool gets back: the names
that do exist, and — since `bash` is always mounted — a pointer at it for a name
that is a program rather than a tool. `unknown tool: <name>` alone identifies what
failed, not what would work; in the incident behind this, the name was an allowed
bash prefix the session had met as a listed skill, and the triage then wrote a false
lesson absent from the raw ("not available in this environment") onto the
canonical wire. A correction the result text states outright is one a summary can
compress but not invent past. The loop applies it ahead of the permission cascade
over the whole advertised set ([permissions.md](permissions.md)); the `Toolbox`
keeps its own copy for a name dispatched under no provider.

#### Which outcomes are errors

The first-party tools return a **refused or rejected** outcome as an error — a
`write` that would clobber an existing file, a flag conflict, an `edit` whose
placement did not validate, a failed `retarget_edit`. The refusal text is the
error's body, unchanged: fs-mcp's write-retry token is still in it, and an
edit rejection still includes its diff and syntax errors. What changes is only the
flag, and the flag is what a reader sees first — a refusal shaped like a success
was read as a success, and the triage fork keeping the first line or two of the
body sharpened that (see `triage.md`).

An outcome is a success when it answers the call on its own terms even though it
changed nothing: a `search` with zero matches, a `find_anchor` that matched
nowhere, an `edit` whose exact change the file already contains, a
`retarget_edit` already aimed where it was asked to aim. The line is whether the
state the call asked for holds afterward — not whether the tool wrote anything.

The governing heuristic (jbr, 2026-08-27): unlike a POSIX return status, the flag
reports whether the tool was **wielded** successfully — was the request cogent.
Not finding results is not an error when the query was well-formed; the same
query malformed is. Overwriting without the documented overwrite flag is tool
misuse (or unexamined disk state — either way the wielding, not the world), so it
errors. A well-formed search that finds nothing is an empty success.

### The image gate

Whether a session's model accepts images is `ModelCapabilities::supports_image_input`
([transport.md](transport.md)), fetched at boot and handed to the toolbox
(`Toolbox::with_image_input`). It is `false` only where the metadata declares no
image input; unknown reads as capable, and an endpoint that then refuses an image
closes the gate mid-session (`Toolbox::refuse_images`, from the client's refusal
recovery in transport.md). It is applied at `Toolbox::run` — the one function
every call passes through — rather than inside the image-producing tools,
because two unrelated backends produce images (`read_image`, and any MCP server
whose result contains an image block) and the gate must answer alike for both.

The two halves read differently on purpose:

- **`read_image` refuses before the read.** The tool exists only to produce an
  image, so it has no useful degraded form, and decoding a file to throw the
  pixels away requires work to arrive at the same answer. The refusal is an
  error and names what would work instead — the sentence a model reads after a
  refusal is what decides whether it retries the same call.
- **A result that merely *carries* images keeps its text.** An MCP tool call is
  not *about* its image the way `read_image` is — a screenshot tool's text half
  is often the useful part — so the call still succeeds, `is_error` stays false,
  and only the bytes are dropped, with a line saying how many and why. The result
  is that the log and the wire no longer contain bytes nothing will look at, and
  the model is told rather than left to infer it from silence.

Without the gate, uploading an image tool's result to a text-only model results in
either a 400 or content the model cannot read, while the tool's success message
shows it worked.

### Per-call telemetry

Every completed tool call appends a `Payload::ToolTelemetry` entry beside its
result (`src/agent/telemetry.rs`, derived at the dispatch point in
`src/agent/step/execute.rs`). It **projects to nothing** — log metadata in the same sense
timestamps are — which is what lets it be written unconditionally; the pin that
checks this is `project::test::tool_telemetry_projects_to_identical_bytes`, the same
shape as the `Triage.thinking` pin.

It is a separate entry rather than a field on `ToolResult`, following the shape
`Spot` already uses for per-call audit: the pairing is by `call_id`, the payload
is written by a different concern than the result, and `ToolResult` is
constructed at dozens of sites — many of them a harness stand-in with no run to
measure — that would each have to name a telemetry value they do not have.

What it records:

- **Common, every call**: tool name, `call_id`, duration (the permission cascade
  excluded — a call that waited an hour at a human gate did not *run* for an
  hour), outcome class, result bytes **before** triage, and realized image
  count.
- **Outcome class** is derived generically rather than per tool. Since built-in
  negative outcomes became `is_error: true` (above), `is_error` *is* the
  applied/rejected split; the third class, `harness_error`, is set only by the
  two sites that construct a harness-authored failure, never inferred from the
  text — inferring it would put the classification back where it started.
- **Bash**: the exit status the result reports (`"1"`, or `"signal"`; absent
  means the result reported none, which for a completed foreground command is
  zero) and whether the call asked to be backgrounded. The status is read back
  out of the result text by `bash::reported_exit_status`, which sits beside the
  writer that emits the marker — it never left that module in structured form,
  and widening `Outcome` to carry it would touch every backend for a field only
  telemetry reads. Also the `p#<n>` **handle** the process monitor minted for the
  command, when it was spawned ([process-monitor.md](process-monitor.md)) — the join
  from a call to the process namespace, and for a foreground command (whose
  registry entry is dropped when the call completes) the only typed place its
  ordinal survives.
- **Edit-shaped**: `operation`, anchor bytes, and content bytes, read off the
  call's own `input` under any of the spellings the mounted editing tools use.

The point is that grepping result *prose* answers none of them: "did that edit apply or get refused" was recovered from
`startswith("Applied")`, and anchor discipline was inferred from argument lengths
plus a count of `===TIP===` markers that turned out to be a throttle cap rather
than a measure. Prose written for a model is not a measurement surface.

**Not recorded in this cut**, because the data is not at the dispatch point and
getting it means plumbing it out of the tool crates: the edit *rejection kind*
(anchor-not-found / syntax-guard / stale), and the shorter-anchor-sufficed
predicate behind the throttled tip. Both would be a change to what
`semantic-edit-mcp` returns, not to this layer.

### Schema translation

`McpServer::from_state` converts each `mcplease` tool (`McpTool` in the code) into an
`api::ToolDefinition`: its name, description and input schema. The schema is a
`serde_json::Value`, whose object keys serialize in sorted order, so the entries
built from it are byte-deterministic for the session and safe for the tools cache
tier (see `transport.md` on caching). Definitions are computed once at mount time,
and each dialect's encoder writes its `tools[]` from them.

### Argument validation is the tool's, not the harness's

Nothing validates a call's arguments against the tool's schema before dispatch.
The in-process servers get strict checking for free — `run_call` deserializes the
`{name, arguments}` envelope into the generated tool enum, and a mismatch becomes
an `is_error` result naming it (`invalid input for read: invalid type: string
…, expected a sequence (received: paths)`). The deserializer's message says what was
expected, so the result appends what was sent: the call's top-level keys, sorted
(``invalid input for write: missing field `contents` (received: content, intent,
path)``), or what the input was when it is not an object (`received: a string`). A
model that misnamed a field then reads its own keys against the missing one. A
connected server's arguments are passed through as written and the server decides.

That asymmetry is deliberate rather than pending. Three checks already stand
between a model's call and a server: the provider constrains decoding to the
schema on the wire, the server validates its own input, and the in-process path
deserializes strictly. A fourth check in the harness would duplicate them and
carry a risk the others do not — a server that accepts undeclared extras, or
coerces a scalar, works today, and validating against a schema its author may not
treat as binding would turn those working calls into failures. The server's own
error is also written by the tool's author, so it is usually more specific than a
generic validator's.

The cost of passing a malformed call through is one wasted permission cascade:
the spotter rung runs before dispatch, so a call that was going to fail on its
arguments may first require a verdict. Observed rate across the recorded run
corpus is one malformed call in 319 tool results — and the harness received that one
despite provider-side constrained decoding, so that mechanism is a
strong filter rather than a guarantee. `ToolTelemetry`'s outcome class makes the
rate readable per model, which is what a decision to add validation would rest
on.

Deferred tool discovery is the case where the reasoning inverts, because a
deferred call is not on the wire and so is never constrained-decoded; validating
against the fetched schema is part of that design (`backlog/inbox/deferred-tool-discovery.md`).

### Working directory: a root per mount

MCP `2026-07-28` has no sessions, so neither crate keeps a working directory a call
could change: a path is absolute or relative to the root the state was built with.
efference builds each server's state with the session's cwd, so every session gets
its own, and nothing is shared on disk — end-to-end tests are hermetic for the same
reason. semantic-edit-mcp's undo history and teaching progress live in that state
too, so they are per session as well; its `undo_edit` and `retarget_edit` name the
file the edit was made to.

Dispatch is async: the state is cloned into each call, and both crates run their
synchronous tool bodies on tokio's blocking pool, which is why they need a tokio
host.

### The `lsp` built-ins

structural-lsp's `definition`, `references` and `rename` mount as `lsp__<tool>`
(`src/tools/lsp.rs`, `Provider::Lsp`), on a session created on a host whose config
enables the `lsp` namespace or one of its tools. Unlike fs-mcp and semantic-edit-mcp they
share state across sessions: the host holds one structural `Host` (`Host::language_servers`),
whose workspaces are keyed by the project root above a working directory, so the sessions
in one project share one set of language servers. A session in its own worktree is its own
project root, with its own servers, as it has its own build directory.

After tool filtering, `Toolbox::has_lsp_lookup` checks that the built-in provider
advertises both `lsp__definition` and `lsp__references`. The fresh-session preamble
(`src/config/env.rs`) then recommends starting known-symbol lookups with the
appropriate tool, while keeping text search for literals, discovery, and unresolved
symbols. External MCP tools do not satisfy this check. Resuming a session preserves
its frozen preamble.

- **Binding.** Boot binds the session, by its id, at its working directory
  (`Lsp::bind`), and only when `lsp::enabled` says the config mounts an `lsp` tool:
  binding starts every server the project's tree calls for, without waiting for them, so
  binding first and filtering after would start servers for a session that never sees
  the tools. Finding the project root reads the filesystem, so the bind runs on the
  blocking pool. The first session to bind a project root supplies its resolved child
  environment for that root's servers, without the per-session `TMPDIR` override used
  by `bash`. Later sessions share those servers and their environment until the last
  binding is released; the servers can outlive the first session's scratch directory.
- **Release.** The provider holds the session's interest in its workspace and drops it
  with the toolbox. When it was the last interest on that root, the root's servers stop,
  and stopping joins their threads after a bounded graceful exit, so the release runs on
  the blocking pool rather than on the worker that dropped the toolbox. A server no call
  has addressed for structural's idle interval stops on its own and restarts on the next
  query.
- **Host shutdown.** `lsp::stop_on_shutdown` stops the servers when the host's shutdown
  begins, alongside the sessions, and holds a guard on the host's `Swansong` until they
  are reaped, so the shutdown completes after them. Stopping closes admission and sends
  every server its exit request at once; a server is killed when its grace ends (two seconds, all
  servers side by side), and a call still waiting on one fails rather than answering
  partly. After five seconds the servers are forced. A second signal forces them at once,
  together with every bash and stdio-server group the sessions own, and exits the process
  ([control-channel.md](control-channel.md#the-host-several-sessions-in-one-process)).
  The forced transition closes admission and forces every registered child under the same
  lock launch registration takes: a launch admitted just before it either registered first
  and is forced with the rest, or is refused at registration and torn down by its own
  launch. A server physically spawned in that race is therefore forced and reaped by that
  launch, whose guard keeps the shutdown open until it is.
- **Calls.** A tool body is synchronous and waits on its servers for as long as they
  need, which on a first index is minutes, so it runs on a blocking pool and races the
  loop's `abort`: a kill results in a cancelled response to the call, while the body finishes in the
  background holding its workspace. structural's progress reports go nowhere yet:
  efference's in-process request context has no progress token.
- **Permissions.** `definition` and `references` are cleared by where the query starts
  (`policy::paths::lsp_starts`), not by where its answers are. A call clears on the fast
  path when its `[tools]` entry grants the tool and every start has read access, by the
  same two sources a `read` uses (`[paths]` and `[context]`). The starts are the working
  directory when the call supplies neither argument; otherwise the `workspace` directory
  (relative to the working directory) and, when given, the `path` inside it (relative to
  the workspace, as the tool resolves it). The `workspace` directory is a start in its
  own right, so a granted `path` under an ungranted `workspace` does not clear. An input
  that is not a JSON object, and a `path` or `workspace` that is not a string, never clear.
  Any other call goes through the spotter and the permission gate like an uncleared call to
  any tool; the decision rung reads the same starts when it judges whether the query is
  outside the grants ([permissions.md](permissions.md)). Results are not filtered:
  references and definitions can lie outside the start, and `references`' `within` only
  narrows the listing, so it is not checked. Matching is lexical, as for every path grant,
  while the tool canonicalizes, so a symlink inside a granted tree that points outside is
  read as inside. `rename` is not in the path table: a `[tools]` grant clears it by name,
  `[paths]` does not narrow the files it writes, and the setup guide leaves it reviewed by
  default.
- **Operator events.** A server that would not start, a fallback, a language nothing
  serves, a server released, a watch lost: structural pushes these to an operator sink,
  which logs them at info.
- **Server output.** What a language server writes to its stderr is piped by structural
  and handed to a server-log sink, one line at a time, with the server's name and
  workspace root; efference logs each line at `trace`, so the host's log shows it only
  under `RUST_LOG=efference::tools::lsp=trace`.
- **Configuration.** Each workspace reads `structural.toml` at its project root, or runs
  structural's built-in servers when there is none. efference's config source
  (`lsp::workspace_config`) adds one `ignore` pattern, `.efference/`, unanchored because a
  session directory sits under the working directory the session started in, which may be
  below the project root. Every structural walk skips what the pattern matches (as it skips
  hidden and git-ignored directories), and rust-analyzer is told the skipped directories as
  `files.excludeDirs`: its macOS watcher otherwise re-creates its FSEvents stream once per
  symlinked directory, and the pnpm `node_modules` in session worktrees under `.efference/`
  had it at 92% CPU for over 27 minutes.

## Connected providers: user-declared MCP servers

Besides the embedded crates, efference mounts servers it did *not* compile in —
an arbitrary set the user declares in the config (`[mcp.servers.<name>]`,
`src/config.rs`), spawned over stdio or reached over streamable HTTP. The
implementation is `src/tools/mcp.rs` (+ `src/tools/mcp/stdio.rs`, `src/tools/mcp/http.rs`);
`Provider::Connected` is the toolbox variant. The MCP `client`/`server` role
names describe wire direction only and stay inside that module; efference's
vocabulary is *host mounts provider*.

The stanza's shape determines the transport — `command`/`args`/`env` spawns a stdio
subprocess (own process group, admitted under the host's owned-child registry, killed on
drop, stderr drained to the daemon
log; a stanza `env` value under a name the `[env]` table masks, such as `*_TOKEN`, is masked
in the session log like the same value under `[env]`, [env.md](env.md)), `url` connects over streamable HTTP (`trillium-client`; the server may
answer a POST as JSON or as a per-request SSE stream, and `Mcp-Session-Id` /
`MCP-Protocol-Version` are sent as headers once obtained). Declaring a server is the
human's authority via the reviewed config file; an agent write to that table is
gated like any other config edit, and *calling* a connected tool goes through the same
spotter/gate cascade as every tool. A connected server's results are untrusted
content — same trust class as attachments; human-in-the-loop is the mitigation.

### The `2026-07-28` standard request headers

A streamable-HTTP POST carries two headers derived from its own body:
`Mcp-Method` (the JSON-RPC `method`, on every request) and `Mcp-Name`
(`params.name` for `tools/call`/`prompts/get`, `params.uri` for
`resources/read`). Both are required for compliance; a value that cannot be sent
raw in a header — non-ASCII, control characters, leading or trailing
whitespace, or one that would be mistaken for an encoding marker — is carried
as `=?base64?<standard base64 of the UTF-8 bytes>?=`.

The derivation and value encoding are `mcplease::headers::standard_headers` —
the same code a server validates with, so client and server cannot drift.
`src/tools/mcp/http.rs` attaches them at the one point that already holds the
message, because what makes them useful is that they *agree* with the body: a
server that enforces them answers a disagreement with a `HeaderMismatch` naming
which field mismatched.

Enforcement varies, and that asymmetry is worth knowing: ferritin accepted
requests without them for as long as efference sent none, because ferritin is
built on the same mcplease whose server half does not validate them. Sentry
rejects them. A server built from the same library as the client will not catch
this class of bug.

### Mount budget and errors

Each provider has a 30-second budget for negotiation, the initialized notification
when needed, and every page of tool discovery. HTTP connections are lazy, so this
budget includes DNS, TCP/TLS establishment and credential renewal during a request.
Stdio process creation and boot's initial stored-credential loading/refresh precede
the budget; the child process's startup after spawn counts against it. Browser authorization
also runs outside the budget, followed by a new mount attempt. Boot mounts providers
sequentially, with a separate budget per provider.

A mount error begins with the JSON-RPC method that was pending (`during initialize:
…`), followed by the transport's error chain; a timeout's error includes the pending
method.

The HTTP client and its connection pool are process-wide; MCP protocol/session state
and the tool-table snapshot remain per mounted provider. A stateless server still
receives discovery and tool-list requests for each mount; there is no shared tool-table
cache.

### A declared server that does not mount stops the boot

`optional = true` on a stanza opts out; the default is that a mount failure
fails the session boot, naming the server and the reason. Declaring a server is
the operator's statement that this session should have it, so starting without
it produces a session missing a capability nobody knows is missing — and an
agent that answers "I can't do that" to a request the config provides for.
Boot is also the moment a human is present to fix it.

The flag is one boolean rather than a taxonomy of failure kinds: an uninstalled
command, an unreachable host, a TLS failure, a server awaiting authorization,
and a server writing non-JSON to its stdout all collapse to "did not mount".
Which one it was belongs in the message, not in the config surface. The default
is the strict setting deliberately — an opt-*in* to strictness is one nobody
remembers to write, so the safe behavior is what you get for free.

An optional server that fails is reported in two directions, because both
parties need it and neither can infer it:

- **The operator**, on stderr at every launch — not only the launch where it
  first broke. A config entry that quietly does nothing is the papercut this
  exists to prevent.
- **The model**, as the last section of the frozen system prompt
  (`mcp::unmounted_section`, spliced by `env::system_prompt`). Without it the
  model reads its tool table as the whole truth. With it, "that server is
  configured but did not connect: `<reason>`" replaces "I can't do that".

This is why mounting happens *before* the system prompt is built in
`src/bin/efference/serve.rs`: what failed to mount is part of what the session
must know, and the prompt is frozen once at boot (docs/log-and-projection.md).

### The client protocol, and what a transport is left holding

Wire protocol and serialization types both live in `mcplease`, taken with the
`client` feature. `mcplease::client::ClientProtocol` builds each request —
including the per-request `_meta` (protocol version, client identity,
capabilities) that revision `2026-07-28` requires, and that a server on any
revision reconstructs as its `RequestContext` — and classifies each arriving
message as a `Reaction`: a result to correlate by id, a reply to send (`ping`
answered, everything else refused as method-not-found, since efference declares
no client capabilities), a progress tick or a server message to route (below),
or nothing. `mcplease::client::Negotiation` runs the
`server/discover` probe `2026-07-28` introduced and falls back to the stateful
`initialize` handshake when a server answers that it has no such method —
which is what deployed servers do today. Neither type performs I/O.

That leaves `src/tools/mcp.rs` one loop — `Session::round_trip`: send a request, read
frames until the response with a matching id arrives — shared by both
transports, and leaves the transports themselves as framing alone
(`src/tools/mcp/stdio.rs` reads and writes lines; `src/tools/mcp/http.rs` POSTs and exposes
whatever the server answered with, one JSON body or a stream of SSE events, as
a source of frames). Requests are strictly serialized — the loop issues one
tool call at a time — so there is no demux task. Mounting is negotiation, which
also records whether the server offers resources, then a paginated `tools/list`.

The scope is every valid server-side interaction around a tool call; reading
resources is its own tool (below). A `tools/call` opts in to progress (`_meta.progressToken`, the
request's own id) and each `notifications/progress` tick renders one line on
the call's live-output sink — pre-commit, never projected: progress is
liveness about a call running now, and the only reader it can serve is a
watcher. A `notifications/message` line becomes an inbox notification (source
the server, slot `mcp:<server>`, [inbox.md](inbox.md)) at every level; the
channel's noise level is unmeasured, and level-gating is the revision if a
chatty server proves noisy. An operator interrupt sends
`notifications/cancelled` for the abandoned call — on a single-channel
transport, where over streamable HTTP the dropped response stream is itself
the signal — and a response that still arrives is skipped by id. Everything
else stands as above: `ping` answered, undeclared capabilities refused
method-not-found, `tools/list_changed` noted and left alone (the table is a
mount snapshot). A server's chatter before it is mounted is dropped to the
debug log: negotiation and discovery run quiet, with no call to annotate and
no sinks that early.

Unlike the embedded path, the tool table is **discovered at runtime**, which
creates a cache hazard the embedded path never had (the server can change its
list between — or during — sessions). The discipline: the table is a
**snapshot at mount**, sorted by tool name (a server may reorder), converted
to `ToolDefinition`s the same way, and frozen for the session; a
mid-session `tools/list_changed` does not change the wire. Every failure — a
server that won't start is skipped with a warning at boot; a call that fails,
times out, or hits a dead server — lands as an `is_error` result, so a
`tool_use` is never orphaned. A `tools/call` result is decoded as
`ToolCallOutcome`, which discriminates on `resultType`: an *interim* result
(the server asking for elicitation or sampling, or shedding load and asking to
be retried) would otherwise deserialize as a complete result with empty
content. efference declares no client capabilities and does not re-issue, so an
interim result lands as an `is_error` result naming what the server asked for.

Both revisions are reachable: a server that answers `server/discover` is
mounted statelessly (no handshake, no `notifications/initialized`), and one
that does not gets the handshake. Loopback tests in `src/tools/mcp/test.rs` cover
each path.

Tool names on the wire are namespaced `<server>__<tool>`. Two underscores are
legal in the API's tool-name alphabet, absent from every embedded tool name,
and the config validates server names against the same alphabet — so
collisions across N user-provided servers are structurally impossible rather
than guarded case-by-case.

Because `__` is what resolves the boundary in every direction, a server name may
not itself contain one — `_` is legal, `my__server` is rejected at validate.

The server's own tool names are not validated at config time — the MCP spec permits
characters (a dot, say) and lengths the request alphabet does not, and the namespace
prefix counts against the ceiling. So the frozen toolbox is checked against the
session's dialect at boot (`Toolbox::illegal_names`, `WireDialect::tool_name_problem`):
one alphabet, `[a-zA-Z0-9_-]`, and a ceiling of 128 characters on Messages or 64 on
Responses. An offending name fails the boot, reported in its display form with the
reason, rather than the first turn failing with a 400 that identifies nothing. Names are
not rewritten: a mapping would have to hold across the advertised definition, the
returned call, dispatch, the log, and replay, and the operator can rename the server
or turn the tool off instead (`"server.tool" = { enabled = false }`; the check runs on the
toolbox after `[tools]` has filtered it).

The alphabet has no separator that reads as one to a human, so the TUI renders
the boundary as a dot — `ferritin__get` displays as `ferritin.get`
(`names::tools::display_name`, applied at the two transcript sites that print a tool
name). The dotted form is never on the wire or in the log. It *is* the config's
spelling, since an operator types what the TUI shows them: a `[tools]` key is
resolved to the wire name at validate (`config::tools::validate_tools`), so a grant
is still stored and matched as exactly one name. Only the first dot is the
boundary — a server's own tool name may contain dots (the MCP spec permits them),
so `"ferritin.admin.tools.list"` resolves to `ferritin__admin.tools.list`. The
built-ins carry no prefix on the wire, so their key names the namespace the
display leaves implicit: `"efference.read"` resolves to `read`.

Every human-facing surface uses the dotted form: the transcript, the session drawer's
policy labels (including pending proposals, so a proposal reads and sorts as the
grant it becomes), and the config file the auto-persist write-back produces.
The wire and the log keep the underscores — the dot is applied at each display
boundary and undone on the way back in, so exactly one name is ever stored or
matched.

Server-wide clearance is a namespace's bare key — `ferritin = { granted = true }`
clears every tool that server advertises, and `efference = { granted = true }` the
built-ins, whose unprefixed wire names sit in the `efference` namespace
([permissions.md](permissions.md)).

One known gap: the offline `wire` dev view does not mount connected providers
(mounting spawns processes), so a session with `[mcp.servers.*]` sends more
`tools[]` than that view shows.

### Resources: one tool per server, in efference's namespace

A server that negotiates the `resources` capability gets one more tool,
`resources__<server>` (`src/tools/mcp/resources.rs`), appended after its own sorted
tools. Called without `uri` it lists every page of `resources/list` and
`resources/templates/list`, each entry's URI first because that is what the model
passes back. Called with a `uri` it sends `resources/read` with the URI exactly as
given — expanding a template is the model's — and renders the contents the way an
embedded resource in a tool result renders (`render_result`), so a resource reads
the same whichever way it arrived. Reads opt in to progress, and the operator's
interrupt cancels them like a tool call.

The name sits in efference's own `resources` namespace, not the server's. A server
chooses its own tool names, `resources` included, and the MCP name alphabet is a
superset of the API's, so no character could mark a name as efference's; a
namespace can, because no declared server may take one of efference's
(`config::BUILTIN_NAMESPACES`). In the `[tools]` table it is on with its server —
declaring a server is the request for what it serves, resources included, as for its
tools — and authorized apart from the server's tools: `"resources.<server>"` for one
server, `resources` for every server, while a grant on the server's own namespace does
not cover it. Either key turns it off with `enabled = false`. A `"resources.<name>"`
key naming no declared server fails the file and lists the declared ones
(`ValidationError::ToolResourcesServer`): it would match nothing, and the likely
cause is a server renamed in one place and not the other. The spotter's brief still
names the server the read goes to.

A missing resource is an error result pointing back at the listing, on either the
current `-32602` or the `-32002` earlier revisions used. Every other failure — a
protocol error, an interim `input_required` result (efference supplies no input), a
listing whose cursor repeats — is an error result too, so the `tool_use` always
gets its pair.

### Duplicate tool name rejection: filter and guard

The API rejects duplicate tool names with a 400, so the mounted set must be
unique. fs-mcp's `move` and `delete` are listed in the `hidden` filter passed to
`McpServer::from_state`: they earn nothing over `bash`'s `mv`/`rm` and are not
worth the tool-doc tokens.

A `mounted_toolbox_advertises_unique_tool_names` test in `src/tools.rs` guards
against future collisions as new servers or tools are added.

## The session scratch dir and `$TMPDIR`

Boot mints a private per-session scratch directory (`<system-temp>/efference-<rand>/`,
mkdtemp-style: random name, create-or-retry, mode `0700`) and projects that one value
three ways — the env var, the path grant, and the expansion value are all views of it:

- **`$TMPDIR` in every tool child.** The foreground `Bash` spawn and the process monitor's
  background spawn both override `TMPDIR` in the child environment. The ecosystem
  already respects it (`mktemp`, `std::env::temp_dir()`, Python `tempfile`), so
  incidental and deliberate temp files land in the sanctioned dir with no agent
  awareness required.
- **Always granted rw** — inserted into the path grants alongside the self-surface
  carve-out stack ([permissions.md](permissions.md)). It lives outside `.` and outside
  the session dir, so it collides with neither the operator's grants nor the deny. The
  spotter's scope block additionally renders the alias line (`$TMPDIR` → the literal
  path), because a *bash* move writes `$TMPDIR/…` and the shell expands in-child — the
  spotter sees the variable, and the alias is what connects it to the granted path.
- **Expanded in structured tool paths** (`src/tools/expand.rs`). Bash gets the variable from
  the child env; `read`/`write`/`edit`/… don't go through a shell, so the loop expands
  `$NAME`/`${NAME}` in their *path fields only* (per the same `path_spec` key map the
  classifier uses — file content is never rewritten) at one choke point upstream of
  classify/spot/exec, so the fast-path, the spotter, and the executor all receive the same
  expanded literal. Expansion is against a frozen boot-time map whose exposed set
  starts at exactly `{TMPDIR}`; an unlisted or undefined name is a hard error paired
  to the call as an error result — never expand-to-empty, never leave-verbatim
  (`$$` escapes a literal dollar). The grant check stays post-expansion: expansion
  resolves the name, `path_granted` resolves the permission on the literal.

The logged `tool_use` keeps the variable form the model wrote; only the in-flight call
is rewritten, so projection determinism is untouched. Lifecycle: deleted on session
end by the session runtime; `--keep-scratch` retains it as a post-mortem artifact.

## Open items

**cargo-mcp** is not embedded, and needs no embedding: as a stdio binary it
is one `[mcp.servers.cargo]` stanza away (the connected path negotiates down
to its protocol revision; no `mcplease` version alignment required). It
remains off the critical path per the taxonomy above — mount it when driving
cargo through bash shows real friction.

**Forwarding, renaming, and subsetting MCP tools** (the progressive-reveal
dimension of which of a server's tools reach the wire) is unsettled. Tools are
currently exposed as-is after the hidden filter; per-session or per-turn
subsetting is tracked in the backlog.
