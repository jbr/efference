//! The room control surface's shapes (docs/rooms.md): what a history page carries, what a
//! post names, and the ticket an external mount holds.
//!
//! The rooms are host state, not a session's; the same shapes cross the session-scoped
//! operator routes and the host-root participant routes an `efference mcp` mount uses, so
//! one set of types describes both. Room names are exact strings; the project's default is
//! [`crate::record::names::rooms::default_room_name`].
//!
//! A mount's direct inbox crosses the same host-root routes: [`DirectMessage`] and
//! [`DirectInbox`] are the wire shapes of the bounded FIFO, and [`ParticipantTicket`]
//! carries the public address beside the private participant id. A mount's address is
//! `<harness>/<pair>` ([`mount_address`]): the string its presence, posts and direct
//! messages are attributed to, and the one a sender names to reach it.

use crate::record::names::sources::MOUNT_HARNESS_FALLBACK;
use serde::{Deserialize, Serialize};

/// One event in a room's scrollback: a post, or a live presence change
/// (docs/rooms.md). `from` is the attribution the host gives the event — a mount's
/// `<harness>/<pair>` address, `session[<id>]`, or `operator` — and never an authority.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoomEvent {
    /// The event's cursor within its room, monotonic across the host's lifetime. A
    /// history request asks for events after the cursor it last saw.
    pub cursor: u64,
    /// Absolute Unix millis the event was recorded at.
    pub at: u64,
    pub kind: RoomEventKind,
    /// Who posted, or who joined or left.
    pub from: String,
    /// The post's text; absent on a presence event.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

/// What one [`RoomEvent`] records.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoomEventKind {
    /// A member posted.
    Post,
    /// A member joined live.
    Joined,
    /// A member left live (or its session or mount disconnected).
    Left,
}

impl RoomEvent {
    /// The event as a history record: `[cursor] from: text`, or `[cursor] joined: from`.
    /// The tool output and the follow stream render it the same way. A multiline post's
    /// continuation lines are indented under the first, so one event reads as one
    /// attributed record rather than as several.
    pub fn line(&self) -> String {
        match self.kind {
            RoomEventKind::Post => format!("[{}] {}", self.cursor, self.attributed()),
            RoomEventKind::Joined => {
                format!("[{}] joined: {}", self.cursor, single_line(&self.from))
            }
            RoomEventKind::Left => format!("[{}] left: {}", self.cursor, single_line(&self.from)),
        }
    }

    /// `from: text`, with a multiline body's continuation lines indented under the first.
    /// The inbox body and the history line share this shape.
    pub fn attributed(&self) -> String {
        attributed(&self.from, self.text.as_deref().unwrap_or_default())
    }
}

/// A room event body as one attributed record: `from: first line`, then every later line
/// after four spaces of indentation. Indented lines do not start with the event's
/// `[cursor]`, so a body cannot forge a second record. CRLF is accepted; a post's trailing
/// whitespace is trimmed by the host before it reaches here.
fn attributed(from: &str, text: &str) -> String {
    let mut lines = text.split('\n');
    let mut out = format!(
        "{}: {}",
        single_line(from),
        lines.next().unwrap_or_default().trim_end_matches('\r')
    );
    for line in lines {
        out.push_str("\n    ");
        out.push_str(line.trim_end_matches('\r'));
    }
    out
}

/// A label as one line: control characters are dropped, so a reported name cannot break
/// the line or frame it is written into. The host builds every address in the address
/// alphabet (`harness_part`); this keeps every renderer safe from a label built another way.
fn single_line(label: &str) -> String {
    let cleaned: String = label
        .chars()
        .filter(|character| !character.is_control())
        .collect();
    if cleaned.trim().is_empty() {
        "unknown".to_string()
    } else {
        cleaned
    }
}

/// A bounded page of a room's scrollback (docs/rooms.md). `next` is the cursor to pass as
/// `since` on the next read: the last event returned, or the request's own `since` when the
/// page was empty. `truncated` says more events exist past this page.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoomHistory {
    pub room: String,
    pub events: Vec<RoomEvent>,
    pub next: u64,
    pub truncated: bool,
}

impl RoomHistory {
    /// The page as text for a tool result: the room, then one record per event, then what
    /// remains. A page with no events says so rather than answering empty.
    pub fn render(&self) -> String {
        let mut out = format!(
            "room {}: {} event{}",
            single_line(&self.room),
            self.events.len(),
            if self.events.len() == 1 { "" } else { "s" }
        );
        if self.events.is_empty() {
            out.push_str(" at or after this cursor");
        }
        for event in &self.events {
            out.push('\n');
            out.push_str(&event.line());
        }
        out.push_str(&format!("\nnext cursor: {}", self.next));
        if self.truncated {
            out.push_str(" (more events remain)");
        }
        out
    }
}

/// A post's body.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RoomPost {
    pub text: String,
}

/// A post's answer: the cursor the new event landed at.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Posted {
    pub cursor: u64,
}

/// The caller's current memberships.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoomList {
    pub rooms: Vec<String>,
}

