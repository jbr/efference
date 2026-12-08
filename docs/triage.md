# Triage — judging every tool result

Triage is the role that selects what of each tool result reaches the agent. Every tool result enters the canonical lineage through a fork: a throwaway branch
that shares a cached prefix with canonical but whose raw content and extraction
prompt are never appended to it.

## The triage covers a completion's results, not one result

A triage is opened once per completion and carries every result that completion produced.
Usually that is one, since every request asks for a single call
([README.md](README.md)) — but the ask is not enforceable, so the loop runs all of a
completion's calls first and opens the triage over the batch.

This grouping is load-bearing, not a convenience. The triage's prefix ends with the
assistant message, which carries one `tool_use` per call; the API rejects a request that
leaves any of them unanswered. A triage fired *between* calls therefore builds an invalid
request whenever a completion made more than one — the later calls have no results yet.
Running every call before opening the triage means the tail can contain answers to all of them with
real output, so nothing is orphaned and no placeholder is needed.

Each result is rendered as its own block, headed by a short **label** (`result r1 ·
bash`) and **numbering from 1**. A single continuous coordinate system across results would invite the model to keep
lines from one result under another's verdict — a mis-attribution that renders exactly
like a correct verdict, so nothing downstream could detect it. A multi-result verdict is
correspondingly an array keyed by label; a verdict naming a label that was never offered
is dropped, the same harness-side guard applied to notification ids and roster names. A
**single-result** triage — the overwhelming majority — asks for no label at all; see
[the two answer shapes](#two-answer-shapes-and-one-scoped-ask) below.

Labels are `r1`, `r2`, … over the triage's offered results in call order, assigned and
mapped back to calls harness-side (`triage::labels`); the provider's call id stays on
the `tool_result` pairing and never appears in the view or the ask. Keying by call id
asks the model to copy back a 24–36 character opaque string, which verdicts got wrong
by dropped or altered characters under both UUID-shaped and `call_…` ids; each miss
failed coverage and withheld a result the model had decided on.

The inbox, background tails, and surfacing roster are **triage-scoped** — decided once per
step rather than per result — so they ride the trailing text block and their dispositions
land on the last `Triage` of the batch. That placement is tail-ward, keeping the wire
append-only, and is identical to where they land when a completion carried one call.

**The trailing user turn reads result blocks, then the ask, then the riders.** Anthropic's
format requires `tool_result` blocks first in a user turn, so the riders stay after the
results; what is ordered is the ask against them. The ask follows the result blocks
directly and names them by their header ("the block headed `═══ result` above"). The
riders follow the ask under `═══ also pending · not the output of the call above ═══`,
which says they are separate from the result and are answered in the `inbox`,
`background`, and `surfaced` fields. Riders placed between the result and the ask left the
block directly above the ask's "the output of the call you just made" as the last rider,
and verdicts' notes described it: a test-exit notification re-shown at every gate was
summarized as the output of unrelated reads, and real output was dropped as "not shown".
With no riders the text block is the ask alone and carries no header. The standalone idle
triage has no result and keeps its sections ahead of its instruction.

```
[cached prefix through tool_use]  ──┬──►  + [full raw result] + [retain prompt]   (throwaway: 1 turn, tail uncached)
                                    └──►  + [triaged result]                     (canonical: appended, cached)
```

When the fork's prefix hits cache, only its tail — raw output plus the extraction
instruction — is fresh. The canonical prefix grows monotonically and is never
invalidated. What would otherwise be a mutation problem becomes an append problem.

### Capture, then verdict

A result is on the log before anything judges it. The loop appends each call's
`ToolResult` the moment the call returns (`agent/batch.rs`), with
`WireState::Pending`, and after the triage decides, appends a
`Payload::ResultVerdict { for_result, wire }` naming that result's `seq`
(`agent/landing.rs`). The result is written once; the verdict contains only the
decision. Projection resolves each result through its verdict
(`log::result_verdicts`: the first non-pending verdict for a pending result wins, and
a verdict naming a result that already has a final wire is ignored) and skips a
result still pending, so the main agent never sees untriaged output and no request
built during the triage can carry half a batch. A result logged with its final wire, as
every result was before capture, projects as it always did.

With capture, clients can show a result while its triage runs (the entry is
on `/events` as soon as it exists), a triage held for minutes holds nothing that exists
only in memory, and a session that stops mid-triage leaves its results on disk for a
later resume to triage rather than rerun. Triage reads the result back from the log
(`Session::entry_at`) rather than from the tool's return value, so it sees the masked
bytes every other reader sees ([env.md](env.md)).

Every captured result gets exactly one final verdict. A batch that ends in an error
before its triage resolves what it already captured as `Elided` (`undecided` in
`agent/batch.rs`), the same verdict an interrupted triage gives; a triage that answered
for fewer results than it was offered (which the triager reports as a failure rather
than returning) is backstopped the same way and logged at error level. A pending result
with no verdict would project to nothing and orphan its `tool_use`.

Capture adds one entry per result, so results in a batch sit at higher `seq`s than
they did when the result and its verdict were one entry. The `[seq]` label a result's
wire text starts with is its own address, so the label moves with it; the bytes of a
completed batch's wire are otherwise unchanged.

### Oversized results: a preview in the entry, the output beside the log

Above `RETAINED_TRIGGER_BYTES` (8 KiB) of masked text, capture does not put the
whole output in the entry. It stores a preview — the first and last
`PREVIEW_LINES` (10) lines within `PREVIEW_BYTES` (4 KiB), with a marker line
counting the lines left out — and saves the whole output as a file in the
session's results directory (`.efference/<id>/results/`), named by the result's
`seq` (`session/retention.rs`). Whatever else the byte budget sheds, the preview
keeps a share of the output's first and last lines, so a reader always sees
where the output began and where it ended. The entry's `retained` record states
the whole output's size, what no file holds, and where the rest is or why
nothing was saved; every grain that shows the result — the wire, including the
`[elided]` stand-in an undecided triage leaves, the triage view, the transcript —
states the same line, so no reader mistakes the preview for the whole output. A
verdict addresses the preview's own numbering: the marker counts lines and
includes no original numbering, so `keep` has one coordinate system.

Two results never become previews. A structured `ask` reply is exempt: its
`content` is a readable rendering of an answer, not output to page through, and
the hard cap (`MAX_TOOL_RESULT_BYTES`) is its bound instead — an oversized
structured reply lands as a capped error the operator can answer again smaller,
exactly as every reply did before retention existed. A result whose text
has a verbatim handle (the [known-result-shape rule](#the-known-result-shape-rule--what-the-fork-is-not-asked-to-decide)
above) is exempt too, whatever its size: the handle has to be on the wire byte
for byte, and a preview could drop it into the omitted middle. Both land in the
entry as they always did.

The file is written before the entry that names it, under the log lock, so the
`seq` a file is named by is the `seq` its entry lands at. A failed append after a
save leaves an unreferenced file that the next capture at that `seq` overwrites;
a failed save still triages the preview, with the entry recording the error's
text. Past `RETAINED_FILE_LIMIT` (2 MiB) the file itself holds only the head of
the output, the entry counts the bytes no file holds, and the preview's tail
comes from the portion the file holds — every line the model sees is a line the
file has.

Masking runs once, before the save (`Log::mask_payload`), and the append that
lands the entry is `append_masked_submission`, which applies no filter of its
own — so the file holds what the log would have held under an unlimited cap,
from the same pass the entry holds, and the two cannot differ
([env.md](env.md)). Reads of the session's own results
directory clear the self-surface deny ([permissions.md](permissions.md)); writes
and every other session's directory stay gated. The file is kept for the
session's life, through resume and archive: the metadata lives in the entry, so
replay projects from the log alone and never rereads the file.

## Universal, with no small-result exemption

The fork is not an optimisation applied selectively above a threshold. Every tool
result is triaged once, and only the selection is appended. Triaging a small result
is cheap, and uniformity removes a special case. The payoff is **window economy**
and cache-chain longevity: the canonical context stays maximally lean. The cost is
one extra request per completion's batch of results, explicitly accepted: latency, plus
the uncached tail (the numbered output and the ask) and any thinking, since the fork
reads the cached prefix. The
point is agent-facing: the agent never has to fear reading a whole file, because
only the relevant parts come back (see [positions.md](positions.md)).

## The known-result-shape rule — what the fork is not asked to decide

Size is not an exemption; **shape** is the one that is. A result whose value is a
machine-precise handle the model must reproduce exactly cannot pass through a
summarizer: a paraphrase preserves the meaning and destroys the function, and the
information that this result is unsummarizable is not present in the result. The triage
judges such a result reasonably — a short refusal is exactly the boilerplate the triage
compresses — and the paraphrase is silently useless.

So the decision is taken away from the fork rather than delegated to a prompt.
`src/curation/triage/handles.rs` holds one entry per known handle-bearing shape, matched as a
sentinel plus a fixed-width hex digest anywhere in the result text. The shipped entry is
fs-mcp's refused-`write` retry token, `write-retry-` followed by 16 hex digits: a `write`
refused because the path exists (or because `overwrite` and `append` were both set)
preserves the rejected body server-side under that token and tells the caller to repeat
the call with the token as `contents`. The digest width and the hex alphabet are what
keep the match narrow — text that merely mentions the sentinel is not a handle. A second
handle-bearing format is one more entry in that list, not another mechanism.

A matched result is **bypassed**:

- It gets no label and is not in the triage's `offered` list, so the ask never mentions it
  and coverage never requires a verdict for it.
- Its block in the triage view is a stand-in — the call must still be answered or the
  request is invalid, but its output is not shown, since no verdict can change it.
- Its wire form is `WireState::Raw`: the model receives the whole body byte-for-byte.
- The `Triage` records `origin: Fallback` with a `raw_keep` breadcrumb naming the shape,
  which is what distinguishes a bypass from a failed triage in the log after the fact. Its
  lines count toward neither side of the retention ratio: nobody triaged them.

When **every** result in a triage is bypassed the triage is not sent at all — the skipped
verdict is also a skipped round-trip. The triage-scoped riders wait for the next triage; an
undispositioned notification stays active and is re-shown there ([inbox.md](inbox.md)).

Two alternatives were rejected. **Prompting the fork** to preserve identifiers is exactly
the instruction a summarizer follows unreliably, and the failure is silent. **A
tool-declared not-triageable property** is the general answer if a third-party tool ever
mints handles, but it is a new trust surface — a tool that over-claims it defeats triage
wholesale — so it waits for that case. Removing the handle from the tool instead (having
`write` default to overwrite, or confirming a refusal by path and flag alone) is also not
taken: the token disambiguates *which* write failed when several are in flight, which a
path and a flag cannot.

## One request shape — the shared envelope

Shared triage sends the agent's request envelope: the turn's full `tools[]` (the world
tools plus the `retain`/`triage` schemas, one shared array built by
`agent::tool_definitions`), `tool_choice: auto`, and the turn's thinking. The fork is the
same conversation continued with a different tail, and reads the agent lineage's
transcript cache directly. A triage-only tools array or a forced `tool_choice` keys a
**second cache lineage** over the same transcript: everywhere a differing tools array
splits the prefix, and on Anthropic the messages-tier cache is also keyed on
`tool_choice` and the thinking type, so the fork's whole transcript was re-billed at
the cache-write price on every triage ([log-and-projection.md](log-and-projection.md)).

In `curation::triage` the client, the `tools[]` and the `tool_choice` of one request are an
`Envelope`, which the retry loop, the completion round-trip and the keepalive's stored copy
take as one value; the log prefix, the pending results, the inbox and the background tails of
a result triage are a `TriageInput`, which the live triage, the dev replays and
`triage_request` take.

**Effort is the one setting a result triage changes, and only where the cache shows it
costs nothing.** On Anthropic the effort level keys the messages-tier cache on some
models and not on others, and no metadata field names which (2026-11-20 probe: every
active model, each arm a fresh ~9k-token prefix written in the turn's shape and read
back with one setting changed). A thinking change missed on every model that accepted
it. An effort change hit on Haiku, Sonnet and Opus 5.5 and Fable 5.2; on Opus 4.5–5,
Sonnet 4.6 and Sonnet 5 every change between two effective levels missed, an omitted
effort reading the same as `high`, and a non-default level counting about 100 more
prompt tokens on Opus 4.5. So a shared result triage sends the turn's request with
effort `low` and measures whether that costs its cache read
(`Client::complete_shared_triage`, `src/inference/api/client/triage_effort.rs`):

- **The measure.** A result triage's prompt extends the turn that made the calls, so on
  a route where `low` does not move the cache its first request reads at least what that
  turn left cached (read plus write); it *reads short* when it reads less. The comparison
  is strict because the triage's marker sits before its throwaway tail
  ([log-and-projection.md](log-and-projection.md)): on a route that `low` splits, a
  `low` triage can still read most of the prefix from an earlier `low` triage's write.
  Only a turn that cached something and finished under 240 seconds earlier counts
  (under the five-minute TTL, so a prefix that expired while the tools ran is not
  evidence), and only a triage's first request (its retries read the fork's own tail).
  In this repo's recorded sessions, 19,477 shared triages followed a turn that cached
  by under 240 seconds: all 477 on Anthropic models read the whole prefix, and 5.9% of
  the rest read less, mostly in runs of one or two.
- **The evidence** is a contrast, kept per client and route (`LowEffortEvidence`). One
  full read at `low` settles the route as neutral for the client's lifetime, and later
  misses are ignored. A short read at `low` sends the next shared triage at the agent's
  effort as a control: a control that also reads short means the misses have another
  cause, and the count restarts; a control that reads the prefix, followed by a second
  short `low` read, settles the route on the agent's effort, recorded once as a
  breadcrumb on that triage's `retries`. On a route where `low` splits the cache this
  costs two short reads. A route that caches nothing produces no reads to measure and
  stays on `low`.
- **A refused `low`** (an HTTP 400 naming effort) is re-sent at the agent's effort in the
  same call, and the route settles there.
- **An agent already at `low`** sends its own request unchanged.

The evidence starts over when the upstream pin changes. The idle triage and the title
ask send the agent's settings unchanged.

What forcing bought is re-bought harness-side:

- **The triage schemas are static.** `retain`/`triage` are zero-argument builders; the
  `inbox`/`background`/`surfaced` fields are unconditional, with self-contained
  descriptions ("if a section named X appears above…"), because a schema that varied
  with session state would re-key the envelope mid-session. Invented dispositions were
  already dropped harness-side, so conditionality guarded nothing the filters don't.
  The **tail instruction** is under no such constraint — it is discarded with the fork —
  so what varies per triage (the ask's scope, its answer shape, the offered ids) lives
  there, and the schema includes every shape unconditionally with nothing `required`.
- **A standing permission clause** on both descriptions — "do not call this tool
  unless asked to do so by the harness." Permission-phrased, not identity-phrased
  ("harness-invoked only"), because the same model reads the standing description and,
  later, the triage's tail ask: a permission clause resolves as "now is when"; an
  identity claim contradicts the ask and costs deliberation.
- **An un-asked call** — the agent calling `retain`/`triage` on a normal turn — never
  enters the permission cascade; the loop pairs it directly with a stable error result
  ("not run — nothing is being asked of `…` right now; continue with your task").
  Single-call turns make this a wasted round-trip, not corruption, and the stable
  phrase keeps the un-asked rate greppable from the logged raws.
- **A non-compliant triage** — the wrong tool, no tool, a malformed verdict, one that
  leaves an offered result unanswered (coverage is part of validity), or one whose
  `keep` range lies wholly outside the shown line numbers (bounds are too) — gets a
  bounded **in-fork retry**: the non-compliant assistant turn is appended to the
  throwaway tail verbatim (thinking blocks included), each of its calls is answered
  with an error `tool_result` carrying the why, the ask is renewed, and the request
  goes again — a warm prefix re-read on the same lineage. Exhaustion is a hard error
  (below), never a keep-all. Every non-compliant attempt — **including ones a retry
  recovered from** — is recorded attempt-stamped on the triage's `Triage` (`retries`)
  and rendered as a `⚠ triage retry` annotation in the TUI transcript: a runtime
  triage failure is a harness defect signal, never silently accepted, and the
  compliance record is a fold over that field. Implemented in `src/curation/triage/request.rs`.

Un-forcing also lifts the forced-choice-excludes-thinking constraint
([transport.md](transport.md)): the fork may think, and the thinking is discarded with
the tail.

## The separate-model triage

`--triage-model` names a model other than the agent's and the triage runs on its own
`Client` (`Triager::own`) instead of borrowing the agent turn's (`Triager::shared`,
the default, and what an omitted or equal `--triage-model` boots). The shared
envelope above exists to keep one cache lineage; a second model shares no cache with
the agent whatever the envelope does, so the own client reads a text rendering of the
session instead of the agent's transcript ([the text view](#the-text-view), below) and
drops the parts of the envelope that only served the shared lineage:

- **Its own system prompt** (`env::triage_system_prompt`): the triage model's real
  identity line, a persona (`assets/prompts/triage.md`) that names the agent as a
  different model doing the task and describes each request as a record of its work,
  then the session's `[context]` block verbatim. No curation preamble, role section,
  or unmounted list — those describe the agent's perimeter.
- **A `tools[]` of only `retain` and `triage`**, and the asked-for tool **forced**
  (`tool_choice: {type: tool}`), so a wrong-tool answer cannot happen. The first run
  under `auto` opened five of eight triages with an invented `read` or `bash`;
  `--triage-auto-choice` restores `auto` as the ablation, and is what a Claude
  triage model needs if it is to think.
- **Its own sticky key** (`Endpoint::for_triage`, a `-triage` suffix), for the same
  reason as the spotter's ([transport.md](transport.md)).
- **The lowest reasoning the model can be asked for**, chosen per result request
  (`Client::complete_separate_triage`): the model's explicit Messages spelling of
  thinking off where it has one (`disabled`, or Anthropic's `between_tools`), otherwise
  effort `low`; an HTTP 400 naming the off setting advances to `low`, and one naming
  effort at `low` to no effort field, the provider's default. The agent's effort is never
  the fallback, and there is no session setting for it. A completed fallback is
  remembered on the client and route; an unrelated error does not advance the sequence.
  Where the keepalive re-sends a result request, it sends that request's setting. The
  lineage is the triage model's own, so its reasoning has no agent prefix to match.
- **A triage-sized output cap** (`TRIAGE_MAX_OUTPUT`, 16k, or the model's cap if
  smaller): a verdict is one small call, and reserving the model's whole cap against
  the window brought the overflow forward to a 66k prompt on a 131k model.
- **None of the agent client's** effort, temperature, or upstream pin; its own
  capability lookup, so its output cap and context window are its own.

**The idle triage is not delegated.** The standalone triage an idle session runs when a
notification arrives ([inbox.md](inbox.md)) sends the agent's client, the agent's full
`tools[]`, and `auto` whether or not a triage model is configured
(`Triager::idle_envelope`). That ask determines whether the session wakes at all, and a
wrong dismiss there is silent: nothing re-raises it until something else wakes the
session. It runs on the agent lineage, at the agent's thinking, reading the cache the
keepalive holds warm through idle; a separate model's reflexive answer is kept for the
per-result triages, which are the volume. Observed before this split: a haiku-class
triage model with thinking off answered the idle ask in 23–32 output tokens and gave
opposite verdicts on the same self-scheduled timer exit two cycles apart
(journal/2026-09-14-idle-triage-on-the-agent-lineage.md).

The ask follows the view's framing (`Framing` in `src/curation/triage/prompt.rs`): first person
on the shared triage's transcript ("the call you just made", "the task continues on your
NEXT turn"), third person in the text view ("the call the agent just made", the inbox,
background and surfacing rows said of the agent), with the same structure and fields.
Its **`keep`/`note` rows differ by who answers**. The agent's own model
(the shared triage) writes a note to self, read on its next turn in place of the dropped
lines. A separate triage model writes a **report**: what it dropped and whether that is
safe, the answers to the intent's questions, what the output lacks — what the output
shows, never what to do about it, since a different model suggesting the next step is
noise at best and steering at worst. The report's `keep` row separates what the intent
asks to *see* (kept) from what it asks as a *question* (answered in the note, keeping the
one line that proves it), lets a fact replace lines that only witness it (a run of
passing tests), and never lets prose replace a line the agent may copy, search for, or
edit from. The grounding rules below hold for both. The split came out of replaying
hand-labelled triages (backlog: triage-ground-truth).

**Evaluating a candidate offline.** `efference dev triage <session> --triage-model X`
replays every recorded triage under the separate-model shape — the same constructor
boot uses (`Triager::for_triage_model`), the session's own preamble context and
model name in the triage system prompt, and the text view unless `--view` names
another — and compares each draw's verdict against the
**recorded** one, line for line after the cap. The reference is what the session's own
triage chose to see, not an operator's idea of the right keep: the agent doing the work
is the only reader who knows what it needed. The summary reports the kept fraction for
both, over-retention (lines the candidate kept that the reference dropped) and
under-retention (the reverse) as separate fractions since they are different failures,
exact-match count, and `none` verdicts against a reference that kept something. A
table sorts every compared result by disagreement with both notes beside it; `--out`
writes every row as JSON. Per-triage judgment against the same prefix is what this
measures; a candidate triaging from turn one would build a different prefix, and only
a live session measures that.

**Trying an ask wording.** `EFFERENCE_TRIAGE_ASK` turns features of the ask off
(`no-banner`, `no-lede`, `no-stance`, `no-block`, `no-verdict-channel`, `no-label-calls`,
`legacy`) or adds a candidate (`+output-final`). A multi-result ask names each label's
call beside it by default, ``r1 (`read` docs/triage.md)``; `no-label-calls` removes the
names, and `+label-calls` is accepted and changes nothing.
`EFFERENCE_TRIAGE_ASK_PREFIX=<file>`
puts the file's text between the banner and the imperative. Both change only the triage's
tail, so a replay keeps reading the session's cached prefix and each draw after the first
costs little. With `--out`, a draw that fails writes its reason, the calls it made with
their inputs, and its whole prose and reasoning as one JSON line beside the compared rows.

**Comparing shared effort.** Run `dev triage` on the same session, model and result
sequences with `--shared-effort default` (omit effort) and again with a named level.
Both runs use the same capability-derived settings; neither reproduces the main
session's historical effort, which is not logged. Add `--idle-candidate-effort low`
to a baseline run to compare labeled synthetic idle cases instead of replaying
results. Synthetic cases measure false wakes and false non-wakes under their
labels, not their frequency in live sessions. A replay sends one fixed effort per run;
it does not apply the live result triage's reasoning choice or its cache evidence.

The replayed request carries the inbox rider the live triage was shown: the
notifications that had arrived by the triage's `shown_through` mark and were not resolved
before it, whether their `Ambient` entries sit before its results or after them. Background-process tails are sampled live, masked when sampled ([env.md](env.md)), and never logged,
so that rider is absent from a replay, and the verb says so when a replayed triage had
processes running.

With the text view, `--dry-run` prints the view's layout at every replayed triage —
the digest and triaged-tail sizes, and the triages where a view cut fell — and a live
replay prints the same line before each triage's draws, then sends the primer where the
own client plants one, as the live batch does. Each draw's line shows its prompt and
cached tokens.

What is *not* built: the own client's retry and reservation state is not reported
on `GET /state`, and nothing compacts the text view when the triage model's window runs
short: a session long enough for its digest to approach the window still sends it
whole.

### The text view

What a separate triage model reads (`src/curation/triage/text_view.rs`). It holds no assistant
turn and no tool block, only user-role text, so a triage model of any wire format reads
it: creation accepts a triage model whose dialect differs from main's. It is two user
turns:

1. **The history**, ending on a cache breakpoint:
   - a fixed opening block saying what follows is the harness's record of the agent's
     work, then the text of every head summary that applies to the triage reader
     (docs/summary.md), headed as addressed to the agent;
   - the **digest** ([digest.md](digest.md)) of the entries those summaries do not
     cover, up to the **view cut** (named apart from a compaction's cut,
     [summary.md](summary.md)): per call its tool, paths, `intent` and triage note;
     operator turns verbatim; the agent's prose;
   - the **triaged tail**: every step after the view cut in full — the call's name and
     arguments, and its result as the agent read it (`project::result_content`: the
     kept lines and note), indented under the call.
2. **The current step**: the agent's latest prose, then each call with its arguments
   and its line-numbered raw output (the same `result_view` blocks the transcript view
   sends), then the ask and its riders.

A **step** begins at an assistant entry that made calls. The history ends at the
assistant entry whose calls the triage covers, so a live triage's captured results and
the inbox entries it opens stay out of it.

**The view cut** sits at a step's start and moves only forward. It is a fold over the
steps' rendered sizes in log order: at each step start, if the triaged tail since the
view cut is over `TRIAGED_TAIL_HIGH_WATER` (64 KiB), the view cut advances to the earliest step
start that leaves at most `TRIAGED_TAIL_LOW_WATER` (32 KiB) after it — a step larger
than that alone goes into the digest with the rest. Measured in bytes because what a
view cut saves is wire weight. Each advance re-reads the kept tail uncached, so the gap
between the marks is what keeps cuts rare. The fold reads only the log, so a replay
reproduces every view cut and nothing is recorded; both marks are harness constants.

**Caching.** Each stretch a view cut moved is one digest block, and each step of the
triaged tail is one block, so between view cuts a triage's history is the previous triage's
history plus one block per step since. Two breakpoints mark it: one at the end of the
digest, which a later view cut leaves in place, and one at the end of the history, which the
next triage's request includes by appending. A provider that matches cached prefixes only
at block boundaries within a short lookback (Anthropic, 20 blocks) needs both: one
growing block would never match, and a view cut moves the end of the history by more blocks
than the lookback holds. On the Responses dialect the history is its own input message,
so the triage primer ([transport.md](transport.md)) sends the history alone and the
triage's request continues exactly where the primer ended — the point the Codex backend
resumes from. Implicit-cache providers match wherever the prefix agrees. On every lineage
the primer does not plant, the end of the history is also what the triage keepalive
re-sends: the last triage request, ending at that breakpoint ([transport.md](transport.md)).

Where the view changes discontinuously: a new head summary for the triage reader
replaces the opening block and hides what it covers, and a resumption that set entries
aside removes them from every block. Both rewrite the view from that point; neither
needs the prefix to survive.

The title peek on the own model reads the same history followed by its ask
([session-title.md](session-title.md)); the idle triage stays on the agent's client and
reads the main projection.

## Two answer shapes, and one scoped ask

The schema is static while triage size is not, so `retain` supports both shapes and the
tail instruction (`retain_instruction` in `src/curation/triage/prompt.rs`) names which one this
triage requests.

**The ask is shaped against the pull of the turn it interrupts.** It has its own
banner, like every other section of the view; it opens on the imperative and
repeats it last; it states that this is a triage turn and not a work turn; and the
per-field asks (`keep`, `note`, and whichever of `inbox`/`background`/`surfaced` this
triage includes) are a scannable block rather than prose appended after the fact. What
shipped first was one unbroken paragraph assembled from four separately-authored
fragments, opening on a description and closing on a tangent — the only *instruction* in
the view formatted as a trailing note about the sections above it. A session answered 29%
of its triages with a work tool instead of a verdict, usually the tool it went on to call
on the next canonical turn, at a rate that climbed with session depth; every structural
signal in the request suggested "ordinary tool result", including `tools[]` containing the whole
world toolset under `tool_choice: auto`.

Measured by replaying a recorded session's triages one feature at a time
(`efference dev triage`), **no single one of those is necessary** — ablating any one of the
banner, the leading/closing imperative, the triage-turn stance, or the field block leaves
the failure rate where it is, while ablating all four costs about twelve points. The
shaping is redundant rather than resting on a particular sentence, which is the useful
thing to know before editing it.

**The ask says it is the harness's.** The banner is `⟢ triage · the harness asks: answer,
don't act`, on both the triage's ask and the idle `triage` view, and the preamble names a
`⟢ triage` block as the one `⟢` line that asks for something, spelling out `retain` and
`triage` (`assets/prompts/session.md`). The ask is in an unprefixed user turn, which the
preamble otherwise attributes to the operator, and the triage tools' descriptions say to call
them only when the harness asks; without a stated provenance a model can deliberate over
whether this is that moment and come out calling a work tool. Replayed on a session whose
first attempts failed at 46% (space-bunny-alpha, 15 triages × 5 draws), the banner and
sentence took first-attempt compliance from 47/75 to 74/75; a variant whose sentence said
"the tool it names" instead of naming `retain` scored 58/75
(journal/2026-10-02-triage-failures-root-caused.md).

The ask also states that **the verdict is the `retain` call's arguments and prose is not
read**. That one is separately attributed: measured against the all-features-off variant,
where there was headroom to see it, it moved the failure rate from 14% to 5%. Its target
is a specific failure — a triage writing a correct verdict as prose *and* calling a work
tool for the next step. An instruction to "respond with a tool call" would not have
touched that, since a call was already being made; what was missing was that the prose
channel isn't read.

The closed-toolbox sentence — "no other tool will run until you have called `retain`" —
is a statement of fact, not a discouragement: a non-`retain` call is answered with an
error `tool_result` and the ask is renewed (below). `note` asks for what the output
showed *and only that*, because a triage once turned a raw `unknown tool: ferritin` into
"ferritin is not available as a CLI tool in this environment" — false, and since the raw
is discarded, the invented claim was the only thing projected to the canonical wire.
Dropping the wrong lines is the failure this triage is built against; asserting past the
output is worse, because nothing downstream can detect it.

Two further clauses answer the same failure in its second observed shape, where the note
was true of the *raw* and unsupported by the *kept lines*. A `search` for `^}` returned 19
matches; the verdict kept one line — the second-to-last match — and the note stated a fact
about the last one. Both halves were projected to the wire in disagreement, and the session re-verified
with `wc -l`/`tail` before it would use either, which is the cost: an unauditable summary
is re-checked on every later result too. So `note` is asked to be grounded in what
*survives* rather than in what was shown ("if the note turns on a particular line, that
line belongs in `keep`"), and `keep` is told that a partial keep of an enumeration — a
match list, a listing, a candidate set — reads afterwards as the whole set, so either the
enumeration is kept whole or the note says how many of how many survived. That is the case
where a lean verdict changes the answer rather than shortening it. Both clauses are pinned
in `src/curation/triage/test.rs`. Where the result header contains the call's `intent`, the note
answers it, and when the output does not contain what the intent asked for the ask directs the model to
say so rather than summarize what the output does contain.

**`intent_feedback` — the one channel back about the intent.** Optional beside `note` in
both answer shapes, absent nearly always. The ask scopes it to the case where the intent
gave the triage nothing to decide against — it restated the arguments, or named no question
the output could answer — and to one clause saying what it lacked, so the next intent is
one the triage can act on. It is about the intent and never the task: no suggesting what to
call next, no saying what the output means. Two reasons it is a field and not a clause of
the note. The note's rules are about the *output*, and this is about the *channel*; mixing
them blurs the rule with the worst failure mode, assertion past the output. And the
preamble's intent guidance is a frozen soft constraint that decays across a long
mechanical run, while this is a renewal delivered in-band at the point of failure — the
same mechanism as re-issuing the ask after a wrong-tool triage. The spotter's persuasion
concern (the field being written for a gate that can punish, [permissions.md](permissions.md))
does not apply: triage cannot punish, so there is nothing to plead to. Its emission rate
per session and per triage model is a reading of how often intents are degenerate.

- **One result** — top-level `keep`/`note`, **no label**. Naming the one result whose
  output is right there is transcription with no decision in it.
- **Several results** — the `results` array, one entry per `result` label. Here the
  label is the only attribution there is, so it is asked for and the triage's labels are
  listed in the ask.

Neither field is `required`; the harness accepts either shape for either size, because
nothing enforces the schema and a parse failure causes a result to be withheld. An entry
that omits `result` takes the offered labels no labelled entry named, in order, when there
are exactly as many such entries as unnamed labels; on any other count it is ignored,
and coverage then fails — naming the labels it is missing — only if some offered label is
still unanswered. An extra unlabelled entry beside entries that already name every label
therefore changes nothing. On a
single-result triage two id-free shapes resolve unambiguously and are adopted: a bare
top-level `keep`, and a **lone** `results` entry whose `result` doesn't match, which is
re-keyed onto the one offered label — with a single target there is nothing to
mis-attribute *to*, so rejecting a decided verdict over a mistyped label withholds output
for nothing. Neither applies once several results are in flight.

**The ask states what is out of scope.** Both shapes include a line disowning the
transcript behind them. The earlier phrasing — "every `[call id]` **above** must be
answered" — is unbounded, and every prior `tool_result` on the canonical wire already
has a `[seq]` block-addressing tag (below) in the same bracket syntax the result
headers then used for call ids. Observed against a live model on a long transcript: it
answered by re-triaging the whole conversation — twenty-odd entries keyed by `[seq]`
tags, its own dialect's internal tool names (`functions.read`, `multi_tool_use.parallel`),
and fabricated ids — with the triage's own id usually absent, so coverage failed, the retries
exhausted, and the result's output was withheld. The pull scaled with transcript length:
clean early in a session, then most triages failing. Triages that happened to pass were no
better, deciding the real result inside a pile of invented ones. Naming the count, the
labels, and the exclusion is what bounds it.

## The `retain` verdict

The fork asks for a single structured tool call — the ask is in the tail
instruction, never a forced `tool_choice` (see the shared envelope above) — so there
is no freeform parsing. The verdict is one of three forms:

| form | meaning |
| --- | --- |
| `retain(all)` | every line survives |
| `retain(lines=[40-52, 310-318])` | these 1-based inclusive ranges survive |
| `retain(none, note="…")` | nothing survives; the one-line note is the breadcrumb |

`retain(none)` is not silent: the note stays on the canonical wire so the agent
doesn't re-run what it just disowned — inline dead-end shedding at the source.

### A triage that cannot triage holds

The triage never shows the agent a triage failure, and never falls back to the untriaged
raw. It retries until it has a verdict or the operator stops the turn:

- **Upstream failures** — an aborted triage stream, or a triage request that failed
  transiently — are retried on the main loop's budget and schedule
  ([transport.md](transport.md)). The fork's tail is throwaway, so the retry re-sends
  the same bytes over the warm prefix.
- **Unusable verdicts** — the wrong tool, no tool, malformed or incomplete input — get
  bounded in-fork retries (`TRIAGE_ATTEMPTS`), and when those are spent the fork is
  dropped and a **fresh fork** starts from the ask alone (`TRIAGE_RESTARTS`, three), with
  none of the rejected turns in its tail. A fork that has argued itself into a wrong
  shape tends to stay there.
- **Still no verdict** — the upstream schedule ran out or the upstream refused, or
  every fork came back unusable — and the loop **holds** (`agent/triage.rs`). The batch's
  results are on the log as `Pending` and their verdicts are not; the session stalls with
  `StallReason::TriageUnavailable` (upstream) or `StallReason::TriageDefect` (every
  fork unusable, which is a harness defect and is logged at error level as one), and the
  loop phase reads `blocked` with that reason until the operator acts — a decision point
  for `settle` (docs/control-api.md). The operator's continue runs the triage again from the top,
  over the log as it stands then: a compaction written during the hold (`POST /loop/compact`
  accepts one there, docs/control-api.md) is what the retried triage forks, so a hold
  that outlived the cache can be retried without reading the whole history uncached;
  the operator's interrupt ends the turn with each result withheld as the interrupt's
  *after* juncture withholds one — `WireState::Elided`, nothing that says triage
  failed, and the operator's own message next on the wire
  ([control-channel.md](control-channel.md)).
- **Not sent** — the triage's connection needs login — and the loop holds the same
  way with no stall: the phase reads `blocked` with reason `needs_login`, and the
  triage runs again from the top by itself once the login clears, or the interrupt
  ends the turn as above ([transport.md](transport.md), *A trajectory waits for the
  login*).

Why not an error on the wire: withholding each result as
`WireState::TriageFailed`, a hard error saying the call ran and its output was
withheld. Every wording of that message was a problem for the agent to solve. It had
to decide whether to re-issue a call whose side effects already stand — a blind
re-issue of a stateful command has turned a passing result into a failing one — and
agents read it as their own tool failing even when it named the harness ("That
listing hit a harness failure. Retrying.", `.efference/still-cliff`, 2026-09-28).
Failing a harness step is the harness's problem, so the harness waits on it rather
than handing it to the agent. The variant stays in `WireState`, no longer written, so
logs that contain it still load and project as they did.

Why not keep-all: `WireState` is fixed once, so an uncurated result would sit in the
cached prefix for the rest of the session with every later turn paying for it.

A hold is visible to the operator — the `stall` topic, the TUI's status bar, the web
composer's readout — and so are the held results: they are on the log as `Pending`
(see "Capture, then verdict" above), which the TUI and the web client render with an
"awaiting triage" label. A host that stops during a hold leaves them on disk.

**Every attempt leaves a breadcrumb.** The `Triage` records the attempts it took in
`retries` — the model's unparseable `retain` input, the tool it called instead, or the
transport error, each stamped with its fork and attempt, plus a `held: …` line for each
hold the operator retried or a login ended. They land on the `Triage` of the attempt
that finally succeeded, so a recovered failure is still in the corpus. Without them, a malformed
verdict, a wrong-tool call and a 429 are indistinguishable in the log after the fact. A
**coverage** rejection names what the verdict did answer as well as what it missed, for
the same reason: "answered nothing" and "answered twenty-six ids that were never
offered" are different defects, and the second is a prompt-scoping failure the first
gives no hint of — a session's worth of triages failed that way with nothing in the log
to say so.

**A verdict may arrive in parallel calls.** The shared envelope allows parallel tool
calls ([README.md](README.md)), so a triage may answer a batch in several `retain` calls
— one per result, say. They are merged into one verdict before coverage is checked.

## Line numbers are the coordinate system

All tool output is line-numbered before it is shown in the triage. Line
numbers are the coordinate system `retain(lines=…)` addresses, and
the selection preserves original numbers across elisions so any kept line maps
back to the raw. The raw in the log stays pristine; numbering is a render transform
applied only inside the throwaway branch.

Each line is rendered `{:>4} │ text`, and the result's header says that lines start with
their number and a `│` margin, that numbers after the margin are part of the text, and that
`keep` uses the margin's numbers. Much output has line numbers of its own (`read`,
`grep -n`, `cat -n`, compiler spans), and a `│` is a glyph none of those emit, so the view's
numbers are recognizable as the view's. A `keep` range lying wholly past the shown lines is
refused and retried in the fork (`require_in_bounds`); the corpus check for how often that
happens is in [process/corpus-checks.md](../process/corpus-checks.md).

## Images pass through triage

The agent receives a result's images whatever the verdict: `keep` selects text lines only,
and projection includes `raw.images` for every triaged verdict. The triage request does not
carry them. So that its notes do not describe what the agent has wrongly (`keep: none`
on a `read_image` result drew notes like "the screenshot was viewed, not retained"), a
result with images has an `images: N image — not shown here; reaches the agent as it is`
line in its header, and the ask includes an `images` row saying they are not triage's
decision: triage the text and the inbox, and write no note about the image. `keep: none`
stays valid and drops only the text.

## Two renderings: the fork view and the canonical wire

Line-per-line numbering inflates the canonical wire — a keep-all verdict on a
small result would be larger than the raw it replaces. The two renderings are
therefore split:

- **The margin view** (`12 │ text` per line, `result_view` in `src/curation/triage/prompt.rs`) —
  shown only in the throwaway triage; the coordinate system `keep` addresses.

- **`render_hunks`** (the canonical wire form) — a `@@ lines a-b @@` header per
  contiguous kept span, then those lines verbatim. One header per range (not per
  line); gaps between hunks are implied by the jump in headers, as in a unified
  diff. A range covering every line with content (trailing blank lines count as
  covered) renders without a header, so a keep-all result is the raw body. When the
  last range ends before the last line with content, a closing `@@ n lines total @@`
  follows it; the headers alone only show jumps between ranges. A verdict that keeps
  nothing opens with `(output dropped by triage)` ahead of any note, so a note is
  never the whole result: a bare `⟢` block reads as the harness's ask for `retain`.
  An empty output has nothing to drop and renders only its note. This is the form for a reader that has only text; the TUI resolves the same
  verdict through the shared `selection` and renders the kept lines with their
  numbers in a gutter instead ([tui.md](tui.md)). Both go through `selection`, so
  the two views can differ in form but never in *which* lines they show.
  `render_hunks` runs at **projection time** over the stored verdict
    (`WireState::Triaged(Triaged { keep, note, intent_feedback })`), not at append — the wire
  form is re-derived from `raw` plus the verdict each turn, so the kept bytes are never
  stored twice. When a note survives, `render_hunks` prefixes it with the `⟢`
  provenance sigil — the same marker surfaced-context lines have (`⟢ context ·
  …`) — so the note is honestly signed as harness-curated output without invoking
  mechanism vocabulary. An `intent_feedback` follows the note under the same sigil
  with a fixed `re your intent:` lead, so the agent reads it as the curator's remark
  about the channel rather than about the output. The sigil is render-layer only; the
  fork produces bare strings and is unaware of how they're rendered. Implemented in
  `src/record/project.rs`.

## The verdict is the stored form

`WireState::Triaged` contains the **verdict** as one `Triaged` struct (the `keep`
ranges, optional `note`, and optional `intent_feedback`, the last serialized only when
set so recorded logs are byte-unchanged by its arrival), not the rendered bytes. The
struct is what `render_triaged` takes and what the builders construct, so a field
added to the verdict is one setter and one render clause rather than a change to every
site that names the variant. Two payoffs from one move: the kept bytes are
never persisted twice, and the structured decision is itself the record.

The fork's bulky transcript — the full line-numbered output plus the `retain`
instruction — stays throwaway and never enters canonical. That is what protects
caching. The decision itself lands as the result's `ResultVerdict` (its `wire`), and
the fork's audit record of it as a `Triage` entry right after (in `src/record/log.rs`):

| field | meaning |
| --- | --- |
| `for_result` | `seq` of the `ToolResult` this verdict triaged (`None` for a standalone idle triage) |
| `origin` | `Model` (a real `retain` call) or `Fallback` (no model produced it: a shape bypass, or a triage interrupted before a verdict; `raw_keep` says which). A triage that fails holds the session rather than recording a verdict. |
| `raw_keep` | the model's exact `keep` string, pre-parse — the audit breadcrumb |
| `inbox` | per-notification dispositions chosen in this triage, by arrival `seq` |
| `retries` | one attempt-stamped breadcrumb per non-compliant triage attempt, recovered or not — the durable compliance record (triage-scoped; rides the last `Triage` of a batch, like `inbox`) |
| `thinking` | the text of the triage's thinking blocks, one entry per attempt that thought (triage-scoped, like `retries`) |

When a fork emits thinking, its text is recorded on the `Triage` entry and **never
projected** — it is what answers "why did *that* verdict happen", where replay
(`efference dev triage`) answers "how does the fork reason about this class of result". Text
only: a thinking block's `signature` is what the API needs to replay it, and the fork's
tail is discarded rather than replayed. It is operator/developer observability, with no
client surface.

A failed triage is not erased — its withheld-output error is visible on the wire — but
`origin` still classifies *what kind* of failure it was, which the rendered artifact
does not show. `project` reads `Triage` only as audit (it emits pinned-notification blocks
from `inbox`) and skips it otherwise. Every triage decision is reconstructable from
the log — including ones only ever visible inside the throwaway branch — for
observability and triager-quality work, with none of the fork's context touching
the wire or the cache.

## Retention — how much of the triage survives

`Retention` (`src/record/project/retention.rs`) folds the log into cumulative
`kept_lines` / `shown_lines`, the lines the triage cap dropped before they were shown to triage,
and a count of results whose output a failed triage withheld. `GET /state` reports it as
`usage.retention` and the TUI session drawer renders it as `kept  55% · 13k/24k lines`
([tui.md](tui.md)).

Three properties make the fold the cheap kind. It counts each result once, from
whichever entry contains its final wire — the `ToolResult` itself for a result logged
with its verdict, or the `ResultVerdict` naming a captured one, looked up by `seq`
(an index) for the bytes — and resolves the verdict through the same `selection` the
transcript renders from, rather than becoming a second definition of "kept" that can
drift from what the gutter shows.

It resolves results as the projection does, with the projection's own code. The state
behind `log::result_verdicts` (`AwaitingVerdicts`) is what the fold consults, one entry
at a time, so the first final verdict for a result wins and a later one is not counted
again; and a result inside a span a `Resumed` entry rolled back (`skipped_seqs`) is not
counted. A log that holds a duplicate verdict or a rolled-back result therefore gives
the same totals as the wire it projects to.

And it is incremental. `RetentionFold` consumes the log from a cursor, so a poll folds
only what was appended since the last one, and the daemon keeps that cursor — which is
why a resumed session reports the whole session's ratio instead of restarting at zero.
This is derived from the canonical record, unlike the transport telemetry beside it in
STATS. The skipped set is computed when the fold first reads a `Resumed` entry; one
that arrives after entries were already counted restarts the fold from the first entry,
once. `Resumed` is written when a session resumes, so a steady-state poll does neither.

A withheld result is **not** low retention. It retained nothing because nothing was
recorded, so folding it into the ratio would make a failing triage read as excellent
compression; it is counted separately and stays out of both sides. Lines past the triage
cap are likewise excluded from both sides — nobody decided about them — but are
reported rather than silently absent.

## The fork manages perception, not the world

Choosing lines of a result is one instance of a more general role: the fork is where the agent
decides **what it will perceive next** — which lines of a result survive, which
notifications to pin or dismiss (see [the inbox doc](inbox.md)), which streams to
subscribe to or tail. All of it is a reversible projection choice over the agent's
own context; none of it acts irreversibly on the world, so none of it needs the
approval gate, and all of it is safe to settle off-main.

The fork's invariant holds throughout: prefix cached, tail discarded, except an
explicit structured result appended to canonical (the `Triaged` verdict, a pinned
`Ambient`). The line that bounds this: the moment the fork would do something
irreversible to the world (`kill -9` a process), that is a main-branch, gated
action, not perception management.

## Surfacing unloaded context — the relevance rider

Deciding what to perceive next also runs *forward*: the same triage can pull an
**unloaded** `[context]` item (a read-on-demand skill/memory stub, see
[context.md](context.md)) into view when it bears on the work in flight. A cheap
model that recalls a stub's description but answers from memory anyway is missing a
*decision* step, not a fact; the rider lands the nudge adjacent to the moment of
need. Implemented in `src/curation/triage.rs` (the roster + verdict) and `src/record/project.rs`
(the render).

- **Roster.** The triage view lists the surfaceable items — every `Item::Listed`
  (those with a `path`) in the boot listing that no prior triage has surfaced — and
  `retain` has an optional `surfaced` field over those names. The roster is a pure
  fold over the prefix; names double as the constrained output vocabulary, validated
  against the roster (invented names dropped). Each item renders through
  `context::render_item`, the **same** renderer the boot preamble uses, so an item met
  mid-session is spelled `<name path="…">summary</name>` exactly as it was spelled at
  boot. A bare `[name]` shipped first and under-described what an item *is*: a session
  met a listed skill that way and built a tool call out of the name rather than opening
  the file, then wrote the resulting `unknown tool` error into canonical context as a
  false claim about the tool's availability.
- **Surfaced-once dedup.** The fold excludes any name already in a prior
  `Triage.surfaced`, so an item is offered at most once per session — the same
  shape as the inbox's `active_shown`, `Triage`-only, no path-load tracking. It
  suppresses on *surfaced*, not *read*; closing that gap is pinning until read,
  which is the only part that would need path tracking.
- **Verdict is the stored form.** The chosen names are stored in `Triage.surfaced`
  (`src/record/log.rs`); `project` re-renders each as a `⟢ context · <name> …: <desc> —
  read <path>` reminder **at the Triage position**, folding name→(path,
  description) from the `Preamble`'s structured listing snapshot — tail-ward, so the
  wire stays append-only, exactly like a pinned notification. Nothing but the names
  is stored; the render evolves without touching stored entries.

The rider is a **late-session** mechanism: its value is surfacing a relevant item
the agent has drifted away from, which a constrained single turn can't manufacture
(a capable model self-serves before the rider's window opens). So its causal payoff
is a dogfooding question, not a single-turn test — while its cheap complement,
stronger stub descriptions, works on its own at boot.

## Block addressing — the visible `seq` handle

Each tool result has its `seq` as a visible handle on the wire: `tool_result`
content is prefixed `[<seq>] …` (e.g. `[2] file.txt`), a render-time tag requiring
no schema change. This is what makes "branch from 14" / "compare to block 14"
describable across the model wire, the TUI, and the control plane.

These tags once shared their bracket syntax with the triage's call-id headers, which is
what made an unbounded triage ask resolve against them; the ask is scoped rather than the
`[n]` syntax changed, since `[n]` is the handle the agent, the TUI, and the control plane
all use ([two answer shapes](#two-answer-shapes-and-one-scoped-ask)). The triage's headers
now carry unbracketed `r1` labels.

The **stable `seq`** is used, not a positional wire-index. A positional count
renumbers on elision or consolidation, which would bust the cache. `seq` is
immutable and survives compaction; it is a property of the log, and `/log`
plus `/events` already serialize it. A `BlockId` alias can later hide the
representation (`seq`, session-prefixed `seq`, short-sha) if needed. Tagging every
entry uniformly (vs. only tool results) is tracked in the backlog.
