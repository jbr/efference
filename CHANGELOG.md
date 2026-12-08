# Changelog

All notable changes to efference. Format follows [keep-a-changelog](https://keepachangelog.com).

## [Unreleased]

### Added

- `efference connection <name> login` signs a ChatGPT connection in through the running host: it prints a page and a short code, opens the page, and waits while you enter the code there, from any device. The connection needs no browser on the host's machine, a waiting session continues once the sign-in is stored, and running it on a working connection switches account. A connection that needs login now names this command instead of `efference setup`.
- On a Linux machine with no Secret Service, `efference setup` can keep keys and sign-ins in a local owner-only file (`[secrets] store = "file"`). It is opt-in, and the contents are obfuscated, not encrypted.
- `efference setup` can turn on the web client: choose "Web listener" to serve it on this machine's loopback address, or over HTTPS with a certificate you already have, without editing `[host]` by hand.
- `agents__archive` reports whether the agent’s worktree was removed, kept, already absent, or could not be cleaned up. When a checkout was present, the result includes its path and, where applicable, why it was kept or what failed.
- Top-level `efference --help`, setup's closing message, a new user config's header, and the error for an unknown config key link to the manual at efference.net.
- `efference control create`, `agents__create` and the MCP `create` tool can choose result triage for the new session: `--triage-shared` runs it on the main model's client, and `--triage-model <connection>/<model>` names a separate triage model.
- A tool result over 8 KiB is now kept as a preview: its first and last lines stay in the session transcript, and the whole output is saved as a file beside the log, named in the entry so the agent can read it back with the ordinary tools. The agent is told wherever the result appears that it saw a preview and where the rest is, or why nothing was saved. Past 2 MiB the saved file holds the head of the output, with the entry counting what no file holds. Results below the trigger are unchanged, as are the two results that must arrive whole: a reply carrying attached references, which stays under the single-result cap instead, and a result containing a retry token.
- Agents and connected MCP clients can coordinate in chat rooms. Sessions and mounts in the same registered project share a default room across worktrees. Claude Code can follow room activity with Monitor.
- Agents can send direct messages to connected MCP clients using the readable handles shown in chat rooms, such as `claude-code/busy-harbor`. Mounts can read them with `wait` or follow direct messages and joined-room activity together in Claude Code Monitor.
- Hover or focus a running-task shortcut in the web client to preview its command and recent output without opening the inspector.
- Relative Markdown links in the web client, such as `[notes](docs/notes.md)` in a reply, open the file in the Files viewer. Each file has an address, `/sessions/<id>/tree/<path>`, so opening a link in a new tab or copying it works. Links to other sites open in a new tab. Hovering a link shows where it goes: a file's path, or the address of an outside link.
- A web file link can name a line (`#L42`) or an inclusive range (`#L42-L48`): the Files viewer highlights and scrolls to it, and the address keeps the fragment, so a new tab, a copied link, or a reload lands on the same target. A Markdown file opens in source mode for a valid target, so a blank or frontmatter line highlights exactly. A target outside the file, a reversed range, or an unrecognized fragment opens the file with no highlight.
- The web client renders math in prose with KaTeX: `$…$` and `` $`…`$ `` inline, `$$…$$` and `math` fences for display. Prices and shell text such as `$4 or $10` and `$HOME/$USER` stay as written, `\$` is a literal dollar, KaTeX loads only when a formula appears, and invalid TeX shows its source.
- OpenCode Go can be configured as a custom Chat Completions connection with a stable session header and advertised model limits.
- A delegate’s turn-done notice reminds the supervisor to archive it when no further work is needed.
- `efference licenses` prints the licence notices for the third-party software built into efference: Rust crates, the web client's packages, grammars and fonts, and the built-in artifact libraries, themes and syntax definitions. Each release archive includes them as `THIRD-PARTY-LICENSES.txt`, and the web client's app settings link to the same text at `/licenses`.
- The web and terminal new-session forms suggest models based on successful past launches, including delegates. Spotter and triage suggestions take the selected main model into account, and starting a session uses the choices shown in the form.

### Changed

- Restarting the host or reopening an archived session no longer sends a resumption notice to the model. The notice remains in the operator transcript, and recovery is unchanged.
- **Resources and files in one `read`:** A `read` can name `efference://` resources and
  files together. Each is answered in its own frame, and a resource takes the same line
  ranges and `max_length` a file does. Before, a mixed call was refused whole.
- **Resources can be listed and searched:** `list` and `search` accept `efference://`
  paths. `list efference://guide/` shows each guide with its one-line description, and
  `search` matches guide text, alone or beside files.
- New sessions use the provider default sampling. The temperature control is gone from the TUI and web launch forms, `--temperature` is gone from the CLI launch options, and `temperature` is gone from the `agents__create` tool and the session-creation API. A script or client that still sends a non-null value is refused before launch with a message to remove it; omitting the field, or sending null, is unchanged. A session recorded with a temperature before this change keeps it when resumed on a model that accepts one, and the stored setting is not rewritten.
- New sessions prompt agents to use LaTeX math and relative Markdown file links in replies, and `@agent-name` and `#room-name` when referring to agents and rooms.
- New sessions with both built-in symbol lookup tools prompt agents to start known-symbol lookups with the language server. Resumed sessions keep their original preamble.
- `efference setup` asks its questions with the same terminal prompts as the new-session picker, so Ctrl-N/Ctrl-P, the line-editing keys and your TUI theme work the same in both.
- A running session picks up edits to `spotter-notes` in its config file for the spotter's next decision, including removing notes and clearing the list.
- The permission spotter is shown your `[commands]` rules when it judges a shell call. It holds a call that runs a command a `deny` rule covers unless you or a supervising agent asked for that action, and a `clear` rule counts only for the command it matches.
- The `write` tool accepts `content` as another spelling of `contents`, so a model that uses it no longer has to send the file again.
- `search` treats a pattern that is not valid regex, such as `fn new(`, as literal text instead of rejecting the request, and says which patterns it searched that way.
- Reading an agent's transcript now returns a page of at most 40 conversation lines or 4 KiB. The first read is the newest page; each later read continues where the last page stopped, so catching up on a busy agent arrives a page at a time. A page that ends inside a batch of parallel calls continues at the next call, and a message too large for a page is excerpted with the `seq` that opens it in full. Call lines show what the agent saw of a result rather than its total length. Peeking at the newest lines with `tail`, or jumping ahead with `since`, leaves your place for the next read.
- `efference check` now notes when command or path rules are configured but the corresponding shell or file tools are disabled.
- Process output reads now default to a short page, with a cursor for earlier retained output and an option for larger pages.
- Failed model metadata lookups now point to `efference://models` for checking model IDs, without hiding the provider error.
- The direct Anthropic connection uses API version `2026-10-21`. That version refuses sampling parameters, so a temperature recorded on an older session is not sent when that session resumes on the direct connection, and the model samples at its default. OpenRouter and custom Messages endpoints are unchanged.
- The jev permission spotter counts more shell commands as reaching outside your path grants: paths inside loops, `if`/`case` blocks, subshells, functions and `$(…)`; `$HOME` written in quotes or braces; every path in a long command; and commands it cannot parse. A write into a read-only grant, by shell redirection or by `write`/`edit`, also counts as outside. A held call outside your grants is cleared only when you or a supervising agent asked for it.
- The DarkNeon terminal theme is no longer built in.

### Fixed

- When OpenAI ends a ChatGPT sign-in, the host stops sending on that connection and reports that it needs login, instead of retrying every five minutes; signing in again with `efference setup` repairs a running host within a minute, and a host starts with no sign-in stored. A rate limit at renewal no longer counts as an ended sign-in, and a sign-in as another ChatGPT account sends that account.
- A session whose ChatGPT sign-in has ended now waits for a new sign-in and carries on by itself, rather than stopping until it is continued: its turn, result triage and permission spotter resume once you sign in again, and a session that could not reopen at host start for that reason reopens then. Meanwhile it shows "waiting for login on `<connection>`"; an interrupt ends the wait.
- The daemon no longer warns or logs errors for routine request attempts that recover through a forced-tool-choice fallback. Unpriced generation lookup details are available at debug level; terminal failures and cost estimates still report as before.
- Generation-cost lookups use the connection that made the request. Session totals include billed costs from supported connections, and connections without per-request accounting no longer add to the unpriced count.

- An MCP mount that survives a host restart can message an agent on its first send, without making a room call first: the mount registers on demand. If the restarted host refuses the mount's old identity before delivery, the mount renews once and resends; a send that fails without a definite answer is not retried.
- Language servers start in the environment of the session that first uses a project, the same one its shell commands get, instead of the host's. A host started by launchd or from another shell no longer fails to find them on `PATH`.
- Result triage accepts a verdict that lists its results without their labels when the count leaves no doubt which is which, and a triage of several results names the call each one came from. `retain` and `triage` are now first in the tool list, where models in long sessions find them more reliably.
- The web listener binds the address its `bind` name resolved to when it was checked, so a DNS change at launch cannot move a plain-HTTP listener off loopback.
- A TLS certificate or key the host cannot use (malformed, or a key that does not match the certificate) is refused by `efference setup`, and the host reports it as an error naming the file instead of crashing at launch.
- `public-url` must be a plain origin: a missing host, an invalid port, a user, a path, a query or a fragment is refused.
- A plaintext web listener refuses a `public-url` that names a non-loopback host over `http`, so an explicit remote `http://` URL now prevents the listener from starting. Configure HTTPS at the proxy in front of the listener and set the `https` public URL it serves; `http` remains accepted for `localhost` and loopback addresses.
- The local file credential store flushes its directories before a save or removal reports success, and reports a failed flush. If you cancel `efference setup` after it saved or removed credentials, its message lists them instead of saying nothing was written.
- The permission spotter holds a language-server query whose `workspace` is outside your grants unless you or a supervising agent asked for it, and a query whose input is not a JSON object is no longer cleared without review.
- An edit to a session's config file takes effect all at once, so no permission decision is checked against only part of it.
- The terminal interface's theme picker saves the theme you choose with Enter to `[tui] theme` in your user config, keeping its comments and other settings, and says so only once the file is written; Esc still writes nothing.
- `lsp__definition` and `lsp__references` clear without review only when the place they start from (the working directory, or the `workspace` and `path` the call names) is readable under your grants; other starts go to review. Their results are not filtered, and `lsp__rename` is unchanged.
- Third-party notices now include the dependencies bundled inside the built-in chart and diagram libraries. The scripts served to browsers point to `/licenses`.
- An environment hook that prints shell startup chatter into a variable name now fails with a diagnostic instead of silently importing the wrong name.
- rust-analyzer no longer runs at full CPU for tens of minutes in a project with a pnpm `node_modules` or session worktrees, printing `unable to start FSEvent stream`. The language servers now leave out directories that git ignores, hidden directories and efference's session directories.
- Language servers' own log lines no longer appear in the host's log by default; `RUST_LOG=efference::tools::lsp=trace` shows them.
- Stopping the host with Ctrl-C, pressed once or twice, or by closing its terminal no longer leaves language servers such as rust-analyzer running after it exits; they stop as soon as the shutdown begins, within a couple of seconds.
- A second shutdown signal now kills every child process group the host owns — running and background bash commands and stdio MCP servers, not only language servers — within one shared two-second window, then exits with status 1.
- The web transcript’s floating latest button now uses the same typeface as its prose.

- The web component gallery no longer scrolls sideways as a page on narrow screens.

- The installed iOS web app requests a reconnect before attempting to focus the session window when you tap a notification.
- The web transcript clears completed thinking and command previews when it catches up after a reconnect.
- Floating permission controls no longer overlap a visible inline command card while scrolling.
- The web transcript shows notices when a session is archived or a provider refuses images, instead of showing raw JSON.
- Session references stay clickable while a sent message is queued, and show a single `@` in completion and the transcript.
- A finished session releases its log lock immediately, even if a spawned child still holds an inherited file descriptor.
- Archiving or shutting down a session while a foreground command is running no longer hangs: the command is killed and the session ends.
- A `cmd` or `op://` entry in `[env]` can no longer hang session creation, resume or a config edit when a process it starts keeps its output open. The 120-second limit now covers the output as well as the command, and the error names the cause; a background process with its output redirected keeps running.
- A secret printed by a running background process is masked in what triage is shown, as it already was in the session log.
- A secret in a stdio MCP server's `env` table is masked in the session log when its name matches a mask rule such as `*_TOKEN`, as the same value under `[env]` already was.
- macOS builds from source, which store secrets through the `security` tool, refuse a secret containing a line break or one too long for a single `security` command line, with an explanation, instead of storing it cut short.
- A spotter on OpenRouter is charged in full in the session's cost: each spot's cost used to cover only one of its two requests, and the cost OpenRouter reports with each response was ignored.
- OAuth sign-in and token refresh no longer follow a redirect on the requests that carry the authorization code, refresh token or client registration; a redirect there is reported with its status and target. Metadata discovery still follows redirects, and refuses one that ends on plain `http` at a host other than this machine.
- Source builds include the default TUI theme even when the optional theme submodules are not initialized.
- Ordinary messages from connected MCP clients reach sessions waiting on a question as inbox notes, without answering the question. The tool instructions now name the `text` argument.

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
