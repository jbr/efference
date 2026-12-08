//! The typed error envelope (docs/control-api.md).
//!
//! Every non-2xx body is one shape — `{code, message, detail?}` — so a client parses
//! errors once rather than pattern-matching human strings per route. `code` is the
//! machine-readable half and is a Rust enum, so adding a variant is visible at compile
//! time rather than appearing on the wire as a novel string; `message` stays the human
//! half and is free to change without breaking a client.
//!
//! The code set is deliberately small and derived from the errors the router already
//! returns, plus the one the gate's precondition needs ([`ErrorCode::GateMoved`]).
//! Resist growing it per-route: a code earns its place when a client would *act*
//! differently on it, not when the prose differs. There is no code for `?since` past
//! the head, for instance, because that is served as a wait rather than an error.

use serde::Serialize;
use serde_json::Value;
use trillium::Conn;

/// The machine-readable half of an error response. Each variant has one canonical HTTP
/// status ([`ErrorCode::status`]), so a handler picks the code and the status follows.
#[derive(Serialize, Clone, Copy, PartialEq, Eq, Debug)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub(crate) enum ErrorCode {
    /// Malformed body, unparseable path parameter, out-of-range value. 400.
    BadRequest,
    /// A well-formed decision the daemon doesn't implement (an unknown approval
    /// decision, a proposal decision that is neither commit nor cancel). Distinct from
    /// [`BadRequest`](Self::BadRequest) because the client sent valid JSON and a client
    /// that gets this is version-skewed, not buggy. 400.
    InvalidDecision,
    /// No such addressable thing — a notification id, a proposal `seq`. 404.
    NotFound,
    /// The addressed approval is no longer the pending gate: it was already resolved,
    /// or the loop moved on. **409**, with the *current* pending gate in `detail` so a
    /// client re-renders without a second round-trip. Its own code rather than a 404,
    /// which cannot distinguish "that gate moved" from "there is no such call".
    GateMoved,
    /// `POST /loop/continue` was asked for at a moment that has no continue in it:
    /// the loop is running or gated, or the wire ends where re-prompting it means
    /// nothing (docs/control-api.md). **409** — a precondition on the current
    /// state, like [`GateMoved`](Self::GateMoved), and a client acts by showing
    /// the message rather than by retrying.
    NotContinuable,
    /// A turn that names the question it answers, or comes from an agent, was not
    /// delivered: a question is pending and the turn names none,
    /// the question it names is not the pending one, or the mount credential cannot
    /// be verified. **409**, with the pending `ask`
    /// in `detail` (`null` when none is), so the sender can reply to the question that is
    /// actually open. A stale reply is refused rather than delivered as a new turn.
    // docs/control-api.md
    NotDelivered,
    /// `POST /loop/compact` at a moment with no compaction in it: the cache is not believed
    /// expired, a gate or question is pending, a request is in flight, or everything
    /// since the last compaction fits in the verbatim tail (docs/control-api.md). 409.
    NotCompactable,
    /// The addressed thing exists, but not in the state this request describes:
    /// `PATCH /sessions/:id {"state": "active"}` naming a session this host is
    /// already running under a different working root (docs/control-api.md). 409.
    /// A `404` would mean the session is gone and a `400` that the client sent
    /// something malformed; with this one the client reads where the session actually
    /// is. A session already running under the root the request *names* is not this
    /// — that is the state it asked for, and it answers 200.
    StateMismatch,
    /// The session is still being prepared (docs/control-api.md): its env hook and MCP
    /// mounts are running, so only `/state`, `/events`, and a turn are served. 409. A
    /// client acts by waiting for the `starting` topic to clear, not by retrying now.
    Starting,
    /// `POST /sessions` names a role on a connection that needs login
    /// (docs/transport.md): its login was refused, or none is stored. **409**, with
    /// `{"connection"}` in `detail`. A client acts by offering the login, not by
    /// retrying.
    NeedsLogin,
    /// `POST /inference/:connection/login` could not get a login code from the issuer
    /// (docs/transport.md): it offers no device login, or it could not be asked. **502**,
    /// with the alternative in the message. A client acts by showing the message, not by
    /// retrying at once.
    LoginUnavailable,
    /// The daemon failed at something it was supposed to be able to do (a log append,
    /// a config write, absent shared state). 500.
    Internal,
    /// The TCP bind's auth gate (docs/web-bind.md): no valid device token on a route
    /// that needs one. A client acts on this by re-authenticating. 401.
    Unauthorized,
    /// The TCP bind's hardening gate (docs/web-bind.md): a Host or Origin outside the
    /// allowlist. Not a credential problem — re-authenticating won't help. 403.
    Forbidden,
    /// `/files` was asked for something it does not serve as text — today, a file
    /// that is not valid UTF-8 (docs/web-bind.md). A client acts by saying so
    /// instead of rendering: no retry helps, and no other body is coming. 415.
    UnsupportedContent,
    /// `/files` was asked for a file past the view limit
    /// ([`files::MAX_BYTES`](crate::listeners::files::MAX_BYTES)). Distinct from
    /// [`UnsupportedContent`](Self::UnsupportedContent) because the file *is* text
    /// and a client says something different about it. 413.
    TooLarge,
    /// A mount asked for a public address but every pair for its harness is held by a live
    /// mount. 503: the request is well formed and the host is otherwise serving, but it
    /// cannot hand out an address it would not be able to tell apart from another. A client
    /// acts by waiting for a mount to leave, not by resending.
    Exhausted,
}

