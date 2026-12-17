# Operating a session

You are supervising a running efference session. This is what you can see, what you can
change, and what each situation calls for. It is written for whoever is at the controls —
a human with a terminal or an agent with a socket; there is no privileged client, so the
same surface serves both.

The rest of `docs/` describes how the harness is built. This one describes how it is
driven, and it is refined from use rather than written ahead of it. It is the human
operator's document and is not compiled into the binary; a session supervising the agents
it creates in-session reads `efference://guide/supervising` (`assets/guide/supervising.md`,
[context.md](context.md)).

## The command groups

A bare `efference` is the terminal client: setup on a machine with no configuration,
otherwise the picker, or an island when no host runs (below). `--name <id>` attaches to
that session without asking. `efference --host` is the host instead, with the flags only a
host takes beside it: `--socket` (the bind path), `--public-url`, `--tls-cert`,
`--tls-key`, `--open` ([web-bind.md](web-bind.md)); `--bind` is global and reaches the host
or the island alike. Neither `--host` nor `--name` is accepted beside a subcommand. How the
TUI draws is not a flag: `theme`, `images` and `frame-cost` under `[tui]` in
`~/.efference/config.toml`, read by whichever surface draws it ([tui.md](tui.md)).
Whether a host checks for a newer efference is `[updates] check` in the same file, which
`efference setup` asks about ([update-check.md](update-check.md)). `efference --version`
prints the version, the build's git revision and its cargo profile. `efference --help` lists the subcommands a person types, `setup`,
`auth`, `connection <name> login` (logs a ChatGPT connection in through the running host with
OpenAI's device-code flow: prints the page and the code, opens the page, and waits until the
code is entered; [transport.md](transport.md)), `devices` (the browsers and scripts enrolled at the web bind: list them and the
browsers waiting to sign in, `approve` a waiting browser's code, `add`, `revoke`;
[web-bind.md](web-bind.md)), `check`, `update` (`update --check` asks efference.net once
whether a newer version is out and prints the install command when one is;
[update-check.md](update-check.md)), and `licenses` (prints the third-party
licence notices; [README.md](README.md#third-party-licenses)), beside the groups below.

- **`efference control <verb>`** — the calls that drive a *running* session. The agent
  verbs: `create` (a session in a working directory, this process's environment as its
  base, optionally with its first message), `message`, `decide`, `interrupt`, `archive`
  (stop one and the sessions it created, keeping the logs for a later resume), `status`,
  `transcript`, and `settle`. Then the operator's route verbs, each one control-API call
  over the session's control channel ([control-channel.md](control-channel.md)): `state`,
  `pace`, `title`, `background`, `proposal`, `review-level`, `supervisor` (set or clear
  which session supervises another), `notify` (with a label and a slot, for scripts),
  `entries`, and `image`. `--host-socket <path>` names the host every verb addresses
  (as on `mcp`); without it the host is at `~/.efference/host.sock`. A named session
  (`--agent`) resolves through that host, from any directory; the verbs that act on an agent (`message`, `decide`, `interrupt`,
  `transcript`) require `--agent`, `archive` takes the id as its argument, and a verb that
  takes it optionally and gets
  none drives the one session the host lists in this directory. `status --output json`
  prints the `StatusView` instead of the rendered text: one object for an agent, an array
  for the overview. `status --follow [--agent <id>]…` prints each followed agent's status
  block as it stands, then one block per new decision point by `wait`'s rule (a working
  status prints nothing), blocks separated by a blank line and stdout flushed after each.
  It exits 0 once every followed agent has ended, after printing its end, and non-zero
  with a one-line error on stderr when the host stops answering; it runs the same
  follower as `wait` and the status streams, so a script or a shell-capable agent reads
  the sequence a `Monitor` would.
- **`efference mcp`** — the agent verbs, with `wait` in place of `settle`, and the room
  verbs, served as an MCP server over stdin/stdout, a status stream per agent on loopback
  (below), a follow stream per joined room, and a combined Monitor for direct messages and
  rooms ([rooms.md](rooms.md)).
  The MCP server also advertises and reads the `efference://models` resource and
  its query template ([model-catalog.md](model-catalog.md)). The verbs are written once as mcplease tools (`src/clients/control_tools.rs` and
  `src/clients/control_tools/`, one file per tool) and listed by three tool sets — the command
  line's, the stdio server's, and a hosted session's own toolbox (below) — so the paths
  cannot drift apart ([tools.md](tools.md)).
- **`efference dev <verb>`** — instruments for developing efference itself: `wire`,
  `gallery`, `triage`, `spotter`, `spotter-log`, `spotter-request`, `spotter-eval`, `cache`, `view` (a recorded log in the TUI, inert), and `open`, the
  web-bind sign-in-link mint ([web-bind.md](web-bind.md)). Compiled under the `dev`
  cargo feature, which is in `default`; a release build passes `--no-default-features`.

`--name` belongs to what names a session to attach or read: bare `efference` (attach),
and the `dev` readers (`cache`, `stops`, `digest`, `compact`, `view`), where it is the
positional's other spelling; `control create --name` is the id a new session takes.
`--socket` is the host's bind path, beside `--host`. `control` and `mcp` take neither;
`--host-socket` addresses a host.

### Mounting the control tools in another harness

`efference mcp` speaks newline-delimited JSON-RPC on stdin/stdout and blocks until stdin
closes, which is the transport a locally-spawned MCP server speaks. A Claude Code
`.mcp.json` mounts it with:

```json
{
  "mcpServers": {
    "efference": {
      "command": "efference",
      "args": ["mcp"]
    }
  }
}
```

The mount addresses the host, not a session: nothing is resolved at startup, so the
host need not be running yet and the mount outlives any one session. The host is at
`~/.efference/host.sock`, or at `--host-socket <path>`.
Every verb but `create` takes an `agent` id — what `status` lists and `create` returns —
and `message`, `decide`, `interrupt`, `archive` and `transcript` require it: the tool
schema marks it required, and a call without one is refused before the tool runs.
`status` with no agent is the overview of every session on the host, and `wait`'s `agent`
adds one to the watched set. The mount has no default session. `message`'s `agent` may
instead be a mount's public address (`<harness>/<pair>`, shown in room presence and on
its posts), which sends that mount a direct message rather than a turn; the other verbs
take session ids. The server's
`instructions` and each tool's description are
written for the model reading `tools/list`; the behaviour hints say which tools read and
which mutate, since the spec's defaults are pessimistic and a mounting harness's approval
UX reads them. The mount is an operator client: it drives every session, so its
`message` is the target's next user message, attributed to the `<harness>/<pair>`
address the client's registration claimed, and its `decide` is recorded under the same
address (docs/control-api.md). One exception: while the target is asking a question,
a message that does not name the question with `reply_to` is left as a note in its
inbox instead — the question stays pending, the target reads the note at its next
triage point, and `reply_to` remains how an intentional answer is sent
(docs/tools.md). Its `decide` with `escalate` goes to the operator: the driver is on
the operator's side, so escalating asks the person. Every answer is plain text: a status, or one sentence saying what
the call did.