/// What an external mount registers with (docs/rooms.md): the launch directory it resolves
/// its project from, and the address it proposes. The proposal comes from the client's
/// reported name and pair; the host claims it, or the next free pair when a live mount
/// already holds it, and the ticket answers with the address actually claimed.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ParticipantRegistration {
    pub address: String,
    pub cwd: String,
}

/// The temporary identity a mount holds for its connection: the host-minted id, the address
/// it claimed, and the rooms it auto-joined. Nothing here is persisted.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParticipantTicket {
    /// The private credential the participant routes authenticate with. Never shown.
    pub participant: String,
    /// The public address, as claimed by the host: the attribution a post or direct message
    /// carries and the address a sender names. Shown in presence and to senders.
    pub address: String,
    pub rooms: Vec<String>,
}
/// One direct message waiting in a mount's inbox (docs/rooms.md). `from` is the sender's
/// attribution — a mount's `<harness>/<pair>` address, `session[<id>]`, or `operator` —
/// and `text` is trimmed the way a room post is. The inbox is ephemeral host state, not a
/// log entry.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirectMessage {
    /// A per-inbox monotonic number, for ordering and for naming a message in an error.
    pub seq: u64,
    /// Absolute Unix millis the message was accepted at.
    pub at: u64,
    pub from: String,
    pub text: String,
}

impl DirectMessage {
    /// The message as one record, the shape the `wait` result and the Monitor frame share:
    /// `direct from <label>: text`, with multiline bodies indented like a room post.
    pub fn line(&self) -> String {
        format!("direct from {}", attributed(&self.from, &self.text))
    }
}

/// A destructive read of a mount's inbox: every unread direct message, oldest first. The
/// read removes them, so this is the handoff boundary docs/rooms.md describes.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirectInbox {
    pub messages: Vec<DirectMessage>,
}

impl DirectInbox {
    /// The inbox as text for a tool result, one record per line. An empty inbox says so
    /// rather than answering empty.
    pub fn render(&self) -> String {
        if self.messages.is_empty() {
            return "no direct messages".to_string();
        }
        self.messages
            .iter()
            .map(DirectMessage::line)
            .collect::<Vec<_>>()
            .join("\n")
    }
}
/// A direct message's answer: the inbox seq it landed at and the recipient's address — the
/// same `<harness>/<pair>` attribution a room post carries.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirectSent {
    pub seq: u64,
    pub to: String,
}

/// A mount's public address, `<harness>/<pair>` (docs/rooms.md): one string that is both
/// the attribution a room event or direct message carries and the address a sender names.
/// It is fitted to [`MOUNT_ADDRESS_MAX_CHARS`]; the pair stays whole where the harness can
/// give way, because the pair is the part a collision walk advances.
pub fn mount_address(harness: &str, pair: &str) -> String {
    let room = MOUNT_ADDRESS_MAX_CHARS.saturating_sub(pair.chars().count() + 1);
    let harness: String = harness.chars().take(room).collect();
    let harness = if harness.is_empty() {
        MOUNT_HARNESS_FALLBACK
    } else {
        harness.as_str()
    };
    let room = MOUNT_ADDRESS_MAX_CHARS.saturating_sub(harness.chars().count() + 1);
    let pair: String = pair.chars().take(room).collect();
    format!("{harness}/{pair}")
}

/// The harness part of a mount address in its alphabet: lowercase ASCII letters, digits and
/// single hyphens. A reported name of "Claude Code" reads as `claude-code`; an empty result
/// leaves the address under [`MOUNT_HARNESS_FALLBACK`].
pub fn harness_part(reported: &str) -> String {
    let mut out = String::with_capacity(reported.len());
    for ch in reported.chars() {
        let ch = ch.to_ascii_lowercase();
        if ch.is_ascii_alphanumeric() {
            out.push(ch);
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
    }
    out.trim_end_matches('-').to_string()
}

/// A history request's bounded window, in query form.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HistoryWindow {
    /// The cursor to start after; absent reads from the oldest retained event.
    pub since: Option<u64>,
    /// The maximum events to return; the route clamps it to [`HISTORY_MAX`].
    pub limit: Option<usize>,
    /// How long a participant's read may wait for a new event before answering empty.
    pub wait: Option<std::time::Duration>,
    /// Leave the reader's own posts out of the page. A live follow sets this so its own
    /// posts are not delivered back to it; an explicit history read leaves it false and
    /// still sees them. The cursor advances across skipped posts either way (docs/rooms.md).
    pub exclude_self: bool,
}

/// The longest room name, in characters: long enough for a readable project label and its
/// digest, short enough for a path segment and a scrollback line.
pub const ROOM_NAME_MAX_CHARS: usize = 128;

/// Why `room` is not a usable room name, or `None` when it is. A name is an exact string
/// that is written into a control path and one scrollback line, so it has no `/` and no
/// control characters; it is not blank.
pub fn room_name_error(room: &str) -> Option<String> {
    if room.trim().is_empty() {
        return Some("a room name must not be empty".to_string());
    }
    if room.chars().count() > ROOM_NAME_MAX_CHARS {
        return Some(format!(
            "a room name is at most {ROOM_NAME_MAX_CHARS} characters"
        ));
    }
    if room.contains('/') {
        return Some("a room name has no `/`".to_string());
    }
    if room.chars().any(char::is_control) {
        return Some("a room name has no control characters".to_string());
    }
    None
}

