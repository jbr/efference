# The TCP bind — the web client's front door

`efference --host --bind <addr:port>` adds a TCP listener beside the Unix socket. Both
serve the same `/v1` routes ([control-api.md](control-api.md)); the TCP listener wraps
them in a hardening + auth gate, while the UDS stays auth-exempt (filesystem permissions
are its trust model) and remains the CLI verbs' channel. Implemented in
`src/listeners/handler.rs` (the one stack every listener mounts), `src/listeners/serve.rs` (the
host's listeners), `src/listeners/host_routes.rs` (the host's route table), `src/listeners/tcp.rs`
(the listener and the credential state) with its submodules in `src/listeners/tcp/` —
`gate.rs` (the gate and the anonymous surface it prices), `headers.rs` (the response
headers), and `routes.rs` (the sign-in and enrollment routes, the web client
handler) — `src/platform/auth.rs` (the credential arithmetic), `src/platform/devices.rs` (the
enrolled devices), and `src/platform/sign_ins.rs` (the pending sign-ins); the flag resolution
is `src/bin/efference/serve.rs`, and the operator's verb over the devices and the
sign-ins is `src/bin/efference/devices.rs`.

This is the **one**-session bind. A multi-session host reuses everything in this
document — the flags, the listener shape, the credential layer, and the gate — rather
than shipping a second one. The gate's only listener-dependent decision is carried as
a `Surface`, and it is not a set of guarded prefixes: the anonymous surface is
enumerated, so every path outside it takes a credential whatever its name. What a
surface determines is where the paths that identify a bind's shape rather than its content
sit — the web client's own routes, at a session bind's root and also under
`/sessions/<id>` on a host — and that `GET /sessions` on a session bind is the probe
that must be sent to its router so its `404` indicates "not a host".
`Surface::Host` is the interface the in-process host mounts its session routes behind, so
the gate's decision is the same shape on both.

The bind is configured by the `[host]` table of the user configuration,
`~/.efference/config.toml` (`bind`, `public-url`, `tls-cert`, `tls-key`;
`src/config/user_config/host.rs`), with a flag beside `efference --host` overriding each key alone —
`--bind ""` turns a configured bind off for one launch. The table describes the machine's
host rather than a shell, which is what lets a host started by a service manager, with no
interactive environment, use the same bind. A leading `~/` in a certificate path
expands against the home directory. A terminal-owned island ignores the table: it takes
its address from `--bind` alone ([operating.md](operating.md)).

`efference setup` writes the table through a menu ([operating.md](operating.md)), checking
what it writes with `HostConfig::listener`, the same function the launch resolves its bind with.

`--bind` is one flag with two homes, since both surfaces serve the same web client from
the same credential. A port (`--bind 8080`) is the loopback address with that port, an
address is read as written (`127.0.0.1:8000`, `0.0.0.0:0` for a port the kernel picks),
and a bare port can never widen exposure past the loopback rule below because it *is*
loopback. A name is resolved once, when the bind is checked: every address it resolves to
must pass that rule, and the listener binds the first of them, numeric, so a resolver
whose answer changes after the check cannot move a cleartext listener off loopback.
Messages keep the name. With `--host` it is the machine's front door; on any other invocation it
is the island's, and the island serves the browser on that address rather than opening the
TUI ([operating.md](operating.md)).

The bind is never set by a session's `config.toml`: that file is model-proposable and
fs-watched live, and network exposure must not be requestable from inside a session. The
user configuration is outside every session's grants — an edit a session proposes to it
is held for the operator like any write outside its perimeter.

## Listener topology is the trust model

The daemon runs two trillium servers sharing one `Swansong` (one shutdown domain) and
one `Arc<Session>`. Both mount the same stack, `handler(transport, app)` in
`src/listeners/handler.rs` — the only place a handler is assembled, for the daemon, the
TCP bind, the host, and every test. Its tuple is fixed; each layer that is not always
present is an `Option`, which trillium runs as a pass-through when `None`, and the
`Transport` picks which are `Some`:

- **Socket:** the security headers, HEAD rewriting, the `ETag` validator, the
  enrollment routes (below), the `/v1` routes. No gate, no web client.
