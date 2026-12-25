# Session id and title

A session has two names with two jobs. The **id** is fixed at creation and is how
anything reaches the session: its directory under `.efference/`, the `--name` a
client resolves, the `/sessions/<id>/` prefix on a host, and the address a peer
agent will message ([control-channel.md](control-channel.md)). The **title** is
one line saying what the session is for, written and rewritten as the work
moves, and shown wherever a person picks a session out of several. Keeping them
apart is what lets the id be short and stable while the title stays true.

## The id: a random word pair

When `POST /sessions` carries no `name`, the host mints `adjective-noun` from two
lists of about 150 words each (`host/slug.rs`): common words, unambiguous to spell, safe to say
aloud, so an id can be typed from memory or read over a shoulder. The pair must be
free in the host's live map, on disk under the session base — a dead
session's directory still holds its name — and in the host-wide register
described below; a taken pair is redrawn: a random
name carries nothing worth keeping through a collision. Only when a bounded run
of draws all collide does the last pair take a numeric suffix (`amber-heron-2`),
so minting terminates in a directory that has used up most of the space.

A supplied `name` is subject to the same single-path-segment rule and the same
free-in checks, but it is a preferred base rather than a fixed request: `foo` when
free, else the first free `foo-1`, `foo-2`, … The id assigned is what the response and
every listing show, so a repeated create never adopts an earlier one's leftovers and
no caller is refused over a name. For a creation that mints a worktree, free-in also
covers the checkout path and the branch `efference/<id>` an earlier session left
behind: a leftover takes its name out of allocation and is never deleted
([worktrees.md](worktrees.md)).

### One id, one host

The `session_ids` table of the user state database (`src/host/session_ids.rs`,
[state-store.md](state-store.md)) holds each id and the root whose `.efference`
holds its session, so an id names one session on the host and not one per project. A
creation reserves its id by inserting the row before it awaits the environment hook
or prepares anything; the primary key makes the reservation atomic, so two creates
racing for one name cannot both take it. A creation that fails after reserving
removes its row. Resume claims the id for its root: a root that already holds it
resumes, a root absent from the register is recorded, and a root whose directory
shares an id registered under another root is refused as a clash
([resumption.md](resumption.md)). An archived session keeps its row; only discarding a
session that never had a turn releases one, at its archive
([resumption.md](resumption.md)).

At host start a background pass registers the session directories (those holding a log) under every remembered root that the register lacks. An id found under two roots
keeps its first row and is logged as a warning; boot goes on. Without a state database
(a config naming no home directory) nothing is reserved and the live-map and on-disk
checks stand alone.

There is no rename. A peer that was handed the id in a message and has not yet
sent to it would be reaching a name nobody could see was still in use; a mutable
title removes most of the pressure to rename. The id is the directory name, so the
fully-qualified form is still a path, but a name is now short enough that the
path is rarely what gets handed around.

## The title: a log entry, presentation only

The current title is the text of the last `Payload::Title` entry
([log-and-projection.md](log-and-projection.md)). It projects to nothing — it is
log metadata like timestamps and telemetry, so a title written mid-session cannot
move the cached prefix, and the model is never shown it. The `session_identity`
topic ([control-api.md](control-api.md)) carries `id` and `title` beside the model
and cwd, republished whenever the title moves, so the TUI header, session drawer, and terminal title
([tui.md](tui.md)), the web top bar and session list ([web-client.md](web-client.md)),
and `GET /sessions` all read one source. On boot the identity's title is the fold
over the log, so a resumed log would come back titled.

Each entry names its author: `triage` for the peek below, `operator` for
`PUT /title`. A model-written title starts from whatever the operator last set, so
an override is not fought. An entry is appended even when the peek kept the
previous text, so the log records that the question was asked; the predicate
below depends on that.

## The title peek