impl ErrorCode {
    /// The canonical HTTP status for this code. One mapping, so two routes returning
    /// the same code can't differ in the status.
    pub(crate) fn status(self) -> u16 {
        match self {
            Self::BadRequest | Self::InvalidDecision => 400,
            Self::Unauthorized => 401,
            Self::Forbidden => 403,
            Self::NotFound => 404,
            Self::GateMoved
            | Self::NotDelivered
            | Self::NotContinuable
            | Self::NotCompactable
            | Self::StateMismatch
            | Self::Starting
            | Self::NeedsLogin => 409,
            Self::TooLarge => 413,
            Self::UnsupportedContent => 415,
            Self::Internal => 500,
            Self::LoginUnavailable => 502,
            Self::Exhausted => 503,
        }
    }
}

/// The body of a non-2xx response.
#[derive(Serialize, Debug)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub(crate) struct ErrorBody {
    pub(crate) code: ErrorCode,
    /// The human half — surfaced verbatim by the CLI. Free to change; clients branch on
    /// `code`.
    pub(crate) message: String,
    /// Machine-readable context for codes that have corrective state — the current
    /// pending gate on a [`ErrorCode::GateMoved`]. Omitted entirely when there is none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) detail: Option<Value>,
}

impl ErrorBody {
    pub(crate) fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            detail: None,
        }
    }

    /// Attach corrective state — what the client needs to recover without another
    /// request.
    pub(crate) fn with_detail(mut self, detail: Value) -> Self {
        self.detail = Some(detail);
        self
    }

    pub(crate) fn to_json(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }
}

/// Answer a conn with a typed error, taking the status from the code so the two can
/// never drift apart. Terminal — halts, like [`respond`].
pub(crate) fn fail(conn: Conn, code: ErrorCode, message: impl Into<String>) -> Conn {
    respond(conn, &ErrorBody::new(code, message))
}

/// Answer a conn with a typed error carrying corrective `detail`. Terminal: the conn
/// is halted, because a handler mounted later in the stack (the TCP spawn's
/// `frontend`, docs/web-bind.md) treats an un-halted conn as unclaimed and would
/// overwrite the response.
pub(crate) fn respond(conn: Conn, body: &ErrorBody) -> Conn {
    conn.with_status(body.code.status())
        .with_body(body.to_json())
        .halt()
}

#[cfg(test)]
mod test;