`wait(agent?, timeout_s?)` waits on the mount's **watched set**: the agents it created,
and any a `wait` named with `agent`, each watched for the life of the mount process
(`src/clients/control_tools/watch.rs`). The mount follows each watched session's `status` topic
with one task holding `GET /events?include=state:status` on it, and reopens the stream
when it drops while the host still lists the session ([control-api.md](control-api.md)).
For each session it keeps the last status it showed. A status is new when it is a
decision point the mount has not shown for that session: compared by the condition's
kind and what tells two of that kind apart — the held call (and who decides it), the
question's handle, the idle's closing message — so a second gate, or an idle after
another turn, is new. A working or starting status is never new, as `running` is never
posted to an in-session subscriber ([tools.md](tools.md)). A session the host no longer
lists has ended: `wait` reports `ended` once, then drops it from the set.

`wait` answers with every new status at once, each rendered for the mount as `status`
renders it, and marks each shown; with none, it waits until one arrives or `timeout_s`
passes (100 s when omitted; any larger value is accepted). On expiry it says nothing is
new after that many seconds and gives each watched agent's status line now, marked as not
new, rather than an error, so a caller never has to tell "still working" from "the socket
broke". With nothing watched, a mount that holds a room identity waits for a direct
message rather than refusing; one that holds none refuses and names the two ways to watch
an agent. An `agent` the host does not hold is an error naming what it holds. `create`'s
answer over the mount says the new agent is watched. Claude Code moves a long MCP call to
a background task and wakes on its result, so a long `timeout_s` (600) is safe there;
other clients keep it under their own tool-call timeout.

A mount's `wait` also hands over its direct messages ([rooms.md](rooms.md)). A queued
message goes first, so it is never held behind a status wait; after that the call waits for
either a new status or a new message and answers whichever arrives first, a message as
`direct from <label>: text`. The take is destructive and the combined Monitor reads the
same inbox, so a `wait` and an open Monitor split the messages rather than both receiving
every one. When its bound passes with neither, it answers that there are no new direct
messages.

The mount also serves each agent's **status stream**: a WebSocket for a client that
turns each frame into a notification (`src/clients/control_tools/stream.rs`). Claude Code's
`Monitor` tool is one such client: it opens a `ws://` URL and surfaces each text frame as
a notification in the driver's conversation, a multi-line frame as one notification with
each line's leading whitespace trimmed, and the close as a line of its own. `create`'s
answer over the mount and `status(agent, follow: true)` give the URL,
`ws://127.0.0.1:<port>/<token>`, on a `follow:` line with instructions to open a `Monitor` on it.
The server binds `127.0.0.1:0` when the first URL is asked for and serves until the mount
exits. Each agent has one token, 256 random bits in URL-safe base64, minted at the first
request for that agent and given again on every later one; it is valid for the mount's
life. A path that is no stream's token is a 404, and a request to a stream's path that is
not a WebSocket upgrade is a 426. The stream takes no input: the client's frames are read
only to answer its pings and hear its close.

Each connection follows the agent's `status` topic with its own follower, the one `wait`'s
watched set runs. Its first frame is the agent's status at connect, whatever it is, so a
client that reopens the URL — a `Monitor` expires after at most 30 minutes — starts from
where the agent stands. After that it sends one frame per new decision point, by `wait`'s
rule, and nothing for a working status; each frame is the status as `status` renders it
for the mount. A connection keeps its own record of what it sent: it marks nothing shown
for `wait`, `wait` takes nothing from it, and two connections to one URL each get the
whole sequence. When the agent ends, the stream sends its ended status and closes with
1000. When the follower's stream drops and the host cannot be listed, it closes with 1011
and a reason saying the host is unreachable, so a closed stream never reads as an agent
still working.

`rooms__list(follow: true)` is the second kind of Monitor URL: one connection carrying the
mount's direct messages and every joined room's new posts, labelled `direct from <label>:
text` and `room <name>: …` ([rooms.md](rooms.md)). It starts each joined room at its head
on connect, stops a room's frames when the mount leaves it, and keeps direct messages
flowing; status streams and per-room follow URLs are separate.

Same-user processes can already reach the host socket, so the stream opens nothing new to
them; another local user needs the token, which appears only in the mounting client's own
transcript. The server instructions teach the pattern (a `Monitor` on the `follow:` URL in
Claude Code, `wait` for other clients) and name no URL: a client folds them into its
system prompt as fixed text, and a per-launch port and token would change that text on
every launch.

The command line holds no mount between calls, so it keeps `settle`, which blocks until
one agent reaches its next decision point and prints its `/state`. The host caps each
wait at 300 s and marks a capped answer `efference-settled: false`; the client re-polls
it until the session settles or `timeout_s` runs out, measured from the start of the
call. An omitted `timeout_s` has no bound.

### The control tools inside a session

A session created on a host also mounts the agent verbs in its own toolbox, under the
wire names `agents__<verb>`: `agents__create`, `agents__message`, `agents__decide`,
`agents__interrupt`, `agents__archive`, `agents__status`, `agents__transcript`, and
`agents__hand_off`. The session's model can commission a child, message it, decide its
gates, read its status or transcript, and end it, without an operator relaying between
them. The calls reach the host in-process and carry the calling session's id, so a
message lands on the child as `session[<caller id>]`, which the child reads as
`<caller id> (agent):` ([control-api.md](control-api.md)).

Two rules are enforced by the mount, not by config. A session is never its own target: a
call naming the caller, or naming no `agent`, is an error. And a session *drives* only
the sessions it created, those it supervises ([permissions.md](permissions.md)), and its
own predecessor: `decide`, `interrupt` and `archive` apply to those alone, and `message` to
one is its next user message, while `message` to any other session is a
note in its inbox, which it may set aside. The answer says which. An `agents__*` target
resolves by its id in any project on the host, while `agents__status` with no agent lists
only the sessions sharing the caller's `.efference/` base: a session in another project
is reached by an id the operator gives, and what it receives names the sender's project
— `<caller id> (agent in ~/code/other):` for a turn, `⟢ <caller id> (agent in
~/code/other):` for a note. `create` stays inside the caller's project, since a child
runs under its own project's `efference.toml`.

`create` from a session runs in the caller's cwd with the caller's child environment as
the new session's base, and records the caller as the child's creator — the field
`GET /sessions` reports as `created_by` ([control-api.md](control-api.md)). It waits out
the child's preparation and answers with its model, directory, where its gates go, and
its status. It also subscribes the caller to the child: each time the child stops at a
gate, asks, finishes a turn, stalls, or ends, a notification naming the condition and
the call that answers it lands in the caller's inbox and wakes it ([tools.md](tools.md)).
No verb blocks in-session: a session has its own inbox to be woken through rather than a
client that must wait. The guide a supervising session reads is
`efference://guide/supervising`.
A child ends with its creator unless created `detached`. A session created in a
directory with no project config (`efference.toml`) is the setup profile, whoever
creates it: it opens with the new-user experience, which is not optional. The project
config is the session's safety perimeter, and no session works without one: the setup
profile is told to write `efference.toml` before any other work and hand off to a
session that inherits it, so the first working session already runs inside the
perimeter. There is no config-less working session to fall back to. To create a
working session in such a directory, write an `efference.toml` there first.

