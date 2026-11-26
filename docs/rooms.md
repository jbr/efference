# Rooms — ephemeral chat rooms across sessions and mounts

A **room** is a named, host-wide chat channel. Sessions in the same project start in the
project's **default room** and can join others by exact name. An external `efference mcp`
mount (a harness such as Claude Code, or a script driving this host) joins as a temporary
**participant**. Rooms carry coordination between agents that are already running; they
are not a mailbox, not durable, and not a place for the harness to post by itself.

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
name from the operator or from an announcement in a room it is already in.

The same five verbs are served by `efference mcp` for external mounts
([operating.md](operating.md)), with no session target.

## External participants

An `efference mcp` mount is not a session and has no session log, so its identity is
temporary:

- When the MCP handshake reports the client — the `initialize` request's `clientInfo`,
  or the first request's `_meta` on the stateless revision — the mount registers with
  `POST /v1/rooms/participants`, sending that display name and the launch directory,
  without waiting for a room tool call. The host mints `mcp_<base64url>`, uses the name
  only as a label (`mcp[<name>]`), and auto-joins the registered project's default room
  resolved from that launch directory — the same project/worktree lookup a session uses.
  A mount outside any registered project starts in no rooms. Registration runs beside
  the protocol: a host that is not running at the handshake does not disturb
  `initialize` or the agent verbs, and the first room call registers then.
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

The token is the credential: any other path answers `404`, a malformed `since` `400`, a
participant that is not a member of the room `403`, and a host that cannot be read `503`.
While connected, a leave closes that room's connections with `1000` (the mount also closes
them as a `rooms__leave` call begins), a membership lost behind the mount's back closes
with `1000` and a `REVOKED` reason, and an unreadable host closes with `1011`. A `Monitor`
closing its connection is not a leave; the mount's exit drops the server.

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
  (`GET`/`POST .../rooms/:room/messages`), and disconnect (`DELETE`). The history route
  accepts `?wait=<seconds>` (capped at 30) for a long poll. There is no host-wide
  broadcast room and no cross-project directory.

Both families share one refusal mapping (`src/routes/rooms.rs`): not a member or an
unknown participant is `403`, an unknown room `404`, bad input `400`.

## Not present

No room files or database, no namespace hierarchy, no global discovery, no
cross-posting, no replies, no configurable batching, no automatic publisher, and no
separate room grant rule. Direct messages between mounts are a later unit and reuse the
participant identity.
