# Beyond the first setup

What efference can do that is not part of every project's setup. Each section is offered
when something in the project, or something the operator says, points at it — not walked
through on every run. `efference://guide/new-project` is the setup itself.

## Driving efference from another agent harness

When the project shows another harness at work — a `CLAUDE.md`, a `.claude/` or `.cursor/`
directory, an `.mcp.json` — efference can be mounted in it as an MCP server. The other
harness then gets the tools a person has at the TUI: list sessions, start one in a
directory, send it a turn, read its transcript, resolve its approvals, end it. That is how
one harness supervises efference sessions or hands work to them.

The server is the `efference` binary itself: `efference mcp` speaks MCP on stdin and stdout.
For Claude Code, the project's `.mcp.json` has one more entry:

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

Other harnesses take the same command and arguments in their own MCP configuration. The
mount needs no running session or host to initialize. If the host is available, the mount
joins the registered project's default room at initialization. If the host is not running
then, the mount registers on its next outbound send or room call, so `message` works
without a room call first. Use `rooms__list` to see your rooms and your own public
address, the `<harness>/<pair>` name your posts and direct messages are attributed to. Use
`rooms__join` to join another room or create it if it does not exist.

To send a direct message, pass the recipient's public address as `agent` to `message`.
Find it in the recipient's room posts or presence notices. A handle can be reused after a
mount disconnects or the host restarts. Check current room presence before sending to a
handle from old history; the handle is not proof of the sender's identity. To receive
direct messages, use `wait`. In Claude Code, you can also call `rooms__list` with `follow: true`
and open the returned WebSocket URL with Monitor for direct messages and live updates from
your joined rooms. Closing Monitor does not leave the rooms. Use `rooms__history` to catch
up on room posts.

If the host restarts while the mount keeps running, the mount is not reachable again until
it registers: its next outbound send or room call does that. When a message carries an
identity the restarted host does not know, the mount registers once and resends it; a send
that fails without a definite answer is not resent. If your harness restarts instead, the
replacement mount tries to register at startup but may be given a different public address,
so call `rooms__list` to find the current one. A send to an address no live mount holds
fails rather than waiting, and the old direct inbox is not replayed.

`.mcp.json` belongs to the other harness, and is often committed. Write it only when the
operator says yes, merge into an existing file rather than replacing it, and show them the
result.

## Secrets the project's tools need

A session's commands start with the environment of whoever started the session. When a
project's own tooling needs a credential — a test suite that calls an API — the `[env]`
table can supply it at session start without it being written anywhere:

```toml
[env]
TEST_API_KEY = "op://Private/Test API/credential"  # resolved by 1Password at start
OTHER_TOKEN = { cmd = "pass show project/token" }  # any command that prints it
DEPLOY_TOKEN = { strip = true }                    # present in the environment, kept from commands
```

A value supplied this way is masked: it never appears in the session's log, even if a
command prints it. Names ending in `_KEY`, `_SECRET`, `_TOKEN`, `_PASSWORD`, or
`_CREDENTIALS` are masked by default wherever they come from. `strip = true` keeps a
variable out of every command the session runs — the right answer for a credential only a
person should use. `efference://guide/config-format` has the full table.

This is only for credentials the *project* needs. The keys efference itself uses to reach a
model live in the user-wide `~/.efference/config.toml`, not here, and are withheld from a
session's commands by default; a project whose own code calls the same provider opts one
back in with `NAME = { strip = false }`, which keeps it masked.

## Files that hold secrets

A `[paths]` deny keeps the file tools out of a path:

```toml
[paths]
"." = true
".env" = false
"secrets" = false
```

It governs `read`, `write`, `search`, and the rest of the file tools only. A shell command is
judged by `[commands]` and the permission spotter, never by `[paths]`, so a deny is a
guardrail against a mistaken tool call rather than a wall; the `scope` saying the file is off
limits is what the spotter reads.

## Claude Code memories

A `CLAUDE.md` in the repo means Claude Code has worked here, and it may have kept
per-project memories at
`~/.claude/projects/<workspace path with every "/" replaced by "-">/memory/` — for a
workspace at `/home/<user>/code/<project>`, that is
`~/.claude/projects/-home-<user>-code-<project>/memory/`. Each memory is one Markdown file
with a frontmatter `description`, so listing the directory rides as one stub per memory,
read on demand. The index file `MEMORY.md` is Claude Code's own and is excluded. Whether
efference sessions should see them is the operator's call — they were written for another
harness and may say things that are not true here — so ask before looking, and if yes the
entry is:

```toml
[context]
Memories = { path = "/home/<user>/.claude/projects/-home-<user>-code-<project>/memory", exclude = ["MEMORY.md"] }
```

Read-only as written; `create = true` would let sessions add memories of their own there,
which is a further question.

## Notes for the spotter

`spotter-notes` holds short notes for the permission spotter about this project, of two
kinds: a hazard to look out for, and a fact that makes a move ordinary here. They are never
shown to the session itself, which is the point: they direct the reviewer's attention
without teaching the reviewed to route around them.

```toml
spotter-notes = [
  "anything that runs scripts/deploy.sh",
  "connections to the production database",
  "https://dev.example.net:7878 is this project's own development server",
]
```

Set it when the operator names a hazard or a fact, not from a guess.
