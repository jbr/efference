# Changelog

All notable changes to efference. Format follows [keep-a-changelog](https://keepachangelog.com).

## [Unreleased]

### Added

- The manual has [custom connection recipes](https://efference.net/custom-connections) for providers without a built-in connection.

### Changed

- The session log records when the cache keepalive stops, after thirty idle minutes or because the provider rejected its request.

- Outbound TCP connections (providers, MCP servers over HTTP) and the web bind's TCP listener use TCP keepalive, so a connection whose peer disappeared without closing it is closed instead of left open indefinitely.

- In the web client, notes about the session itself (title changes, resumes, archives, worktree events, refused images) are small unlabelled sentences, and the resume notice says that an empty message continues the session.

### Fixed

- Over HTTP/3, a connection to a provider or an MCP server that is served from another host checks the certificate against the original hostname, as HTTP/2 and HTTP/1.1 connections already did ([GHSA-wx7m-jcj4-mpg3](https://github.com/trillium-rs/trillium/security/advisories/GHSA-wx7m-jcj4-mpg3)).

- A direct Anthropic session no longer stops for good when Claude refuses its earlier thinking (after part of its history was summarized, an upgrade changed its tools, or it moved to a newer Claude model). The turn is sent again without the thinking that no longer matches, and the transcript has a notice about it.

- After a consolidation or compaction, a Claude session no longer sends the thinking of the turns it kept, which Claude refuses or ignores once the text before it is summarized.

- In the web client, after a host restart sent an open session's page back to the overview, the first click on that session's card opens it.

- In the web client, a running session's transcript stays where it is while you are scrolled up reading: older items fold when you return to the end instead of as new ones arrive.

- In the web client, signing in again after a device is revoked is no longer undone by another open tab, which erased the new sign-in and left the browser listed as two devices. The other tab continues with the new sign-in, unless it is already showing the sign-in page, in which case reload it.

- Python, YAML, Markdown, TOML and CSS are colored correctly in the web client. Text inside Python quotes was colored as code, and what followed a triple-quoted string, a YAML block or a CSS `@media` rule was colored wrongly.

- Token counts for Gemini on Google's own endpoint include its thinking, which was left out of the output count. A Gemini turn that spends its whole output limit thinking is reported as cut off at the limit instead of as an empty response.

- A new session on a model with a prompt cache no longer pays twice to store its opening, and neither does the first turn after a compaction: the request that writes the title is sent once the first response has started. The first title appears about a second later, on models without a prompt cache too, and a session archived before its first title arrives stays untitled until it is resumed and has another turn. When triage has a model of its own, its title request does not wait.

- When a connection to a provider drops or times out, the status line of the TUI and the web client names the cause while the request is retried, and the final error includes it (`connection lost <- timed out`). For the main, triage and spotter models, the session log also records each such attempt and the output limit sent with each request; for a decision-model spotter it records only how the request ended.

- A connected MCP client that leaves a chat room while watching it is told that it left, where it was sometimes told that it was no longer a member.

- You can enable notifications from App settings on the home page, even with no sessions open.

- Encrypted reasoning from Chat Completions providers (such as subq's `rt1.` traces) is shown as redacted thinking in the web client and the TUI, instead of as a block of base64 text, and is no longer streamed as thinking.

- After a host restart, a session that stopped at an unanswered question or a held gate has it open again at once, and one reply answers it; before, the first message was set aside and reached the agent after the answer. Anything else it stopped in the middle of waits for a continue or a message.

## [2026.12.0] - 2026-12-08

This release spans four areas: multi-agent and MCP coordination, richer reading in
the web client, smoother setup and login, and reliability and security fixes across
permissions, language servers, and large tool outputs.

Agents and connected MCP clients can now coordinate in shared project chat rooms and
exchange direct messages by readable handle, with Claude Code Monitor support and
paged transcript reads. In the web client, prose renders KaTeX math, relative
Markdown file links open directly in the Files viewer at cited lines, and hovering a
running task previews its recent output. Day-to-day setup is lighter too: new-session
forms suggest models from past launches, `efference connection <name> login` signs
ChatGPT connections in through the running host and automatically resumes waiting
sessions, and `efference setup` can now configure the web listener or a local file
credential store for headless Linux. Rounding out the release are saved previews for
large tool outputs, unified file and `efference://` resource tools, stricter
permission and secret handling, language-server and shutdown fixes, OpenCode Go
support, and provider default sampling (removing the `temperature` launch option).

### Added

- **Chat rooms and MCP direct messages:** Agents and connected MCP clients can
  coordinate in ephemeral chat rooms, with sessions and mounts in the same registered
  project sharing a default room across worktrees. Agents can also send direct
  messages to connected MCP clients using the readable handles shown in rooms (such
  as `claude-code/busy-harbor`), and Claude Code mounts can follow direct messages
  and joined-room activity together with Monitor.
- **In-host ChatGPT login:** `efference connection <name> login` signs a ChatGPT
  connection in through the running host using a device code you can enter from any
  device, with no browser required on the host machine. Running it on a working
  connection switches accounts, and sessions waiting on an expired sign-in resume
  automatically once the new sign-in is stored.
- **Learned model defaults:** The web and terminal new-session forms now suggest
  models based on successful past launches (including delegates), taking the selected
  main model into account for spotter and triage suggestions.
- **Clickable file links with line highlights in the web client:** Relative Markdown
  links in replies (such as `[notes](docs/notes.md)`) open directly in the Files
  viewer at `/sessions/<id>/tree/<path>`, with link-target tooltips on hover and
  external links opening in a new tab. Line and range fragments (`#L42`, `#L42-L48`)
  highlight and scroll to the target — opening Markdown files in source mode — and
  stay intact across reloads and copied links.
- **Math rendering in the web client:** Prose renders TeX math with KaTeX (`$…$` and
  `` $`…`$ `` inline; `$$…$$` and `math` fences for display), leaving prices and shell
  variables untouched, treating `\$` as a literal dollar, loading KaTeX on demand, and
  falling back to source on invalid TeX.
- **Running-task previews in the web client:** Hover or focus a running-task shortcut
  in the footer to preview its command and recent output without opening the
  inspector.
- **Web listener and headless Linux storage in `efference setup`:** Choose "Web
  listener" in `efference setup` to enable the web client on loopback or over HTTPS
  with an existing certificate without hand-editing `[host]`. On Linux machines
  without Secret Service, setup can store credentials in an opt-in, owner-only local
  file (`[secrets] store = "file"`, obfuscated rather than encrypted).
- **Per-session triage selection:** `efference control create`, `agents__create`, and
  the MCP `create` tool now accept options to configure result triage for a new
  session: `--triage-shared` runs triage on the main model's client, and
  `--triage-model <connection>/<model>` names a separate triage model.
- **Worktree reporting on archive:** `agents__archive` now reports whether the
  agent's worktree was removed, kept, already absent, or could not be cleaned up,
  including its path and reason when applicable.
- **OpenCode Go support:** OpenCode Go can be configured as a custom Chat Completions
  connection with a stable session header and advertised model limits.
- **Third-party license notices:** `efference licenses` prints notices for built-in
  Rust crates, web packages, grammars, fonts, themes, and bundled artifact libraries.
  Release archives include `THIRD-PARTY-LICENSES.txt`, and the web client's app
  settings link to `/licenses`.

### Changed

- **Provider default sampling (`temperature` removed):** New sessions now use the
  provider's default sampling. The `temperature` option is removed from the TUI and
  web launch forms, CLI launch flags (`--temperature`), `agents__create`, and the
  session-creation API; scripts or clients that still send a non-null `temperature`
  are refused before launch with a message to remove it (omitting the field or sending
  `null` continues to work). Resumed sessions keep their previously recorded
  temperature where accepted, except on direct Anthropic connections, which now use
  API version `2026-10-21` and sample at the default. OpenRouter and custom Messages
  endpoints are unchanged.
- **Saved previews for large tool outputs:** Tool results over 8 KiB are now kept in
  the transcript as a head-and-tail preview, with the full output saved to a file
  beside the log (up to 2 MiB) so agents can read specific sections back with ordinary
  file tools. Results that must arrive whole — replies with attached references and
  results carrying a retry token — are unchanged.
- **Unified file and `efference://` resource tools:** `read` now accepts
  `efference://` resources and files in the same call, supporting the same line ranges
  and `max_length` on resources. `list` and `search` also accept `efference://` paths,
  allowing agents to list `efference://guide/` with descriptions or search guide text
  alongside project files.
- **Paged agent transcript and process output reads:** Reading an agent's transcript
  now returns pages of at most 40 conversation lines or 4 KiB — starting at the newest
  page and continuing from where the previous read stopped (including across
  parallel-call boundaries), while `tail` and `since` leave your place intact. Process
  output reads likewise default to a short page with a cursor for earlier output and
  an option for larger pages.
- **Tighter, live-reloaded permission review:** The permission spotter now receives
  your `[commands]` rules (holding `deny`-covered commands unless you or a supervising
  agent asked for them, and scoping `clear` to the matched command) and picks up live
  edits to `spotter-notes` on its next decision without restarting the session. The
  `jev` spotter inspects more shell constructs (loops, `if`/`case` blocks, subshells,
  functions, `$(…)`, quoted or braced `$HOME`, long commands, and unparseable
  commands) as well as writes into read-only grants. `lsp__definition` and
  `lsp__references` now clear without review only when starting inside readable
  grants, and the spotter reviews language-server queries whose `workspace` is outside
  your grants.
- **More forgiving file tools:** `write` accepts `content` as an alias for `contents`,
  and `search` falls back to literal text when given a pattern that is not valid
  regex, reporting which patterns were matched literally.
- **Quieter session resumptions:** Restarting the host or reopening an archived
  session no longer sends a resumption notice to the model; the notice remains in the
  operator transcript.
- **And more:** `efference setup` uses the same inline terminal prompts, key bindings,
  and TUI theme as the new-session picker; `efference check` warns when command or
  path rules are configured for disabled tools; `--help`, setup, fresh user configs,
  and unknown-key errors link to the manual at efference.net; the `DarkNeon`
  terminal theme is no longer built in; and a connection's model list is re-read after
  12 hours rather than a day.

### Fixed

- **ChatGPT sign-in, providers, and cost accounting:**
  - When OpenAI ends a ChatGPT sign-in, the host stops retrying every five minutes,
    marks the connection as needing login, and holds affected sessions ("waiting for
    login on `<connection>`") until you sign in again — including sessions that could
    not reopen at host start. Rate limits at renewal no longer end a sign-in,
    switching accounts uses the new account, and the host can start with no sign-in
    stored.
  - Generation-cost lookups use the issuing connection, OpenRouter permission-spotter
    costs include both requests and reported inline costs, and connections without
    per-request accounting no longer inflate the unpriced count.
  - Routine request attempts that recover through a forced-tool-choice fallback no
    longer log warnings or errors in the daemon log.
- **Language servers:**
  - Language servers now start in the environment of the session that first uses a
    project rather than the host's, fixing `PATH` lookup failures when the host runs
    under `launchd` or a different shell.
  - Language servers exclude gitignored directories, hidden directories, and efference
    session directories, preventing `rust-analyzer` from burning CPU or failing on
    `node_modules` and session worktrees.
  - Language-server stderr no longer appears in the host log by default, and language
    servers stop cleanly when the host exits.
- **Security, web listener, and secret handling:**
  - Secrets printed by running background processes are now masked before triage sees
    them, and secrets in stdio MCP server `env` tables are masked in the session log
    when their names match mask rules such as `*_TOKEN`.
  - OAuth sign-in and token refresh no longer follow redirects on requests carrying
    authorization codes, refresh tokens, or client registrations; metadata discovery
    refuses redirects that end on remote plain `http`.
  - The web listener binds the resolved address checked at startup (preventing DNS
    changes from moving a plaintext listener off loopback), validates `public-url` as
    a plain origin, refuses non-loopback `http://` `public-url` values on a plaintext
    listener, and validates TLS certificate/key pairs in `efference setup` and at host
    startup instead of crashing on launch.
- **Host, process, and session reliability:**
  - Archiving or shutting down a session while a foreground command is running now
    kills the command instead of hanging.
  - A second shutdown signal kills all child process groups owned by the host
    (foreground and background commands, stdio MCP servers, and language servers)
    within a two-second window before exiting.
  - `[env]` `cmd` and `op://` entries enforce their 120-second timeout even when a
    spawned process keeps its output open, and fail with a diagnostic when shell
    startup chatter corrupts a variable name.
  - Finished sessions release their log lock immediately, even if a spawned child
    still holds an inherited file descriptor.
  - Improved result-triage reliability in long sessions and multi-result batches by
    accepting unambiguous unlabelled verdicts, naming each result's call, and placing
    triage tools first.
- **Multi-agent and MCP mounts:**
  - An MCP mount that survives a host restart registers on demand on its first send
    and renews its identity once if refused, without requiring a room call first.
  - Ordinary messages from connected MCP clients arrive as inbox notes when a session
    is waiting on a question, without answering the question.
- **Web client and TUI:**
  - The TUI theme picker saves the theme confirmed with `Enter` to `[tui] theme` in
    your user config, preserving comments and other settings.
  - Cancelling `efference setup` after credentials were already saved or removed now
    lists those changes instead of saying nothing was written.
  - In the installed iOS web app, tapping a notification requests a reconnect before
    focusing the session window.
  - Web transcripts clear completed thinking and command previews on reconnect
    catch-up, keep floating permission controls clear of visible inline command cards
    while scrolling, render archive and image-refusal notices instead of raw JSON, and
    keep queued `@session` references clickable with a single `@`.

## [2026.11.0] - 2026-11-25

This release focuses on making day-to-day work in efference smoother and quieter:
richer composer input in the web client, more accurate permission review with fewer
unnecessary stops, faster tool-output triage, and MCP resource support.

In the web composer, you can now reference files, directories, and other sessions
inline with path and `@` completion, and paste, drop, or pick files and images right
into a message — referencing a path automatically grants the session access when you
send. Behind the scenes, both permission spotters now review calls with the full
session conversation and managed-worktree context, cutting down false escalations,
while result triage uses lower reasoning effort without breaking prompt caching.
Rounding out the release are MCP resource tools, agent model discovery, installed
web-app shortcuts, shared worktree lifecycles across hand-offs, proxy support, and
provider compatibility fixes for Gemini, Claude, OpenRouter, and HTTP/3 endpoints.

Starting with this release, efference uses [Calendar Versioning (CalVer)](https://calver.org/)
— `YYYY.M.N` (year, month, and zero-based release number within that month) — rather than
semantic versioning. Semver's major/minor/patch compatibility levels are designed for
libraries, not a standalone binary where there is just one size of release. Durable files
on disk (configuration and session logs) keep a migration or compatibility path across
upgrades (with published deprecation windows if a format is ever retired), while running
components are only guaranteed to be compatible within the same version — restart the
host after upgrading rather than mixing a client from one release with a host from another.

### Added

- **Inline file, folder, and session references:** In the web composer, complete host
  paths and `@session` handles into inline chips (`Tab` or `Enter` opens a folder or
  inserts a reference without sending) and paste, drop, or pick files and images
  directly into your message. Referencing a file or directory grants the session read
  access — or read and write, when toggled on the chip — once the message is sent.
  Sent messages display reference chips and inline images with a lightbox, and the TUI
  preserves references when recalling a message rather than flattening them.
- **MCP resources:** Declared MCP servers that expose resources automatically get a
  `resources__<server>` tool so your agent can list and read them. Controlled in
  `[tools]` via `"resources.<server>"`.
- **Agent model discovery:** Your agent and external MCP clients can read
  `efference://models` to discover available model slugs, capabilities, and known
  prices, with filtering and pagination.
- **Installed web-app shortcuts and session creation:** Cycle session tabs (including
  sessions in the overflow menu) with platform keyboard shortcuts, start another
  session in the same project from the `+` button on the tab bar, or press `Cmd+N` to
  open a new session from anywhere in the installed web app.
- **Host-upgrade reload banner:** Open web tabs detect when the host is running a
  newer build and offer a reload instead of continuing with stale client assets.
- **HTTP proxy support:** Outbound HTTP requests honor `http_proxy`, `https_proxy`,
  `all_proxy`, and `no_proxy` (and their uppercase equivalents, with lowercase taking
  precedence).
- **Automatic suffixing for taken session names:** Requesting a session name that is
  already in use picks the next free suffix (`foo-1`, `foo-2`, …) instead of failing.
- **`spotter-notes` in `efference.toml`:** Replaces `watch-for` (which is still
  accepted) so you can give the permission spotter both cautions to look out for and
  routine facts about your project.

### Changed

- **More accurate permission review:** Both permission spotters now evaluate tool
  calls with the full session conversation (attributed by operator, supervisor, and
  agent), unclipped tool schemas, supervision relationships, and managed-worktree path
  rules. The decision spotter (`jev`, now defaulting to `jev-1.14.0`) weighs reasons to
  allow against concrete hazards, and the prose spotter retries once if a reasoning
  model hits its output cap or finishes without a verdict instead of escalating
  straight to you.
- **Quieter multi-agent archiving:** Archiving a session that an agent supervises now
  clears without a permission spotter request.
- **Faster, cheaper result triage:** Tool-result triage uses lower reasoning effort —
  keeping the agent's prompt cache intact when sharing the agent's model (falling back
  automatically if a provider splits caches by effort), and disabling thinking or
  using `low` effort on a separate triage model.
- **Shared worktree occupancy:** Archiving a session no longer deletes a managed
  worktree that another session (such as a hand-off successor) is still using. The
  worktree is retired only when its last occupant is archived, and resuming a former
  occupant restores it at its original path.
- **TUI approval gates and artifacts:** Approval gates in the TUI now show who
  escalated a call and their note, matching the web client. Artifact fences in the TUI
  note that they render in the web client instead of linking to broken loopback pages.
- **And more:** `efference --version` includes the git revision and build profile;
  interactive setup links to the Credentials manual beside API key choices; and
  `efference control settle --help` notes that omitting `--agent` targets the sole
  live session in the current directory.

### Fixed

- Failed session log writes roll back partial entries so a later append cannot
  corrupt the log. If rollback itself fails, the writer refuses further appends.
- **Provider compatibility:**
  - Long inference requests to HTTP/3 providers (such as Google) no longer drop after
    ~30 seconds of silence while waiting for a response.
  - Parallel tool calls from Gemini's OpenAI-compatible endpoint (streamed without
    indices) now stay separate instead of merging into malformed arguments.
  - Newer Claude models that reject turning thinking off retry once with adaptive
    thinking at low effort, including for permission spotter calls.
  - OpenRouter main turns cap requested output tokens at 65,536 to avoid unnecessary
    credit refusals.
  - Removed false-positive truncation errors caused by providers' prompt-token
    accounting, and documented Ollama context-window configuration in the manual.
- **HTTP MCP server mounts:** Fixed intermittent `connection aborted` failures over
  HTTP/2 SSE connections; mount errors now name the pending JSON-RPC method.
- **Web client reconnection and polish:**
  - Links to sections on the same gallery page scroll to the section and update the URL.
  - Stale connections are detected on window focus, page restore, and notification
    taps so pending questions appear without waiting for a timeout.
  - Installed web windows show the app name before the session title, while regular
    browser tabs show it after.
  - Typing a `~` path in the new-session form selects the matching saved location
    instead of showing a duplicate.
- **Worktree and directory handling:**
  - Failed or cancelled worktree creation no longer leaves behind broken checkouts
    that interfere with later sessions.
  - Resuming a session from a symlinked path or alternate macOS case spelling
    (`/users/…` vs. `/Users/…`) now works reliably.
  - Recent locations no longer list a directory twice after it gains an
    `efference.toml`.
- **Host, loop, and TUI reliability:**
  - Approval tools recommend leaving the optional note blank for routine approvals;
    use it when the agent needs additional guidance.
  - Interrupting a turn immediately cancels an active retry wait for both the main
    request and result triage.
  - Failed cache keepalives wait a full ping interval before retrying, and streamed
    keepalives accept accounted input usage when the output cap cuts off unused tool
    arguments.
  - Partially written session-log entries are rolled back before the next append is
    accepted.
  - `efference --host` refuses to start when another host is already answering its
    socket, and exits with an error if the web bind fails instead of silently serving
    the Unix socket alone.
  - The TUI shows a compact upstream error indicator even when a failure has no HTTP
    status.

## [0.1.1] - 2026-11-01

- The source is public at [github.com/jbr/efference](https://github.com/jbr/efference), under MIT OR Apache-2.0.
- Release archives have a GitHub build-provenance attestation, checked with `gh attestation verify`.
- Fixed the TUI's policy drawer, which never showed pending config proposals.
- Fixed the web client labelling a process with no pid as "pid null".
- Fixed an archived session leaving the session list before its archive was recorded; an archive request now returns once the session and the agents it ends have left.
- Fixed an interrupt pressed just before a model request started taking effect only after that request finished.
- Fixed waiting for a session to settle: it could answer while a queued turn was starting, or wait out its timeout when an agent's message was delivered to a paused session.
- Fixed project setup writing a `.gitignore` in a directory that is not a git repository.
- Clients find the host only at `~/.efference/host.sock`; a project's `.efference/host.sock` is no longer consulted, which also stops `efference` in the home directory listing each session twice. A host bound elsewhere is reached with `--host-socket`.
- A session directory may be typed as `~` or `~/…`, read as the host's home directory.
- The new-session forms offer "Start in its own worktree" only in a directory that can start one: inside a git work tree whose `HEAD` resolves.
- With one connection, the model picker opens on that connection's models instead of a one-row list of connections.
- Fixed the web client's composer input keeping the previous theme's colour after the system switched between light and dark, and not showing its focus colour in Lilac.

## [0.1.0] - 2026-10-27

- Reworked the manual around first use and reader tasks, with descriptive navigation and technical limits kept alongside the choices they affect.