## Where a session lives

Creating a session mints `.efference/<id>/` and never reuses one. The id is an
`adjective-noun` pair unless `--name` supplied one, and it never changes; the
one-line title beside it in the TUI header and the session list does
([session-title.md](session-title.md)). The directory holds:

- `log.jsonl` — the append-only record; every entry, raw.
- `config.toml` — this session's live perimeter, copied once from the project template at
  boot and independent of it thereafter.

The session has no socket of its own: its host serves it under `/sessions/<id>/`. A client
verb finds a session by `--name <id>` (bare `efference`) or `--agent <id>` (`control`), or by asking
the host for the single session it lists in this directory
([control-channel.md](control-channel.md)).

## Reading the session

Each read is at its own grain.

- **`efference control state`** — the whole ephemeral picture in one JSON object: where the
  loop is (`loop_phase`) and what is in flight (`current_operations`), the pending gate,
  the inbox, running processes, token usage and cost, the pace and review-level dials, the
  **effective** policy in force, what each loop verb would answer now (`verbs`), and the
  three condition topics (`stall`, `upstream_retry`, `config_repair`). Effective, not boot: a grant made twenty minutes ago shows up here.
- **`efference control transcript --audit [--since N | --tail N]`** — what the session has
  said and done, one line per entry with its `seq`: prose in full, each call by name,
  arguments and intent, each result by size, error flag and triage verdict, never a body.
  This is the audit grain, the mechanism included (spotter verdicts, triage, config
  edits); with neither bound it is the whole log. Entries are immutable, so
  `--since <last_seq>` after a wait reads only what is new.
- **The conversation grain** — what `transcript` answers without `--audit`, over MCP,
  and in-session, and `GET /transcript` by default: prose whole with each sender named for
  the reader (`you`, `operator`, an id), and each call on one line with what became of
  it — who allowed or denied it, whether it is still running, what it saw of the result
  (`it saw 1 line: the status line`). Spotter, triage, config and
  telemetry lines are left out. `GET /transcript?seq=8.2` reads one call in full: its exact
  input, the spotter's reason and who decided the gate, and the raw result, capped at
  16 KiB ([control-api.md](control-api.md)); the tool's `seq` is the same read. Reads
  are pages of at most 40 conversation items or 4 KiB (a turn whose own lines run past
  a page — a batch of parallel calls — pages within its own sequence, the header naming
  the call that opens the next page): with neither `since` nor `tail`,
  the tool reads what is new since this reader's last read, by a read cursor its mount
  holds per agent; a reader with no cursor — every command-line run is one — gets the
  newest page, and the header indicates this, including the `since` that reads on when
  more follows.
- **`efference control entries <seq>…`** — the whole entries behind transcript lines: a
  result's complete content, a call's exact arguments. The raw window (`GET /log`) is not
  a verb: at a terminal the jsonl is the same bytes, and over MCP a window of raw bodies
  was too large to read and too small to audit.
- **`GET /events`** — one SSE stream carrying everything as it happens, in one order:
  durable log entries, pre-commit output (assistant text, thinking, tool arguments
  arriving, live process output), and whole-topic state replacements. A client holding this
  stream never needs to poll.

The TUI (bare `efference`) is the interactive view of all three; `efference dev view
<session>` opens a recorded log in the same rendering, inert. `efference --name <id>`
attaches to that session through the host that lists it here; quitting detaches, and the
session stays on the host ([control-api.md](control-api.md)). A script creates with
`efference control create` — this directory, this shell's environment, `--name`, and the
session options it takes — and attaches nothing.

A bare `efference` with no `--name` asks first
(`src/bin/efference/picker/`): an inline ratatui prompt drawn with the same list, theme and
keys as the new-session form ([tui.md](tui.md)). The top page is the entry that creates a
session here, then, when the host holds sessions whose cwd is this directory, a
`running here` separator and a row for each, then, when this directory has resumable
archived sessions, `resume an archived session…` with their count. The cursor starts on
the create entry, so `efference` ⏎ ⏎ creates a default session: Enter here, then Enter on
the form's "start session". That entry opens the resume page: every resumable archived
session here, most recently active first, under a query line that filters on title and id,
scrolling within the viewport; Esc returns to the top page, and Esc there cancels. A row is
one line in one shape wherever it appears: the title (cut with `…` to fit; the id when the
session has none), the id dimmed, then the status (`idle`, `running`) of a live session or
the age (`16m ago`, `2d ago`) of an archived one, dimmed. A directory whose log cannot be
resumed — unreadable, or one that predates the boot preamble — is not offered. The archived
rows come from `GET /sessions?state=archived` on the host, or from the
host-free scan (`src/host/inventory.rs`) when none is running
([log-and-projection.md](log-and-projection.md)); if the host's listing fails, a warning
prints and the prompt continues without them. Picking a live row is the attach above;
picking an archived one prints a `resuming <id>…` line, revives it with
`PATCH /sessions/<id> {"state": "active", "cwd": …}` — which takes seconds, since the host
re-establishes the environment and mounts the session's MCP servers
([control-api.md](control-api.md)) — and attaches the same way; picking the create entry
opens the new-session form ([tui.md](tui.md)) as a second inline viewport where the
picker's was (the picker's lines are erased first), and attaches to what it creates.
`efference control create` is the non-interactive path. Sessions the same hosts hold in other directories are
counted in a line above the menu rather than listed — attaching from here to a session
rooted elsewhere would put the TUI's directory and the session's out of step. With no live
or archived session here the prompt is skipped and the form opens directly — its one entry
would be "create", and the form has its own Esc. With no host listening, the prompt lists only the archived sessions and the create entry; an
archived pick starts an island that resumes that session instead of creating one. With
nothing archived there is nothing to pick: the TUI starts an island and opens the same form
against it, so a session is configured the same way with or without a running host. The prompt's
lines are erased once answered. Esc leaves without attaching.