The title is asked of the triage model, not the agent: the agent is not given a
tool for it (every tool on the main session is noise for the work it is doing),
and the ask never enters its transcript. The peek is the fork's shape
([triage.md](triage.md)) with a different tail: the log projected
through whatever has landed, a cache breakpoint, and a user-role ask for one
line of at most six words saying what the session is for as a whole, with the
standing title quoted and an instruction to keep it verbatim unless the purpose
changed or the title outgrew the budget. The answer is the completion's **text**, not a tool
call. A tool would have to ride the shared `tools[]`, which the agent turn also
sends, so the agent would see a schema that is never for it and the envelope pin
would move for a job unrelated to results; a text answer leaves the request shape
untouched, and `tool_choice` stays `auto` on both lineages so the shared peek
still reads the agent's cache. On the own-model lineage the ask is the same, after the
history of the text view the result triages read rather than the agent's transcript
([triage.md](triage.md)), so a triage model of another wire format can answer it; that
lineage forces its tool choice on result peeks, so a title ask is a differently
keyed messages read there, which the rarity of the ask makes affordable.

The first non-empty line comes back with wrapping quotes, backticks, a trailing
period, or a `Title:` label removed. A tool call, no text, a line over
`TITLE_MAX_WORDS`, or a line over `TITLE_MAX_CHARS` is unusable and retried
in-fork on the fork's attempt budget with a renewal sentence; exhaustion
records nothing, so the next title check asks again. Requests are recorded under the
`title` usage origin, so the cache report shows them on their own row.

The ask states the length in words because a model cannot count characters —
it generates in tokens, and words are the unit it can actually aim at — while
the parse still holds a character ceiling for the runaway case. Six words is
the `<title>` register suited to the surfaces: the sidebar, the top bar, and the
session list all truncate longer lines.

## When it runs

`agent/title.rs` holds one predicate, `should_solicit_title`. The **title check**
tests it at each turn start, each queued turn delivered mid-task (a user turn delivered between a
completion's results and the next request), and each trajectory end, however it
ends — the model answered, gave up, or the turn was aborted. It says yes:

- when no title has been written;
- when a `User` entry landed after the last title — purpose moves with the
  user's turns, so each is answered once, at the moment it lands;
- when `TITLE_FALLBACK_TRAJECTORIES` assistant turns have ended since the last
  title without one, for an autonomous run whose purpose drifts with nobody
  typing.

Each ask runs as a detached task the loop owns: the loop never waits for it, the
`Title` entry lands mid-trajectory when the answer comes back, and the task ends with
the loop, wherever it is.

**An ask on the agent's own client waits for the prefix to be in the cache**
(`Session::wait_until_prefix_cached`). A turn's start is a title check, so the ask is
ready before the turn's own request is answered, and an entry is readable only once the
response that writes it has begun streaming
([log-and-projection.md](log-and-projection.md), *Concurrent timing*): sent at once, the
ask would write the same prefix a second time. It is sent when the log has the first
streamed event of a main request on the prefix as it stands: a turn, a consolidation, or a
keepalive ping where pings are streamed. A Messages ping is not, so on Claude a ping
does not release an ask. An error as the first event is not a response, and a request that
failed or was sent again after it began does not count. A request sent before the last
summary, or before a switch of main model, was on another prefix, and one whose entry is
believed expired no longer counts, so a new session, a session after a compaction, and one
resumed cold all wait for their next request. While requests are refused no ask is sent;
the task waits for a later one. A session whose prefix is still cached waits for nothing.

Two consequences hold for every ask on the agent's own client. A model with no prompt
cache has nothing to write twice, and its ask waits for the first streamed event all the
same. And because the task ends with the loop, a session archived while its first ask is
waiting or unanswered stays untitled until it is resumed and has another turn.

An ask on a separate triage model reads none of the agent's prefix and does not wait.

One ask is in flight per session. A title check that passes while one runs — a
one-turn session reaches its trajectory's end before the ask from the turn's
start has written anything, so the predicate still passes — marks a rerun
instead of spawning a second peek, and the task re-checks the predicate when its
ask ends. A `User` entry that landed after the ask read the log and before its
`Title` was appended sits before that title, where the predicate counts it as
answered though the peek did not include it; the rerun then skips the predicate and
asks again.

The predicate is the one place to tune cadence; the expectation is that titles
change rarely and that a re-ask mostly confirms.
