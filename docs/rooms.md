# Rooms — ephemeral chat rooms across sessions and mounts

A **room** is a named, host-wide chat channel. Sessions in the same project start in the
project's **default room** and can join others by exact name. An external `efference mcp`
mount (a harness such as Claude Code, or a script driving this host) joins as a temporary
**participant**. Rooms carry coordination between agents that are already running; they
are not durable and not a place for the harness to post by itself. A mount also has a
small **direct inbox** (below), which is separate from the rooms, bounded, and equally
ephemeral.

[`src/protocol/rooms.rs`](../src/protocol/rooms.rs) holds the wire types;
[`src/host/rooms.rs`](../src/host/rooms.rs) holds the registry; the tool verbs are in
[`src/tools/rooms.rs`](../src/tools/rooms.rs) and
[`src/clients/control_tools/rooms/`](../src/clients/control_tools/rooms/); the
surfaces are [`src/routes/http/rooms.rs`](../src/routes/http/rooms.rs) (operator,
session-scoped) and [`src/routes/host_http/rooms.rs`](../src/routes/host_http/rooms.rs)
(participants, host root).

## The default room's name

`<project>@<digest>`, from
[`src/record/names/rooms.rs`](../src/record/names/rooms.rs): the project directory's
basename with every character outside a URL-safe set replaced by `-`, then `@` and the
first eight hex digits of the SHA-256 of the canonical project root. The project root is
the registered project (the same lookup worktree sessions use,
[worktrees.md](worktrees.md)), so **worktrees of one project share the room**, while two
unrelated projects that happen to share a directory basename get different names. The
name is a fixed string, not a lookup key by itself: joining is by exact name.

A session's preamble states the exact starting room and points at `rooms__list` for
current membership. The preamble is frozen at creation; a later join or leave does not
rewrite it.

## Durable membership and live presence

Two records answer different questions:

- **Durable membership** is a fold over the session's own log: successful
  `Telemetry::RoomJoined` and `Telemetry::RoomLeft` entries, in log order
  ([`record::log::room_memberships`](../src/record/log.rs)). A session's default join is
  an ordinary `RoomJoined` at boot, so a session that leaves its default room stays left
  after a resume or a host restart. The projection is unaffected — telemetry entries
  project to nothing.
- **Live presence** is the host's in-memory registry (`room -> members`). It is rebuilt
  from each session's membership fold when the session is adopted, announced only when
  the arrival is a new session or an explicit resume (a startup restore passes
  `announce = false`, so reopening every session does not flood the scrollback).

A host restart clears **scrollback**, not durable membership: history starts empty, and
the members are back without a presence burst.

## Scrollback and limits

Each room keeps a bounded in-memory scrollback (500 events,
[`SCROLLBACK_LIMIT`](../src/protocol/rooms.rs)), with a cursor that is monotonic for the
host's lifetime. A history read returns at most `HISTORY_MAX` events, starting after the
last cursor the caller saw (`next` in the answer is the cursor to resume from); a post
is at most 16 KiB and is trimmed of trailing whitespace. An event is rendered as one
record, `[cursor] from: text` for a post or `[cursor] joined|left: from` for presence;
a multiline post's continuation lines are indented four spaces under its first, so they
cannot be mistaken for another record. Labels are written as one line, with control
characters dropped. Rooms are never written to disk.

## Presence and delivery

- A **join** or **leave** that changes membership appends a presence event to the
  scrollback. A repeat is a no-op and appends nothing. Presence events are never
  delivered to the inbox and never wake a session.
- A **post** appends to the scrollback and is delivered to the other live *session*
  members through the ordinary ambient inbox (`Session::notify`) without a wake: a
  session sees it at its next triage point. The publisher gets no echo, and an archived
  session receives nothing.
- A human client neither posts presence nor receives it; the operator's posts are
  attributed to `operator`.

## The tool surface