**Islands** (`src/bin/efference/island.rs`, `src/host/island.rs`). A TUI that finds no host
runs its own: `efference --host` as a child process, marked an island by a hidden
`--island` the launcher passes, a session created in this directory through the
new-session form (or an archived one resumed, from the picker), and the TUI attached to it. Nothing outlives the TUI.
The host is a separate process from birth: its own OS session (`setsid`), so the terminal's
Ctrl-C and hangup never reach it; stdout and stderr to `host.log`, so nothing it prints lands
over the full-screen UI; and stdin a pipe the TUI holds and never writes. That pipe is the
ownership connection. The kernel closes it however the TUI ends — quitting, a crash, SIGKILL —
and the host reads EOF, archives every session it hosts through the path `DELETE` takes, and
then shuts down as a signal would, reaping every session's processes
([process-monitor.md](process-monitor.md)). The sessions end archived rather than interrupted, so
the picker's "resume an archived session…" entry is the way back to one, and no host reopens
them at its start. An island runs no boot resume of its own either: a session left
interrupted by a crash or a stopped host stays dormant until the picker resumes it or a host
that is not an island starts ([resumption.md](resumption.md)). A crash of the island's own
process, or a signal sent to it, leaves its sessions interrupted. Owner loss is watched from
before the host initializes, so a TUI that dies during startup leaves nothing running. No
other client carries ownership: a second TUI, the web client, or an agent attaching and
leaving does not extend or end the island. An island leaves the terminal as it found it:
while the host starts the launcher shows one status line, erased before the TUI takes the
screen, and the host's output goes to `host.log`. Echoed before the TUI, it was left on the normal screen when the TUI gave the
terminal back. The log is printed only when startup fails — the host refuses to start or
refuses the creation — where it is the explanation; by default it carries session lifecycle
and failures. A creation refusal includes its detail, and a preparation that
fails after the session is reserved shows its reason in the TUI, which opens on the
session while it starts ([control-channel.md](control-channel.md)). A setup offer that launches the session erases
its own questions first (`setup::terminal::Terminal::erase`, which counts the rows its
prompts leave), keeping only the line naming a file the wizard wrote.

**The host's terminal title** (`src/platform/terminal_title.rs`). A host whose stdout is a terminal —
`efference --host` in the foreground — sets that terminal's title to its session count,
`efference · 3 sessions`, rewritten when a session arrives or leaves (`Host::title_terminal`,
woken by the same signal as the listing stream). The title it found is saved on the
terminal's title stack at start and put back when the host shuts down. An island's stdout
is `host.log`, so it never writes one; the TUI in front of it titles the terminal instead
([tui.md](tui.md)).

**The browser island** (`src/bin/efference/island/browser.rs`) is the same launch with
`--bind`: a plaintext loopback web bind, on a port the kernel picks unless the operator
named one, which the host records once listening so its links name it
([web-bind.md](web-bind.md)). After
creating the session, the launcher mints a link over the socket (`GET /auth/link`),
points it at the session's page, and opens the browser. It is always an island, even with
a host running: this choice never adds a web bind to a host. `--bind` on any invocation
selects it — a bare `efference --bind 8080` in a directory with no host running is this
path, the same one the setup offer's browser choice takes, and without `--bind` the same
invocation starts the terminal island instead. The one flag determines the surface; there is
no verb to learn for it. The owner is the
foreground launcher, never the tab — reloads and stream reconnects cannot end it — and
the terminal holds one prompt line: `o` opens the session again, `c` copies a link, `p`
prints one, `q`, Esc, or Ctrl-C quits. Every link is minted when asked for, because a
link's claim works once and only for a minute and a half; the device token it collects is
what keeps a tab signed in, and each such sign-in is an enrolled device. Quitting erases the
prompt and ends the island as the terminal island does. Each island lives in
`~/.efference/standalone/<launcher pid>/` (`host.sock`, `host.log`), which the host removes on a
clean exit and leaves in place when it fails. The strip's leaving verb reads `quit` rather
than `detach` in the owning TUI. The island ignores the `[host]` table's web bind and
takes its address from `--bind` alone ([web-bind.md](web-bind.md)). Islands are not in
host discovery: a second client reaches one by its socket path. Where
stdin or stdout is not a terminal there is nothing to draw in, and the invocation resolves
as it would with an explicit target.

The host owns inference: `~/.efference/config.toml` names its connections and
where each credential comes from, and `efference --host` loads them once at launch —
from the secret store, or from its own environment, where `op run -- efference --host`
unlocks the vault once for every session the host will create
([transport.md](transport.md)). A creating TUI
passes model selections (`<connection>/<model>`, from the new-session form or
`control create --model`) and no inference credentials; with none, past picks apply (the project mode, else the
system-wide aggregate), else creation refuses naming the choice and the
new-session form names one. A
host with no config file refuses to start, naming `efference setup`. So does one
whose configured connections include any that cannot authenticate: the host names
each and its reason rather than starting and failing every session that touches
that provider, which would hide the problem at the moment someone could fix it.
A ChatGPT connection (`oauth`) with no login stored is the exception: it loads needing
login and a login stored while the host runs repairs it ([transport.md](transport.md),
*A connection that needs login*). `disabled = true` is how a provider stays written down without blocking a launch,
so the rule costs one setup run for a stale connection nobody uses. The check is
the host's, not the registry's — a registry describing a partly-broken world is
still a legitimate thing to build, and an offline verb naming a specific model
already fails on that model alone. A credential that expires *after* launch is a
different matter: sessions exist by then, and it is re-read in place
([transport.md](transport.md)).
The TUI session drawer's Session section names each role by connection; the host
logs the same roles at `debug` (the boot report).

**First run: `efference setup`** (`src/setup.rs`). A bare `efference` on a machine
with no `~/.efference/config.toml` runs it. With one, a directory holding neither an
`efference.toml` nor any session gets the hand-off question below; any other gets the
picker, or an island when no host is running.
Setup is a sequence of inline terminal prompts, not a full-screen view, and it
needs no host and no model: it is the one path that has to work before any
inference is configured. Per connection it asks the provider, a name, and where
the credential comes from — and stops there. **Adding a connection asks nothing
about models.** Which endpoints are configured and which model each role runs are
separate questions, and folding the second into the first asked it once per
connection while answering it at most once. A first run ends with no default model
either: the new-session form names the model, prefilled from past picks where they
apply. The spotter and triage roles are not asked: each has a default that runs, and a
new user cannot yet know what either is. The defaults editor on the management list
sets `[defaults].spotter`. `TypeSafe` is on the provider menu as a decision-model
provider backing the spotter; since it takes no turns, a first run that adds only it is
asked for another provider. A first run then asks about the web listener, and ends by
asking whether to check for a newer efference, yes preselected, and writes `[updates] check`
either way ([update-check.md](update-check.md)).

**The web listener** (`src/setup/listener.rs`). A menu of "No web listener" (first, and
what a file without a listener gets), "Local browser" and "HTTPS with a certificate". The
local path has one question, an address with `127.0.0.1:7878` suggested, and a bare port
reads as loopback. The HTTPS path has four: the certificate chain and key files (each must
read and parse as the host parses it, and the key must match the certificate, or both are
asked again), the URL browsers open, and the address to listen on, which is
suggested from that URL's name and port. Every address and URL is checked by
`HostConfig::listener` (`src/config/user_config/host.rs`), the function `efference --host`
resolves its bind with, so setup refuses plaintext off loopback, a TLS bind with no public
URL and an `http` public URL on a TLS bind at the prompt, as a launch would. Setup writes
only the four `[host]` keys, in place, and says how to start the host and sign a browser in,
with the manual's remote-access link. It does not issue or renew certificates, read the network,
or write a proxy configuration ([web-bind.md](web-bind.md)). A listener already in the file
is offered as "Keep current"; replacing it asks first, and so does choosing "No web
listener", which removes the keys. Esc leaves the file as it was.

