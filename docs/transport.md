# Transport & streaming

This layer bridges `project(log)` and the upstream endpoint in whichever wire dialect
the provider speaks — Anthropic Messages (Anthropic directly, or OpenRouter's
`/api/v1/messages` skin) or OpenAI Responses (the Codex backend or the platform API); see
[the Responses dialect](#the-responses-dialect) and [providers](#providers). It turns a
projected conversation into an HTTP request, streams the response back, and hands a
finished `Completion` to the loop — which appends it to the log and forks. Everything described here is transport-only. None of it appends to the
log, changes a projection, or perturbs the byte-stability invariants guarded in
[log-and-projection.md](log-and-projection.md).

---

## Upstream SSE

Every call to `Client::complete` POSTs to `/v1/messages` with `stream: true`.
The response arrives as a Server-Sent Events stream. `api::Assembler` folds
that stream into a single `Completion` — a pure fold, unit-testable without a
live network connection.

**Event sequence.** The assembler handles exactly these SSE event types:

| Event | What it contributes |
|---|---|
| `message_start` | model name; initial `usage` (input + cache tokens) |
| `content_block_start` | opens a `text` or `tool_use` accumulator at a given index |
| `content_block_delta` | `text_delta` appends to a text block; `input_json_delta` appends a raw JSON fragment to a tool block |
| `content_block_stop` | block boundary; no-op (finalization happens in `finish`) |
| `message_delta` | final `stop_reason`; final `usage` (merged into the `message_start` counts, per field) |
| `message_stop` | terminal; marks the stream **finalized** (as does OpenRouter's `[DONE]` sentinel) |
| `ping` | keepalive; no-op |
| `error` | in-stream error (e.g. `overloaded_error` after a 200); stops assembly, body preserved as the completion's `upstream_failure` |

**Reassembly.** `finish()` emits the accumulated blocks, in stream order, as
`Payload::Assistant { output: AssistantOutput::Messages(blocks) }`
([log-and-projection.md](log-and-projection.md)). Tool input is the non-trivial part: the
API splits a `tool_use` block's JSON across arbitrarily many `input_json_delta`
fragments. The assembler concatenates every raw fragment and parses the whole
once the block closes. An empty accumulator (no fragments received) produces
`{}`.

`complete()` returns one `Completion`. The loop, projection, fork, and caching
are no different from a non-streaming call — the SSE complexity is fully
contained inside `api.rs`.

**Three invariants.**

*Loud-on-unknown.* An unrecognized event type, block type, or delta type is a
hard error, never a silent drop. The API surface is explicit about what the
assembler handles; anything outside that set stops assembly
immediately and loudly rather than silently losing data — the refusal becomes
the completion's `upstream_failure` (below), so it survives to the log rather
than only to a transient terminal line.

*Finalized-or-marked.* The assembler tracks whether the stream **finalized**
(`message_stop` observed, or `[DONE]`). A stream that dies without finalizing —
a silent close, an in-stream `error` event, a mid-stream transport error, an
event the assembler refused — still assembles, but the completion's payload
carries `excluded: Some(Upstream(why))`: a **record-only partial**
([log-and-projection.md](log-and-projection.md)). The partial content is
preserved (it is often the only copy anywhere; a cut tool input is kept as its
raw string rather than erroring the whole partial away), but the provider has
no record of the generation and doesn't stand behind it, so the entry never
projects. A **finalized** stream is marked the same way in one further case: when
its accumulated `input_json_delta` fragments do not parse as JSON. Such a call
cannot be dispatched however the stream ended (a foreign model sends
`message_stop` after fragments cut mid-string), so it becomes the same
record-only partial, keeping the raw fragment as a string, and what happens next depends on the caller's
abort-retry budget. Returning a parse error instead
spent none of that budget and put a serde message where the model could read it.
The dividing line from the max-tokens case is deliberate: a
cap-terminated response is *finalized* — it carries a `stop_reason` and usage
and the loop rightly commits it — where an unfinalized stream carries neither.
Finalized → commit; unfinalized → record-but-retry. One exception depends on the
stop reason alone: a `tool_use` block in a `max_tokens` completion was cut
mid-arguments (a model stops at `tool_use` after a call it finished, never at
the cap), and whether the fragments parse is the upstream's doing: a cap-cut
`write` arrives as a valid object with its `contents` split across nonsense keys
and no `path`, and is dispatched. So a finalized
completion carrying both `stop_reason: max_tokens` and a call is marked the
same record-only partial, whatever its input parsed to. A failure observed *after*
finalization (draining the already-closed stream) does not unmake the
completion. The marking is what tells an aborted stream from the agent choosing
silence: without it the aborted stream commits as a clean turn — empty or
thinking-only, zero usage — and the two are indistinguishable.

*A completion with nothing in it is asked again.* A finalized completion with neither
prose nor a call (reasoning alone, or text that is empty or whitespace) that the
output cap did not cut is not taken as the turn's end (`Completion::says_nothing`).
The turn loop marks it `excluded: Some(Empty)` and appends it, so it projects to
nothing, and asks again over the same bytes, sharing the aborted streams' budget;
exhaustion stalls with `retries_exhausted`. The corpus showed such endings were never
stopping points: a supervisor woken by a child's gate answered `""`, and sessions sat
idle until someone continued them by hand (journal/2026-10-17-session-control-live-test.md).
A plain resend is the shape every dialect answers ([Every request ends on a user
turn](#every-request-ends-on-a-user-turn)), where generating after the kept reasoning
is refused by Anthropic. A cap-cut empty turn keeps its own path: committed, with the
output-cap notification, since asked again it would meet the same cap.

*Usage merge.* Both usage-bearing events are read and folded into one `Usage` by
per-field maximum (`Usage::merge_max`); which event carries a given count is
provider-dependent, so neither can be skipped.

- Anthropic reports `input_tokens` and the `cache_*` fields in `message_start`,
  with a placeholder `output_tokens: 1` that the real count in `message_delta`
  replaces.
- OpenRouter's skin reports all four as zero or `null` in `message_start` and
  the real counts — including `cache_read_input_tokens` and
  `cache_creation_input_tokens` — in `message_delta`. Reading only
  `message_start` there yielded `in 0 · cache read 0 · cache write 0` on every
  turn, which reads as a permanently cold cache.

The merge is a maximum rather than "later event wins" because both events report
per-response *totals*, not increments: neither can legitimately report less than
the other for the same field, so a placeholder or zero from either side is
harmless. This is one code path for both providers — nothing about the usage
merge switches on `Provider`.

The Messages wire struct (`WireUsage`, `api/messages.rs`) reads the four fields by the
provider's names (`input_tokens`, `output_tokens`, `cache_creation_input_tokens`,
`cache_read_input_tokens`), folding both an absent field and an explicit `null` to zero,
and each event's counts are converted to `Usage` before the merge.

---

## Thinking: assembled and replayed verbatim

Extended thinking is supported end-to-end. The assembler folds streamed
`thinking` / `redacted_thinking` blocks (and their `thinking_delta` /
`signature_delta` deltas) into `MessagesOutputBlock::Thinking { text,
signature }` / `RedactedThinking { data }` at their stream position in the
assistant turn; `project` renders the blocks in that same order, signatures
preserved verbatim because the API rejects a modified block on replay. Same-model replay only ever happens (the model is locked per session),
so a signature always returns to the model that minted it.

The `thinking` **request** field rides on `tool_choice` and the model's own
metadata (`Thinking::for_request` over `ModelCapabilities::thinking`, an
`api::ThinkingSupport`). No model id is consulted. The metadata specifies
whether the model takes `{type: adaptive}` and how a request specifies
thinking off (`ThinkingOff`):

- **Anthropic** (`GET /v1/models/{id}`, `capabilities.thinking.types`):
  `adaptive.supported` is the first answer. Off is `disabled` where
  `disabled.supported`, and `between_tools` where it is not — the 400 a model
  that refuses `disabled` answers with names `between_tools` as the way to turn
  thinking off, and the metadata does not list that type, so the refusal is the
  signal (Sonnet 5.5, Opus 5.5, Fable 5/5.1, probed 2026-10-08). Under
  `between_tools` the model does not think before responding; its short updates
  between tool calls come back as thinking blocks.
- **OpenRouter**: adaptive when every endpoint serving the slug lists `reasoning`
  (the foreign-provider section below); off is the explicit `disabled` when the
  model entry's `reasoning.mandatory` is false, and the field **omitted**
  otherwise — a mandatory-reasoning endpoint rejects an explicit disable outright
  (probed live, 2026-08-21), and with the field omitted it thinks and then honors
  a forced call.
- **Every other source** declares nothing (`ThinkingSupport::UNKNOWN`): no
  adaptive, off by omission, the one spelling that asserts nothing.

An `auto` turn sends `adaptive` (`display: "summarized"`) where the model takes
it. Everything else sends the model's spelling of off: a forced `tool_choice`
(Anthropic answers forced choice with thinking on with a 400), a model without
adaptive, and a client built `without_thinking`. Where the endpoint refuses that
spelling too, the request is retried at adaptive `low` (below). The main agent turn
and the shared triage both send `auto` with the agent's thinking — the shared envelope
([triage.md](triage.md)): on Anthropic a thinking change misses the messages-tier
cache on every model that accepts it (probed 2026-11-20), so the triage keeps the
turn's thinking to read the agent lineage's cache, and may think (the fork's thinking
is discarded with its throwaway tail). The spotter forces its `spot` tool → thinking
off (on Responses, effort `low` instead, [permissions.md](permissions.md)). A
separate-model result triage sends the model's explicit off where it has one and
effort `low` otherwise ([triage.md](triage.md)). Where off is omitted on OpenRouter, a
client built `without_thinking` sends OpenRouter's own `reasoning: {enabled: false}`
beside it; a separate-model result triage's request does not, since it asks for `low`
on such a route instead.

Some models refuse a forced `tool_choice` outright, whatever the thinking (Sonnet
5.5: `type "tool" and "any" are not supported for this model`), and the metadata
does not indicate which. `Client::complete` determines this by retrying: a forced request
that receives a request rejection — any 4xx except 401, 403, 408, and 429, the
statuses about the caller rather than the content (`is_request_rejection`) — is
sent once more as `auto`, with a final user line naming the
tool (`forced_choice_instruction`) and thinking off, as the forced request had it.
If that succeeds, the client — and its clones, which share the flag — sends every
later forced request in that form, so the spotter and the own-model triage
work on any model that can call a tool. If it fails too, the rejection had another cause:
the first error is returned and nothing is learned. A caller's parse already
treats a reply without the asked-for call as unusable, so an `auto` answer that
skips the tool fails the way a malformed forced answer does. The switch writes one
fresh cache entry, since `tool_choice` is part of the cached envelope.

A model can refuse the thinking-off spelling itself: Opus 5.5 and Fable 5.x answer
`between_tools` with a 400 (probed 2026-11-20), which leaves a forced `tool_choice`
and a client built `without_thinking` with no way to ask for no thinking.
`api/client/thinking_off.rs` recovers from that refusal where the model takes
adaptive thinking: a rejection whose message names the thinking type is retried once
with adaptive thinking at effort `low`, the form that replaces the refused spelling,
on the Messages dialect, which is the only one with a spelling to refuse. The match
is the one the separate-model result triage's ladder makes (`TriageReasoning::Off`),
so an unrelated 400 costs nothing, and that ladder keeps the refusal for itself: its
off → `low` → unset sequence has the first step, recorded in `retries`
([triage.md](triage.md)), and a retry on top of it would take the step instead. A
forced choice goes as `auto` with `forced_choice_instruction`, since a forced choice
and thinking on are a 400 together; the instruction appends a turn, so that retry is
off the cache chain as the forced-choice fallback is, while an `auto` retry sends the
turns the request did and stays on it. When the retry succeeds the client — and its
clones, which share the flag — sends that form from then on, so the refusal is paid
once; when it fails too, the rejection had another cause, the first error is returned
and nothing is learned. That error carries a mark for a recovery that has already
retried it (`OpenError::recovery_retried`), so the refusal has one owner: it is not
the forced-choice fallback's or the image recovery's to answer — each of their retries
would send what the endpoint just refused (`auto` with thinking off, or the same
request without its images), and the same refusal would be met twice. The refusal
counts as cured only when the retry's stream finalized cleanly: a mid-stream death and
the operator's interrupt both arrive as a completion, and neither shows the endpoint
taking the recovered form, so nothing is learned and the next request meets the
refusal again. The retry is also what establishes that the model takes
`low`: the client holds no effort list, so a model that refuses the level returns the
original refusal and learns nothing. A ping of a recovered request re-sends it in the
recovered form, since the form is read off the client as the body is built — one read
of the record gives that body its thinking and its effort together.

Image input is learned the same way (`api/client/images.rs`). Where a model's
metadata has no information about images, `supports_image_input` reads `true`: a model
sent an image it cannot read answers with a refusal that can be recovered from,
while a gate left closed on a capable model gives no signal. A request rejection on
a request whose
tool results contain image blocks is sent once more with each result's images
replaced by a one-line placeholder. If that succeeds, the client and its clones
withhold images from every later request, the agent loop closes the tool layer's
image gate ([tools.md](tools.md)) and appends `Payload::ImagesRefused` with the
provider's error, and a resumed session reads that entry back before its first
request. If it fails too, the images were not the cause and nothing is learned.
Neither the error's wording nor its exact status is read: both are as
vendor-specific as parameter spelling (OpenRouter answers an image sent to a
text-only model with a 404, `No endpoints found that support image input`; a
direct endpoint with a 400), and the retry diagnoses without them. The recovery stops once any request
carrying images has succeeded on the client — the model reads images, a later
rejection has another cause, and stripping images from history the provider has cached
would move the prefix. Before that point no request carrying an image has
succeeded, so withholding them moves nothing cached. What this does not catch is
an endpoint that answers 200 and drops the image unread.

### Earlier thinking the API refuses

Claude models with preserved thinking bind each signed thinking block to `system`,
`tools` and every message before it. When any of that has changed, Opus 5.6, Sonnet 5.6,
Fable 5.2 and Mythos 5.1 and 5.2 answer 400, and the 5.5 models and Fable 5.1 can
(platform.claude.com `/docs/en/build-with-claude/preserved-thinking/prefix-checks`). A
resume with a different `tools[]` changes it, as do a switch between Claude models and a
release that rewords projected text. A summary changes it too, and the projection leaves out
the thinking it invalidates ([log-and-projection.md](log-and-projection.md), *Thinking in
the turns a summary keeps*), so a refusal after one is the exception. Sending the same
request again meets the same 400.

`api/client/refused_thinking.rs` recovers on the direct Anthropic connection. A 400 whose
message contains `The block is bound to a different conversation`, the phrase Anthropic
documents as the one to match, is sent once more with
`thinking.block_binding.prefix_mismatch_behavior: "drop_block"` and the beta header
`thinking-binding-controls-2026-08-01`, over the same turns. The API then leaves out the
blocks that no longer match and answers the rest. The client and its clones send both
fields on every later request with adaptive thinking; until a refusal neither is sent, so
no other session's bytes differ. The setting beside thinking off is a 400, so a forced
choice goes without it and is not recovered. A gap: a request whose model metadata
declares no thinking support (`ThinkingSupport::UNKNOWN`, above) is not recovered either,
though a model with preserved thinking thinks by default when the `thinking` field is
omitted and can refuse. The recovery does not handle that case, and its 400 stays terminal.
The cost of the drop is the model's earlier reasoning, and a cache that is cold from the
first dropped block once.

The setting is kept unless the API rejects the resend as well: an outage or an interrupt
on the resend is no evidence against it. A resend refused in the same words is returned as
the error, marked for the image recovery as a thinking-off refusal is, so a request refused
only for its thinking is at most two sends. A resend rejected for another reason leaves
the setting unlearned and goes to the recovery that reason belongs to, whose own attempt can
meet the thinking refusal again: with images the endpoint also refuses, a request is four
sends. The recovery is innermost, below the image, thinking-off and
forced-choice ones, because each of their attempts can meet it. The Messages keepalive has
its own send path and the same recovery, so a ping that meets the
refusal first does not turn the keepalive off.

The loop appends `Payload::ThinkingRefused` with the provider's error after the next
main-loop request, whichever clone met the refusal, and a resumed session reads it back
before its first request (`agent/refused_thinking.rs`). The entry counts for the main model
the session ran when it was written: after a switch the new model is asked without the
setting, and a refusal from it is recorded again. A gateway may not pass the header
through, so on OpenRouter and custom Messages endpoints the 400 stays terminal.

### What the keepalive sends

The keepalive sends the turn's own thinking and effort: on Anthropic a ping whose
thinking differs from the turn's misses the message-level cache and writes a
fresh entry instead of refreshing the live one (probed 2026-10-08: a `disabled`
ping after an `adaptive` write created 23k tokens of cache, an `adaptive` ping
read them), while a differing effort does not split the cache. `max_tokens: 0`
takes thinking on and any effort on every Claude model probed. Toggling thinking
keeps the tools+system cache tier valid (see
[log-and-projection.md](log-and-projection.md)), and it's set once per
call-type and never flipped turn-to-turn, so it stays out of the cached
prefix's way. The wire encoding is pinned by
`project::tests::thinking_turn_matches_expected_wire_bytes`. Thinking blocks
are replayed whole, except in the turns a summary keeps on a Claude model
([log-and-projection.md](log-and-projection.md), *Thinking in the turns a summary
keeps*); the log holds them all verbatim.

### Effort: the level axis

`output_config: { effort }` is the second reasoning knob, orthogonal to
`thinking`: `thinking` is the **type** (whether and when the model thinks),
`effort` is the **level**. It is set at boot from `--effort` or
`[transport] effort` (the flag takes precedence), and there is no runtime mutation path:
changing a thinking parameter mid-session invalidates the message-tier cache on
Anthropic, as does changing the effort level on some models, and a replayed
thinking block's signature under a changed config is its own unanswered question.
The per-request overrides are the shared result triage's `low`, which is
measured against the cache it reads (below, and [triage.md](triage.md)), and the
thinking-off recovery's `low` (above), which applies only to a request that would
spell thinking off. Unset, the field is omitted entirely and the
provider's own default stands — which is why every session that sets nothing
sends the bytes it always did (`request_envelope_matches_expected_wire_bytes`
is unmoved; `with_effort_envelope_matches_expected_wire_bytes` pins the other
side, with `output_config` sitting between `thinking` and `temperature`).

**The level is a string end to end.** The flag and the config key
use the configured spelling verbatim, as does the wire — there is no local enum of levels.
The vocabulary is the model's own metadata: OpenRouter's model entry
(`GET /api/v1/model/{author}/{slug}`, singular) contains a `reasoning` block
with `supported_efforts` and `default_effort`, fetched alongside the endpoints
listing at boot and parsed into `ModelCapabilities::supported_efforts` /
`default_effort` (an absent block, absent field, or empty list all normalize to
no declared levels). A level declared by the metadata is validated against that
list and sent as spelled, not rejected by a local list that cannot include every such level.

**Boot validation, per source** (`ModelCapabilities::validates_efforts` →
`ModelCapabilities::check_effort`, called from boot). A level is checked only
against a list the source names and whose values are the request's own. For
OpenRouter, boot refuses a level outside an advertised list. The gateway can
accept a recognized level outside that list without reporting the effective level,
so a successful request does not confirm what ran. A model whose entry names no levels is not refused: 137 of 459
OpenRouter models name none, `openai/o4-mini` among them, and o4-mini honors effort
all the same (2,752 reasoning tokens at `low`, the 6,000-token cap at `high`,
2026-09-25). Anthropic's `capabilities.effort` names the levels a model takes in
`output_config.effort`'s own spellings, so a level outside them is refused at boot;
a model whose effort capability is unsupported (Haiku 4.5) declares the empty list
and refuses every level. A Codex catalog entry names Codex CLI's modes rather than
the request's values (above), so it is not checked, and a misspelled level is the
provider's own 400 on the first turn.

The boot line prints `effort: {level}` for a checked level, `effort: {level} ·
unchecked, the model's metadata does not bound it` for one sent without a check —
the case where a provider may drop it silently, which nothing else would show — and
`effort: unset · provider default {default}` when the metadata specifies a default,
which indicates what an unset knob will do without a probe.

**The one coupling between the axes**: the levels in `EFFORTS_REQUIRING_THINKING`
(`xhigh`, `max`) require thinking on, and the pairing with thinking off is a 400
from Anthropic — `between_tools` counts as off. A model whose metadata offers no
adaptive thinking, with off spelled explicitly, sends thinking off on every turn,
so that combination is refused at boot (`api::check_effort_thinking`, fed by
`ThinkingSupport::auto_turns_send_thinking_off`) rather than forwarded as a
provider error on the first turn. A level outside those two spellings has no
known coupling and passes through.

**Which envelopes carry it.** The effort is stored on the agent `Client`, so the main
turn, the idle triage and the keepalive (which sends the turn's envelope) carry it. A
shared result triage sends the agent's request with effort `low` instead, while its
cache evidence shows that costs no cache read, and the agent's effort once it shows
otherwise. On Anthropic the effort level keys the messages-tier cache on Opus 4.5–5,
Sonnet 4.6 and Sonnet 5 (an omitted effort reads the same as `high`) and not on Haiku,
Sonnet and Opus 5.5 or Fable 5.2 (probed 2026-11-20), and no metadata field names
which ([triage.md](triage.md)). A separate-model result triage never sends the agent's
effort. The spotter forces its
tool, sends thinking off, and runs on its own client, which is never given the
session's effort; on the Responses dialect, which has no spelling of off every model
accepts, that client asks for its own `low` ([permissions.md](permissions.md)).

On Responses the level is sent as `reasoning: {effort}` whatever the model's metadata
declares about reasoning: a level the caller set is the provider's to accept or refuse,
as an unvalidated level is elsewhere, and a custom endpoint's listing declares nothing
about reasoning at all.

**Foreign slugs, unverified.** OpenRouter's docs show `output_config.effort`
honored on the Messages skin for Anthropic models. Whether the skin *translates*
it to OpenRouter's normalized `reasoning.effort` for a foreign slug is
**unverified** — no live probe has been run. First use on a foreign model should
watch behavior and `usage.jsonl`. On Chat Completions, OpenRouter can accept a
recognized `reasoning.effort` value outside a model's advertised list. A
successful response does not establish what effort the upstream used, and
variation in reasoning tokens is not an effective-tier report.

---

## Every request ends on a user turn

Providers disagree about a request whose last message is the model's own turn, and the
harness never sends one. The turn loop requests only after a user-role tail (a submitted
turn, a tool result, a pinned notification); the keepalive lops trailing model turns
([The ping ends on a user turn](#the-ping-ends-on-a-user-turn)); and `POST /loop/continue`
declines at a finished turn ([control-api.md](control-api.md)).

What each dialect does with such a request, measured 2026-10-17 (non-streaming, one
arithmetic prompt, two samples per case; journal/2026-10-17-session-control-live-test.md):

- **A tail ending in prose** (a finished turn, re-prompted):
  - Anthropic (`claude-sonnet-5-5`, `claude-haiku-5-5`): 400, "This model does not support
    assistant message prefill."
  - OpenRouter's Messages skin, `anthropic/claude-haiku-4.5`: accepted as a prefill of the
    finished message; the response is empty.
  - Gemini behind OpenRouter's Completions route: 400, "Requests ending with a model turn
    are not supported."
  - OpenAI Responses (`gpt-5.6-terra`): an empty `final_answer` in three of four samples,
    the answer repeated in the fourth.
  - Meta Responses, DeepSeek and Z.ai: the answer repeated.
- **A tail of reasoning alone** (the turn's text removed):
  - Anthropic, direct and through OpenRouter: 400, "The final block in an assistant message
    cannot be `thinking`." The rule binds only the last message: a thinking-only assistant
    turn followed by a user turn is accepted.
  - Responses (OpenAI, Meta): the answer, with no new reasoning item.
  - Completions (DeepSeek, Z.ai, Gemini via OpenRouter): the answer, after reasoning again.
- **An assistant turn with no content:** accepted by every endpoint tested, and answered
  as if it were absent.

Re-prompting a finished turn produced an error, nothing, or a repeat on every endpoint.
The one portable shape for asking again is a request without the model-turn tail.

---

## HTTP/2 and HTTP/3

`Client` uses `trillium-client` with `trillium-rustls` for TLS over TCP and
`trillium-quinn` for QUIC. ALPN negotiates HTTP/2 on an origin's first connection.
An origin that advertises `alt-svc: h3` gets HTTP/3 on a later new connection, once
its pooled HTTP/2 connection has expired: Google's Gemini endpoint advertises it;
Anthropic, fronted by Cloudflare, does not. Which protocol a request uses therefore
depends on pool state, not on the caller.

The QUIC transport sends a PING after 10 s of silence (`QUIC_KEEP_ALIVE` in
`src/platform/http.rs`). quinn's default transport closes a connection after 30 s
with no packet received and sends no keep-alive, and a healthy server sends nothing
while it works on a response. Without the PING, an HTTP/3 request whose first
response byte took longer than 30 s failed with `connection lost` (its source chain
holds `timed out`), and the transport's four attempts made that about 121 s per
logged failure (journal/2026-11-25-gemini-direct-endpoint.md). A PING needs an ACK,
so a dead peer still times out at 30 s.

The TCP connections the client opens, a proxy's included, have TCP keepalive probing on at
`trillium::TcpKeepalive`'s default timing (`configured` in `src/platform/http.rs`). A
peer that stays reachable answers the probes however long a response takes, so a
slow first token is unaffected; a peer that vanished without closing — a laptop's
network change, a middlebox that dropped the flow — has its connection closed by the
operating system, and the request waiting on it fails rather than waiting
indefinitely. This is a socket option and unrelated to the cache keepalive below.

## One client per process (`src/platform/http.rs`)

Every outbound request over TCP uses the same `trillium_client::Client`:
the agent's turns and keepalive, the provider metadata and generation-cost GETs,
MCP over HTTP, the OAuth dance, web push, and the dev-proxy. The two Unix-socket
callers (the control client, the host's per-session proxy) build their own — a
connector is bound at construction, and a UDS connector dials one socket path.

`Client::new` allocates a fresh connection pool and spawns a background reaper;
only **clones** share a pool, which is `Arc`-backed. So a per-subsystem client
meant a separate TCP+TLS+ALPN handshake to an origin another subsystem already
had open. Against OpenRouter that was the visible case: the turn stream and the
cost lookups are the same host, and a cost pass runs thousands of GETs, which now
multiplex onto the HTTP/2 connection the stream already holds.

Two properties make one client sufficient. TLS is per-destination — `RustlsConfig`
handshakes only for a secure destination and delegates to plain TCP otherwise, so
`http://` callers share it. And handlers are per-clone: `with_handler` *replaces*
rather than stacks, so the shared client installs none and each caller adds its
own (retry in `api/client.rs` and upstream-status in `api/client/upstream_status.rs`, redirect-following in
`oauth.rs`). The clone keeps the pool; only the handler and the copy-on-write
default headers differ.

A pooled connection belongs to the reactor it was opened on. A process-wide client
is safe across per-test tokio runtimes only because the pool is keyed by origin and
each test binds a fresh ephemeral port; a test reusing a fixed port across runtimes
could be handed a connection whose reactor is gone.

## What every request carries, and what only some do

The `User-Agent` is a default header on the shared client — `efference/<version>
trillium-client/<version>`, this harness's product token first — so every host
receives the identity of the calling software. Nothing else is a default.

Everything that identifies *who* is asking is set per request by a caller that
knows the destination: the credential, the sticky-routing key, and the
attribution headers below. A default header would be sent with every clone to every host.

**OpenRouter app attribution** (`Provider::attribution`). OpenRouter attributes
usage by app rather than by `User-Agent`, keyed on `HTTP-Referer`; the other two
headers only decorate an app the referer already identified.

| header | value |
| --- | --- |
| `HTTP-Referer` | `https://efference.net` |
| `X-OpenRouter-Title` | `efference` |
| `X-OpenRouter-Categories` | `cli-agent,programming-app` |

Provider-scoped rather than global because `Referer` already means something else:
RFC 9110 defines it as the page that linked to the request, and hosts act on it —
origin checks, referer-gated access, analytics. Sending it to an MCP server or to
Anthropic would assert a referring page that does not exist. They ride the two
inference POSTs (`complete` and `keepalive`) and not the metadata GETs, which are
not billed usage. Being headers rather than body, they sit outside the cached
prefix.

The app is created public on the first attributed request. OpenRouter's
`X-OpenRouter-App-Visibility: hidden` applies only at creation and is ignored
afterward, so that choice was one-way and was made deliberately: attribution here
is a public record of a harness that already announces itself in its `User-Agent`.

### The Messages API version (`Provider::anthropic_version`)

Every Messages request carries `anthropic-version`, and its value depends on the provider,
not the dialect. The direct Anthropic connection is sent `2026-10-21`. OpenRouter's skin
and a custom Messages endpoint are sent `2023-06-01`: a version's contract is Anthropic's,
and a router or proxy that speaks the dialect has not been shown to follow the newer one.
The Models API reads (`Endpoint::probe`) are sent the same value as the provider's turns,
except OpenRouter's, which are sent none (**The listing route**, below). The value is a
per-provider constant, so two requests from one process never differ in it; a session
crosses from one version to the other only at the host restart that installs the change.

Of the three Messages changes in `2026-10-21`, one applies to a request efference sends. A
`document` block directly in an assistant message and a non-empty `citations` array on a
user `text` block are 400s from that version on, and the projection emits neither block
([log-and-projection.md](log-and-projection.md)). `temperature`, `top_p` and `top_k` are
removed: a request carrying any of them is a 400 on every model. efference sends only
`temperature`, and only for a session created before the launch control was retired,
whose header carries one. On the direct connection
(`Provider::refuses_sampling_parameters`) the client leaves it out of every Messages body
it builds — turns, their retries, triage and keepalive pings alike, so a ping's envelope
stays the turn's — and the model samples at its default. Resume keeps the value in the
header and does not rewrite it; a model whose metadata names accepted sampling
parameters without `temperature` refuses the resume in `resolve_capabilities`
(`src/host/boot/model.rs`). OpenRouter and custom Messages endpoints are sent the
recorded temperature as before. Anthropic's migration guide lists no change to the SSE events, error shapes or response
fields this client reads; an unknown event type is refused like any other
([Upstream SSE](#upstream-sse)).

A replayed thinking block is unaffected by the version: the provider's prefix check on
signed thinking compares only `system`, `tools` and `messages`, not headers or sampling
parameters. Whether the version or the dropped temperature is part of the prompt-cache key
is not documented, so a direct session's first request after the upgrade may write its
cache cold.

## Transient upstream failures

`Client` installs `trillium-client-retry`'s `RetryHandler` around every upstream
request. The handler retries the replay-safe Messages POSTs (their serialized
request body is an owned `String`) on 429, 500, 502, 503, and 504. Other 4xx
responses remain terminal, so malformed or oversized requests fail without
replaying them. It makes at most four total attempts and has **no** wall-clock
budget (`with_max_elapsed(None)`); an HTTP `Retry-After` is waited out in place up
to 30 seconds, and a longer one surfaces as the failed attempt for the loop's
schedule (below). There was a 30-second budget, and the handler enforces a
budget by clamping each retry's timeout to what remains of it — so after a 503,
the retry of a large uncached prompt on a model whose time to first byte is near
30 seconds was cut off at the clamp, and the attempt failed for the clamp rather
than for the upstream (an overloaded 503 arriving each time, followed by "Conn took longer than 28.4s"). The set is shared by both dialects and is a superset of what OpenAI's
error guide names as retryable (429 rate limits and `slow_down`, 500, 503
`server_is_overloaded`, each with `Retry-After` when present); the guide's
non-retryable 429s — exhausted credit, spend and usage limits — are the body
veto in `api/failure.rs` (below), and Codex CLI retries all 5xx the same way.
Both Responses profiles use the same handler: the bearer header, the account
header, the `originator` attribution, and the absence of `anthropic-version` are
pinned over a mock upstream in `src/inference/api/test/codex.rs`, as are a 400 open returning
its body once, a 503 open retried and queued, and the ceiling cutting a
Responses stream mid-text.

The retry handler covers failures while opening a response, before an SSE stream
has yielded any deltas. When it gives up, `Client::complete` returns an
`OpenError` with its class (`api/failure.rs`): no response at all (a refused
or timed-out connection) and a retryable status are **transient**, unless the
body identifies a terminal condition; any other status is a rejection of the request
itself and is **terminal**. A transient one joins the loop's schedule below,
exactly as an aborted stream does. A connection that has returned 200 and then dies
mid-stream is not resumed — it may already have published live deltas — but it
is not lost either: the partial assembles as a record-only completion
(finalized-or-marked, above), and the **agent loop retries the whole request**.
The loop makes up to `STREAM_ABORT_ATTEMPTS` (12) attempts per model call with a
doubling pause capped at 30s — about three and a half minutes of waiting in all;
each aborted attempt's partial is appended to the log first, and its usage
(all-zero for an unfinalized stream; the real billed counts for one that
finalized unparseable) is recorded to `usage.jsonl` under its own
`aborted_attempt` origin (docs/log-and-projection.md) rather than `turn` — it
is never evidence about the cache prefix, and tagging it separately is what
keeps `session::metrics` and `efference dev cache` from reading it as a main-loop
request. The budget is sized
to **wait the failure out**, because a mid-stream abort is an ephemeral upstream
condition and the alternative on exhaustion is worse than waiting: idling on a
stall needs an operator to continue it, and an autonomous run has none. The cap
is what lets the count be large without the tail becoming a hang — uncapped
doubling over twelve attempts would sleep for over an hour. Because a marked entry projects to nothing, every retry re-sends
byte-identical messages and reuses the still-warm cached prefix. On exhaustion
the loop returns to idle, leaving the failure in two places: the record-only log
entries (durable) and the `stall` state topic (below), which carries the attempt
count and the upstream's own words.

**Continue is "retry now".** `POST /loop/continue` — the TUI's `⏎` and the web
client's send, each on an empty composer — retries whatever is waiting on the
upstream, as often as the operator repeats it. After a stall it re-enters the
trajectory with nothing appended, which re-sends the failed request. While a
backoff pause is running (or a triage is held, below) it ends the wait, so the
next attempt fires at once; the daemon accepts it then even though the loop is
not idle. The signal lives on the retry cell (`UpstreamRetryCell::hurry`), beside
the retry state both loops already publish, because the triage's wait runs
where only the client is in reach. The same cell marks the pause itself
(`UpstreamRetryCell::delay`), which the loop phase reads as `delayed` until the
retry's `next_attempt_at` (docs/control-api.md); a detached title ask's retries
use the unmarked wait, since they do not hold the loop. Both clients add the gesture to what they show —
`↻ … · ⏎ retries now` during a pause, `⚠ … · ⏎ to retry` on a stall — so the
daemon's own `message` names what happened and not which key recovers it.

**Who is told what.** The model is never told about an upstream failure. If the
harness is in a position to describe the failure to it, the harness has already
recovered from it — and the description is not neutral: a serde parse error
delivered to the inbox is something the model then reasons about mid-task. So the audiences are the **log** (a record-only entry per
failed attempt, for audit), the **host's log output** (`warn` — live operator
text, visible at the default level), and the **operator's
state topics** (`upstream_retry` while a retry is in flight, `stall` once a
budget is spent). Nothing on these paths posts to the inbox.

That idle is **legible as a stall**, not only as an idle. The daemon stays up on
this path deliberately — the socket is alive and one turn recovers the session —
but the return to idle otherwise looks exactly like a finished run to a client:
the idle loop phase and no gate. So the loop sets the **`stall` state topic**
(control-api.md): the reason, the attempts spent, the instant it gave up, a lead
line naming what happened, and the upstream's words as `detail`. It is
cleared when the work resumes — the top of the next trajectory, or a held triage
retrying — rather than on a successful completion, so it reports the condition
now. A stall is a decision point for `?wait=settled`. The topic is addressed to whatever
is supervising the daemon from outside, which is the rung that can actually send
the recovering turn — an inbox copy would be addressed to the model, which is
neither told about upstream failures nor able to act on one. Without the topic, an earlier inbox notice is the only signal, and a triage
can dismiss it — leaving a clean idle. Both clients render the
topic where turn state already shows — the
TUI's status bar, the web composer's turn-state readout.

**Not every in-stream failure is worth the schedule.** Both dialects can open a
stream with a 200 and then deliver the failure inside it — Messages as an `error`
event, Responses as an `error` event or a `response.failed` — and the provider
names it with a type and a code. `api/failure.rs` reads that name: quota and plan
exhaustion (`insufficient_quota`, `usage_limit_reached`, `billing_error`),
rejected requests (`invalid_request_error`, `context_length_exceeded`),
credentials and permissions, and policy refusals are **terminal**; overload, rate
limits, server errors, and every name the table has not met are **transient**.
A terminal name in either field takes precedence over a transient one in the other: z.ai's
no-balance 429 has `type: rate_limit_error` beside `code: "1113"`, and is
terminal by its code. The class is stored on the `Completion` beside `upstream_failure`. A terminal failure
takes the record-only append like any abort and then stalls at once with
`StallReason::UpstreamRefused`, carrying the provider's words — the platform quota
error that once ran all twelve attempts is answered once. The same table gates
the transport's own HTTP retry: a retryable status whose body identifies a terminal
condition (the Codex backend's 429 with `usage_limit_reached` and a reset time)
is not retried, since the status handler stashes the body before the retry
handler decides. An unknown name defaults to transient deliberately, so a code
this table has not met keeps the bounded retry rather than stalling a session on
it; the name stays visible in the record-only entry and the stall detail.

The **triage** takes the same treatment on the same budget: an aborted triage
stream or a transiently failed triage request is retried up to
`STREAM_ABORT_ATTEMPTS` times on the same capped schedule, re-sending
byte-identical messages over the warm prefix (its tail is throwaway, so nothing
has to be committed to arrange the replay). On exhaustion — or a terminal
failure, above — triage does not give the agent anything: it **holds** the
batch's results, unappended, and stalls with `StallReason::TriageUnavailable`
while the loop keeps running, until a continue retries it or an interrupt ends
the turn ([triage.md](triage.md)). Withholding the
results as a hard error instead is expensive in a way the turn path is not: an agent
without its results re-issues a call whose side effects already stand. In a controlled run a withheld conformance `PASS` was re-earned by
re-running the suite against a still-live server whose counters the invisible
first run had moved, turning the pass into a spurious failure; in another the
agent read the error as its own tool failing and said so. The asides that use the
same triage machinery — the idle triage and the title — keep a short budget (three
attempts, one fork) instead, because each has a harmless fallback and the loop is
blocked on it meanwhile.

### The duration ceiling

Everything above bounds *failures*. A stream that stays open and keeps trickling
— or stops trickling without closing — is bounded by none of it: the retry
handler covers only the attempt to *open* a response, and a
response that is open has no other clock on it. Left alone, such a stream blocks
its turn indefinitely and shows nowhere, since nothing aborts and `upstream_retry`
only reports a retry already in flight.

So the read loop in `Client::complete` carries an absolute deadline
(`tokio::time::timeout_at` on each `events.next()`). Exceeding it stops the read
and marks the stream through the same `Assembler::fail` a mid-stream death takes:
the partial is kept as a record-only entry, the reason is stored on the completion's
`upstream_failure`, and what happens next depends on the caller's abort-retry budget
— which means it is retried on the schedule above, publishes `upstream_retry`
while it waits, and lands on `stall` if the budget runs out. It is never a silent
kill. Because `complete` is the one read loop, **both** stream surfaces are
bounded by it: a turn and a triage alike.

The operator does not have to wait for it: `POST /loop/interrupt` (the TUI's
second `Esc`) ends a read in flight the same way, marked `Aborted` rather than
retryable, and the loop returns to idle ([control-channel.md](control-channel.md)).
An unattended hang still waits on the ceiling. Two shorter clocks are possible
and bound different hangs (backlog/inbox/hung-stream-abort.md): a transport-level idle
timeout catches a dead socket, but OpenRouter's `: OPENROUTER PROCESSING`
comment keepalives reset it — the decoder consumes them without yielding an
event — so a live edge in front of a dead upstream is bounded only by a clock on
*events*, which is safe on Messages (thinking streams as deltas) and not on
Responses (Codex may send nothing while reasoning). Neither is implemented.

The value is operator-set — `[transport] stream-ceiling`, in seconds, alongside
`[bash]`'s knobs (`config::TransportLimits`) — because the right one is
workload-dependent: a long think and a hung gateway look identical from outside
until one of them ends. The default is **one hour**. The widest model call in
this repo's corpus (2026-08-28, 2281 assistant entries) took 363 seconds and the
99.9th percentile 253, so an hour is about ten times the longest wait anyone here
has actually sat through. It is set that far out on purpose: hours-scale thinking
is a direction models are moving, a ceiling that fires on a merely *slow* stream
discards real work, and one that fires late only delays the diagnosis of a hang.
The counterpart to a generous value is that a genuinely hung endpoint costs the
ceiling once per abort-retry attempt before the trajectory stalls — which is the
other reason the number belongs to whoever knows the workload.

This is never observed directly; the empty-finalized-turn cases are *consistent
with* a gateway timing out in front of a slow upstream, and the ceiling closes the
adjacent hole rather than a measured one.

A stream that **finalizes with nothing** — proper termination, zero content
blocks, zero usage — is the complement of one that dies before finalizing, and is
marked the same way. It does carry a generation id: a `message_start` frame
arrives and sets it, so the shape on the wire is that frame followed directly by
the terminator. A gateway in front of a slow upstream can
answer this way instead of erroring; committed as-is it reads as the model
choosing silence, so the loop has nothing to dispatch and goes idle with the task
unfinished. Because the mark *is* the record-only/retryable signal, marking it in
the assembler is what makes both surfaces handle it: the turn loop and the fork
triage each retry on the budget they already have. Zero output tokens is required
as corroboration, so a turn billed for the thinking behind an empty answer is not
mistaken for this and retried into exhaustion. Observed 2026-08-22 and again
2026-08-28, the second time ending a controlled run mid-task, and three more
times in a controlled run later that day — those three all recovered on the next
attempt.

### What an empty stream leaves behind

The generation ids these carry 404 permanently at OpenRouter, on both
`GET /generation` and `GET /generation/content` (the latter is what would carry
`previous_errors[]` with each upstream attempt's provider and raw body). Nothing
is retrievable after the fact, so the log is the only place an answer can come
from, and this one path keeps evidence with the mark. The mark itself is
`UpstreamFailureRecord` (`src/record/log/upstream.rs`): a `why` and, on this path only,
`StreamDiagnostics` —

- **status and response headers**, restricted to a named allowlist
  (`CAPTURED_HEADERS`): `x-generation-id` above all, the id every after-the-fact
  query is keyed by, plus `content-type`, `date`, `server`, `cf-ray`,
  request-id spellings, and OpenRouter's cache-status. A response header can
  carry account-scoped values, so what may reach the log is a named set rather
  than whatever the edge attached, and the values still pass the `[env]` masker
  at append like every other stored string ([env.md](env.md)).
- **the `message_start` body as received**, kept whole rather than reduced to
  the fields the assembler models. OpenRouter's Messages skin includes a
  top-level `provider` in the `message` object naming the serving leg
  (verified live 2026-08-28: `"provider":"Google"`), so the captured body
  identifies the leg directly; keeping it whole means any other unmodeled
  field survives too.
- **the frames**, re-rendered from the decoded events in arrival order. Not the
  socket's bytes — the SSE decoder hands over decoded events, so comments and
  line folding are already gone by then.

Frames buffer for every stream (the emptiness verdict is only available at
`finish`) up to `FRAME_CAPTURE_CAP`, 8 KiB, past which the head is kept and
`frames_truncated` says so. An empty stream is a few hundred bytes by definition,
so the cap guards the invariant rather than bounding this path's capture.

The capture reads the executed conn in `Client::complete`, not
`UpstreamStatusHandler::after_response`: an empty stream is a 200, the handler
takes its success early-return, and at that point the stream
has not yet been found empty. Delivery does use the existing flow — the marked completion is
appended by the retry loop as the record-only entry it already was.

A record with no diagnostics serializes as a bare string, which is what every log
before this wrote, and either spelling deserializes — so old entries still parse
and the ordinary failure paths write unchanged bytes. None of this is sent on the
wire: an entry `excluded` for its upstream's failure projects to nothing
([log-and-projection.md](log-and-projection.md)), so the shape cannot move the
cached prefix.

An exhausted *open* failure (the retry handler gave up) is recorded before it is
judged: the loop appends an empty record-only assistant entry containing the error
body — Anthropic's 4xx bodies identify exactly what was malformed, and the log is
durable where the host's terminal output is not. A transient one then takes the schedule like an
aborted stream. A terminal one fails the current trajectory rather than the
daemon: it sets `stall` with `reason: "request_failed"` carrying that body as
`detail`, and returns to idle. The model is told nothing either way, and the
projection is unchanged. A keepalive failure appends no
such entry; what it leaves in the log is telemetry, its request stages and the stop a
permanent rejection ends in (below).

Every non-2xx response updates one shared diagnostic: its numeric status, the
latest error body, and how many consecutive responses carried that status.
`RetryHandler` is outermost and the observer is inside it, so reverse response
handling records each failed attempt before the retry handler queues its follow-up.
The daemon exposes this optional value as `upstream_failure` on `GET /state`.
The TUI shows HTTP status and count; the web client extracts the provider's
explanation for a single notice outside the transcript.

The diagnostic is **cleared by the next HTTP 2xx**: accepting a new response is
the recovery boundary, not finishing its generation. A subsequent stream failure
sets it again with `status: null` and the stream's explanation. Connection failures
and rejected successful responses also set a status-less diagnostic. Deliberate
operator interruption does not set it. Each failure replaces `detail`; the state
is ephemeral, while durable assistant failure records retain the audit trail.

### The retry in flight

While either loop is waiting out a failed attempt, that wait is its own
level-triggered state topic, `upstream_retry` on `GET /state`
(docs/control-api.md). It names the **surface** (`turn` or `triage`), the attempt
that just failed, the budget being used, the absolute instant the next
attempt fires, a lead line — *attempt 2 of 12 failed upstream, retrying* — and the
upstream's own error text as `detail`. Both retry loops publish it (`agent.rs`
for a turn, `triage/request.rs` for a triage, on the agent's cell even when
triage runs on its own model) through one shared constructor, so the surfaces
differ only in the name they carry; the distinction is kept because a triage wait
sits between tool results, where an operator would otherwise read it as the model
generating.
It is set when an abort begins a pause, replaced per attempt, and cleared by the
attempt that finalizes or by exhaustion — nothing is being retried once the
budget is spent, so the topic does not double as a gravestone; `stall` is the
topic that outlives the failure. Without it, a generation on its third
attempt is indistinguishable from one that is taking a while, and an operator
watching a live autonomous run cannot tell "the provider is flaky and the
harness is absorbing it" from "the model is thinking hard" — which call for
different responses. The retry cell has its own change signal rather than
relying on the daemon's wake-on-append fallback: a pause has no append to trigger
that fallback and lasts up to thirty seconds, so a late topic would be wrong for the entire
time the state is true. Rendering it is the clients' half; the API provides it
either way.

### A transient failure's record is not transient

Each **failed HTTP attempt** is recorded durably, bearing its status and body, as
a record-only assistant entry that projects to nothing — the same class as an
aborted attempt's partial. That covers the attempts the retry handler absorbs: a
429 that recovers on the next try leaves nothing behind but a status and a count,
so the chip cannot be inspected for what actually went wrong. The
handler sits below the loop and cannot append, so the body crosses that boundary
through an in-memory queue beside the failure cell: the observer reads the
non-2xx body once, stashes it on the conn for whoever asks next (the SSE open
error, the keepalive), and queues a copy; the agent loop drains the queue into
log appends after each model call. The queue is bounded and drops its oldest
entries, so an outage against a daemon that is not draining cannot grow the
process without bound — the durable record is the log, not the queue.

An attempt that got **no response** (a connection refused, dropped, or timed out) has no
status and no body, so it does not pass through the queue. The observer records it as an
`attempt_unanswered` request stage ([log-and-projection.md](log-and-projection.md)) with
the error's text and its source chain, before the retry handler takes the error off the
conn. The chain is rendered (`failure::with_sources`) because quinn's `connection lost`
has `timed out` only as its source; the error a request or a keepalive ping ends with is
rendered the same way. A decision model's request has a retry handler of its own, and the
attempts it absorbs are not recorded.


### A credential that is rejected under a running host

A rejected credential is worth one re-read of its source, whatever the reason: an
access token past its `exp`, a key the operator revoked, a grant the issuer
invalidated. `api::failure::rejects_credential` decides, for a 401 or 403, from the
body: the provider named an expiry (`FailureClass::CredentialExpired` — the Codex
backend's `token_expired`), named one of the terminal names about the credential
itself (`invalid_api_key`, `authentication_error`, `permission_error`), or named
nothing in the table (an unrecognized code, a gateway's HTML page). A name for
something else — a quota, a spend limit, a missing model — is not a refusal of the
credential and reads nothing. A connection with no `auth` line sends no credential
and has nothing to re-read.

The value itself is what makes the remedy reachable. An `Endpoint` is built once
per host connection and cloned per session and role, so a credential copied in
as a string would be fixed for the host's life: a token expiring mid-run strands
every session, and even a session created afterwards is born with the dead copy.
`AuthValue` (`api/auth_value.rs`) holds it in one cell that every clone reads
through, so replacing it at the connection repairs the sessions already running.

On such a rejection `Client::complete` re-reads the credential from its source
and retries the attempt — the same shape as the window backstop above, and once
per call, since a source that yields a working token yields it the first time. A
source that still holds the dead value requires that one read, and the stall contains
the provider's words. Re-authorizing with `efference connection <name> login` or in
`efference setup`, which write the same stored item, is therefore picked up by a running
host on the next rejected call.
The caller passes the value *it* sent, so several sessions failing on one token
cost one read: whoever arrives second finds the value already past what it sent
and retries on it without re-reading.

Not every kind has a source to re-read, and this is where the auth kinds differ
(`inference.rs`):

| kind | on rejection |
| --- | --- |
| `codex-cache` | re-reads `auth.json`; the operator runs `codex login` in another terminal and the next attempt carries the new token |
| `keychain` | re-reads the store item, which an operator can rewrite from outside the process |
| `oauth` | re-reads the stored grant, and refreshes it against the issuer when the stored access token is the one rejected or its `exp` is near — the only kind whose re-read leaves the machine |
| `env` | nothing to re-read — the value comes from the environment captured when the host started, which no outside change reaches, so a re-read returns the same bytes forever |

An outcome that leaves the same value on the wire (`Unchanged`, `NoSource`, a
failed read) joins the upstream error rather than retrying, so the stall shows
what was tried. An `oauth` re-read whose refresh the issuer refuses leaves the
connection needing login (below), and the call fails with that. A replacement is masked before it becomes reachable, in every
session that was protected from the value it replaces (docs/secrets.md), and
as the bare secret, without its provider's auth prefix (`Bearer `), the form the
first absorb takes; the cell is built with its `Provider` for that. The
maskers are held weakly, since a session's masker dies with the session while the
cell lives as long as the host.

The account a credential is for — the Codex backend's `ChatGPT-Account-ID`
(`Provider::account_header`) — is held in the cell beside the value, and a re-read
yields both: a refresh reads it from the new access token, and a `codex-cache`
re-read from the file. Every request reads the two together (`AuthHeaders`), so a
new login as another ChatGPT account sends its own account with its own token.

**Renewing ahead of expiry.** A source that states when its value expires gives
the cell a renewal deadline, and every request reads the value through
`AuthValue::current`, which re-reads first once the deadline has passed. Only
`oauth` states one today: the access token is a JWT carrying `exp`, and the
deadline is an hour before it. Renewal therefore covers every request path — a
turn, a listing probe (`efference dev models`), a decisions call — where the
rejection-driven re-read above is wired only into the turn's retry loop. A
renewal that fails for a reason that may pass keeps the old value, which may still
be accepted until its real `exp`, and moves the deadline five minutes out so a
failing issuer is not asked on every request. A run of such failures logs a WARN
at its start, DEBUG for each repeat, and an INFO when a renewal succeeds again.

A host also renews while idle: `Host::keep_logins_renewed` runs
`AuthValue::keep_renewed` under the host's `Swansong` for each connection whose
credential comes from a login, which renews at once if the stored grant is
already due — so a bad refresh token is reported at launch rather than at the
first turn — and then waits for the next deadline in bounded steps, since a
monotonic timer does not advance while the machine sleeps. The `oauth` re-read
loads the stored grant before refreshing, so a grant that `efference setup` or
another process stored meanwhile is picked up rather than refreshed again.

**A connection that needs login.** A refresh is *refused* when the token endpoint
answers 401; or its error code — the `error` string, or the `code` of an `error`
object — is `refresh_token_expired`, `refresh_token_reused` or
`refresh_token_invalidated`; or it answers 400 with `invalid_grant`. Codes compare
without regard to case. This is Codex CLI's rule (`chatgpt::refresh`,
`oauth::token::Rejected`). Everything else is *temporary*: a 429, a 5xx, any other
400, no answer, a body that does not parse.

A refused refresh — at idle renewal, at a request's renewal, at a rejection's
re-read, or at the renewal a host runs at start — puts the connection in the
**needs-login** state, which the cell holds with the issuer's words and the refused
refresh token (`auth_value/login.rs`). While it holds, `AuthValue::current` returns
`NeedsLogin` without any I/O, so nothing is sent on the connection: not a turn, a
listing, a decisions call, or a keepalive beat, and never the refused refresh token
again. A request inside a trajectory waits for the login (below); every other caller
meets it as an ordinary failure, sent nowhere:

- idle triage and the title fall back as on any failure;
- a model listing records the error on its catalog slot, and the stored copy is
  served as `failed`;
- the keepalive skips the beat and stays on (a 401 or 403 no longer turns it off,
  since the credential can be replaced under a running host);
- creating a session whose roles use the connection is refused with
  `409 needs_login` ([control-api.md](control-api.md));
- a session resumed at host start fails to resolve its roles with the reason and
  stays dormant with its `resume_failure`, and is resumed again once the connection's
  state clears ([resumption.md](resumption.md)).

An `oauth` connection with no grant stored loads in the state ("no ChatGPT login
stored") rather than failing, so a host starts; a stored record that does not parse
still refuses the start, since a corrupt record is not a login problem.

While the connection needs login, its renewal task reads the stored grant once a
minute, from the store alone. A grant whose refresh token differs from the refused
one is adopted — refreshed first if it is due — and that clears the state, so a
login stored by `efference setup` or by another host repairs a running host within
a minute; a login made through the host is adopted at once. The state is a watch on the cell (`AuthValue::watch_login`): the host
touches every hosted session when it enters or clears, and each session publishes
the connections its roles use that need login as its `needs_login` topic;
`GET /inference` reads it per row. Entering the state logs one WARN naming the
connection, the issuer's words and the remedy (`efference connection <name> login`); leaving it logs
one INFO; nothing is logged per request.

**Logging in through the host.** A running host logs an `oauth` connection in with
OpenAI's **device-code** flow (`chatgpt/device.rs`), which any client can start and
which works with no browser on the host's machine and no port bound. It is OpenAI's own
flow, not RFC 8628, read from Codex CLI's login source, and presents the same client id and
issuer as the browser flow `efference setup` runs.

1. `POST {issuer}/api/accounts/deviceauth/usercode` with `{"client_id"}` returns
   `device_auth_id`, `user_code`, `interval` (seconds, as a string) and `expires_at`.
   The code lasts until `expires_at` when that is a time still ahead and 15 minutes
   otherwise; polling is at `interval`, at least one second, and five seconds when none is
   stated. A `404` means OpenAI is not offering device login.
2. The person opens `{issuer}/codex/device` and enters the code.
3. `POST {issuer}/api/accounts/deviceauth/token` with `{"device_auth_id", "user_code"}`
   is polled each interval: `403` and `404` are "not yet", a 2xx returns
   `authorization_code` and the PKCE `code_verifier`, and any other status, or a failed
   request, ends the login with that status.
4. The code is exchanged at `{issuer}/oauth/token`, form-encoded as the browser flow's
   is, with `redirect_uri = {issuer}/deviceauth/callback`, and the account and plan are
   read off the access token.

The state lives on the `Host`, per connection, in its slot of `HostLogins`
(`session/needs_login.rs`); the polling task runs under the host's `Swansong`
(`host/logins.rs`). One login is pending per connection, so a second start answers with
the pending code and asks the issuer for nothing. A start is allowed whether or not the
connection needs login, which is how someone changes account. The pending code and the
last attempt's failure (`expired`, `cancelled`, a poll status, or a failed exchange) are
published on the `GET /inference` row and on the connection's entry in each session's
`needs_login` topic ([control-api.md](control-api.md)); a new attempt clears the failure.

When the code is entered, the task takes the connection's reload lock, so no renewal that
began earlier stores an older grant over the new one, and then saves the grant under
`oauth:<connection>` ([secrets.md](secrets.md)), puts the value and its account in the
cell (masked before it is readable, as any replacement is), and clears the needs-login
state, which releases the waiting sessions and moves the renewal deadline. It logs one
INFO naming the connection and plan. A cancel (`DELETE`) aborts the task; once the code has
been exchanged and the grant is being stored nothing can cancel it. `efference connection
<name> login` is the command that drives this ([operating.md](operating.md)).

**A trajectory waits for the login.** When a request inside a trajectory — the turn's
request, a result triage, either spotter's verdict — fails because its connection needs
login, the loop waits for the login and sends the request again once the state clears;
nobody has to continue the session (`Session::await_login`,
`src/session/needs_login.rs`). The check is at the request site, so a request whose
connection enters the state mid-step, at a refused renewal or a refused re-read, waits
the same way. The loop waits on the cell the request was sent with, whose watch wakes
it when the state clears.

- While it waits the loop is `blocked` with reason `needs_login`, a decision point; the
  session's `needs_login` topic lists the connection and the status reads "waiting for
  login on `<connection>`" ([control-api.md](control-api.md)). Nothing is sent, and
  the wait is not a stall.
- The loop records the turn's attempt that failed on the state as a record-only entry,
  as for any failed request, and sends the same bytes after the wait; no attempt of the
  retry schedule is used up by it.
- A result triage keeps its results held as a triage without a verdict does
  ([triage.md](triage.md)), with a `held:` breadcrumb on its `Triage`, and runs again
  from the top after the wait instead of waiting for a continue.
- A spotter's verdict that failed closed because its connection needs login is
  discarded rather than sent to the human gate; the rung is asked again after the wait.
- An interrupt ends the wait: the loop goes idle, a spotter's call is not run, and the
  next message waits again. A continue while waiting reads the state again and stays
  blocked while the connection still needs login.

A rejection of the credential by the Codex backend (the 401/403 path above) reads
the source with the rejected value (`ReloadCause::Rejected`): when the stored access
token is the one rejected, the `oauth` re-read refreshes it whatever its `exp`, so
an access token OpenAI revoked early is found to be a dead login rather than
stalling the turn on an unchanged value. A refreshed token is retried; a refused
refresh needs login; a temporary failure stalls as before.

---


## The Responses dialect

A provider speaks one of three turn dialects (`log::WireDialect`, with its behavior in `src/inference/api/provider/dialect.rs`), fixed by the
declared provider: Anthropic and OpenRouter speak **Messages** (everything above);
OpenAI speaks **Responses** (`POST /v1/responses`); a described connection may also
speak **Chat Completions** (below). There is no independent knob —
one session projects and assembles in exactly one dialect, and `Client::complete`
dispatches on it after encoding the shared semantic turns
([log-and-projection.md](log-and-projection.md)).

No dialect is the harness's native vocabulary. Where the harness reads something
every dialect reports, it reads it in a type of its own that is exhaustive across
them, and each assembler maps its provider's words onto that type. The provider's
own word is kept beside the mapping for the record. **Finish reasons** are one such
type (`api::Finish`, `api/finish.rs`). `FinishReason` names what the
harness does about an ending: `Finished`, `ToolCalls`, `OutputCap`, `ContextWindow`,
`StopSequence`, `Refused`, `Filtered`, `Paused`, `Other`. Each dialect has one
mapping table. A request's `Ended` stage entry records the provider's word
(`end_turn`, `tool_calls`, `incomplete:max_output_tokens`), and the loop reads only
the neutral reason (`Completion::hit_output_cap`).

**Token counts** are another: `api::Usage` has `input`, `output`, `cache_write` and
`cache_read`, and `input` excludes the tokens in the two cache counts. Each assembler has a wire
struct of its own for the provider's `usage` object. `Usage` is published in
`GET /state` under the names `input_tokens`, `output_tokens`,
`cache_creation_input_tokens` and `cache_read_input_tokens`
([control-api.md](control-api.md)).

A tool choice and a tool have neutral types too, and each encoder writes its own spelling
of them. `api::ToolChoice` is `Auto` or `Forced(name)`. `api::ToolDefinition`
(`api/tool_definition.rs`) is a name, an optional description and an input schema. It
does not implement `Serialize`, so a request body cannot contain one by accident.
`ToolDefinition::recorded` is the shape of an entry in the log's `tools[]` record
([resumption.md](resumption.md)); it has the bytes of a Messages entry. The output
reservation counts the definitions in the Messages spelling for every dialect: the count
determines the cap a request sends, so counting them in another spelling would change it.

The recorded log has its dialect in every assistant entry
(`AssistantOutput::dialect`), and each encoder skips the other dialect's assistant
turns rather than failing. That skip is harmless while a live session is pinned to one
provider and silent loss when a recorded session is rendered or continued under the
other: the model would see a history with its own replies missing. So
`project::check_dialect` runs before either encoder — in `Client::complete` and in
`efference dev wire` — and refuses a turn list whose assistant turns were recorded in a
different dialect, or in both. A session's main provider and model are fixed at
creation and recorded in its boot Preamble; an offline reader checks that recorded
provider against the assistant turns before rendering. A list with no assistant turn
belongs to no dialect and encodes on either. A same-dialect provider or model
selected for a replay is a separate rendering choice, not a live session change.

**Request** (`api/responses.rs`, `ResponsesRequest`; field order pinned by
`responses_envelope_matches_expected_wire_bytes`). `input[]` is the encoded turn
list: the preamble as a leading developer message (a breakpoint-eligible carrier,
which top-level `instructions` is not), user prose as `input_text` parts, each tool
result as a `function_call_output` keyed by `call_id` (bare string, or parts when
images are included as `data:` URLs), and every logged Responses assistant item
replayed as returned — `reasoning` with its `encrypted_content`, `message` with its
`phase`, `function_call` with its exact `arguments` string (the one exception is a
masked secret, [env.md](env.md): the logged string is then a re-serialization
without it, and that is what replays). `store: false` (the log
is the only history; encrypted reasoning arrives by default in stateless mode),
`truncation: disabled` (a history change is the harness's decision),
`parallel_tool_calls: true` under `auto` and `false` under a forced choice ([README.md](README.md)), `tools[]` as `function` entries
with `strict: false` (the schema is `parameters`, and a tool with no description has a
`null` one), `tool_choice` as `auto` or `{type: function, name}`,
`max_output_tokens` from the same reservation as `max_tokens`, `reasoning` when the
model reports reasoning and thinking is on (`{effort, summary: auto}`) or when the
client has an effort (`{effort}` alone otherwise), `prompt_cache_key` carrying the
sticky session id, and `prompt_cache_options: {mode: explicit}` plus the encoded
`prompt_cache_breakpoint` marker when the model's cache policy is explicit. No
`anthropic-version` header rides this dialect; auth is `authorization: Bearer`.

**Stream** (`api/responses/assembler.rs`). Events are typed by the `type` field
of each body. Deltas feed the live view with the `output_index` as the block
index: `output_text.delta` → prose, `reasoning_summary_text.delta` /
`reasoning_text.delta` → thinking, `output_item.added` for a `function_call` →
tool start (its `call_id`, the join key), `function_call_arguments.delta` → tool
input. The committed turn is the terminal event's `response.output`
(`response.completed` / `response.incomplete`), which contains every item whole —
an `output_item.added` reasoning item's `encrypted_content` may be partial, the
terminal copy is complete. `output_item.done` items are held in case a terminal
event never arrives. Every other event type is ignored under one rule: no
semantic output depends on an intermediate event, because the terminal `output`
contains all of it. `error` ends assembly; a stream with no terminal event is a
record-only partial, exactly as a Messages stream with no `message_stop`.

Items are lifted into the log's `ResponsesOutputItem` vocabulary
(`api/responses/wire.rs`): `reasoning`, `message` (assistant role only),
`function_call`; anything else is kept whole as `Unsupported`, and a turn holding
one is record-only — never dispatched, never replayed. Unparseable
`function_call.arguments` are kept as the string and make the turn record-only
too. The finish maps through `Finish::responses`: `completed` → `ToolCalls` when
a call is present, else `Finished`; `incomplete` at `max_output_tokens` →
`OutputCap` (a call cut there stays undispatched); `incomplete` at
`content_filter` → `Filtered`; anything else → `Other`, with the raw word kept.

**Usage.** Responses `input_tokens` is the whole prompt, cached and written tokens
included; the harness's `Usage` splits input three ways so every consumer's sum is
the prompt total. The assembler restates it: `input = input_tokens − cached_tokens −
cache_write_tokens`, `cache_read = cached_tokens`, `cache_write = cache_write_tokens`.
`Usage::prompt_tokens` is the
one sum consumers read for the whole prompt — the reservation anchor and the
`usage.context.used` view both go through it. Responses' separate
`output_tokens_details.reasoning_tokens` is not carried: it is already inside
`output_tokens`, and no consumer states a meaning for the split that would not
be misread as visible thinking.

**Two request profiles** (`api::ResponsesProfile`). The platform endpoint
(`openai`) takes the full documented parameter set above. The Codex backend
(`openai-codex`, `chatgpt.com/backend-api/codex/responses`) is undocumented and
billed to a ChatGPT/Codex subscription, so that arm sends exactly what Codex CLI
sends: the preamble as top-level `instructions` rather than a developer message,
`include: ["reasoning.encrypted_content"]`, the sticky key on `session-id`, and no
`max_output_tokens`, `truncation`, `temperature`, or `prompt_cache_options`, and no
`prompt_cache_breakpoint` markers. On 2026-09-10 the backend rejected each of those
with a 400 `Unsupported parameter`, on gpt-6-astra and gpt-5.6-luna alike, so this is
the backend's surface rather than one model's. `max_output_tokens` has since been
accepted and enforced, with a minimum of 16 (probed 2026-10-02 on gpt-6.1-sol,
gpt-6-luna, gpt-5.6-luna and gpt-5.6-terra); the arm still omits it. The arm's
capability profile reports implicit caching. Explicit mode is unreachable here,
and would be worse than unreachable if half-applied: `mode: explicit` with no
breakpoints disables caching outright. "What Codex CLI sends, and nothing it does
not" cuts both ways — the arm shipped for three days without `session-id`, which
Codex CLI does send, and paid for it in cache misses. Auth is a ChatGPT OAuth access
token sent as `authorization: Bearer`, plus the account it names in
`ChatGPT-Account-ID` and an `originator: efference` header. It comes from one of
two auth kinds:

- `codex-cache` reads the token Codex CLI keeps in `~/.codex/auth.json`
  (`$CODEX_HOME` honoured). efference reads that file and never writes it, so
  renewing is `codex login`'s job — the re-read above is what lets a running host
  pick that up.
- `oauth` is efference's own grant (`inference/chatgpt.rs`): it runs the
  authorization dance itself, stores access, refresh, and id tokens in the secret
  store ([secrets.md](secrets.md)), and refreshes them against the issuer ahead
  of `exp` (renewing ahead of expiry, above). No
  Codex install is required, a Codex that keeps its login in the keyring is no
  obstacle, and renewal is unattended.

The grant is deliberately efference's own rather than Codex's. A refresh may
return a *new* refresh token, so refreshing Codex's grant would leave its
`auth.json` holding a dead one — efference would work and `codex` would break.
Two grants under one client id are the ordinary "logged in from another computer"
case.
Both profiles have a byte pin.

The Codex backend streams with **no `content-type` header** (verified with curl,
2026-09-06). `into_sse` refuses an absent header the way a browser `EventSource`
does, but the failed negotiation still owns the executed conn, so the Responses
dialect recovers the stream from it with `EventStream::new` when the error is
`UnexpectedContentType(None)`; a present non-`text/event-stream` value, and every
other dialect, stay on the open-failure path. Each response may also carry
independently metered `x-<limit>-*` header families. The ordinary allowance is
`x-codex-*`; a separately metered model such as Codex Spark has its own family,
optional `x-<limit>-limit-name`, and may be identified by
`x-codex-active-limit` when exhausted. `api/plan.rs` discovers every family from
its primary-percent header and reads it off every response processed by the status handler
— a 429 included — into a cell the daemon publishes as `usage.plan`
(control-api.md). Limit ids normalize hyphens to underscores; each limit has
its primary and secondary window's used percentage, length, and reset as
absolute millis. A response carrying none of the headers retains the previous
snapshot; one carrying any replaces it whole. The snapshot is operational state,
not a record: it never enters the log, so the captured-header allowlist and the
masker are not involved, and a resumed session starts with `null` until its first
Codex response.

**Turn routing on the Codex backend.** Each response carries an `x-codex-turn-state`
header: an opaque token the backend issues at the start of a user turn and expects
back, as a request header, on every later request of that turn — retries, the fork
triage, each tool round-trip — and not on the next turn. Codex CLI is explicit that
carrying it *across* turns violates the contract and can cause routing bugs, and
holds it in a `OnceLock` so the turn's first value is the one replayed rather than
the most recent (`codex-rs/core/src/client.rs`). It is a per-turn token, not a
running echo — a distinction worth keeping, since the erratic prefix misses this
was first shipped to answer (journal/2026-09-06-codex-session-token-audit.md)
turned out to be the missing `session-id` key instead. The client holds the token in a
cell (`api::TurnRoutingState`) that the response handler fills on the first
successful response of a turn (later values do not replace it), `Client::post`
replays on every request, and the agent loop clears through `Client::begin_turn`
at each trajectory start and each queued user turn delivered mid-task. The triage shares the
agent's client and so the token; the spotter's client is built
`without_turn_routing`, since each of its requests is its own conversation. Every
Codex request also specifies its model in `x-codex-routing-hint` (`model=<slug>`), as
Codex CLI does. Both headers are transport-only and never enter the log. The
rejection of `prompt_cache_breakpoint` above is observed on gpt-5.6-luna; OpenAI's
guide lists explicit breakpoints as a GPT-5.6-family feature on the platform, so it
is the backend, not the model, that is presumed to refuse them (backlog:
openai-provider/validation.md).

**The keepalive on this dialect** has no `max_tokens: 0`: its ping is the turn's own
streamed envelope with `max_output_tokens` fixed at 16, the Codex backend's minimum
(`Provider::keepalive_output_cap`), sent on the Codex profile too though a turn there omits the
field. The backend resumes a cached prefix only where an earlier request ended
(journal/2026-10-06-triage-primer-v1.md), and the keepalive loop's lopped projection is
exactly the last request's input, so the ping reads it whole and refreshes it: a cached
read plus 16 output tokens. A capped request that the upstream refuses is not retried at
another cap. OpenAI exposes no per-generation cost endpoint, so cost tracking stays off.

**The triage primer is the same write on the triage lineage.** Where the triage runs on
its own model (`Triager::own`), the batch fires the history of the triage's text view
([triage.md](triage.md)) — the log through the completion whose calls it runs, as one
input message (`Triager::primer_turns`) — on the triage client at the first execution
start — post-approval, so nothing speculative is ever sent — capped at the same backend
minimum (`Client::prime`, Responses with an implicit policy only). The triage's request
is that message followed by the current step's, so it extends a triage-lineage request
that ended where its history does, and reads everything before the current calls from
cache. A primer the upstream refuses, or a lineage with no implicit cache, resolves
unprimed and the triage goes out as before. Primer usage is recorded under its own
`triage_primer` usage origin, with one log line per triage containing the send time, the
serial residue on the triage path, and whether a triage followed. The primer forces
`retain` rather than the turn's `auto`: the backend keys the resume on
`tool_choice`, so the plant must match the triage's head, not the main request it
replays. It tolerates the truncated output: a 16-token budget at a call-eliciting
position cuts the model's function call mid-arguments, which marks the completion
without unmaking its input prefix, and only a response with no accounted input
counts as nothing planted. The request's stage is accordingly `ended` with the
provider's finish word (`incomplete:max_output_tokens`); `failed` is kept for a primer
that got no response or no accounted input. The primer's request is stored for the triage
keepalive, which re-sends it (the last section of this file). The
spotter model must be one listed by its connection's metadata source: with no
`[defaults].spotter` and no connection reaching jev, the main connection's cheap band applies
(on Anthropic, the newest active `haiku`-line model in the held listing, [model-catalog.md](model-catalog.md); else `Provider::default_spotter_model`, gpt-5.6-luna here, claude-haiku-4-5 on Anthropic and its `anthropic/` slug on OpenRouter), and an explicit `--spotter-model` passes its own provider's check.
[model-catalog.md](model-catalog.md); else `Provider::default_spotter_model`,
gpt-5.6-luna here, claude-haiku-4-5 on Anthropic and its `anthropic/` slug on
OpenRouter), and an explicit `--spotter-model` passes its own provider's
check. Model capabilities on this dialect come from the provider's catalog, not
from the build (**OpenAI capabilities**, under Providers below).

## Local server context windows

A local server may silently discard part of a prompt when its loaded context window
is too small. Configure that window to fit the preamble, tool definitions,
conversation, and reply before using it for either a main model or a spotter.
For Ollama, set `OLLAMA_CONTEXT_LENGTH` on the server or `num_ctx` in the model's
Modelfile; `ollama ps` shows the loaded context window. Ollama recommends at least
64k for coding agents ([context length](https://docs.ollama.com/context-length)).

The client does not infer truncation from the ratio of request bytes to reported
prompt tokens. Providers differ in usage accounting: a server may deliver tool
definitions to the model without including them in its input-token count. A low
reported count alone is not evidence that the prompt was cut short.

## The Chat Completions dialect

`WireDialect::Completions`, spelled `dialect = "completions"` on a described connection
(`Provider::Custom`; there is no named provider for it). Turns go to
`{base}/chat/completions` with a bearer credential; `{base}/models` is the capability
lookup and credential check, as for the other described dialects. Most hosted
inference services outside Anthropic and OpenAI serve it, as does every common local
server. The encoder is `api/completions.rs`, the assembler
`api/completions/assembler.rs`, and the stored turn `log/completions.rs`.

**Reasoning is only received.** The harness never generates reasoning; it stores it,
sends it back, and shows it. Vendors put it in different locations:
`reasoning_content` (DeepSeek), `reasoning` and `reasoning_details` (OpenRouter), and
`thinking` parts inside `content` (Mistral). So the dialect models none of them. The
assistant message is stored as the stream assembled it, every key under its arrival
name (`CompletionsMessage`, [log-and-projection.md](log-and-projection.md)), and
replayed under the same keys. Replaying verbatim keeps signature-bearing reasoning
valid across turns: Gemini's thought signature through OpenRouter arrives as a
`reasoning.encrypted` detail
(journal/2026-08-28-gemini-image-thought-signature.md). Display reads the opaque keys
by a heuristic that is never used on the wire.

**Encrypted traces.** subq returns reasoning as an encrypted trace in `reasoning`, the
key OpenRouter and Ollama use for text: `rt1.<version>.<base64>`, whole in
one delta, beside the first content token, after a run of `"reasoning": null`
deltas. Measured 2026-12-11, it does so whenever the request has a non-empty system
message, except some that begin `You are a helpful assistant.`; with none, the same
request streams plaintext reasoning. It reads a returned trace from either `reasoning` or `reasoning_content`
and counts the decrypted text in the prompt; a malformed trace is dropped without
an error. The stored message replays it unchanged like any other opaque value. The
display heuristic treats a string as encrypted, not text, when it matches that
shape or is a run of 64 or more characters a trace is made of (base64 and
`-_.`): `CompletionsMessage::reasoning_text` leaves it out and
`encrypted_reasoning` lists it, which both clients show as the redacted-thinking
marker. In the live view the assembler holds reasoning back from a stream's start
while everything so far could be a trace, and releases it at the first character a
trace cannot contain, so a trace is never shown as text, whole or split. Reasoning
that ends while held, a short run of word characters, appears only when the turn
commits.

**Stream assembly is one merge rule** over each chunk's `choices[0].delta`
(`assembler::merge`):

- `null` is absent and never overwrites what has arrived;
- strings concatenate, except under the identity keys `id`, `type`, `role`,
  `format`, and `index`, where the last value wins;
- objects merge key by key;
- an array element with `index` merges into the element with the same `index` and a
  matching `type` (a fragment without `type` matches), and otherwise appends; an
  element without `index` continues the last element when that one has none either
  and the same `type`, and otherwise appends; in either case two elements that both
  have an `id` and differ in it are different elements;
- `content` is a string or a parts array, a string being one `text` part: when the two
  meet, the string becomes a part, and an empty one is dropped;
- any other value: the last wins.

Each clause was measured on 2026-10-09 against captures now kept as test fixtures
(`src/inference/api/completions/*.sse`), and the assembler tests run each one:

- OpenRouter repeats `role` in every delta and `type` / `format` in every
  `reasoning_details` fragment, which concatenation would turn into
  `assistantassistant…`.
- Inception and DeepSeek send `"content": null` and `"tool_calls": null` beside real
  values.
- OpenRouter/Gemini sends `reasoning.text` and then the `reasoning.encrypted`
  signature detail at the **same** `index`, so merging on `index` alone would fold
  the signature into the text. Its later argument fragments contain `index` and no
  `type`.
- Mistral sends reasoning as `content` parts with no `index`
  (`{"type":"thinking","thinking":[{"type":"text","text":…}]}`, ending
  `"closed": true`), then the answer as plain-string deltas; assembled, that is
  `[{thinking…}, {text…}]`. Reasoning there is opt-in (`reasoning_effort`).
- OpenRouter and DeepSeek stream `arguments` in fragments; Mistral and Inception send
  each call whole in one chunk, Mistral two parallel calls in one.
- Gemini's own endpoint (measured 2026-11-25) sends each parallel call whole in its
  own chunk with no `index`, all `"type": "function"`, so the index-less clause alone
  folds them into one call with concatenated `name` and `arguments`; the `id` clause
  keeps them apart. The thought signature is in `extra_content` on the first call
  only, and `finish_reason` is `stop`.
- Keys outside `delta` are ignored except `id`, `model`, `usage`, `provider` (the
  upstream that served, as on OpenRouter's Messages skin), and an `error` object.
  Mistral pads every chunk with a `p` string; Inception adds `reasoning_summary` and
  `server_timing`.

Assembly drops `null` values, `role`, and each call's `index` from the stored
message. The live view gets one `Streamed` event per chunk at fixed indices (thinking
0, text 1, the call at position `i` of the assembled `tool_calls` at 2 + `i`, so
index-less calls get their own slots), the first non-empty kind in the order call,
reasoning, prose; a chunk carrying two parallel calls starts only the first live.
`finish_reason` maps through `Finish::completions`. Usage arrives under
`stream_options: {include_usage: true}`: `prompt_tokens` is the whole prompt, so
`input = prompt_tokens − cached_tokens`. Mistral puts usage on the last content
chunk; OpenRouter, DeepSeek, and Inception send a separate chunk with empty `choices`.
All four reported `prompt_tokens_details.cached_tokens`, and OpenRouter's carries
inline `cost`. `output` is `total_tokens − prompt_tokens` when that is more than
`completion_tokens`: Gemini's own endpoint leaves thinking out of `completion_tokens` and
includes it in the total, and in every other recording the total is the sum of the two. A
Gemini turn that spent its whole output limit thinking reports a `completion_tokens` of 0
and no content; with its thinking counted it ends as cut off at the limit
(`finish_reason: length`), not as an empty stream. The difference
assumes that `prompt_tokens` includes cached tokens wherever `total_tokens` does, as in
every recording; a server that left them out of the prompt alone would have them counted
as output. An assistant message on the record with only a `role`, which such a cut-off turn
can be, is not a valid message and projects to nothing: the user entries and
tool results on either side of it share one user turn, while a triage text or a summary
still starts its own.
It is the model's answer all the same (`project::conversation_tail`), so a bare continue
after it is refused as after any other ([control-api.md](control-api.md)). One whose
`content` is the empty string is valid and is sent. Whether Google bills those tokens as
output has not been checked.

**Request.** The preamble leads as a `system` message, and assistant turns replay as
stored. A tool result is a `role: "tool"` message with string content. A `tool`
message cannot carry an image, so the turn's result images and prose follow as one
`user` message after the run of results. Its content is a bare string when it is one
text part (some local servers accept only that form), parts with `data:` URLs
otherwise. Tools are `{type: "function", function: {name, description, parameters}}`,
`tool_choice` is `"auto"` or `{type: "function", function: {name}}`, and the body
carries the output cap, `temperature` when set, the session's effort as
`reasoning_effort` when set (OpenAI's and Mistral's spelling; Mistral reasons only
when it is sent), `stream: true`, and `stream_options.include_usage`.

Two connection settings cover what vendors spell differently (`api::RequestOptions`,
`api/request_options.rs`). `output-cap-field` names the cap's key, `max_tokens` by
default or `max_completion_tokens` (OpenAI's own endpoint); the value is still the
boot reservation's, which a fixed table could not provide. `body` is a table of fixed
fields merged into every request after every encoder-written key
(`parallel_tool_calls`, `safe_prompt`). It may not set a key the encoder writes, so
it cannot replace `messages` or `tools`. That includes `reasoning_effort`, because the
effort is the session's knob and may become mutable per request
(backlog/inbox/effort-in-the-composer.md), where a copy fixed in `body` would shadow it.
Both settings are fixed for the session, so neither moves a cached prefix, and both
are refused at load on any other dialect. `request_options_shape_the_envelope` pins
where each lands. The dialect has no per-part cache marker, so
breakpoints place nothing, and no `parallel_tool_calls` or `prompt_cache_key` is sent,
since not every server accepts them. The keepalive is the streamed ping Responses
uses, capped at 16 output tokens. `completions_envelope_matches_expected_wire_bytes`
pins the request body.

`efference dev wire --dialect completions` is the one rendering that crosses dialects
on purpose. It skips the check and translates a Messages-recorded session into Chat
Completions; nothing sends it. Its use is a second rendering of the same
conversation, for when an upstream's answers stop being reproducible in one dialect.
It encodes the user half as above. Assistant text joins into `content`, `tool_use` becomes `tool_calls` (the
input's compact, key-sorted serialization as `arguments`), and thinking and redacted
thinking become OpenRouter `reasoning_details`, whose `format` tag is inferred from the
model id. A Responses-recorded session is refused.
`translated_messages_turn_matches_expected_bytes` pins the translation.

## Providers

The request **body** is the dialect's encoding of the shared semantic projection —
Messages for Anthropic and OpenRouter, Responses for OpenAI — so the log, the
semantic fold, and the cache-frontier model are provider-independent. What varies
between providers is the **dialect**, **where** the POST goes, **how** it
authenticates, and **which metadata source** answers questions about the selected
model. All derive from one declared identity: `log::Provider`, an enum
(`anthropic`, `openrouter`, `openai`, `openai-codex`, `typesafe`, and `custom`)
grown in code as providers are added; the log defines it because a boot records it, and
what each variant does is `src/inference/api/provider.rs`. Identity is an input, never inferred from URL
shape (sniffing fails for proxies and custom URLs). `api::Endpoint` has the
derived `url` + `auth_header` + `auth_value` alongside the provider; its `Debug`
redacts the credential and extra headers.

### A provider the operator declares (`Provider::Custom`)

`Provider::Custom(WireDialect)` is an endpoint that speaks a dialect this crate
already has an encoder and an assembler for, at a URL not specified by this enum.

A connection either **names** a provider or **describes** one, and the two spellings
are exclusive — exactly one is required. There is deliberately no third spelling
naming the describing case: a `provider = "custom"` line would contain no information beyond what the
`dialect` and `base-url` beside it already specify, and `dialect` is the
discriminator on its own.

```toml
[connections.meta]
dialect = "messages"                      # or "responses", or "systemone"
base-url = "https://api.meta.ai/v1"
auth = { kind = "env", key = "META_API_KEY" }
```

Both halves are required together, because neither has a default that would be safe
to invent; `dialect` or `base-url` beside a named `provider` is an error, since that
provider derives its own dialect and owns its URLs, so either key could only be
redundant or inconsistent.

The dialect is the variant's payload because it is the one fact no default can
supply. Everything else is either owned data on `Endpoint` — the turn URL, the auth
header, the base (kept beside the URL rather than derived back out of it, since the
metadata and credential-check routes are the turn route's *siblings*, not its
suffixes) — or derived from the dialect: `{base}/messages` or `{base}/responses`
for turns, `{base}/models` for both the capability lookup and the credential check,
and a trailing slash on the base is optional.

`dialect = "systemone"` is the odd one: it is not a turn dialect. It names the System One
contract (the decisions route, below), which TypeSafe, Upstage, Liquid, Perplexity and Cloudflare serve at routes
that differ in path (`/v1/systemone`, `/decisions/v1/systemone`, `/v1/decisions`, a per-model run
URL). So for this dialect `base-url` is the request URL **whole** — nothing is appended — and the
connection has no listing, no capability lookup, and no key check: the typed model id is the
menu, and a misspelled id fails closed at the first gated call rather than at boot.
`Provider::inference_dialect` is `None` for it, so main and triage refuse it exactly as they
refuse `typesafe`, and only the spotter can use it. (OpenAI's own Decisions API is a different
wire — `input`, an array of `predicate`/`choice`/`score` questions — and would be a separate
dialect.)

**Every per-provider quirk takes its conservative arm, derived from the dialect
rather than inherited from a named provider that speaks the same one.** A sticky
session header, a turn-routing header, attribution headers, `prompt_cache_key`, an
image-placement or breakpoint-placement workaround: each is a fact about one
vendor's deployment, so copying a named provider's set onto an arbitrary endpoint
would send it another vendor's workarounds, and an unrecognized header may be
rejected rather than ignored. So a custom endpoint is sent `authorization: Bearer`
and nothing else beyond the dialect's own headers; `prompt_cache_key` is sent only on
Responses, where it is a documented field, because an unrecognized top-level key is
a 400 on Messages. Temperature maps to 0..1, the range both scales accept.

Two consequences of not knowing the catalog. `Provider::default_spotter_model` is
`None`, so resolution reports an issue requiring `[defaults].spotter` rather than
guessing a slug that would fail at the metadata lookup. And effort levels are not
validated (`validates_effort_levels` is false): no listing observed declares them,
and `ModelCapabilities::check_effort` refuses every level when none are declared, so
validating here would make `effort` unusable rather than merely unverified.

`GET /state` and the boot line report the provider as `custom-messages` or
`custom-responses` — the bare word would not indicate what the session speaks.

#### Capabilities from a model listing (`src/inference/api/provider/listing.rs`)

A named provider has a capability source whose shape this crate supports. A custom
endpoint has only what `GET {base}/models` returns, and that ranges from the bare
OpenAI object — `id`, `object`, `created`, `owned_by` — to a listing carrying the
window, the output cap, modalities, cache pricing, and the accepted sampling
parameters. Measured against two real endpoints, one sits at each extreme.

So the parse is **opportunistic and field-by-field**: each capability is read if a
spelling for it is present and left unknown otherwise, and a listing with no such
capabilities is valid. The spellings are the ones observed on real endpoints
rather than an invented superset, and where two endpoints spell one capability
differently both are read — `context_length` or `max_input_tokens` for the window;
`max_output_length`, `max_output_tokens`, `max_completion_tokens`, or `max_tokens`
for the cap; `input_modalities` flat or nested under `architecture`;
`input_cache_read(s)`/`input_cache_write(s)` pricing, where a read price means a
cache exists and a **nonzero write price** means the caller chooses what is written.

The parse is **not keyed off the dialect**: a listing's shape and the dialect an
endpoint serves turns in are independent axes. One endpoint serves a bare
OpenAI-shaped listing in front of both dialects; another serves a capability-rich
listing in front of a dialect this crate does not speak at all.

A model absent from the listing reads as `ModelCapabilities::unknown` rather than
an error. A listing can be paginated and can omit an alias the endpoint still
serves, so it is in no case a statement about what the endpoint will accept, and
refusing to boot over one would turn a non-authoritative document into an
authorization check. Every unknown then takes the arm that asserts least: no image
input (sending bytes a model cannot read uses the upload and reports success),
`PromptCachePolicy::None` (which disarms the keepalive), temperature accepted (the
value passes through to the endpoint's own validation), and no reasoning
requirement — which is why that field is three-state rather than a `bool`.

#### An unreported output cap

`max_tokens` is **required** on Messages, so an unreported cap cannot be answered by
omitting the field, and an asymmetry between the dialects would cost more than one
rule. `UNKNOWN_OUTPUT_CAP` (65536, `api/reservation.rs`) is what boot sends instead,
stated on the boot line as an assumption — `max output 65536 assumed (none
reported)` — rather than printed as a fact.

The number is chosen by how many models **accept** it, not by how many declare it.
Across the 327 non-variant models OpenRouter reports a cap for, 61% sit at or above
65536 against 38% for 128000 — the single most common value, but a popular ceiling
rather than a popular floor. It is also the median and the minimum across the models
this project runs, so in practice it is refused by none of them.

Erring low is the worse direction, and only down to a cliff. With a cap too low for a
mandatory-reasoning model, the model uses the whole budget on thinking and returns
`content: []` with `stop_reason: max_tokens` — an empty turn, not a short one,
reading as a broken model. Above that cliff the asymmetry flattens: a cap set too
high costs one refused request and gains nothing, since a turn wanting more than
65536 output tokens is not a case this harness has.

That refusal is recoverable. `reservation::output_cap_rejection` classifies the
*other* reservation 400 — the cap itself above what the model accepts, as distinct
from the prompt-plus-reservation overflow `is_window_overflow` matches. The two are
told apart by the window: every overflow phrasing names the *context*, and a cap
rejection names only the output parameter and its ceiling. Where the provider states
that ceiling — after a comparison (`max_tokens: N > M`), as a bound (`a value <= M`),
or as a phrase (`at most M`) — the retry goes straight to it rather than searching;
where it states none, the same halving applies, so a fixable 400 is never terminal.

A stated ceiling is then **remembered for the session** (`Reservation::learned_cap`).
Without that the correction would last exactly one request, since `compute` reads the
client's configured cap fresh each time and the next turn would send the refused
number again. A wrong guess would cost a wasted round trip *per turn* rather than
once, which is what makes guessing affordable at all.

`ModelCapabilities::context_length` is therefore `Option<u64>`. The consumers
already tolerate its absence — `Client` and `api/reservation.rs` take an `Option`,
and `GET /state` reports a null `context.limit` — so what an unknown window costs is
the occupancy meter and the pre-emptive output fit, not the session. The provider's
own refusal remains, and the halving retry answers it. The boot line shows
`window not reported` rather than omitting the field, so the assumption is visible
instead of surprising.

### A provider that serves no turns

`typesafe` is the first provider with **no inference dialect**:
`Provider::inference_dialect` returns `None` for it, and `Endpoint::url` — the
turns URL — is `None` too. It serves one route, the decisions route below, which
answers typed questions about a state rather than producing an assistant turn.
There is no dialect it could honestly claim, so it claims none.

The absence is enforced once, at resolution (`src/inference/options.rs`): the
`model` and `triage` roles refuse a provider whose `serves_inference()` is false,
with an issue naming the spotter as what it *can* back. Every reader downstream —
the encoders, the assemblers, `Client::dialect`, `Client::url` — therefore treats
the dialect and the URL as present, because the only way to reach them is through
a role that already refused the alternative.

### The decisions route (`src/inference/api/decisions.rs`)

A **decision model** is an LLM with generation replaced by a classifier head. One
POST of `{model, state, questions}` returns one JSON body: a calibrated
probability per question, no stream, no assistant output, no text.

```json
{ "answers": { "in_scope": { "type": "noul", "noul": 0.91 } }, "usage": { "input_tokens": 1081 } }
```

Three question types: `noul` (the API's own name for yes/no, spelled as the wire spells
it, answered as P(yes)), `choice` (one of named options, answered with the chosen option
and a probability per option), and `score` (a position among ordered, described levels,
answered with an expected level and a probability per level). A question's `instructions`
is a string or a JSON object, which is how a question can contain data of its own rather
than point into the state. A choice's options are sent **in the order given**: a decision
model leans toward the first option, and the request type preserves order on the wire so a
caller can ask in both orders. The same lean toward yes is why the spotter asks each of its
`noul` questions in two wordings ([permissions.md](permissions.md)). The `state` is any value
that serializes to a JSON object, so a caller can fix the order of its fields, which a
`serde_json` object would sort.

Answers are parsed leniently — a shape this harness does not model yet yields `None` for
that question rather than failing the response away, and the caller's `None` handling is
the same fail-closed path a transport error takes. The reverse does not hold on the
provider side: a model that declines one question (OpenAI's decision model refuses some
questions about what an operator would want) fails the **whole** request with a 502, so a
question whose answer the caller can do without does not share a request with one it
cannot.

A connection declared `dialect = "systemone"` posts the same body to its configured URL
and sends nothing beyond `authorization: Bearer` (no `session_id`, no attribution).

Two providers front the same models and the request differs slightly between them:
OpenRouter documents `session_id`/`user`/`trace` alongside the three required
fields, while the first-party API documents the three alone and validates the body
(an unrecognized key is a 422, which for this route means a failed permission
check). `Provider::decisions_takes_session_id` is where that difference lives, so
the grouping key rides only where it is named. Attribution headers follow the same
rule they already do — OpenRouter's, nobody else's.

The route retries 429 and the 5xx family on a short budget — three attempts inside
five seconds, a longer `Retry-After` not waited out. The inference client's budget
is thirty seconds because a turn waiting on a model has nothing better to do; a gate
has a fallback, the human, which an operator at the keyboard answers faster than a
long backoff. The budget exists so a brief rate-limit burst does not turn every
gated call in it into a human gate.

**A size refusal on the first-party route is sent once more with the long-context
header.** TypeSafe's route accepts at most 64k tokens per request and 32k per question
(the state and one question) by default, and answers a larger request with a 400 whose
body is `{"detail": {"error_type": "max_tokens_exceeded"}}`. The header
`TypeSafe-Danger-Zone-Long-Context: true` raises both limits to 262k at the same price; the
provider documents it as slower and less accurate, so it is not sent by default. On that
refusal the route sends the same body again at once, with the header added
(`Provider::decisions_long_context_header`), and returns whatever that answers: a second
refusal fails the request, and the spotter fails closed. The re-send is one more request
under the same retry policy as the first (its 429s and 5xx retried on the same budget),
with no wait before it, and it is recorded as an `attempt_failed` stage of the one
request ([log-and-projection.md](log-and-projection.md)). No other provider is sent the
header: OpenRouter accepted a 72.8k-token state without it, and a described System One
endpoint documents no such header. What makes a spotter state large is the session's
conversation it carries.

Nothing on this route caches (the model's endpoint metadata reports
`supports_implicit_caching: false` and there are no markers to send), so the
byte-stability rule that governs the Messages prefix
([log-and-projection.md](log-and-projection.md)) has nothing to hold here. The
`RequestUsage` a response reports has **zero** cache counts — a truthful zero
rather than a missing reading, which is what keeps a decisions request out of the
cold-streak classification. OpenRouter's response carries `usage.cost` and a `gen-` id;
the response parser reports the cost as the request's inline cost. System One's response
carries neither.

A spot is two such requests recorded as one ledger entry, and `RequestUsage::absorb`
merges them: tokens add, and the entry has a cost (the sum) only when both requests
reported one. When one did not, the entry has no cost and takes the id of a request
that has none, so `price_request` sends it to the generation lookup; a lookup prices
that one request. The two requests are not priced individually, because the entry has
one id. A System One spot has no id and no cost, so it is neither priced nor
counted `unpriced`; System One bills $0.042 per million input tokens and nothing for
output.

A decision model also publishes no per-model capabilities: there is no context
window, output cap, or cache policy behind a decisions request. `capabilities_url`
errors for it. Boot instead checks the id against the provider's model listing
(`GET /v1/models`, shaped `{"models": [{"name": …}]}`, aliases like `jev-latest`
listed by name), so a misspelled decision-model id fails session creation naming the
ids that exist, rather than booting clean and failing every gate closed. The listing
GET is authenticated, so it is the credential check too.

**Host-owned connections (`src/config/user_config.rs`, `src/inference.rs`).** A host names its connections in
`~/.efference/config.toml`, read from the host's startup `HOME` — a secret-free
file `efference setup` writes interactively ([operating.md](operating.md)): each `[connections.<name>]` declares a `provider` and where its credential
comes from (`auth = { kind = "env", key = "VAR" }` reads the named variable from
the host's startup environment, ordinarily supplied by `op run`; `auth = { kind =
"keychain" }` reads the secret store's `inference:<name>` item, `name` defaulting
to the connection's ([secrets.md](secrets.md)); `auth = { kind = "codex-cache" }`
reads Codex CLI's `auth.json` once, under the host's `CODEX_HOME` or `HOME`). A
described connection (`dialect` and `base-url`) may omit `auth`, and then sends no
credential and no auth header (`Endpoint::without_credential`), as for a local
server that needs neither. A named provider may not omit it, and the load fails naming the line. A
401 or 403 on a connection that sends nothing is reported as such beside the provider's words.
Credentials load once at host launch, each connection independently:
an unavailable one has its reason recorded and fails only the sessions that select it.
Nothing re-reads a caller's environment, re-runs a secret command, or re-opens the
cache per session, and the host's environment is never overlaid onto a session's
snapshot or a tool child.

A session selects a model per role as `<connection>/<native model>`. A built-in
provider name is always a connection prefix, configured or not (`anthropic/…` on a
host without an `anthropic` connection names the missing connection). A bare id
with no connection prefix is refused — with no default model there is nothing
to resolve it against; a native id equal to a connection name must be written
qualified. An omitted `--model` takes past picks: the project mode once the
project holds about five effective explicit selections after decay, else the
system-wide aggregate, else a refusal naming the choice. Only explicit human
picks are remembered — never an inherited default, so the default cannot
reinforce itself — keyed by working root and origin config, with a single
exponential decay (half-life 30 days) over both reads. A remembered connection
that is no longer usable falls through silently, since no request named it. An
omitted spotter
takes `[defaults].spotter`, else the main connection's `spotter-model`, else jev on a
connection that reaches it, else the main connection's cheap band
([permissions.md](permissions.md)); an omitted
triage shares the main client, whatever main resolved to. Defaults are
written fully qualified, so adding a connection cannot reinterpret one. All three
roles resolve before a session directory exists; a main/triage pair on different
dialects is refused there, naming both. Each role gets its own clone of the
connection's endpoint with its own sticky key, so two sessions on one connection
share a credential, not a client. The native id alone is what a request carries;
the connection name appears in boot output, `session_identity`, and the
boot log metadata. The main role's connection, provider, and native model are
written once to the session's boot Preamble as unprojected log metadata in the
log-owned identity shape, so an offline reader does not have to infer the
session's provider from current config or usage telemetry. Picks live in
the `model_picks` table of the user state database
([state-store.md](state-store.md)), beside the config file that named it; the same store
supplies the recent ranks in the model catalog (`GET /inference/catalog`, [model-catalog.md](model-catalog.md)) and the offline `efference dev history` reader.
[model-catalog.md](model-catalog.md)) and the offline `efference dev history`
reader. The provider listings behind the model menus, their normalization, and
their storage in the same database are described in
[model-catalog.md](model-catalog.md).

The dev verbs that dial a provider without a host (`dev triage`, `dev spotter`,
`dev spotter-eval`) load the same file from their own environment and resolve
their `--model` through it. `dev wire` has no model override: it reads the
connection, provider, and native model from the log's boot Preamble, derives
placement from that identity, and uses the recorded dialect and model for both
the full envelope and `--messages`. It never resolves an inference endpoint. A
log without an identity uses its recorded dialect and default placements, with
a note; only a legacy full envelope may load the current role config to rebuild
a missing system snapshot. Nothing reads a provider from environment variables.

**OpenAI capabilities** come from the provider's own model catalog rather than
from a table in this build (`api/provider/codex.rs`), so a model released after
the build resolves the same as one released before it. Both arms read the
subscription backend's catalog, cached per connection for five minutes and shared
by a session's main role, its spotter, and any triage. An entry reports the
context window the backend specifies for the model, its reasoning levels and
default, and its input modalities; a model absent from the catalog passes on the
arm's baseline instead of failing boot, and the first turn is the test of whether
the provider serves it.

- **`openai-codex`** reads it as its own source: a catalog that cannot be read,
  with nothing cached, fails the lookup.
- **`openai`** reads it as a borrowed one. The platform Models endpoint (list and
  per-model alike) reports `id`, `object`, `created`, and `owned_by` and none of
  the limits a boot path consumes, while the catalog route answers a platform key.
  So the platform key is also sent to `chatgpt.com`, and a failed read logs a
  warning and boots on the baseline rather than refusing the session. The
  catalog's windows are the subscription backend's, which may be smaller than the
  platform's; the smaller figure costs an early compaction, where a larger one
  would cost a 400. The same cached catalog is the platform arm's model menu: its
  suggested entries that the platform listing also names (docs/model-catalog.md,
  "Filtering"). A catalog that cannot be read is logged there too, and the menu falls
  back to the platform listing without models past their `shutdown_date`.

The catalog reports no output cap, no temperature acceptance, and no cache
policy, and those are read as the arm's baseline asserts: where a source does not
report temperature acceptance, a model that rejects one is refused by the provider
rather than by the harness, and an unreported cap is an unreported cap (the boot
line shows that it is unreported). The cache policy
is the one exception, because it is a property of the backend rather than of a
model — the Codex backend rejects every explicit cache parameter on every model
it serves, so that arm reports implicit, and the platform accepts explicit
breakpoints, so that arm reports explicit. Effort levels are the one capability a boot path
*checks*, and only where a source's list is the request's own list: a Codex
catalog entry names what Codex CLI offers, which includes a delegation mode the
Responses API rejects and omits values it accepts, so its levels are printed on
the boot line and sent as configured, and the provider's 400 — which names every
value it accepts — is the check (`ModelCapabilities::validates_efforts`, and
**Boot validation, per source** above).

**The listing route** (`Provider::models_url`, read by `Endpoint::probe`) is a
GET whose status, `ETag`, and body survive to the caller whatever the status,
carrying the identity a turn carries — auth, the provider's extra headers, its
attribution, and the provider's `anthropic-version` except on OpenRouter — because a
catalog scoped to an account answers only to that account's headers, and a
header added to an in-flight request is not part of the request that went out.
`efference dev models {connection}` is its reader; on the Codex arm it is also
the capability source above, and on the others it supplies model-catalog rows
([model-catalog.md](model-catalog.md)).

The two OpenAI arms' catalogs are separate routes. `https://api.openai.com/v1/models`
is the platform listing and answers a ChatGPT grant with 403 naming a missing
`api.model.read` scope: the grant authenticates, and is not a platform key. The
subscription backend serves its own catalog at
`https://chatgpt.com/backend-api/codex/models`, the route Codex CLI reads; it
answers a platform key as well as a grant (200, the same entries), and refuses an
unauthenticated or malformed bearer with 401. That route requires a `client_version` query parameter, and each entry
carries a `minimal_client_version` the backend filters on — so which models a
client is shown follows the version it claims, and a version below every entry's
minimum answers 200 with an empty catalog rather than an error. This build
claims the newest generation rather than its own version, which is the whole
list of models available to any client; the models gated highest are the ones released
most recently.

**Sticky routing (`x-session-id`).** OpenRouter routes a model slug to *some*
upstream provider and keeps a conversation on one of them so the prompt cache
stays warm. Absent an explicit key it derives one by hashing the first system
message and the first non-system message — which a head summary or a working-span summary
starting at that first turn moves: it elides
every entry up to `upto`, including the original first user message, and projects
a summary in its place ([consolidate.md](consolidate.md)). The first non-system
message is therefore different on the next turn, the derived key changes, and
OpenRouter is free to route elsewhere — reading a cache write back against an
upstream that never received it. Sending the key explicitly is what pins it.

The value is `<session id>-<hash of the session dir's canonical path>`, derived
once at boot by `sticky_session_id` in `src/inference/api/endpoint.rs`. Session ids are
unique per `.efference/` dir, not per account, so two repos both served
`--name work` would otherwise collide; the hash separates them while the
human-chosen name stays readable in OpenRouter's Sessions view, the other thing
the key buys. The path is canonicalized through the parent, since the session dir
does not exist yet on the first turn and a fresh session must key the same as a
resumed one. Capped at 256 characters (OpenRouter's limit) by truncating the
*name* — `--name` is arbitrary user input, and a cap that ate the hash instead
would defeat the disambiguation.

The pin expires after five minutes of inactivity and is refreshed only by a
*successful* request; an errored one does not refresh it (OpenRouter's "Provider
Sticky Routing"). So a keepalive that fails also lets the pin lapse across any idle
over five minutes, after which the next real turn may route to an upstream without that
cache — the ping keeps both the prompt cache and the routing pin
alive, and loses both together.

Which requests carry it is the **provider's** call: `Provider::session_header`
returns the header name, or `None` where the concept doesn't exist. Anthropic
returns `None` — nothing in Messages selects an upstream, because there is only
one, and `metadata.user_id` is an abuse-detection identifier rather than a
routing key. An earlier draft sent the header unconditionally on the grounds that
an unrecognized header is free; gating on the declared provider means that
assumption never has to hold. Offline verbs (the `spotter` probe, `wire`) derive
no key at all — a one-shot probe has no conversation to pin.

The Codex arm reads the key on **`session-id`**, the spelling Codex CLI sends
(`codex-api/src/requests/headers.rs`; the backend answers to `session_id` too).
The backend echoes whatever arrives there back as the response's
`prompt_cache_key`, and with no header it mints a fresh UUID per request —
`prompt_cache_key_changed` is one of the miss reasons OpenAI's own diagnostics
enumerate, so a per-request key means the prefix cache is matched on luck alone.
That arm was grouped with the providers that read no key until 2026-09-10, on the
reading that it took the key in the body; it accepts the body field and discards
it, which is why the gap stayed invisible. Measured on one workload run twice,
minutes apart: turns 30% warm and triages 40% without the header, 80% and 100% with
it. Codex CLI's companion `thread-id` sets no key on its own and is not sent.

The same value is also sent in the **request body** as `prompt_cache_key`, on the
providers that read it (`Provider::prompt_cache_key_field` — OpenRouter and the
two OpenAI arms; Anthropic's Messages API has no such field and 400s an
unrecognized top-level key, so this cannot be sent unconditionally the way a
header could). On the Codex arm that body copy is inert — accepted, discarded,
and superseded by the header above — and is kept only so the arm starts
benefiting if the backend ever begins honouring it. It is
deliberately redundant with the header, and third in OpenRouter's own precedence
order — body `session_id`, then `x-session-id`, then `prompt_cache_key`
(verified against their prompt-caching docs, 2026-08-28). It is in the body
because a header is the part of a request an intermediary may drop, and because
an upstream that speaks the OpenAI dialect keys *its own* prompt cache on this
field rather than on OpenRouter's routing key. Like `model` and the upstream pin
it is a per-session constant, so it cannot toggle mid-session; unset, it skips
serialization entirely, so adding it moved no Anthropic session's bytes.

The spotter takes a **distinct** key (`Endpoint::for_spotter`, a `-spot` suffix), and
so does the separate-model triage when one is configured (`Endpoint::for_triage`,
`-triage`; [triage.md](triage.md)).
It has its own system prompt and shares no prefix with the agent turn, so the two
are separate conversations over one endpoint; message-hash derivation separated
them for free, and an explicit key overrides that, so the separation has to be
re-stated. Nothing stops an operator pointing both clients at the same model, and
a shared key would then pin two unrelated prefixes to one route.

Byte-stability is the point: the key is derived from the session dir, which is
fixed for the session's life, and must not move when the projection does. The
hash is a spelled-out FNV-1a rather than `DefaultHasher`, whose output is
explicitly not stable across Rust releases — a rebuild mid-session would
otherwise move the key.

An earlier design assembled the endpoint from data instead — URL, header name,
and prefix each their own env knob, with no provider identity in the code. It
was replaced because the provider knowledge didn't disappear, it moved into the
operator's head (three knobs to reach OpenRouter), and because every
model-conditional decision (the context ceiling first, more behind it) was
unanswerable without knowing which metadata endpoint to ask. Those knobs
(`EFFERENCE_ENDPOINT`, `EFFERENCE_AUTH_HEADER`, `EFFERENCE_AUTH_PREFIX`) are
now hard errors naming the replacement — silently ignoring a set one would
post somewhere other than the destination specified by the operator's environment.

**The boot capability query.** Boot fetches the selected model's metadata
from the provider before the daemon starts (`Endpoint::fetch_capabilities`,
`api::provider`), and a failed lookup — network, non-2xx, missing fields —
**aborts startup** with the URL and body in the message, beside a pointer to the
`efference://models` catalog for a caller checking the `connection/model`
spelling. The query is required
rather than best-effort because capability conditionals hang off the result
and "unknown" would silently disable them; there is no offline mode to
regress (boot already requires the live messages endpoint). Anthropic's metadata fetch uses
one route; OpenRouter's uses two, both fatal at boot — the effort-levels route
is what the boot validation validates against, so "the entry route didn't
answer" must not degrade into no validation. Per provider:

- `anthropic`: `GET /v1/models/{model}` — `max_input_tokens` is the context
  window, `max_tokens` the output cap.
- `openrouter`: `GET /api/v1/models/{author}/{slug}/endpoints` — one entry per
  upstream currently serving the model, each with its own `context_length` /
  `max_completion_tokens`. Routing is unpinned, and the two ceilings aggregate
  in **opposite** directions because they are used differently.
  `context_length` takes the **max**: OpenRouter routes only to endpoints that
  fit the request, so a prompt wider than the narrowest endpoint narrows the
  routable set rather than failing, and a min under-reports by the width of the
  narrowest outlier (`z-ai/glm-5.3-flash`, 2026-08-26: seven endpoints at 1M or
  more, one at 256k — the min reported 256k for a 1M model).
  `max_completion_tokens` takes the **min**: it is sent as the request's
  `max_tokens`, and routing skips endpoints that cannot produce a response that
  long, so a max would silently pin routing to the single widest endpoint and
  change price and availability as a side effect of a display value. The min
  is taken over the endpoints at or above `OUTPUT_FLOOR` (32k, `api/provider/capabilities.rs`):
  an outlier far below its peers would otherwise cap every turn of the session
  at its number, which on a model whose thinking counts against `max_tokens`
  is a turn cut off before its first tool call (`z-ai/glm-5.3-flash`,
  2026-09-02: twenty-one endpoints at 128k or more, one at 2048; three of the
  session's turns ended at 2048 with thinking only). Excluding the outlier
  from routing is the intended effect. Only when no endpoint clears the floor
  does the plain min stand — a short-output model gains nothing from narrowed
  routing. The
    model-level fields are not used: `context_length` there is the max across
  endpoints, while `top_provider` describes one designated endpoint (not the
  originating lab, and not necessarily the cheapest), and the two disagree.

  The ceilings route is the first of OpenRouter's two boot fetches. The second
  is the singular model entry, `GET /api/v1/model/{author}/{slug}`, whose
  model-level `reasoning` block contains `supported_efforts` and
  `default_effort` — the metadata the boot validation validates against
  (the effort section above). It is a separate route because the endpoints
  listing carries no `reasoning` block at all, and its model-level fields stay
  unused; the entry fetch is equally fatal at boot.

When `--upstream` pins the routing (below), the pin **narrows the endpoint set
before anything aggregates over it**: a pinned session routes to exactly those
endpoints, so a ceiling taken across the ones it will never use is someone
else's. A pin naming no endpoint in the listing falls back to the whole set
rather than emptying it — that request fails loudly on its own, and an empty set
here would abort boot with a message about `context_length` that names the wrong
problem.

The parsed `ModelCapabilities` (`context_length`, `max_output_tokens`,
`thinking`, `supports_image_input`, `prompt_cache`,
`supported_efforts`, `default_effort`; grown
one field per consumer) is transport-only — held
in `Session`, never logged or projected. `max_output_tokens` sets the
per-turn output cap (`Client::with_max_output`): a reasoning model's
thinking bills against `max_tokens`, and the pre-reasoning 4096 default —
which stands only when the provider reports no cap — starves a long think,
terminating the turn at the cap before any text or call arrives (the committed
turn is thinking alone). A cap-terminated
turn commits whatever arrived and posts a notification naming the cap
(`agent.rs` on `Completion::hit_output_cap`) — before that existed, the
session just sat idle, reading as a hang.

For OpenRouter main turns, the reservation has a ceiling of 65,536 output tokens.
This limits the credit reservation OpenRouter can require before generation. A
smaller model cap or remaining context budget still applies. Result triage,
spotter requests, keepalive, and HTTP 402 handling are unchanged.

**`max_tokens` is a reservation, not a prediction** (`api/reservation.rs`).
The provider sets the tokens aside before generating and rejects a request
whose prompt plus `max_tokens` exceeds `context_length` — Anthropic as
"input length and `max_tokens` exceed context limit", OpenRouter as "maximum
context length is N tokens. However, you requested about M tokens". So a
model whose advertised output cap is most of its window (`meta/muse-spark-1.3`:
943,718 of 1,048,576) walls the session at a tenth of the window if the cap is
sent verbatim, and a 200k model with a 128k cap walls at 72k. Each request
therefore sends the cap shrunk to what the window spares:
`min(cap, context_length − estimated_prompt − 2048)`, never below 1024. The
prompt is estimated from the last response's exact prompt count (`input` +
cache read + cache write, recorded against the byte size of the body that
produced it) plus the bytes the body has grown or shrunk since, at three bytes
per token — the conservative side of the 3.5–4.4 measured across the corpus's
models, so the estimate errs toward reserving less. Until a response has been
counted, the whole body is estimated at that ratio. Far from the wall the
value sent is the cap; near it, the reservation shrinks each turn. A 400 in
either provider's overflow phrasing is the backstop: the reservation is halved
and the request retried, once per halving down to the floor, and any other
open failure stays terminal. The refusal can also arrive as an `error` event on a
stream that opened 200 (DeepInfra through OpenRouter: "maximum context length is N
tokens. However, you requested M output tokens and your prompt contains at least P
input tokens"); a completion whose failure text matches the same phrasings is resent
at half the reservation too, whatever class its error type was assigned, and the
refused attempt's partial is dropped. The interrupt and a fixed `cap` are never
resent. Turns and triages on the agent's client share the one calibration; the
keepalive's `max_tokens: 0` ping is outside it, and the spotter's client and a
separate-model triage's each reserve against their own model's window
([permissions.md](permissions.md), [triage.md](triage.md)).

`GET /state` surfaces the window as `usage.context = {limit, used}`, where
`limit` is `context_length` itself and `used` is the last request's total
prompt tokens (`input_tokens` + `cache_read_input_tokens` +
`cache_creation_input_tokens` — `input_tokens` alone is only the uncached
remainder; null until the first request). `limit` is deliberately not reduced
by the output reservation: that reservation shrinks as the prompt grows, so
subtracting it would move the reported ceiling through the session and read as
a limit the prompt never hits. The prompt stops fitting
`MARGIN + RESERVATION_MIN` short of the window (`api/reservation.rs`), so
occupancy approaches 100% rather than reaching it at the stall. The TUI
header draws it as a context meter captioned `14k/200k`, and the session drawer's
Usage section leads with `context  7% · 14k/200k`.

**Cache-read telemetry.** The same `/state` topic carries `usage.cold_streak`:
consecutive main-loop requests that read nothing from the prompt cache and had
no reason not to (not session boot, not a cross-model replay, not idle past the
TTL).
It is the live end of the empirical prefix oracle — the byte pins prove the
harness emits what it emitted yesterday, and only a read rate proves the
provider still matches it. The classifier, the threshold and the corpus it came
from, and the offline `efference dev cache` view are in
[log-and-projection](log-and-projection.md).

A separate triage client's own readings sit beside the agent's under a `triage` prefix:
`triage_upstream_failure` (a topic), `usage.triage_plan`, and `usage.triage_cold_streak`,
each in the agent's shape and null while the triage borrows the agent's client
(docs/control-api.md). The output reservation is not a `/state` reading for either
client.

Beside it the topic carries `usage.last_cache_miss` — the most recent miss the
provider itself attributed, exactly as `CacheMiss` arrived, or null until it names
one (docs/control-api.md). It is the *why* next to the streak's *how often*: a
client stating "cache misses ×4, tools changed" has the answer no token total
supplies. Two of the six reasons (`previous_message_not_found`, `unavailable`) indicate that
no comparison was produced rather than naming a divergence, so a client that
renders one as a cause has to indicate that for those; the daemon publishes them rather
than filtering, to keep that choice at the display. The stamp is absolute for the
same reason `last_request_at` is, and it is *not* cleared by a warm read — a
divergence named late enough for an earlier breakpoint to still hit is a real
finding, and clearing on warmth would erase it.

**Session cost telemetry.** Each recorded request (turn, triage, spot,
keepalive — plus keepalive pings funnel through the same two record methods)
carries the endpoint of the connection that issued it. A response with its
**billed** cost inline adds that cost to a running total directly and spawns no
lookup; one without goes to a best-effort generation lookup through the same
issuing endpoint, folded into `usage.cost = {usd, unpriced}` which `GET /state`
reports and the TUI renders in the header (`$0.04`) and the session drawer
(`cost  $0.0421`). The issuing connection is what attributes a request, not its
purpose (`RequestOrigin`) or whichever connection is currently active, so
retries and every auxiliary request (spotter, triage, title, compaction,
keepalives) price on the connection that made them. The one exclusion is an
`aborted_attempt` line with all-zero usage: nothing to price, and fetching it
would only run the lookup to exhaustion and mark it `unpriced` — an undercount
signal for a total that was never wrong. An aborted attempt that finalized
unparseable output billed real tokens, so it is priced like any other request.
Cost is fetched, never modeled from a rate card — cache read/write/TTL
multipliers and per-endpoint price variance make modeling brittle. OpenRouter is
the one provider with such a surface today. Its Messages endpoint returns the
billed cost inline — `usage.cost` and `usage.cost_details` (prompt and completion
shares) on the final streamed `message_delta` and on a non-streamed keepalive
body, with the serving upstream as `provider` on the message — which the response
parsers carry as `Receipt` beside `Usage` on `Completion` and `RequestUsage`. A
request with an inline cost adds it to the total directly and spawns no lookup;
`usage.jsonl` records it as `cost_usd` and the upstream as `served_by`. A request
without one falls back to `GET /api/v1/generation?id=…`, which returns
`total_cost`, keyed by the generation id each response carries (the same id
`usage.jsonl` records — the join to the provider's own accounting). The record
lands some time after the response completes and a too-early GET 404s; the lag is
the upstream's (seconds for Anthropic-served models, over a minute for
`meta/muse-spark-1.3`), so the fetch backs off across six attempts (2s through
300s, `COST_FETCH_DELAYS` in `session/metrics.rs`); exhaustion increments
`unpriced`, so the total is a legible undercount rather than a silent one. A
request with neither an inline cost nor an id has no key for the lookup and is
skipped. So is a request on a connection with no lookup surface: no request goes
out, no pricing diagnostic is emitted, and nothing is counted `unpriced`. Cost
visibility is session-wide but not tied to the main connection: `usage.cost` is
present when any connection the session uses — main, spotter, or a separate
triage connection (a shared triage is main) — supports lookup, or when a request
returns a billed cost inline; a session with neither reports no cost. On direct
Anthropic there is no per-request cost surface (the Models API has no pricing;
the Usage & Cost Admin API reports realized org costs in daily buckets under a
separate admin key) — `usage.cost` is null unless another role connection (or an
inline receipt) enables it, and the TUI omits it while null.

**OpenRouter** is reached by declaring a connection on it and a provider-scoped
model slug
(`anthropic/claude-haiku-4.5` — the `author/slug` shape is also what the
metadata route takes as path segments; a slash-less model id fails the boot
lookup before any request). Its `/api/v1/messages` skin is the Anthropic
Messages wire: it honors per-block `cache_control` breakpoints (across all
Anthropic-compatible providers), emits Anthropic-shaped SSE `error` events, and
its `: OPENROUTER PROCESSING` keepalive comments are skipped by the SSE decoder
(leading-colon lines are comments). The one Anthropic-dialect header efference
sends besides auth, `anthropic-version`, is sent to OpenRouter's turns as
`2023-06-01` and left off its metadata reads ([The Messages API
version](#the-messages-api-version-provideranthropic_version)).

**Caching portability.** Only Anthropic's *explicit* `cache_control` breakpoints
are Anthropic-specific; every other major model does **automatic prefix
caching** (OpenAI, Gemini's implicit caching, DeepSeek). The byte-deterministic,
append-only-prefix discipline the projection enforces is exactly what those
automatic caches reward — foreign providers simply ignore the `cache_control`
blocks (or translate them, as OpenRouter does for OpenAI). What's lost off the
Anthropic path is control over breakpoint *placement*
([log-and-projection.md](log-and-projection.md) — the placement is
provider-conditional: the portable one leaves a trailing tool suffix unmarked, and
Gemini slugs on OpenRouter send no marker, because a marker there pins the read
to a Gemini explicit cache that a tool loop never advances)
and the `1h` TTL; the short foreign TTLs keep the keepalive relevant, though
whether a `max_tokens: 0` ping refreshes a non-Anthropic cache is unverified —
which is why the keepalive is gated on the model reporting a cache at all and
priced by the per-tick affordability check.

**Thinking.** A foreign model's `auto`-turn adaptive is granted by the
capability lookup (`ModelCapabilities::thinking.adaptive`) — conservative like
`max_output_tokens` and not like `context_length`, since `thinking` is not a
routing filter: every endpoint currently serving the model must list
`reasoning` in `supported_parameters` — and sends the same `thinking:{type:adaptive}` block, which
OpenRouter's compat layer translates to its normalized `reasoning`. Off is the
explicit `disabled` only where the model entry says reasoning is optional, and
omission otherwise, which mandatory-reasoning endpoints require.

This reverses an earlier position, on re-probed evidence (2026-08-21, three
foreign models through `/api/v1/messages`): `stealth/ox-alpha` (reasoning
mandatory — the case that forced the change, an explicit `disabled` 400ing
every request), `deepseek/deepseek-v4-flash` (default-off; thinks when the
block is sent), and `thinkingmachines/inkling` all accept the adaptive block.
inkling is the load-bearing re-test: an earlier probe had it rejecting the
Anthropic block while advertising reasoning support, which is why metadata stays
out of the decision as an invalid signal. That rejection does not reproduce — retired as fixed upstream (OpenRouter's translation,
presumably), not as wrong at the time.

---

### Which upstream serves the model

`Provider` above is the *dialect* choice — Anthropic or OpenRouter, where the
POST goes and how it authenticates. A separate question sits one level below it
on OpenRouter: which **upstream** actually serves a given model slug. One slug
(`google/gemini-3.7-flash`) is fronted by several endpoints (`google-ai-studio`,
`google-vertex/global`, each with flex and priority variants), and OpenRouter
picks among them by price unless told otherwise.

`--upstream <slug>` (repeatable) sets `api::Upstream`, which is stored on the agent
client and serializes as OpenRouter's `provider` object — an order plus
`allow_fallbacks: false`, because a pin that silently reroutes is not a pin. The
type is not called `Provider` because that name is taken by the dialect enum;
the wire rename is the only place the two meanings meet.

Three properties worth knowing:

- **Unpinned is byte-identical to before the field existed.** `None` skips
  serialization entirely rather than emitting `null`, so adding this did not move
  any session's cached prefix. Pinned, it is a per-session constant like `model`,
  so it never toggles in flight.
- **It does not apply to the spotter.** Endpoint slugs are per-model and the spotter
  runs a different (Haiku-band) model; an order naming endpoints that do not
  serve it would fail outright with fallbacks disabled.
- **Endpoint choice is measurable, not cosmetic.** The endpoints behind one slug
  differ in uptime and latency tail. On 2026-08-28 an eval run against
  `google/gemini-3.7-flash` took twelve consecutive mid-stream aborts — the whole
  retry budget, ~3.5 minutes — on a Vertex endpoint whose p99 latency sat near
  the client's timeout, while an equally-priced Google AI Studio endpoint was at
  99.95% uptime. Controlled runs should pin and record it
  (eval/harness/README.md).

## Token-level deltas — the `output` class

Assistant prose and tool stdout are the same thing: ephemeral, pre-commit
output that the committed log entry supersedes once the turn closes. One
mechanism handles both.

`Session` holds a **lossy** `broadcast::Sender<StreamDelta>`. `StreamDelta`'s
variants: `AssistantText` and `ThinkingText` (fragments from `text_delta` /
`thinking_delta` events), `ToolCallStart` and `ToolCallInput` (a tool call
opening, then its arguments arriving), `ToolOutput { call_id, chunk }` (a chunk
from a running tool's stdout or stderr), and `BgOutput { handle, chunk }` (the
same for a background process).

Each control-stream connection with `?include=output` subscribes and receives
deltas as `output` frames as they arrive ([control-api](control-api.md)).

**Deliberately lossy.** A lagging consumer drops deltas rather than stalling
the producing loop. The log is the authoritative backstop; ephemeral deltas are
only a live view. Where the `log` class is durable (with resume cursors),
`output` is best-effort.

**ID-less by design.** Output frames carry no SSE `id:` field. That absence is
the contract that keeps them off the durable resume cursor. `StreamDelta` is
never appended to the log, never projected, and carries no sequence number —
it is transport-only.

**Producer ignorance.** `api.rs` and `bash.rs` each take a plain
`impl FnMut(&str)` sink. Only the agent loop adapts those callbacks into
`StreamDelta` and publishes to the broadcast channel. Producers have no
knowledge of the daemon or the channel.

**The triage's sink is its own.** The fork's text and thinking go to the `output` class
as `triage_delta` and `triage_thinking_delta` (docs/control-api.md), tagged with the
results being triaged, so they are never taken for the main loop's response. The tool-call
fragments are dropped. The title peek passes a no-op sink.

**Bash streams both pipes, arrival-interleaved.** `bash.rs` drives concurrent
`tokio::select` reads of stdout and stderr, which is terminal-faithful (cargo
build progress, test output, etc.) and preserves the process-group abort path.

**The TUI renders both classes from one connection.** Live fragments
print first; the committed entry finalizes the line when the turn closes. Tool
output is intentionally not deduped against the committed `tool_result`: the
stream shows raw live output, the result shows the fork's selection (see
[triage.md](triage.md)). Both carry signal.

---

## Cache instrument panel and keepalive

Caching shapes this layer (see [log-and-projection.md](log-and-projection.md) for the
TTL-is-a-write-time-property background). It
is invisible and dies at the 5-minute TTL on any idle. This layer
makes it legible and keeps it warm, entirely within transport and daemon — no
log appends, no projection changes, fully reversible.

### Whether it runs at all

The keepalive is armed off the boot capability lookup and one config knob.

`ModelCapabilities::prompt_cache` records who chooses write boundaries:
`explicit`, `implicit`, `mixed`, or `none`. Anthropic is `explicit` through
`cache_control`. On OpenRouter it is read off the endpoint listing: an endpoint
that reports `supports_implicit_caching` contributes implicit support, while one
whose `pricing` contains an `input_cache_read` contributes explicit support —
which is how the explicit-`cache_control` upstreams report having a cache (every
Anthropic endpoint on OpenRouter reports `supports_implicit_caching: false`,
because their caching is explicit; pricing is what distinguishes them from an
uncached one). Both signals across the reachable set produce `mixed`. Sticky
routing selects one upstream but does not report which cache policy it selected,
so the distinction remains explicit in the capability rather than being folded
back into a boolean. `none` turns the keepalive off: a `max_tokens: 0` ping
against an uncached model refreshes nothing and re-bills the whole prefix at the
input rate every interval, which is the one way this mechanism can cost more
than it saves.

`[transport] keepalive-interval` (seconds, `config::TransportLimits`) is how long
the cached prefix may go untouched before the ping. Absent, it is four fifths of the
provider's cache lifetime (`Provider::cache_ttl`, `session::keepalive_interval`): 240
seconds against the five minutes Anthropic documents and the conservative reading for
providers that document nothing, 8 minutes on OpenAI's two arms. OpenAI documents 30
minutes since the last write or reuse, but a gpt-5.6-luna ping 16 minutes after its
last request read cold and the corpus has the 5.6 family mixed past 7 minutes
(journal/2026-10-05-cache-lifetime-corpus.md), so those arms use an assumed lifetime of 10. A late ping incurs
a full read; an early one incurs a cached read. No provider
exposes the lifetime to query, so a set value is the override. **Zero turns the
keepalive off**, which is the honest spelling for that intent — a separate
boolean could conflict with the interval sitting beside it. The poll period
follows the interval (a quarter of it, capped at 20s) so the ping lands near the
interval rather than up to a full check-period late.

The affordability check below stays regardless: the gate is based on the metadata,
and the check is based on what the endpoint actually does.

### The provider's own cache diagnostics

The keepalive below decides when to keep the cache warm; this says why a request missed
it. On the Messages dialect a request may carry a top-level `diagnostics` object
(`CacheDiagnostics`) naming the response it should be compared against, and the
response then carries a `diagnostics` object naming the first point of divergence
(`CacheMiss`): `model_changed`, `system_changed`, `tools_changed`, `messages_changed`,
each with a byte-derived `cache_missed_input_tokens` estimate, plus
`previous_message_not_found` and `unavailable` for the cases where no comparison was
produced. The object *is* the opt-in — the provider stores a fingerprint of a request
only when it carries one — so a chain sends it on every request: the session's first
turn opts in with an explicit `"previous_message_id": null`, and each turn after names
the previous turn's response id (`src/inference/api/client.rs`, the client's `cache_chain`, shared
across clones).

Three properties determine how it is sent.

**It sits after `messages`.** It is the envelope's only per-request field — every other
one is a per-session constant — and the prompt cache matches a prefix, so a value that
changes every turn cannot sit ahead of the message list. Measured against the live API
(2026-10-13): two requests whose bodies differ only in this value read the whole
15,186-token prefix on the second, so the field is not part of what the provider
matches. `the_cache_diagnostics_object_sits_after_messages` pins both its bytes and its
position.

**Only a turn extends the chain.** A keepalive ping sends the same object — its body is
the turn's envelope, so it is the crispest probe of the prefix, and its own response
gets a comparison. But a ping's body differs in `max_tokens` and in being non-streaming,
and `tool_choice`, `thinking`, and `output_config` are the prompt-affecting parameters
the provider answers `unavailable` for rather than naming a location; naming a ping as
the next turn's comparison base would put those differences between the turn and its own
comparison. A triage sends the object on neither count: it appends its own question before
sending, so comparing it against the loop's prompt would report a `messages_changed`
divergence the loop never made (`RequestOrigin::sends_the_loop_prompt`).

**Native Anthropic only** (`Provider::cache_diagnostics_field`). The feature is
Claude-API-only — not Bedrock, not Vertex — and an unrecognized top-level key is a 400 on
Messages, which is why this is a gate and not a header-style nicety. OpenRouter's
`/api/v1/messages` skin was measured accepting the object and answering
`"diagnostics": null` while serving from AWS: a constant null a session cannot tell
apart from "no divergence", so enabling it there would trade a real signal for a
plausible-looking one.

What the provider says rides the usage line as `cache_miss` and is reported by
`efference dev cache`, which counts the named divergences by reason apart from the two
that mean no comparison happened (docs/log-and-projection.md).

### The keepalive ping and its output cap

A zero-output request reads (and thus refreshes) the cached prefix. The cap is the
provider's (`Provider::keepalive_output_cap`): **0 on Anthropic**, which returns
`cache_read_input_tokens > 0` and `output_tokens: 0`, instant; **16 on OpenRouter and
on the Responses dialect**. OpenRouter reads `max_tokens: 0` as unset, so every model
behind it generated freely to `end_turn` (measured 2026-10-08 across nine models and
three request dialects: 94–4,077 tokens, and a real session's pings generated 2,961
and 10,245 reasoning tokens). A positive cap is honoured exactly on most upstreams and
the cap is not part of the cache key (every cap from 1 to 256 read the full cached
prefix); OpenAI models behind OpenRouter floor it at 16, which is why 16 rather than
1. Two upstreams ignore every cap (x-ai/grok-4.7, qwen/qwen3.8-omni-flash) and generate
thousands of reasoning tokens regardless, which is what the affordability check below
is for. The ping is non-streaming, and the empty assistant turn is discarded; the log
is never touched. (`max_tokens: 0` is rejected by Anthropic when paired with
`stream: true`.)

That contract is not universal, so the loop prices its pings. The check runs **per
tick, before sending**, against an estimate of what the next ping will discard: what
the most recent ping discarded on this endpoint. Before the first ping there is no
estimate and it is sent. At each tick where a ping is due, the estimate is judged
against the *current* prefix (the last real turn's prompt tokens: input + cache read +
cache creation, however the endpoint split it); an affordable ping is sent, an
unaffordable one is skipped without ending the loop, and the next tick judges again,
so a session whose prefix grows past break-even resumes pinging. Observed live
(2026-08-21): a mandatory-reasoning endpoint reasons on a zero-cap ping, ~4k thinking
tokens per ping, billed as output. A runtime check rather than a provider gate, so it
also catches any endpoint that stops honoring the cap; the offending ping's usage is
still recorded.

**With prices**, a ping is affordable iff its completion cost is less than the
cold-read premium it avoids, over a margin: `completion cost < prefix × (prompt price −
cache-read price) / 2`. The completion cost is the receipt's inline
`completion_usd` when the response billed one, else the discarded tokens at the
completion price. The margin (`PREMIUM_MARGIN`) is 2 because the ping goes out at four
fifths of the cache lifetime, before anyone knows the session would have idled past
it: the saving is realized only when the cache would have lapsed, so the cost must fit
in half of it. On z-ai/glm-5.3-flash ($0.15/M prompt, $0.50/M completion, $0.03/M cache
read) a 10k-token ping (~$0.005) is affordable against a 200k prefix (premium ~$0.024).

The prices are stored in `ModelCapabilities.prices` (`TokenPrices`, per-token USD; transport-only,
never logged or projected), parsed from the endpoint listing boot already fetches for
the ceilings: `pricing.prompt`, `pricing.completion`, `pricing.input_cache_read`. They
differ per upstream and routing is unpinned, so the aggregation errs toward not pinging:
among the endpoints that price a cache read (after the `--upstream` pin narrows the
set, as for the ceilings), the one with the **smallest** premium supplies the prompt and
cache-read prices and the **largest** completion price supplies the completion price.
An endpoint without a cache-read price has no premium to weigh and contributes nothing.

**Without prices** (Anthropic direct, custom endpoints, an OpenRouter model whose
endpoints list no cache-read price) the rule is the token ratio: a ping is affordable
while `discarded tokens × 100 < prefix tokens`. An output token costs about 50× a
cache-read token on Anthropic and 25–100× across providers; 100 is that 50 times a
margin of 2. It compares output with the cache-read price rather than the premium, so
it over-weighs output where that price is far below the output price's usual multiple,
which is why the priced rule exists. A ping that discarded nothing is affordable on
either rule, including an endpoint that reports no usage. Pinging with thinking
disabled is not an escape: changing thinking parameters invalidates message-level cache
on Anthropic, so that ping would refresh nothing — which is why the ping sends the
turn's own thinking (above).

The stance is published as `usage.keepalive_skipped` (docs/control-api.md) and shown in
the TUI sidebar: `discard` with the last ping's output, its cost, the prefix, and the
premium; `rejected`; or `exhausted`. The stderr line marks only the transition into and out of
skipping, not every tick. The triage lineage's keepalive publishes its own stance as
`usage.triage_keepalive_skipped`, with the same reasons and the same transitions.

A failed ping is classified by HTTP status (`api::KeepaliveError`, which stores
the status structurally rather than in its message). An invalid-request-class 4xx
is **terminal for the session's keepalive** (the one stance that does not end: the loop
stops and `usage.keepalive_skipped` is `rejected`) — the upstream rejected the request
itself, so the next tick would be rejected identically, and retrying only reprints
the same line for the life of the pause. 408 and 429 describe the moment rather
than the request; they, 5xx, and network failures are retried — except a failure
whose body identifies a terminal condition
(`api/failure.rs`, e.g. the Codex backend's 429 `usage_limit_reached`). That one
holds until a reset hours away, so the keepalive stops pinging and publishes
`exhausted` with the refusal and its `resets_at`, until the next real turn: that
turn is the first request that can find the limit lifted, and a turn that fails
on it stalls the loop on its own account.

A retry is never faster than the ping interval: the loop schedules the next
attempt a full interval after the failure, and the checks in between send
nothing. The deadline is the loop's own, separate from the touch clock, since a
failed request refreshes nothing; without it, the check cadence (a quarter of the
interval, capped at 20s, above) would resend the whole context on every check for
as long as the upstream stays down.

On the streamed dialects a ping whose own output cap cuts a tool call is accepted
rather than failed, provided the response carries accounted input usage — prompt
tokens counted with the cache reads and writes, so a fully cached ping qualifies
(`cut_at_the_cap`). The ping exists to touch the cache and return usage, and the
cut is the cap's doing; the acceptance is the ping's alone, since a real turn
fails on the same response, a call whose arguments the cap cut being one no turn
can execute. Every other mark still fails the ping: a `response.failed` answer,
a stream that never finalizes, an operator's interrupt, and a terminal condition
the provider named.

The prefix bytes sent by a keepalive must be byte-identical to what a real turn
sends, or the ping writes a new cache entry instead of refreshing the live one.
`Client::keepalive` takes a request (`api::SentRequest`) carrying the same turns,
`tools`, and `tool_choice` the loop uses, and reuses the same `system` prompt from the
client, so identity is structural rather than a fragile string comparison.

### The ping ends on a user turn

Before placing the breakpoint, the loop drops trailing assistant messages until
the tail is a user-role message (tool results project as user role), on every
dialect. A session idles in exactly the state that produces a model-turn tail: a
settled session's log ends with the closing prose, and a session parked at an
approval gate ends with the `Assistant` entry carrying the awaiting `tool_use`,
its result not yet in the log. Current Anthropic models and Google-backed
endpoints reject a request ending with a model turn
([Every request ends on a user turn](#every-request-ends-on-a-user-turn)), so an
unlopped ping fails on those endpoints during precisely the idle it exists to
cover.

Lopping loses no cache: the trailing model turn was the last response's *output*
and has never been sent as input, so the live cache entry already ends at the
previous trailing breakpoint, and the lopped ping is a full read of it. A log
that lops empty (nothing but model turns, or nothing at all) skips the ping
rather than sending an empty `messages` array.

This is a transport-side transform on the ping only. The projection is untouched
and its byte-stability pins do not move.

### Metrics cell

`Session` holds a transport-only metrics cell: the latest `Usage`, cumulative
totals, two monotonic `Instant`s, and one wall-clock stamp. Two clocks, two
jobs: the `Instant`s drive *interval* logic (when to ping, when the keepalive cap
is reached), where a monotonic clock is correct because an NTP step must not move
a deadline; the wall stamp is what clients read. Neither is included in the projection.
`GET /state` includes a `usage` block with `last`, `cumulative`, and
`last_request_at` — an **absolute** instant rather than an elapsed count, because
a field that ticks with the clock would make the level-triggered `usage` topic
re-emit forever (docs/control-api.md). Clients subtract from their own clock.

The triage's usage is folded into the metrics cell's totals. Whether it stamps the
cache-touch clock depends on where it ran: a triage on the agent's own client
(`triage = "Shared"`) reads the main prefix and refreshes it, so `record_triage` stamps the
clock as a turn does; a triage on a separate triage client has a prefix of its own and
does not. Turns and keepalive pings always touch the main prefix
(`RequestOrigin::touches_main_prefix`); a shared triage's `usage.jsonl` line has
`main_prefix: true` (omitted when false) so a restarted host and `efference dev cache`
make the same call. Without the stamp, a cold read paid at a shared triage
leaves the clock on the earlier turn, and the next turn's cold check parks again.

### keepalive_loop: two clocks

`keepalive_loop` is spawned by the session runtime, once per armed cache lineage
(`KeepaliveSpec`, `CacheLineage`). It fires `Client::keepalive` when the cache nears
eviction at idle. This section describes the main lineage; the triage lineage's loop
is the last section of this file.

Two clocks keep this correct:

- **Cache-touch clock** (main lineage) — stamped by `record_request` for real turns, by
  `record_triage` for triages on the agent's own client, and by `record_keepalive`.
  Tracks when the main prefix was last read; the cache is
  believed cold once it is older than the provider's cache lifetime
  (`keepalive::believed_cold_since`, backlog: cold-session.md).
- **Real-turn clock** — stamped by `record_request` and `record_triage`, never by
  a ping. Tracks when a real turn last occurred.

Both are seeded from `usage.jsonl` when a session's host attaches the record, from
the last request that touched the main prefix (a turn, a ping, or a line marked
`main_prefix`) and the last request that was not a ping. A restarted host
therefore keeps pinging a cache its predecessor kept warm, and a resumed session's
cache is judged by when it was last read, not by when the host started.

A keepalive refreshes the TTL (`record_keepalive` stamps the touch clock) but
does not reset the give-up deadline (the real-turn clock is untouched). This
prevents a keepalive loop from keeping itself alive forever. A failed ping stamps
neither clock: the next attempt falls due a ping interval after the failure, on
the loop's own deadline (above), so a failing upstream leaves both the cache
belief and the give-up cap where the last real request put them.

The loop pings when the touch clock exceeds the configured interval
(`[transport] keepalive-interval`, above) and stops once the real-turn clock exceeds `CAP` (30
minutes of genuine idle). The next real turn starts the pings again. Past that threshold, one cold cache read on resume
is cheaper than indefinite pinging. During active work, real turns keep the
touch clock reset and the keepalive never fires.

Each stop is recorded in the session log as a `KeepaliveStopped` entry
([log-and-projection.md](log-and-projection.md)): `idle_cap` when a check first finds the
session past the cap and a ping has gone out since the last real turn, and `rejected`, with
the refusal, when the loop ends on a permanent rejection. A loop that sent no ping in that
time stopped nothing and records nothing at the cap: a session opened when it was already
past it, an interval longer than the cap, or pings all withheld by the affordability check. The `discard` and `exhausted` stances are not recorded there.

### The triage lineage's keepalive

Where the triage model is the session's own, its requests write a second cache the main
loop does not keep warm. A second `keepalive_loop` (`CacheLineage::Triage`, built by
`KeepaliveSpec::triage`) keeps it warm under the main loop's rules, on every dialect. Its
ping is the last request the lineage actually sent, ending at its cache point, stored when
sent and re-sent byte for byte (`api::SentRequest`, `Session::store_triage_request`):

- **Where the primer plants** (`Client::plants_primer`: a Responses lineage with an
  implicit cache, the Codex backend among them), the stored request is the last primer
  that planted: the text view's history under the triage's `tools[]` and forced `retain`
  (`TriagePrimerOutcome::request`). The ping refreshes the point the primer planted; a
  result triage after it writes a resume point at its own end, which the ping does not
  refresh.
- **Every other own triage client** stores its last result triage's request, ending at
  its last breakpoint (`SentRequest::through_last_breakpoint`): the end of the text
  view's history ([triage.md](triage.md)). The current step, the riders, the ask, and any
  in-fork retry tail after it are dropped. A triage that got a response stores its
  request whether or not its verdict was usable — the request wrote the prefix either way
  — so a held triage stores too (`HoldOutcome::sent`, `HoldFailure::sent`). The title
  peek is not stored.

The ping is the stored request as sent, never a re-projection. `Client::complete` records
when a model refuses a forced `tool_choice` and sends later forced requests as the
fallback (`auto`, `forced_choice_instruction` appended, thinking off — or adaptive at
`low`, where the thinking-off recovery's record replaces that spelling), while
`Client::keepalive` sends the request it is given; a rebuilt forced ping to such a model
would draw a 400, which `is_permanent` treats as terminal, and on Anthropic a different
`tool_choice` or thinking setting misses the message cache. So the triage reads back the
form its last attempt took (`Client::sent_form`, after the round trip: the lesson is
learned only by a fallback that succeeded), and a stored fallback request
(`SentRequest::unforced`) is pinged on the fallback's client, `auto` and thinking off
unless the recovery's record replaces that spelling, in which case the ping sends
adaptive at `low` as the request did. The fallback's instruction rides after the
breakpoint and is dropped with the current step.

- **Arming.** Armed off the triage client's prompt-cache policy (`Triager::keepalive_client`,
  `PromptCachePolicy::is_supported`), the check the main keepalive arms on: a triage
  model reporting no cache is not pinged. Not armed on a shared triage, whose requests
  use the main prefix that the main keepalive keeps, or at interval zero. With nothing
  stored yet there is no ping.
- **Clocks.** The triage touch clock is stamped by a primer, by a result triage on the
  own client, and by the ping (`RequestOrigin::touches_triage_prefix`,
  `Session::record_triage`, `Session::record_triage_keepalive`). Idle triage runs on the
  agent's client and does not stamp it. The real-turn clock is the main lineage's, so a
  triage ping does not reset the give-up cap. The cadence is `[transport]
  keepalive-interval` when set, else four fifths of the triage provider's cache
  lifetime; zero turns both lineages off.
- **Folds.** A fold stamped after the stored request was sent drops it and empties the
  triage touch clock, as a fold empties the main one. The request's stamp is taken before
  its send, so a fold that lands during the send drops it as well.
- **Guards.** The output cap is the triage provider's (`Provider::keepalive_output_cap`).
  The affordability check uses the triage model's prices (carried from boot as
  `SessionBoot::triage_prices`) against the stored request's prompt tokens: the
  request's own until a ping reads it, then the last ping's, which read exactly the
  stored prefix. The terminal-rejection stop and the usage-limit pause apply as on the
  main lineage. Each lineage publishes its own stance: `usage.keepalive_skipped` for the
  main, `usage.triage_keepalive_skipped` for this one.
- **Record.** A ping is recorded under the `triage_keepalive` origin, with the main
  prefix untouched, so `efference dev cache` prices it apart from `keepalive`, and
  `ColdStreak` does not count it. The triage clock is not seeded from `usage.jsonl` on a
  restart, since nothing stored survives one: the first triage read after a restart is cold.

### Described connection session header

A described connection may set `session-header` to a validated HTTP header name. Inference POSTs send the endpoint’s stable session ID in that header when an ID is present; role-specific endpoints retain their separate IDs. The setting does not add a request-body cache key. Named providers keep their own headers.