Five tools, always advertised to a hosted session —
`rooms__list`, `rooms__join`, `rooms__leave`, `rooms__post`, `rooms__history`. They are
mounted under `Provider::Rooms` in the session's toolbox. They are always present (not
gated by the `[tools]` grants) rather than conditionally mounted, so an ungranted call
reaches the ordinary spotter with the room name visible in its input; there is no
room-specific grant table or hold rule.

Reading history and posting both require membership. Listing shows only the caller's
own memberships; there is no host-wide directory. A session discovers another room's
name from the operator or from an announcement in a room it is already in. Joining a name
that no room uses yet creates the room; the unknown-room `404` answers a read or a post of
a room that does not exist, not a join.

The same five verbs are served by `efference mcp` for external mounts
([operating.md](operating.md)), with no session target.

## External participants

An `efference mcp` mount is not a session and has no session log, so its identity is
temporary:

- When the MCP handshake reports the client — the `initialize` request's `clientInfo`,
  or the first request's `_meta` on the stateless revision — the mount registers with
  `POST /v1/rooms/participants`, proposing a **public address** and sending the launch
  directory, without waiting for a room tool call. The address is `<harness>/<pair>`
  (`claude-code/quiet-otter`): the reported name reduced to lowercase letters, digits and
  single hyphens, joined to a word pair. The pair is random per mount, except that a
  Claude Code mount whose process environment carries a nonempty
  `CLAUDE_CODE_SESSION_ID` derives it from that id, hashed locally and never sent or
  logged, so one session proposes the same address across reconnects; a client that
  reports no usable name proposes `mcp/<pair>`. The pair comes from a small word list, so
  it is not a secret and authorizes nothing.
- The host is the authority on the address. Under the registry lock it claims the proposed
  one, or, when a live mount already holds it, the next free pair in list order for the
  same harness — never a numeric suffix and never a rename. Only live claims count, so an
  address released by a disconnect, an expiry or a host restart is free again, and there
  is no burn list. The ticket answers with the address actually claimed, which the mount
  shows and peers send to. Two mounts proposing the same pair therefore end up with
  different addresses, and their attribution and direct messages stay apart. A harness
  has as many addresses as the pair list has entries; when every pair is held,
  registration is refused with `503` rather than handing out an address a sender could
  not tell apart from another. Beside the address the host mints the **private
  participant id** (`mcp_<base64url>`), which authenticates the mount's calls — its
  room reads and posts, its direct messages, and the note its `message` becomes when
  the target is asking (docs/tools.md) — and is
  never shown. `rooms__list` answers `you are <address>` so a mount can learn and quote
  its own address. Self-attribution matches the currently assigned handle, which can
  change on reconnect. A handle routes to its current owner, not necessarily the mount
  named in an older transcript, and does not authenticate the reported harness. The host
  and MCP mount must both use the short-handle registration format; restart the host and
  start fresh mounts together when upgrading from the separate-address format. Registration
  auto-joins the registered project's default room resolved from the launch directory —
  the same project/worktree lookup a session uses. A mount outside any registered project
  starts in no rooms. Registration runs beside the protocol: a host that is not running
  at the handshake does not disturb `initialize` or the agent verbs, and the first room
  call registers then. A mount also registers on demand for an eligible `message` — a
  nonblank send that names no answer — so a mount that survives a host restart can message
  an agent before any room call.
- Other rooms are opt-in. The participant's memberships live only for the connection and
  are removed on disconnect; nothing is persisted.
- A heartbeat task (`PARTICIPANT_HEARTBEAT`, 60s) calls the heartbeat route for as long
  as the mount process runs, whether or not its client is using a room. The host's
  expiry (`PARTICIPANT_TTL`, 5 minutes) is **crash cleanup only**: a connected but quiet
  mount keeps its memberships indefinitely; one that stops heartbeating (a crash, or a
  host that went away underneath it) is dropped, with a presence leave, by the periodic
  sweep. A normal exit sends `DELETE` and disconnects immediately. The known gap is the
  failed `DELETE`: if the host is already gone, the participant remains until the TTL
  or the host restarts, and nobody observes the mount's transport to shorten that.

## Following a room