**The local file store** (`src/setup/file_store.rs`). Before the first question of either
path, setup offers to keep secrets in a local file when it found no Secret Service at
all: the configuration has no `[secrets]` table and opening the platform store failed for
want of a D-Bus session bus or of any service on it ([secrets.md](secrets.md)). A locked
keyring, a refused or failing one, and every macOS keychain get no offer. Before asking,
setup says the contents are obfuscated, not encrypted, and links the manual's stronger
options; the question's default is no. On yes the probe keeps every value of the run in
the file store, and `[secrets] store = "file"` is added to the file.

The credential source is an environment variable (prefilled with the provider's
conventional name), a key pasted now and kept in the OS credential store as
`inference:<name>` ([secrets.md](secrets.md); the file then records only
`kind = "keychain"`), or, for a ChatGPT subscription, one of two ways to hold
that plan. What can be checked
is checked live: a variable that is set in setup's own shell is tried against
the provider, an unset one can be pasted for the check alone (sent to the
provider, never written), a key to be kept is checked before it is kept,
Anthropic offers its model listing as a menu, and a chosen model is described
from the same metadata boot reads. A rejected key or an unknown model
is said and can be kept.

**The hand-off** (`src/setup/handoff.rs`). After writing the file, setup asks
whether to set up the current directory now — in this terminal (the default), in the
browser, or not now — and says what that entails first: an agent session that looks over the project, asks a few questions,
and writes `efference.toml`, billed as ordinary use of the history default when
past picks apply, else as ordinary model use with the model picked in the form.
The wizard is free up to that point, and the question keeps the change to billed
use from happening unannounced. The terminal choice creates a session here — on a
running host, or on an island — and with no project config it is the setup profile;
the browser choice always starts a browser island (below). Not now exits,
saying to run `efference` in the project to set up; the same question is asked on
every later bare `efference` in a directory with no project config and no sessions,
so setup run in the wrong directory is recovered by changing directory. A
connection whose variable is not set in setup's own shell skips the question: the
host would refuse to launch, so setup says to export it and run `efference` in the
project. The prompts draw on `/dev/tty` when stdout is a pipe, which is what
`op run` makes it.

**An endpoint with no name in this build.** The provider menu's last entry is
"Something else", for an endpoint speaking a dialect efference already has an
encoder for at a URL not represented by the provider enum
([transport.md](transport.md)). It asks the dialect — Anthropic Messages, OpenAI
Responses, Chat Completions, or System One decisions — then the base URL (for System One, the whole
request URL, since providers spell that route differently), and refuses a URL that
is not one at the prompt rather than at host launch. Both are asked *before* the name, because the
endpoint's host is a better name suggestion than anything the flow could derive
otherwise: `https://api.meta.ai/v1` suggests the connection `meta`, which in turn
suggests `META_API_KEY` for the environment variable, so the two questions with no
conventional answer arrive prefilled anyway. The connection is written as the two
keys it is — `dialect` and `base-url` — never as a `provider` line naming
something that is not a provider name.

A described connection may leave out `auth` entirely: it then sends no credential,
which is right for a local server (`base-url = "http://localhost:11434/v1"` for
Ollama). Setup lists it as "no credential". A named provider still needs its line.

A `completions` connection takes two more keys, written by hand rather than by setup,
for the fields vendors spell differently ([transport.md](transport.md)):
`output-cap-field` (`max_tokens`, the default, or `max_completion_tokens`) and
`body`, a table merged into every request for a vendor parameter whose value is fixed
(`body = { parallel_tool_calls = false }`). `body` may not set a key the encoder
writes, the effort included: that is `--effort`'s. Either key on another dialect fails
the load rather than doing nothing.

**Defaults: which model the spotter runs** (`src/setup/defaults.rs`). `[defaults]`
has one role — `spotter` — and the editor says what it is for rather than
leaving the key name to explain itself. The main model has no default: past
picks are used when it is omitted, else the new-session form names the current
one — and an omitted triage shares the main client, so neither is anything to
configure. The role is set by picking a connection and then a model on it,
which is where a listing belongs: the connection selects the endpoint to ask,
and the credential is read from the connection's own source (an environment
variable set in this shell, or an item the store already holds) rather than
prompted for again. Where setup cannot read one, the model is typed and taken
as written.

A connection may also specify its own model for the role: `spotter-model` under
`[connections.<name>]` names the cheap model that connection's sessions use when
nothing else does. It resolves below an explicit `--spotter-model` and
`[defaults].spotter`, and above the arm's built-in default — the order is in
[permissions.md](permissions.md), and the reason a per-connection key exists at
all is that a cheap band is an account's property, not a provider's.

The role prompt starts with its current value, so the cheapest answer is Enter. An
unset spotter falls back to jev where a typesafe or OpenRouter connection
exists, else to the provider's cheap band, so that is a working configuration
rather than a gap. The first run asks no role at all: a new user cannot yet
know what a spotter is, and the new-session form names the current main model.
Declining the whole visit is a complete answer and writes no `[defaults]` at
all: `src/config/user_config.rs` treats the table as optional, and an omitted model
with no past pick is a refusal naming the choice.

**Managing what is already there** opens on a top level of four entries —
Connections, Default spotter, Update check, and Web listener — each summarizing itself, because they
are separate concerns and a list that mixed them is what made the model questions land
on every connection. Picking Connections gives the row list below. Update check asks the
update question again, preselecting the file's answer; a file with no answer is asked it
on Done, once whatever the visit was for is finished.

The subscription's two ways are asked as one question, since both use the same
Plus or Pro plan: piggyback on Codex's cached login (`kind = "codex-cache"`,
which needs Codex run often enough to keep the token fresh), or log in here
(`kind = "oauth"`: the browser opens, the grant is kept as `oauth:<name>`
([secrets.md](secrets.md)) and refreshed from there, and Codex need not be
installed). An unavailable way is listed with its reason rather than hidden — no
Codex cache to read, or no store to keep a grant in — and when neither is open
setup says both reasons instead of drawing an empty menu. A login that does not
finish is offered again and records nothing when declined, since a connection
naming a grant that is not there fails at host launch.

The file is written `0600` under the owner; an existing
file keeps its entries, comments, and standing `[defaults]`, and a name already
in it is refused at the prompt. Esc or Ctrl-C at any prompt cancels without
writing the file. The secret store is written as the run goes — a pasted key when it is
kept, a ChatGPT login when it finishes, a stored secret when its removal is confirmed —
so those changes stay. `SecretWrites` (`src/setup/secret_writes.rs`) keeps the list,
and the cancellation message names each item saved or removed, or is "nothing was
written" when there are none. `--config <path>` writes elsewhere.

**The connection rows** (`src/setup/manage.rs`). With a config file,
setup opens on the top level rather than on the provider menu, and its
Connections entry lists what the file has — one row
per connection with its name, provider, and a readiness note read locally
(the variable is set, the stored item or login is there, the Codex token's `exp`
has not passed; nothing is asked of a provider, since the list is drawn on every
run) —
plus adding another and finishing. A row offers:

- **Edit**, per kind. An API key can move between the environment and the store,
  or be replaced by rerunning the same credential prompts the add path uses; a
  `codex-cache` connection has no storage to move, so it re-reads instead, and an
  `oauth` connection offers re-authorize where the key kinds offer move: a grant
  is not a value that can be exported to a variable. Moving
  a variable *into* the store needs no paste, since setup already read the value
  for the readiness note — unless the variable holds a `<scheme>://…` reference
  (an `op://…` that a resolver expands at read time), which is refused, because
  storing the variable's literal value would put the unexpanded reference in
  the keychain. The reverse is never spelled as a move: the stored value is
  revealed, the config is switched to a variable, and the stored copy stays
  unless separately cleared — a provider key is shown once at creation, so the
  stored copy may be the only one.
- **Rename**, which also moves the stored item when its name was implicit
  (`inference:<name>` or `oauth:<name>` follows the connection): written under
  the new name, read
  back, and only then removed, so an interruption strands a copy rather than
  destroying the only one. An explicitly pinned `name` is left alone.
- **Disable**, writing `disabled = true`: the connection keeps its models and
  credential source and is never a candidate. `load_credential` is not called
  for it, so it is unavailable by the same mechanism as a credential that failed
  to load.
- **Delete**, which also offers to clear the stored item, never silently.

Disable and delete share one prompt about `[defaults]`, because `[defaults]`
treats them identically: naming a disabled connection is an error at load, as
naming a deleted one is, and both stop the host rather than the one role that
named it. The check reads the declared flag and never a credential's load
result — a config describes itself, and a credential that failed to load for an
outside reason is not a config error. The operator is told which role is
affected and offered a new target; leaving it dangling is allowed and says what
it costs.

A connection setup cannot read whole — an unrecognized `auth.kind`, a missing
`provider`, a non-boolean `disabled` — is an error naming it, not a row left
out. The connection it cannot parse is the one most likely to need repairing,
and a shorter list looks complete; the kinds also grow, so a newer file read by
an older build says it is not understood rather than hiding it.

```toml ~/.efference/config.toml
[defaults]
spotter = "work/anthropic/claude-haiku-4-5"

[connections.work]
provider = "openrouter"
auth = { kind = "env", key = "OPENROUTER_WORK_API_KEY" }

[connections.personal]
provider = "anthropic"
auth = { kind = "keychain" }   # the store's inference:personal item

[connections.codex]
provider = "openai-codex"
auth = { kind = "codex-cache" }   # the login Codex CLI keeps
spotter-model = "gpt-6-luna"      # this account's cheap band, when it is not the arm's default

[connections.chatgpt]
provider = "openai-codex"
auth = { kind = "oauth" }         # the store's oauth:chatgpt grant
```

`env_hook` is the same file's other top-level key, and it decides the environment
a session launched **without one of its own** starts with — a `POST /sessions`
that omits `env`. The terminal form, `agents__create` and `hand_off` all send
their own and are unaffected; the web form and any script that leaves it out get
the hook. It
is an argv, invoked directly with the session's directory set on the subprocess,
whose stdout is the complete environment as NUL-delimited `KEY=value` records; an
empty array is refused rather than read as "no hook" ([env.md](env.md)):

```toml ~/.efference/config.toml
env_hook = ["mise", "exec", "--", "/usr/bin/env", "-0"]
```

Two things it deliberately does not do: it does not guess a shell, so shell syntax
needs a shell in the array (a Nushell or direnv recipe spells one explicitly), and
it does not merge — a variable the host had and the hook did not report is absent.
With no `env_hook` a session inherits the environment the host process started
with. Nothing here loads your shell configuration for you: if you want that, name
the command that does it.

A fourth read is offline, about spend rather than content, and a developer's instrument
rather than an operator's: **`efference dev cache`** folds a
session's `usage.jsonl` into a prompt-cache read rate per request origin, separating the
cold reads with known causes (session boot, a cross-model replay, an idle gap past the
cache TTL) from the ones without, and reporting the longest run of the latter. Where
the provider named a cause, it counts those by reason as well — `tools_changed`,
`system_changed`, `messages_changed`, `model_changed`, held apart from the reasons that
mean no comparison happened — which is the one thing the token columns cannot supply. With
no argument it reads the most recently written session; `--all` sweeps the corpus, which is
where a rate is worth comparing against. It needs no daemon and no network.

**`efference dev stops`** is its sibling over `log.jsonl`, about turn endings rather
than spend. A turn ends when the model emits no tool call, which is the harness's only
way to put a question *and* its only way to say the work is done, so the ending alone
does not indicate which was meant. The *next* turn's content does: an ending is
`question` when the parting prose asked one, `answered` when the reply supplied
something, `final` when nothing followed, and **`barren`** when neither — the model
asked nothing and was told nothing, so the round trip incurred a request and a cache
write without information. It takes the same session argument and `--all` sweep, and
reports the longest run of barren endings, since a run is the shape a stalled session
makes where a scattered few are ordinary. A record-only assistant entry
(`excluded`: a failed request, or an empty completion the loop asked again) is not an
ending — the model said nothing — so a reply to it is not counted. `ask` calls get a second table: each reply graded by the same test —
answered or barren — with interrupted and unanswered asks counted but not graded, so a
stall moved into a tool call ("Proceeding with X, OK?" → "sounds good") stays visible.
The classification is `log/stops.rs`.

**`efference dev models {connection}`** reads a provider's answer to *which models
do you serve*, over a connection named in `~/.efference/config.toml` and resolved
the way a session's would be — the same file, the same credential, no daemon and
no session. It prints each listing route's status, size, and `ETag`, and the
entries where it recognizes the shape (`data[].id`, or the Codex backend's
`models[].slug`). For the two OpenAI arms it reads both routes, so one run shows
whether each catalog accepts the other's credential; `--url` adds any route, which
is how the subscription backend's `client_version` gate is visible, and `--raw`
prints bodies verbatim for piping. It reads the routes directly, never through the
Codex arm's five-minute catalog cache, so its output is the provider's answer at
the time of the run (docs/transport.md).

**`efference check [path]`** is the other no-daemon verb, and it is about the template rather
than a session: it parses `efference.toml` (or the path given), applies the soundness
checks a session boot applies, resolves every `[context]` entry from the current
directory (`exec` entries included), and mounts every `[mcp.servers.*]` stanza to
enumerate each server's advertised tools against the file's `[tools]` table — the computed
trust perimeter, so the grant is written with the tool table in front of it. Mounting
reuses stored credentials and never runs the authorization dance; a server that needs
authorization is reported, not authorized. It prints the grants and the preamble's byte
count, or the boot-time error with a non-zero exit. It also notes a `[commands]` table with
`bash` left disabled, and a `[paths]` table with none of the built-in file tools enabled, naming
the absent capability in each: a command stance is read only against a `bash` call, and a path
grant is the fast-path clearance for the path-bearing tools, so either table can describe a
capability the session does not have. Enablement there is `Config::tool_enabled` — the decision
boot mounts the toolbox by — and the note moves neither the verdict nor the exit. A required
server that does not mount
fails the check, same as boot; an `optional = true` one is reported and tolerated
(docs/tools.md). It is the terminus the new-project guide names for a "set this project
up" task, so a session asked to do that has something to run that is not a session.