- **Web:** the security headers, HEAD rewriting, the gate, the `ETag` validator, the
  sign-in routes, the `/v1` routes, `/files`, then the web client —
  every conn passes the gate first; the trailing frontend handler serves the
  embedded web client ([web-client.md](web-client.md)) for the GETs no route
  claims. The SPA
  index answers the routes the client names (`SPA_ROUTES`: `/` and `/tree`)
  rather than every unmatched path, which would hand scanner probes a `200`.
  One prefix rule stands beside the list, spelled out on both sides: the
  `/tree/<path>` subtree is the shell too — the URL a workspace link names,
  which opens the viewer on that file (`src/listeners/tcp/gate.rs`). The
  service worker's offline navigation fallback mirrors the list and the same
  subtree, and new client routing is added there rather than by loosening the
  predicate. The routes are relative to the client's base, so on a host the
  same routes are also answered under a `/sessions/<id>` prefix
  ([web-client.md](web-client.md)) and the predicate is a function of the listener's
  `Surface`; on this bind the base is empty and a `/sessions/…` path names
  nothing.

`head` is `trillium_head::head()`, mounted ahead of everything: HEAD requests are
rewritten to GET on the way in (so the gate and routers only ever see GET) and the
response body is stripped — content-length kept — on the way out.

The UDS exemption is therefore structural — which listener a conn arrived on — rather
than inferred per-conn (a `peer_ip().is_none()` style guess would fail open if a
transport stopped setting it).

**Response headers.** The outermost layer, `SecurityHeaders` (`src/listeners/tcp/headers.rs`),
stamps every response each listener produces — route bodies, router errors, and the
web client alike — so a handler that answered without them would be the hole. It
carries the page-hardening headers ([web-client.md](web-client.md)) plus three
transport-side ones: `Cache-Control: no-store` on every `/v1` route, a
session-prefixed path counting as its inner route; `Cross-Origin-Opener-Policy:
same-origin`; and `Strict-Transport-Security: max-age=31536000` only when the
listener terminates TLS — the flag is the arm's, fixed at bind time, and there is no
subdomain scope or preload because the bind is one host. `/files` sets its own
`Cache-Control: private, no-cache` in its read stage, which keeps the header off the
route's change streams.

TLS terminates in-daemon: `--tls-cert`/`--tls-key` take PEM paths (the
`tailscale cert` output). The CLI reads and parses both when it resolves the bind
(`TlsPem`, `src/listeners/tcp/tls.rs`) and builds a rustls server configuration from
them, which refuses a key that does not match the certificate; a file with no
certificate, an unusable key or a mismatched pair is an error naming the file before
anything boots. The `RustlsAcceptor` and the QUIC listener are built from that
configuration, so neither parses the files again at bind. A TLS bind also serves **HTTP/3**: a
QUIC listener on the same port (UDP, `trillium-quinn`), which the listener builder
auto-pairs with the TLS listener and advertises via `alt-svc: h3` — browsers upgrade
on a later request. The TCP listener has TCP keepalive probing on at
`trillium::TcpKeepalive`'s default timing (`tcp::spawn`), so the operating system closes a
connection whose browser left the network without closing it, such as a phone that went out
of range holding an event stream open. A plaintext bind is accepted only on
a loopback address; the operator posture for anything routable is the tailnet address
with the ts.net cert. `public-url` (`--public-url`) is the address browsers open, an origin
(`https://name[:port]`: a host, a valid port if any, and no user, path, query or
fragment, as the `url` crate parses it; kept as a browser serializes the origin, with a
default port left out): the base of printed links, and by its host the Host
allowlist entry. It defaults to `http://localhost:<port>` on a plaintext loopback bind and
is required with TLS, where it must be `https`. A plaintext listener accepts an `http`
public URL only when its host is `localhost` or a literal loopback address; any other
host must be `https`, the address of the proxy in front of it. It is given rather
than derived because a proxy terminating TLS in front of a loopback listener —
`tailscale serve`, verified
2026-09-26 — puts browsers at an address the listener cannot infer: `https` on the proxy's
port. The proxy must forward the client's `Host` (serve does), and the Origin check compares
hosts only, so both hold behind it. The certificate and key are a pair,
checked after the table and flags are merged, since each may come from either.

## Credentials: one root, everything derived

One machine-scoped root secret lives in the secret store ([secrets.md](secrets.md))
as the `root` item: 32 bytes from the OS random source, minted the first time a bind
needs it and read at every bind after, held only in memory. Nobody supplies it and
nothing prints it. Through `[secrets]` commands a bind never mints: their absent
status may be one the tool also gives for other failures, so a missing `root` fails
the bind with "no web root is stored", naming `efference auth rotate`, which writes
the first one. `src/platform/auth.rs` derives everything else by HKDF-SHA256 with per-purpose
context strings:

| derived | context | purpose |
| --- | --- | --- |
| device-token key | `device-token v1` | the HMAC key every TCP credential is tagged under: one token per enrolled device (below) |
| VAPID keypair | `vapid v1 attempt-<n>` | the web-push sender identity ([web-push.md](web-push.md)); the counter increments until the bytes are a valid P-256 scalar |

Same root in, same credentials out, every boot: signed-in devices survive restarts.
One device is revoked by deleting its row (below), and everything at once by root
rotation — `efference auth rotate` writes a fresh root over the item, then deletes
every device row and every pending sign-in, which signs out every enrolled device and
drops every push subscription. A write rather than a delete, so the `[secrets]`
commands need no `delete` for it. A store that answers a read with an error is not
treated as absent: minting over it would be an unasked rotation, so the bind fails
with the store's complaint and names the rotate verb. An empty root fails the same
way, since it would derive credentials anyone could compute. Received secrets that cannot be
re-derived (OAuth tokens) are out of scope here and stay with
[mcp-auth.md](mcp-auth.md). 32 bytes is the size the derivations can use: HKDF's
extract is 256-bit, the device-token key and its tags are 256-bit, and P-256 is
bounded by its 128-bit level.

**Enrolled devices: one row per credential.** Every TCP credential is an *enrolled
device*: a row in the `devices` table of the user state database
([state-store.md](state-store.md), `src/platform/devices.rs`) holding a 128-bit id from the OS
random source, drawn fresh for every enrollment; a kind, `browser` or `script`; a label;
how it joined — `code`, a short code approved at the host, `link`, a sign-in link
minted there (both below), or `add`, `efference devices add` at the host; when it was
created; and when it was last seen. Socket clients — the TUI, the
CLI verbs, MCP mounts, islands — are not devices: the socket is the root of trust and
holds no row.

The token is derived, not stored: `efference_`, then
base64url(`id ‖ HMAC-SHA256(K, id)`), with `K` the device-token key above
(`auth::DeviceTokens`). The gate checks the prefix and the length, then the tag in
constant time, and only then looks the id up, so a malformed or forged token never
causes a sqlite lookup; whether the row exists is the answer.
The database holds public ids and display text, and the credential store holds the only
secret. There is no salt or IV: an HMAC under a secret key over a fresh random id is
unforgeable as it stands, and a salt guards a low-entropy input against precomputation,
which a random id is not. The fixed prefix lets secret scanners and redaction recognize
a pasted token. The add route answers a script's token once; no listing contains one.

Revoking a device deletes its row (`efference devices revoke`), which takes effect on its
next request at every daemon under the user: they share the table, and the gate reads the
row per request, at the request's start — a stream the device already holds open, such as
the web client's `/v1/events`, runs on until it ends. Rotation deletes every row along
with the root. A token carries no
expiry, since a phone that only receives pushes would time out while still working;
`efference devices` shows when each device was last seen, for pruning by hand. That
value is written when it is empty or more than an hour old, so a burst of requests is
reads rather than a write each. An island bound to port 0 is a new origin each launch,
so each such launch opened in a browser enrolls another browser device.

A sign-in's label comes from the page (`web/src/ui/deviceLabel.ts`: "Safari on macOS")
and a script's from the operator. Either may be printed in the operator's terminal, so the store
turns control and bidirectional-formatting characters into spaces, collapses whitespace,
and cuts the label to 64 characters before writing it; an empty label is the kind's
name.

**A browser keeps its token in the page.** Every request that requires a credential
presents a device token as `Authorization: Bearer <token>`, the web client's included.
The sign-in view collects one at `POST /pair/claim` (below), and the
client keeps it in IndexedDB with an in-memory copy, read once at boot, that `apiFetch`
attaches to every request (`web/src/api/bearer.ts`, [web-client.md](web-client.md)).
IndexedDB is scoped by origin, and an origin includes its port, so no other service on
`localhost` reads it. The service worker can read it, and its push-subscription repair
authenticates with it ([web-push.md](web-push.md)). A `401` to any request that carried
the held token erases that token from storage (`apiFetch`). If another tab has stored a
different one by then, the page keeps it and continues with it; otherwise the page holds
none and shows the sign-in view. The `500` the gate answers when it cannot read the device table does
not clear it.
A browser stays signed in until its device is revoked, the root rotates, or the
browser drops the site's storage. Safari deletes script-writable storage for a site not
visited in seven days of browsing (apps added to the home screen are exempt); whether
that applies to a `localhost` or a `ts.net` origin is unmeasured, and where it does, the
browser signs in again as a new device.