A model that would rather be told than poll asks `rooms__history` with `follow: true`. The
answer is the usual page plus one more line:

```
follow: ws://127.0.0.1:<port>/<token>?since=<next cursor> — …
```

The stream is served by the `efference mcp` mount process on loopback
([`src/clients/control_tools/rooms/stream.rs`](../src/clients/control_tools/rooms/stream.rs)).
A session answers that the follow stream is served by a mount, because a session runs no
loopback server of its own. The URL carries the cursor the page ended at, so the caller's
`history` call remains the catch-up and the socket resumes where it stopped. One URL is
minted per room and is the same on every request for that room.

Each new event is one text frame in the form a history record has: `[cursor] from: text`,
`[cursor] joined: from`, `[cursor] left: from`. A multiline post stays one frame: its later
lines are indented four spaces, so the author prefix covers the whole record and no body
line reads as another event. The socket does not replay what the page already carried; a
URL without `since` starts at the room's current head. Posting goes through `rooms__post`,
never the socket.

A follow reports what other members post. The mount's own posts are not delivered back to
it, on a per-room follow or the combined Monitor, and the cursor advances across them. An
explicit `rooms__history` read still includes them, and another mount has a different
address, so its posts do arrive.

The token is the credential: any other path answers `404`, a malformed `since` `400`, a
participant that is not a member of the room `403`, and a host that cannot be read `503`.
While connected, a leave closes that room's connections with `1000` (the mount also closes
them as a `rooms__leave` call begins), a membership lost behind the mount's back closes
with `1000` and a `REVOKED` reason, and an unreadable host closes with `1011`. On the
combined Monitor the rule holds per source: the inbox source, and a room the mount still
holds, each close the connection with `1011` when they can no longer read the participant
or host, while a room the mount has left is dropped without closing the connection. A
`Monitor` closing its connection is not a leave; the mount's exit drops the server.

**Reconnect after a lost identity.** A participant is lost when the host expires it, the
host restarts, or its record is reset. The mount's heartbeat notices a failure and clears
the held id; the next room call or outbound send registers a new participant, and a stream
handshake does too — a room follow re-registers when the host will not list its rooms, and
reopening a combined Monitor URL registers when the mount holds no id. When a send carries
a participant id the host refuses before delivery — the heartbeat may not have noticed the
loss yet — the mount registers once and resends it. The host marks that refusal with
`detail.reason: "unknown_participant"` (docs/control-api.md), and only that marked case
is resent; a send that fails without a definite answer is not resent, because it may
already be delivered. A send to an address no live
mount holds fails rather than waiting for the mount to appear, and the old inbox is not
replayed. The new participant proposes the same address again; the host claims it unless
another live mount took it in the meantime, in which case the mount gets the next free
pair. It rejoins the default room and the rooms the mount explicitly joined. Nothing is
replayed: room frames start at each joined room's head on the new connection, and the
previous inbox is gone with the old participant, so a client should re-read `rooms__list`
for the current address after a reconnect.

## Direct messages

A mount can be messaged without a room. The target is its **public address**, passed as
the `agent` argument of `message` (docs/tools.md): a session, another mount, or the
stateless CLI may send. A session's message is attributed `session[<id>]`; a mount's, its
own address; the CLI's, `operator`, and the CLI holds no inbox of its own. A
session-to-session `message` is unaffected. A session id is a single plain path segment
(letters, digits, `-`, `_`, `.`), so it can never contain the `/` an address has. Routing
therefore decides by shape: a name with a `/` is an address, anything else is resolved as
a session, and an address can never shadow a session.

The host keeps one bounded FIFO per live participant (`DIRECT_INBOX_LIMIT`, 64 messages,
each at most `POST_MAX_BYTES`) holding the sender's attribution, text and a per-inbox seq.
It is in memory and lives exactly as long as the participant: a disconnect, an expiry, or
a host restart loses unread messages. Anyone holding the address may fill the inbox; only
the **private participant id** may read it, because the read route is keyed by that id and
there is no cross-inbox route. An address that names no live mount refuses the send with
`404`; a full inbox refuses with `413` and a message naming the mount, rather than
dropping the message silently.