Two things worth knowing about what you see. Tool output on the transcript is the **raw**
result — the model's copy has been focused down by a triage pass, so what you read and what
it reads differ, deliberately. And the pace dial (below) is operator-view state that is
never logged and never projected, so slowing or holding a session leaves no trace the model
can perceive.

## The gate

When a call is not cleared by policy, the loop blocks and `state.gate` names it: the call
id, the tool, its input verbatim, and — when the spotter ran — its one-line reason. Four
decisions resolve it:

| decision | effect |
| --- | --- |
| **approve** | run this call, once. No policy changes. |
| **abort** | reject it; the turn unwinds. |
| **redirect** | reject it, and send text to the model as the next user turn. |
| **config_edit** | change the rule, then re-check *this* call against the new one. |

`efference control decide <seq> allow` sends the first; `deny` sends abort, and
`deny --message <msg>` sends redirect. `<seq>` is the held call's transcript handle, which
the status names. `escalate` decides nothing: the call stays held, marked with who
escalated it and the `--message` as a note, and the operator is pushed
([permissions.md](permissions.md)). A supervising agent's escalation is sent to the operator
the same way once no supervisor above it is left. In the TUI, an empty composer approves and any text redirects; the
strip's `abort` aborts.

**What approving scopes: this call, and nothing else.** There is no "allow this kind of
thing" in an approval. A call that comes back needing a correction — a `write` refused
because the file exists, retried with `overwrite: true` — is a *new* call and gates again.
Six approvals for two logical writes is what that looks like from the outside, and it is
working as designed: the mechanism has no way to know the second call is the first one
fixed. If you find yourself approving the same shape repeatedly, that is the signal to
change the rule instead (below), not to approve faster.

**Redirect is the underused one.** It keeps the turn alive: the model reads the rejection
and your words together, in the same message, and continues. Aborting throws away the
trajectory; redirecting steers it.

## Granting instead of approving

A `config_edit` decision has one `ConfigChange`; the host writes it to the session's
`config.toml`, folds it into effective policy, and re-classifies the gated call. The call
runs only if the new rule actually clears it — the rule changes, and the mechanism
re-authorizes; no approval is included.

The vocabulary is four shapes:

- **`command`** — a bash command prefix, matched token-wise, longest-prefix-wins.
  `cargo` grants the whole program; `git log` grants only that sub-verb. Granting broad and
  carving out (`git` = clear, `git push` = deny) is available in the config file, though a
  grant made at a gate is always a *clear*.
- **`path`** — a filesystem subtree with `read`/`write`. Deeper keys govern shallower ones,
  so a narrow grant inside a broad denial works, and a narrow denial inside a broad grant
  works too.
- **`tool`** — a structured tool name. Path-bearing tools still need their target under a
  path grant, so this is half of a grant, not all of it.
- **`scope`** — replaces the perimeter prose the spotter judges against. The frozen boot
  preamble is not re-rendered; the session learns about it as a notification.

`path` and `scope` are **session-visible**: the session is told its perimeter moved.
`command` and `tool` affect it only through the classifier — the next call simply does not
gate.

A client commits a grant directly with
`PUT /approvals/:call_id {"decision": "config_edit", "change": {...}}`. The TUI does not
offer one at a gate today: its composer composes text only.

**When to grant instead of approve.** Ask whether the *next* call of this shape should also
stop you. If the answer is no — you are about to approve `cargo test` for the fourth time,
or the session needs to read a directory it will keep needing — grant it. A grant is
specific, written to a file you can read, and prunable; it is not an "always allow" mode.
The two cases where reaching for a grant is clearly right:

- **A repeated gate on the same prefix.** Grant the prefix. The session stops asking and
  you stop deciding the same thing.
- **A read-only path outside the working tree** — a dependency source, a reference
  checkout. A `path` grant with `read = true` is one edit; the alternative the harness makes
  available otherwise is copying the material into the session's scratch directory, which
  works and costs a detour.

The perimeter also moves without you: the session may **edit its own `config.toml`** to
request a change, and that write always gates for you whatever else the config allows —
including under `--autonomous`. Reading the diff *is* reading the request, and approving it
is granting it. Separately, the spotter files **proposals** for command prefixes it has
judged safe across repeated sightings; they sit inert in `state.proposals` until
`efference control proposal <seq>` (`--cancel` to drop it instead) commits or cancels
one, over `PATCH /proposals/:seq`. A session can file a proposal; it can never resolve
its own.

## The dials

- **`efference control review-level <level>`** — who reviews a call the fast path did not clear.
  `spotter_human` is the supervised default (fast path → spotter → you). `supervisor` sends
  what the spotter will not clear to the session's supervisor — by default the session that
  created it — which answers it with `decide`, or escalates that one call to its own
  supervisor and, at the top of the chain, to you; it is the default for a session that has a
  supervisor, and setting a child back to `spotter_human` takes its gates back to you. A
  session with no live supervisor reviews as `spotter_human` whatever the dial says.
- **`efference control supervisor <id> --agent <session>`** (`--clear` instead of an id to
  clear it) — hand a session to another: `<id>` answers its gates, drives it (`message`,
  `decide`, `interrupt`, `archive`), and is woken by its status, and you
  are out of its gate path. A session at `spotter_human` moves to `supervisor`. Refused for a
  supervisor that would cycle the chain; one in another project is accepted
  ([permissions.md](permissions.md)). `autonomous`
  removes the synchronous human: the spotter still runs and can clear, and what it will not
  clear is handed back to the model with the reason and a pointer at its own config file —
  so routine gates self-resolve and your attention is spent on genuine policy requests.
  `human_only` skips the spotter entirely and sends everything it did not clear to you.
- **`efference control pace [--speed-ms N] [--hold | --resume]`** — a between-turns wall-clock
  delay, and a hold overlay on top of it. Holding parks the loop at the next juncture; the
  speed underneath is retained, so resuming returns to it. Sending a turn also resumes.
  None of this is visible to the agent.
- **`efference control interrupt`** — signal a running tool: its process group is killed. Fired
  while the model is generating instead, the *next* call does not run. Fired where a
  result lands, the call's output is kept out of the model's context entirely while staying
  in the log for you — the answer when a cleared call is about to put several thousand
  tokens of the wrong thing into the transcript.
- **`efference control background [--note …]`** — hand the running foreground command to the
  background process monitor instead of killing it. It keeps running as `p#<n>`, its output
  surfaces at later steps, and the optional note is delivered to the model as a user
  message alongside the handoff.

## Speaking to a running session

