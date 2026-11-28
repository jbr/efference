//! The labels a turn's `source` is written in (docs/log-and-projection.md,
//! docs/control-api.md): another session, an MCP client, a hand-off brief, the session's own
//! kickoff or permission review, and the readers that take a label apart.

/// The `source` of the kickoff turn a `first-turn` config submits (docs/context.md).
/// Reserved: the clients read it to leave the turn out of the transcript, since it
/// belongs to the session's opening the way the preamble does, not to the operator.
pub const KICKOFF_SOURCE: &str = "efference";

/// The `source` of a hand-off brief: the predecessor's id in the reserved
/// `handoff[…]` form (docs/tools.md). The clients render it as the brief it is
/// rather than as the operator's turn, which is why a client may not claim it.
pub fn handoff_source(predecessor: &str) -> String {
    format!("handoff[{predecessor}]")
}

/// The predecessor a hand-off brief's `source` names, or `None` for any other.
pub fn handoff_predecessor(source: &str) -> Option<&str> {
    source.strip_prefix("handoff[")?.strip_suffix(']')
}

/// The `source` of a turn or decision another session sends: `session[<id>]`, or
/// `session[<id> in <place>]` when the sender works in another project than the
/// recipient, `<place>` its project directory (docs/control-api.md).
pub fn session_source(id: &str, place: Option<&str>) -> String {
    match place {
        Some(place) => format!("session[{id} in {place}]"),
        None => format!("session[{id}]"),
    }
}

/// Whether `source` is the loop's own permission review, `review[<level>]`
/// (docs/permissions.md). The review writes the redirects no person or agent wrote, under
/// the level in force.
pub fn is_review_source(source: &str) -> bool {
    source.starts_with("review[") && source.ends_with(']')
}

/// The session a `session[<id>]` source names, or `None` for any other.
pub fn source_session(source: &str) -> Option<&str> {
    session_parts(source).map(|(id, _)| id)
}

/// A `session[…]` source's id, and the project it names when the sender worked in
/// another project than the recipient ([`session_source`]). An id holds no space, so
/// the first ` in ` ends it.
fn session_parts(source: &str) -> Option<(&str, Option<&str>)> {
    let inner = source.strip_prefix("session[")?.strip_suffix(']')?;
    Some(match inner.split_once(" in ") {
        Some((id, place)) => (id, Some(place)),
        None => (inner, None),
    })
}

/// The separator in a mount's public address: `<harness>/<pair>` (docs/rooms.md). A session
/// id never contains it, so it tells a mount's turns and messages apart from a session's.
pub const MOUNT_ADDRESS_SEPARATOR: char = '/';

/// The harness part of a mount's address when its client reported no usable name.
pub const MOUNT_HARNESS_FALLBACK: &str = "mcp";

/// Whether `value` has the shape of a mount's public address, and so names a mount rather
/// than a session (whose id holds no `/`) or one of the operator's own clients.
pub fn is_mount_address(value: &str) -> bool {
    address_parts(value).is_some()
}

/// The harness and pair a mount address splits into, or `None` when `value` is not
/// address-shaped. Both parts are lowercase ASCII letters, digits and single hyphens, the
/// alphabet a mount's harness is reduced to; a pair drawn from the host's word lists is.
pub fn address_parts(value: &str) -> Option<(&str, &str)> {
    let (harness, pair) = value.split_once(MOUNT_ADDRESS_SEPARATOR)?;
    (address_part(harness) && address_part(pair)).then_some((harness, pair))
}

fn address_part(part: &str) -> bool {
    !part.is_empty()
        && part
            .chars()
            .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '-')
}

/// The prefix a mount's address carried before it was `<harness>/<pair>` (docs/rooms.md):
/// `mount_…` in an `mcp[…]` attribution. Kept to read a stored log, never to write one.
const LEGACY_ADDRESS_PREFIX: &str = "mount_";

fn is_legacy_address(value: &str) -> bool {
    value.starts_with(LEGACY_ADDRESS_PREFIX) && value.len() > LEGACY_ADDRESS_PREFIX.len()
}

/// The name inside a `session[…]`, `agent[…]` or `mcp[…]` label — a session's id
/// without the project it may name, or a client's name without the address an older
/// mount's attribution appended — and any other label as written, which is a mount's own
/// address when the source is one (docs/control-api.md).
pub fn source_name(source: &str) -> &str {
    if let Some(id) = source_session(source) {
        return id;
    }
    if let Some(inner) = source
        .strip_prefix("mcp[")
        .and_then(|rest| rest.strip_suffix(']'))
    {
        return mount_name(inner);
    }
    if let Some(inner) = source
        .strip_prefix("agent[")
        .and_then(|rest| rest.strip_suffix(']'))
    {
        return inner;
    }
    source
}

/// The name before the address an older `mcp[…]` attribution appends: `quiet-otter
/// mount_AbC` is `quiet-otter`. Only a final whitespace-separated token shaped as the
/// retired address is dropped, so a name that itself contains spaces keeps them.
fn mount_name(inner: &str) -> &str {
    match inner.rsplit_once(' ') {
        Some((name, address)) if is_legacy_address(address) => name,
        _ => inner,
    }
}

/// Whether a turn's `source` is another agent's — a session's (`session[<id>]`) or a
/// mount's (its `<harness>/<pair>` address, or the older `mcp[<name>]`) — rather than one
/// of the operator's own clients (none, or `web`). An agent's turn waits behind the
/// operator's pace hold (docs/control-channel.md).
pub fn agent_source(source: Option<&str>) -> bool {
    source.is_some_and(|source| {
        source_session(source).is_some() || source.starts_with("mcp[") || is_mount_address(source)
    })
}

/// How a turn's `source` opens it on the wire (docs/log-and-projection.md): a turn
/// from another session as `<id> (agent)`, or `<id> (agent in <place>)` from another
/// project; any other label as written.
pub fn wire_label(source: &str) -> std::borrow::Cow<'_, str> {
    match session_parts(source) {
        Some((id, None)) => format!("{id} (agent)").into(),
        Some((id, Some(place))) => format!("{id} (agent in {place})").into(),
        None => source.into(),
    }
}