The gate reads a credential from the `Authorization` header and nowhere else — no
cookie, no query parameter — and no answer sets a cookie. A request another site
makes the browser send — a navigation, a form post, an image — carries no header the
page did not set, so it carries nothing that authenticates. No answer grants another
origin CORS either: a page elsewhere, another port on `localhost` included, can
neither read an answer nor send the header, since the preflight a cross-origin
request with it needs is refused like any request without a credential.

The token is reachable from the page's script, which an `HttpOnly` cookie would not
be. The boundary for that is the page's Content-Security-Policy together with the rule
that nothing turns untrusted content into markup ([web-client.md](web-client.md)): a
first-party client with no third-party content, under a policy that names no other
origin. Script running in the page can make the page's requests and read their answers
whatever form the credential takes; what the token in reach adds is that such script
can carry it away.

For a bind to port 0, the assigned port is available once listening, and minted links name that port.

**The root is not in any environment.** It is read from the store into the binding
process and nowhere else, so no spawn site has to strip it. A tool child that wants
it must read the store itself, which on every backend is a visibly gated command
(`security`, a keychain prompt against the signed binary, or the `[secrets]` table's
`get`); the gate is the enforcement ([secrets.md](secrets.md)).

## Signing a browser in

A browser with no token signs in one of two ways, and both end at the same claim.

**By a code the operator approves.** The sign-in view ([web-client.md](web-client.md),
`web/src/ui/Login.tsx`) sends `POST /pair` with a label naming the browser. The host
records a *pending sign-in* (`src/platform/sign_ins.rs`) and answers that page alone with a
*claim secret* — 128 bits from the OS random source — a *short code*, and the seconds
both live. The page shows the code and the command that approves it, and polls
`POST /pair/claim` with the claim secret every second; the secret is sent in the body, never
a path, since the request logger records paths (RFC 8628 polls the same way). At the
host the operator runs `efference devices approve` and types the code at its prompt, or
passes it — `efference devices approve KQ7-M4X` is the form an agent session runs when
the operator asks for it remotely, where the permission gate shows the code inside the
command and approving the gate is the comparison. The verb prints the label and age of
what it approved. The page's next claim returns the device token of a new `browser`
device (`joined: code`) and deletes the pending sign-in. This is RFC 8628's
device-authorization grant arranged for one machine: the new device displays the code,
and it is typed on the trusted side, the host's terminal. As with SSH's
`authorized_keys`, only someone already on the host adds a credential.

**By a link approved in advance.** `--host --bind` prints
`https://<host>:<port>/#claim=<claim secret>`; `--open` also launches the browser.
`efference dev open` mints another against a running daemon — the re-auth path when at
the host, and the answer to lost scrollback. It is a `dev` verb rather than a `control`
tool because it mints credentials for the HTTP surface, and `control` is the set
`efference mcp` exposes to whatever mounts it; the re-mint is expected to move into the
TUI. A link is a pending sign-in approved before anything asked for it: `GET /auth/link`
records one and puts its claim secret in the URL *fragment*, which is never in server
or proxy logs, and the page claims it at the same endpoint, enrolling a device with
`joined: link`. Its label is the one the page sends with the claim, since a link is
minted before any page can name itself. The web client reads the fragment at bundle
load and scrubs it with `history.replaceState`; a page that already holds a valid token
keeps it and leaves the link's sign-in to expire unclaimed.

**The approving side never shows a pending code.** Approval is typing what the new
browser displays, never choosing from a list, which would let a hurried operator pick
another requester's row. `efference devices` lists the sign-ins waiting for approval
by label and age only, and no answer the socket gives carries a code. The label is
requester-supplied text bound for the operator's terminal, cleaned as a device's is
(above) before it is stored.