- **`efference control message --agent <id> <words>…`** — a user turn. It never waits for
  the trajectory to end: it is picked up at the next juncture, after the current tool's
  results land, and merges into the same message as those results. So mid-trajectory
  steering arrives *with* the evidence the model is about to reason from, not after it.
  The answer says whether it landed at once or is queued, and behind what. With no words
  it is a continue. While the session is asking, `--reply-to <seq>` names the question it
  answers; from the command line, as from the TUI, a message naming none still answers the
  pending question. Over the MCP mount the turn carries the mounting harness's name
  (above), and a message naming no question is refused while one is pending.
- **`efference control notify <source> <body>`** — an ambient notification into the inbox. Unlike a
  turn, this is **triageable**: the model may pin it, dismiss it, or leave it. Use it for
  things that can wait and might not matter. `--slot <name>` supersedes an earlier
  notification on the same channel rather than stacking.

- **Drop a file into `.efference/<id>/attachments/`** — an attachment. The bytes stay on disk;
  the session is told what arrived (type, size, shape) and reads it, or not, on the terms of
  whatever you asked for ([inbox.md](inbox.md)). Prefer this to pasting a large blob into a
  turn: pasted bytes remain in the cached prefix for the rest of the session, an attachment's
  do not.

The asymmetry is deliberate: a user turn is canonical and cannot be dismissed by the model;
a notification can. Say it as a turn when it must land.

**`efference control image <seq> [idx]`** writes a logged result image back out as a file — the same
bytes the model was sent, not a re-render of a source file that may since have changed.

`efference control settle` blocks until the daemon reaches a decision point and prints the
resulting state — which is how a script or an agent operator drives a session as *act,
read, act* instead of polling.

## Silence, and what it means

A session that has said nothing for two minutes is in one of a few conditions, and
`efference control state` distinguishes them. Start from `loop_phase`, which names where
the loop is as one value; the other topics have more information about each phase.

- **`requesting` or `executing`** — it is thinking, a triage is reading results, or a
  tool is running. `current_operations` names which request or call is open and since
  when; the event stream's `thinking_delta` and `tool_call_input` frames are what tell a
  live turn from a hung one, and the TUI renders them.
- **`delayed`** — a timer: the pace dial's delay between steps, or a pause before the
  next attempt at a failed request, until `until`. In the second case `upstream_retry`
  carries the attempt, the budget, and the upstream's own words. Nothing to do; it is
  working, and a continue retries now.
- **`gated` or `asking`** — waiting on you: `gate` holds the call, `ask` the question.
- **`cold_parked`** — stopped before a request that would read an expired prompt cache;
  `cold` shows what the read costs. A turn, a continue, or a decision proceeds with
  that cost; a compaction summarizes the history instead.
- **`blocked`** — stopped until someone acts. `triage_unavailable` or `triage_defect`:
  a triage could not produce a verdict, `stall` contains the reason, and a continue retries it.
  `pace_held`: the pace dial is held; resume it or send a turn. `resume_held`: the session
  resumed at a batch the host stopped in, and waits for a continue or a turn before it
  sends a request or runs a call ([resumption.md](resumption.md)). `config_repair`: the
  config file on disk does not parse *and* could not be reverted. Effective policy in
  memory is still the last good config, but the file no longer shows it, and the file is
  what says what the session is running under. Nothing you send clears this; edit the
  file until it parses, and fs-watch adopts it and the loop wakes.
- **`idle` with `stall` non-null** — the retries were exhausted, the request failed past
  them, or the upstream refused it outright (an exhausted plan, a rejected request). The
  loop appended its record and returned to idle. Every other signal reads like a finished
  run (the idle phase, no gate, an empty inbox), which is why this topic exists. The
  recovery is a continue, or a `POST /turns` — send a turn and the session picks up.
- **`idle`, nothing else** — the turn finished.

`verbs` shows what a continue and a compaction would be answered with now, and whether a
turn would land at once or wait in the queue.

Long-poll `GET /state?wait=settled` (or `efference control settle`) blocks until the
phase is one that waits on someone — `gated`, `asking`, `cold_parked`, `blocked` — or
`idle` with nothing queued, capped server-side (a capped answer carries
`efference-settled: false`, and the control tools re-poll it until their own `timeout_s`),
and is the shape a supervising process should loop on. It does not return mid-turn: not
between a result and its triage, not during a timed delay.

The inverse condition is a session that looks entirely healthy while incurring full
price for every turn: `usage.cold_streak` counts consecutive main-loop requests that read
nothing from the prompt cache with no reason to (docs/log-and-projection.md), and the TUI
header states it as `⚠ cache misses ×N` beside the context meter. Nothing stalls, so there is no other
indication. `efference dev cache` is the detail view.

## What the session was already told

When operator guidance contradicts the preamble, the session needs a turn to reconcile them.
The frozen system prompt tells it, in these words or close to them:

- **Explore the workspace directly.** The cwd is the workspace root; it should look rather
  than ask.
- **Tool output is focused for it.** Only the relevant parts of each result stay on its
  transcript, marked with `… [N lines elided] …`. It is told to treat what arrives as the
  output — and specifically **not** to pre-filter by piping to `head`/`grep`/`sed`, because
  trimming before the harness can focus risks discarding the part that mattered. Telling it
  to grep its own output undoes this.
- **Prefer the file tools over the shell** — `read`, `search`, `write`, `list` — because
  their structured results curate cleanly.
- **`$TMPDIR` is scratch space**: a private per-session directory, always granted
  read/write, exported into every tool child, expanded in the file tools' path arguments,
  and deleted at session end (`--keep-scratch` retains it). It is the sanctioned
  answer for temporary files, and it does not need a grant.
- **Every call carries an `intent`**: one line on why this call, now, written before the
  other arguments. It is stripped before the tool runs and is shown to you at the gate. It
  is deliberately *not* shown to the spotter, so a call cannot argue its way past that rung.

Two things the session is **not** told: the path to its own config file (it learns that from
a gate rejection when a move actually strays, so the perimeter stays out of its attention
until it is relevant), and the `spotter-notes` list (which the spotter holds instead).

## Reading the log for audit

Beyond turns, calls, and results, the log contains the decisions:

- **`Spot`** — every spotter verdict, its stance, its one-line reason, the prefix it was
  asked to vouch for, and — from the decision rung — every axis probability it answered. Audit-only; it is never projected to the wire. `efference dev spotter-log`
  summarizes these across sessions.
- **`ConfigEdit`** — every proposed, committed, or cancelled policy change, with its note.
- **`Triage`** — what each result's triage decided to keep, and whether the verdict came from
  the model or a fallback.
- **`Summary`** — the text that replaced a range of the transcript: a consolidation written by
  the `consolidate` tool, or a compaction written by the harness (`POST /loop/compact`). There
  is no operator verb that writes one by hand.
- **`Preamble`** — the exact system prompt this session booted with, snapshotted, because it
  folds in file contents that drift on disk and is otherwise unreconstructable, plus the
  fixed main connection/provider/native-model identity as unprojected metadata for offline
  readers.

Fast-path clears are deliberately unlogged: the log records the decisions someone made, not
the ones nobody had to.