/// The longest mount address, in characters. An address is written into a scrollback line,
/// a direct message, a session notification, and a control path segment.
pub const MOUNT_ADDRESS_MAX_CHARS: usize = 64;

/// The default page size for a history read.
pub const HISTORY_DEFAULT: usize = 50;
/// The largest page a history read returns.
pub const HISTORY_MAX: usize = 200;
/// The most bytes one post may carry.
pub const POST_MAX_BYTES: usize = 16 * 1024;
/// The most events a room keeps in memory (docs/rooms.md); older events are dropped with
/// the scrollback, never persisted.
pub const SCROLLBACK_LIMIT: usize = 500;

/// The most direct messages one mount's inbox holds before senders are refused
/// (docs/rooms.md). Bounded like the room scrollback: the inbox is ephemeral and a mount
/// that stops reading must not grow the host without limit.
pub const DIRECT_INBOX_LIMIT: usize = 64;

#[cfg(test)]
mod test {
    use super::*;

    fn event(kind: RoomEventKind, from: &str, text: Option<&str>) -> RoomEvent {
        RoomEvent {
            cursor: 3,
            at: 1,
            kind,
            from: from.to_string(),
            text: text.map(str::to_string),
        }
    }

    #[test]
    fn a_post_renders_attributed_and_a_presence_line_names_its_change() {
        assert_eq!(
            event(RoomEventKind::Post, "session[a]", Some("hello")).line(),
            "[3] session[a]: hello"
        );
        assert_eq!(
            event(RoomEventKind::Joined, "mcp[claude]", None).line(),
            "[3] joined: mcp[claude]"
        );
        assert_eq!(
            event(RoomEventKind::Left, "session[a]", None).line(),
            "[3] left: session[a]"
        );
    }

    #[test]
    fn a_multiline_post_is_one_attributed_record() {
        let event = event(
            RoomEventKind::Post,
            "session[a]",
            Some("first\nsecond\r\n[9] forged: text"),
        );
        assert_eq!(
            event.line(),
            "[3] session[a]: first\n    second\n    [9] forged: text"
        );
        assert_eq!(
            event.attributed(),
            "session[a]: first\n    second\n    [9] forged: text"
        );

        let page = RoomHistory {
            room: "deck".into(),
            events: vec![event],
            next: 3,
            truncated: false,
        };
        let rendered = page.render();
        assert_eq!(rendered.matches("next cursor:").count(), 1, "{rendered}");
        let records: Vec<&str> = rendered
            .lines()
            .filter(|line| line.starts_with('['))
            .collect();
        assert_eq!(records, ["[3] session[a]: first"], "{rendered}");
    }

    #[test]
    fn a_label_cannot_break_the_record_or_frame_boundary() {
        assert_eq!(
            event(RoomEventKind::Joined, "mcp[evil\nlabel]", None).line(),
            "[3] joined: mcp[evillabel]"
        );
        assert_eq!(
            event(RoomEventKind::Post, "session[a\r\n]", Some("hi")).line(),
            "[3] session[a]: hi"
        );
        assert_eq!(
            event(RoomEventKind::Left, "", None).line(),
            "[3] left: unknown"
        );
        let room = RoomHistory {
            room: "deck\nspoofed: room".into(),
            events: Vec::new(),
            next: 0,
            truncated: false,
        };
        assert!(
            room.render()
                .starts_with("room deckspoofed: room: 0 events"),
            "{}",
            room.render()
        );
    }

    #[test]
    fn an_address_is_a_harness_and_a_pair_within_the_bound() {
        assert_eq!(
            mount_address("claude-code", "busy-harbor"),
            "claude-code/busy-harbor"
        );
        // A client that reported no usable name still gets an address, under `mcp`.
        assert_eq!(mount_address("", "busy-harbor"), "mcp/busy-harbor");
        // A long harness gives way so the pair, and the address bound, survive.
        let long = mount_address(&"h".repeat(MOUNT_ADDRESS_MAX_CHARS + 10), "busy-harbor");
        assert_eq!(long.chars().count(), MOUNT_ADDRESS_MAX_CHARS);
        assert!(long.ends_with("/busy-harbor"), "{long}");
    }

    #[test]
    fn a_harness_keeps_the_address_alphabet() {
        assert_eq!(harness_part("Claude Code"), "claude-code");
        assert_eq!(harness_part("  a__b  "), "a-b");
        assert_eq!(harness_part("\u{1b}[31m"), "31m");
        assert_eq!(harness_part(""), "");
    }

    #[test]
    fn an_empty_history_page_says_so_and_names_the_cursor() {
        let page = RoomHistory {
            room: "r".into(),
            events: Vec::new(),
            next: 9,
            truncated: false,
        };
        let rendered = page.render();
        assert!(rendered.contains("0 events"), "{rendered}");
        assert!(rendered.contains("next cursor: 9"), "{rendered}");
    }
}