**Every value a person sees or types is inert after use.** The short code authorizes
nothing: it names a pending sign-in, which only the socket can approve, and once that
sign-in is claimed or expired the code names nothing, so an `approve` line in shell
history has no authority. A code is six characters from an alphabet without the
look-alikes `0 O 1 I L` and without `U` (`23456789ABCDEFGHJKMNPQRSTVWXYZ`), shown as
`KQ7-M4X`, read in either case with whitespace and dashes ignored, and unique among
the live pending sign-ins: a draw that collides is drawn again. The claim secret
collects one token, so a link's copy in scrollback and browser history collects
nothing once it is used, and nothing after 90 s regardless. The device token is the
only long-lived secret, and a browser never displays it.

**Pending sign-ins** are the `pending_sign_ins` table of the user state database
([state-store.md](state-store.md)), kept there rather than in the serving process so
that whichever daemon's socket the operator reaches approves what any daemon's listener
took — an island's bind included. A row holds the claim secret's SHA-256, never the
secret; the code; the label; how the device will join, `code` or `link`; whether it is
approved; and when it was made and expires. Each lives 90 s, checked at approval and
at claim, and every write prunes the expired rows. Approval extends a row to at least
15 s past the approval (`CLAIM_GRACE_SECS`), so a code typed in its last second can
still be collected by the page's next one-second poll. At most 8 wait for approval at once:
a request past that evicts the oldest waiting one, so a stale tab never blocks a new
attempt. Approved rows — links, and requests the operator already approved — neither
count nor are evicted, so a peer churning `/pair` can displace honest requests, as it
could jam any rule for a full table, but not a link minted at the terminal or a request
already approved. A claim after approval is one `DELETE … RETURNING` of the row: two
daemons answering one claim at once enroll one device between them.

**The threat model it answers** (jbr, 2026-10-24): an adversary who can reach the
exposed ports and has read the code, the binary, and the clients. Theft, device
compromise, and agent activity are not the target — a compromised device's remedy is
to stop the host and revoke it. The goals are that the transport envelope stays
ergonomic to keep secure and that no new device joins without the operator's consent;
the stretch goal is that a host exposed to the internet against advice would still
hold. What carries it is that nothing low-entropy is checked over the network: every
value a remote request can present — a claim secret, a device token — is 128- or
256-bit random, so there is nothing to guess, and no attempt counter or lockout, which
a peer could trip to lock the operator out. The short code is the one low-entropy
value, and only the socket checks it.

## The gate

Runs before every TCP route, in order:

1. **Host allowlist** — the request's authority must be the configured name (plus
   loopback spellings on a dev bind). This is the DNS-rebinding check; `403
   forbidden`. The authority is the Host header on h1 and the `:authority`
   pseudo-header on h2 (what the TLS acceptor's ALPN negotiates with browsers); the
   gate reads both, since `trillium::Conn::host()` alone does not consult the
   pseudo-header (trillium-http 1.6).
2. **On unsafe methods:** a present `Origin` must resolve to an allowlisted host
   (`403`), and body-bearing methods (POST/PUT/PATCH) must declare
   `Content-Type: application/json`, or `application/octet-stream` for an attachment
   upload (`400`) — forms can't spell either, and a cross-site `fetch` carrying either is
   preflighted, which closes the no-preflight CSRF shapes. A localhost or LAN bind is not a trust boundary while a
   browser is present; these ship with the bind, not after it.
3. **Credential check** — a device token in the `Authorization` header whose tag
   verifies and whose row exists, else `401 unauthorized`. A token that verifies
   against a device table that cannot be read is `500 internal`, which a client does
   not take as a bad token. The rule is the **anonymous list, not the guarded one**:
   everything costs a
   credential except what is named as free, so a route added later is guarded
   unless it is named there too. The free surface is the web client's shell, its
   hashed assets, and the launch images under `/splash`, at its base
   ([web-client.md](web-client.md)), which reveal
   nothing session-specific; `GET /licenses`, the third-party licenses
   ([README.md](README.md#third-party-licenses)), which every release archive
   includes and which the client's app settings open as a page, a navigation that
   carries no token; `POST /pair` and `POST /pair/claim`, the sign-in
   exchange, which a browser cannot present a credential for before it has one; and
   on a session bind `GET /sessions`,
   which is no route of its — the web client's probe to tell the two bindings
   apart reads the `404` a session daemon gives it as "not a host"
   ([web-client.md](web-client.md)).
   Everything else takes a device token, whatever its prefix: `/v1`, `/files`, the rest
   of a host's `/sessions` tree (`/sessions/<id>/files` included), and the host's
   own routes at its root. The `dev-proxy` build widens the free surface to the dev
   server's module URLs ([web-client.md](web-client.md)), because a shell that
   cannot load is a page with no sign-in view on it.

The `401`/`403` codes are `ErrorCode` variants in the standard error envelope
([control-api.md](control-api.md)).

## `/files` — the operator's read surface over the working directory

`src/listeners/files.rs`, mounted on a web transport only, after the routes and before
the web client's frontend handler. What it reads for a session — the canonical root,
the watcher, and the ignore set below — is a `Files` value (`src/session/files_view.rs`),
which the host keeps on each session's entry from its adopt and a session bind builds
for itself. It is a router over one `/files/*` route rather
than a handler that strips its own prefix, so the mount point is a route spelling
like every other and the path below it arrives as the router's wildcard. Every
answer is built from that capture alone — nothing reads the request path, and
nothing reads a trailing slash, which routefinder trims before matching
anyway. Read-only and human-facing: it is what running a
static file server beside the daemon was doing, moved inside it, so project files
are readable through the same page the session runs in — including from away from
the machine. It is the server half of the file viewer
([web-client.md](web-client.md)).

- `GET /files/<path>` → the file's bytes.
- `GET /files/<dir>` → a JSON listing: `path` (relative to the root),
  `recursive`, `truncated`, and `entries` of
  `{name, kind, size, modified_at, symlink}`, sorted by name. `kind` follows
  symlinks while `symlink` records that the entry is one.
- **A trailing slash names nothing.** Whether a path is a file or a directory is
  the filesystem's answer about the path, so `/files/sub` and `/files/sub/` are
  one resource served one way, and so are `/files` and `/files/`. There is no
  canonical spelling and no redirect to it: the listing has its own `path`
  for a breadcrumb and the client composes absolute URLs, so nothing is resolved
  relative to the document URL, which is the only thing a trailing slash affects for a
  static file server.
- `GET /files/<dir>?recursive=1&depth=N` → the same shape walked below the
  directory, with entry `name`s spelled as paths relative to it — the path
  filter's input ([web-client.md](web-client.md)). Both the depth and the entry
  count are capped in `files::list` rather than trusted; past either the walk
  stops and the listing says `truncated` rather than erroring, since a filter
  over most of the tree is useful and a partial set has to say so. Symlinked
  directories are listed but never descended: the walk would not terminate.
- Anything else, including any non-GET, is refused — this surface never mutates.

**Not under `/v1`, behind the same token.** `/v1` is the control API, where every
client is equal; `/files` is a human surface beside it, and the gate prices the two
alike. Working-directory reads with a device token go past `[paths]` entirely,
including the injected deny that keeps a session out of every other session's log
([permissions.md](permissions.md)), so that fence holds while no session holds a token.
A session cannot derive one — the root is in no environment (above) — and the web
client keeps its token in the browser's origin storage rather than anywhere in a session's
environment. What remains is script injected into the web client, which is the
CSP's boundary (above) and which can make the page's requests and read their answers
whatever form the credential takes, and an operator pasting a token into a turn, which
no fence stops.

**Content-type is never the file's own.** Every body is
`text/plain; charset=utf-8`. Serving a repository's `.html` as `text/html` would be
same-origin script execution on a page that holds a session credential for a channel
that runs commands; `nosniff` is already included in every response, so both halves are
covered.

**Revalidation, not caching.** The file answers set `Cache-Control: private,
no-cache` beside the `ETag`: a stored copy revalidates every use, which is what
keeps the `304` the viewer polls on correct across edits. The change streams
under the route set none.

**The root is the process working directory** — session-stable, the same root the
built-in tools resolve relative paths against — with no coupling to the session's
`[paths]` grants: the perimeter restrains the agent, not the operator. Resolution
canonicalizes and then re-checks containment, because the escape worth closing is a
symlink *inside* the root pointing out of it. (`..` is popped lexically too, though
over HTTP it never arrives — URL parsing removes dot segments before the request
goes out.)

**Nothing under the root is withheld, dotfiles included.** No path is refused for
being sensitive, and the listing's omissions above are volume rather than
concealment — `.git` and `target` stay readable by name. Concealing a path from the
listing while still serving it by name is the shape deliberately not built: it would
imply a protection that is not there. What binding therefore exposes, to
whoever holds a device token, is every text file under the working directory —
`.env` among them. Two things frame that. A token grants access to every session on the
machine and lasts until its device is revoked or the root rotates, so the exposure
window is the token's rather than the session's; and the same token already grants access to
`/v1`, where approving a gate or injecting a turn can have the
*agent* read any file into the transcript, so a stolen credential does not become
materially worse for this route existing. The widening that is real is narrower: an
operator who deliberately fenced the session into a subdirectory with `[paths]` will
still find the whole working directory readable through the browser, because that
fence is the agent's and this surface is not the agent's.

An operator with literal secrets in-tree is the case to know about, and `--bind` is
the opt-in to that exposure. The alternatives were weighed and left unbuilt as
complexity ahead of need (jbr, 2026-08-20): a dotfile deny catches `.env` while
missing `secrets.yaml` and `*.pem`, and that partial cover also excludes
`.github/`, `.envrc`, and `.claude/`; an operator-set exclusion would have to live in
argv or env rather than `config.toml`, since a knob widening what `/files` serves is
exactly the kind the session must not be able to propose.

**Refusals, not degraded renders.** A file that is not valid UTF-8 is
`415 unsupported_content`; one past `files::MAX_BYTES` (500 KiB) is
`413 too_large`. Both are stated so the viewer can say *why* rather than showing a
blank pane. This is also why a body is read whole rather than streamed: streaming
commits to `200` with its first byte, after which "not text" could only arrive as
replacement characters. Lifting the ceiling would mean range requests and
prefix-only validation together, which is a different design.

### The discovery ignore set

`files_view::ignores`, over the `ignore` crate: what git hides here is what the
`/files` surfaces hide. One set governs its three **discovery** surfaces — the flat
listing, the recursive listing, and the directory-scope change streams — while the
read route and single-file streams consult it not at all: **naming a path is the
permission**, so an ignored file stays readable, watchable and followable, and is
only absent from listings. Concealing a path from a listing while still serving
it by name would imply a protection that is not there; this is the same posture
stated above, now with git's answer instead of a hardcoded `target` /
`node_modules` list that is wrong for every project that is not this one.

Composer discovery (`GET /discovery/paths`, [control-api.md](control-api.md)) does
not use the set: it reads one directory's names and metadata and hides nothing for
being ignored. Applying the set there would mean reading `.gitignore` files, which
is the content read that route avoids.

Precedence is git's: the deepest `.gitignore` that matches takes precedence, a `!`
whitelist at that depth takes effect, the root's `.git/info/exclude` and the user's
global ignore file participate, and `.git` itself is ignored unconditionally. A
`Scope` is the matcher chain from the root down to one directory, built per
request rather than cached, so an edited `.gitignore` takes effect on the next
listing.

The accepted consequence (jbr, 2026-08-21): the set is repository-aware, so
outside a repository — or for a file inaccessible to git — discovery shows nothing.
The known case is a `.git/info/exclude`-ed directory of planning documents; it
stays viewable through an `open ⤢` and undiscoverable in the tree. The
re-include knob if needed is an efference.toml setting — which files should be
visible is a property of the project, not the human — and is deferred
until then.

### Watching for changes

The same URLs content-negotiate: a `GET /files/<path>` whose `Accept` header
**explicitly names** `text/event-stream` gets a stream of change pokes instead of
the body. Explicit-only — `*/*`, a fetch's default, gets the file — so only a
client that asked to stream ever streams; the web client's reader is a `fetch`
that sets the header explicitly (`web/src/api/files.ts`). Behind a device token like
the rest of the surface, and the subscription's lifetime *is* the connection: tab closes,
socket closes, watch drops. No registry, no control-channel frame class — the
control channel stays broadcast-topic shaped.

Behind the route sits the core watcher, `src/platform/fswatch.rs`: one notify debouncer,
consumers on a tokio broadcast channel, watches registered per directory and
refcounted by guards. Events are **pokes, never content** — `event: change`,
data the file's root-relative path — and the client answers a poke with the same
conditional GET it would otherwise poll with, so no event is load-bearing: a
lagged receiver pokes rather than skips (the cost of a spurious poke is a 304;
the cost of a missed one would be correctness), and the channel stays shallow.

A file's watch is on its **parent directory** with a filter, for the same
reasons as the config watcher (`session/watch.rs`): notify cannot watch a missing
path, and editors save via rename-replace. The parent must resolve; the file
need not exist — so a stream opened against a refusal screen reports the file's
arrival, and one held across a delete reports the restore. The filter compares
against notify's reported spelling, so a path that resolves is adopted in
canonical form and its **canonical parent** is the watched directory — a
wrong-case URL on case-insensitive APFS, and a symlink resolving into a nested
directory of the root, would each otherwise open a stream that never fires
(review findings, 2026-08-21); a link out of the root is refused, as the read
route refuses it. After adoption a rename over the link *itself* is the edit
path that goes unseen — either spelling loses one of the two. Event data
percent-encodes CR/LF in names: a lone CR (legal on disk) reaching the wire
would let a workspace file name forge pokes, since browsers split SSE fields
on it. Streams idle-comment on the same 15 s heartbeat as `/v1/events`.

Two contract points from the same review. The client's half: neither
watch-then-subscribe order is airtight against a change landing during stream
setup, so the consumer must answer stream *open* — not just pokes — with a
conditional GET; the viewer does. A known unhandled edge: if the watched
*directory* itself is deleted and recreated, some notify backends kill the
watch silently and nothing here detects or re-registers it — the stream stays
open (heartbeating) but deaf. Accepted for now; the fix belongs to whatever
teaches the watcher about watch death, not to per-stream code.

A URL naming a **directory** streams that directory's own entries instead — the
tree holds one per expanded directory, so what is on screen updates itself
([web-client.md](web-client.md)). Non-recursive, like the file case: a
directory the tree has not expanded has no consumer for its contents' churn.
Events are filtered to direct children and through the discovery ignore set
above, so a build directory cannot flood a stream nobody could see the results
of; `is_dir` at poke time is best-effort, since a deleted entry cannot be
stat'd, and the cost of getting it wrong is one spurious poke. A lagged
receiver pokes with the directory itself, whose answer is the same re-list.
The stream route reads the filesystem the same way the read route does, so
either spelling of a directory — the root included — streams that directory.

## Auth routes live beside `/v1`, not under it

The first surface with no per-session home, previewing a host's routing split:
a host listener mounts the same sign-in routes.

On the TCP listener, anonymous:

- `POST /pair` — `{"label":"Safari on macOS"}`, the label optional and cleaned,
  `browser` when absent → `200` with `{"claim":"…","code":"KQ7-M4X","expires_in":90}`.
- `POST /pair/claim` — `{"claim":"…"}`, and optionally the page's `label`, which names
  the device when the sign-in is a link's → `202` with `{"status":"pending"}` before
  approval; `200` with `{"token":"efference_…"}` on the first claim after, which
  enrolls the `browser` device; `404` for a claim that names nothing — claimed,
  expired, evicted, never made, or not a claim secret at all, the same answer for each.

Both answer under `Cache-Control: no-store` (a credential in a response is never kept
for reuse) and set no cookie, and both pass the gate's Host, Origin, and Content-Type
checks like any other unsafe request. A device that cannot be recorded is a `500`, and
the claim is spent either way: its row went before the insert.

On the UDS only, since host possession is the enrollment authority:

- `GET /auth/link` → `{"url":"…/#claim=…"}` under `no-store`: a fresh sign-in link,
  its pending sign-in approved in advance.
- `GET /auth/pending` → `{"pending":[{"label":"…","created_at":…}]}`: the sign-ins
  waiting for approval, oldest first, and never a code.
- `POST /auth/approve` — `{"code":"kq7 m4x"}` → `200` with the approved sign-in's
  `{"label","created_at"}`; `404` when no live sign-in waits under the code (never
  made, expired, claimed, or approved already); `400` for what is not a code.
- The device routes: `GET /auth/devices` (`{"devices":[…]}`, oldest first, no tokens),
  `POST /auth/devices` (`{"label":"ci"}` → `201` with `{"device":…,"token":…}` under
  `no-store`: a `script` device, `joined: add`, and the one answer that carries its
  token), and `DELETE /auth/devices/:id` (the whole hex id; `404` when no row has it).

`efference devices` drives them all. With no bind armed, each answers `404` with a
sentence. A link and an approval each let a browser collect a token, and the add route
mints one outright: all are enrollments, so they ride the socket only, never the TCP
listener, authenticated or not.

## Remote TUI

Settled without this bind: OpenSSH forwards Unix sockets
(`ssh -L local.sock:remote.sock`), so ssh is that auth and the headless case never
conflicts with the browser path.