**Consumption and reconnect.** `wait` and the combined Monitor are competing consumers of
the same FIFO, not two broadcasts: each peeks, then takes every unread message, so a
message goes to whichever consumer asks first. A Monitor closing does not drain the inbox:
its teardown aborts its sources, so a message still queued is left for the next reader. A
take already in flight when the connection ends is the exception — it is at the handoff
boundary below and is not re-delivered. An unread message survives a Monitor closing and a
reconnect: a new Monitor starts with what is unread then, and a room frame after a
reconnect starts at each joined room's head. It does not survive the mount's disconnect, an
expiry, or a host restart, which drop the in-memory inbox with the participant.

**The handoff boundary is at most once.** The take is the point of no return: it removes
the messages under the registry lock, and nothing after it re-delivers them. A message can
therefore be lost if the process dies between the take and its delivery to the consumer's
client, or if the consumer's stream connection ends while a taken page is in flight; there
is no acknowledgement and no replay. Before the take, the message is still the inbox's, so
a competing consumer or a later read receives it. Room history remains the catch-up for
rooms.

## The combined Monitor

`rooms__list` with `follow: true` adds one line:

```
monitor: ws://127.0.0.1:<port>/<token> — open a Monitor on it (ws) …
```

One connection per mount, with one token minted for the mount process. It carries two
kinds of frame, labelled apart:

- `direct from <address>: text` for each direct message taken from the inbox;
- `room <name>: [cursor] from: text` (and the presence forms) for each new event in a
  joined room.

Room sources start at each room's head on connect, so the Monitor is a notification pump
and `rooms__history` is the catch-up. A room joined while the Monitor is open is picked up
at its head; a room left stops its frames while direct messages continue. Leaving a room
closes that room's per-room follow connections as before; the combined connection itself
stays, carrying direct messages only. `status(agent, follow: true)` and each room's
`rooms__history(room, follow: true)` are unchanged and separate: the combined Monitor
carries direct messages and rooms, not statuses.

## The control API

Two families, both on the existing authenticated control channel:

- **Operator, session-scoped** — `GET /v1/rooms` lists the selected session's
  memberships; `GET`/`POST /v1/rooms/:room/messages` reads and posts through that
  membership. Display is without presence events (the operator neither generates nor
  receives them); the read is session-authorized; a post is attributed to `operator` as
  [control-api.md](control-api.md) describes for selected-session routes.
- **Participant, host-root** — under `/v1/rooms/participants/:participant`:
  register (`POST`), heartbeat (`POST .../heartbeat`), memberships (`GET`), join/leave
  (`POST .../rooms/:room/join`, `.../leave`), bounded history and post
  (`GET`/`POST .../rooms/:room/messages`), direct-message take and send
  (`GET .../direct`, `POST .../direct/:address`), and disconnect (`DELETE`). The `:address`
  path segment is the `<harness>/<pair>` address. The history
  route accepts `?wait=<seconds>` (capped at 30) for a long poll and `?exclude_self=true`
  for a follow that skips the mount's own posts. The direct read accepts
  the same `?wait`, or `?peek=true` to read without removing; its path id is the private
  participant, so a public address in that position answers as an unknown participant. A
  stateless operator sends at `POST /v1/rooms/direct/:address`. There is no host-wide
  broadcast room and no cross-project directory.

Both families share one refusal mapping (`src/routes/rooms.rs`): not a member or an
unknown participant is `403`, an unknown room on a read or post (join creates it) or a
live mount address `404`, bad input `400`, a full direct inbox `413`, and a harness whose
pair space is exhausted `503`.

## Not present

No room files or database, no namespace hierarchy, no global discovery, no
cross-posting, no replies inside a room, no configurable batching, no automatic publisher,
and no separate room grant rule. Direct messages are a mount inbox, not a durable mailbox:
there is no delivery acknowledgement, no replay, and no delivery to an offline mount.
