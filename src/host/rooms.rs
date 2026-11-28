//! Ephemeral chat rooms (docs/rooms.md): the host-wide registry of named rooms, their
//! bounded in-memory scrollback, and the live members a post is delivered to.
//!
//! Rooms are host state, not a session's. A session's **durable** membership is the fold
//! of its log's [`crate::record::log::Telemetry::RoomJoined`] and `RoomLeft` records
//! ([`crate::record::log::room_memberships`]); this registry holds the **live** presence
//! rebuilt from that fold on adopt, plus the memberships of external `efference mcp`
//! participants, which last only for their connection. Scrollback is in memory only: a
//! host restart clears it and the membership records rebuild the rooms.
//!
//! A post is delivered to live session members through the ordinary ambient inbox
//! ([`crate::session::Session::notify`]) without a wake and without an echo to the
//! publisher. Presence changes reach only the scrollback a `history` read returns; they
//! never wake a session. Human clients neither generate nor receive presence.
//!
//! A mount also has an inbox (docs/rooms.md): a bounded, in-memory FIFO of direct messages,
//! addressed to its public address and read destructively by `wait` or the combined
//! Monitor. The address routes and attributes; only the private participant id authenticates
//! a read. Both the address and the inbox live exactly as long as the participant record.

use super::*;
use crate::protocol::rooms::{
    DIRECT_INBOX_LIMIT, DirectInbox, DirectMessage, HISTORY_MAX, POST_MAX_BYTES, RoomEvent,
    RoomEventKind, RoomHistory, SCROLLBACK_LIMIT, harness_part, mount_address,
};
use crate::record::names::sources::{MOUNT_HARNESS_FALLBACK, address_parts};
use std::collections::{BTreeMap, VecDeque};
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use tokio::sync::Notify;

/// How often a mount's heartbeat task calls the host while the mount process lives.
pub const PARTICIPANT_HEARTBEAT: Duration = Duration::from_secs(60);

/// How long an external participant's membership survives without a heartbeat from its
/// mount. This is crash cleanup only: the mount sends [`PARTICIPANT_HEARTBEAT`] regardless
/// of whether its client is using a room, so a connected but quiet mount keeps its
/// memberships indefinitely. A normal exit disconnects explicitly.
pub const PARTICIPANT_TTL: Duration = Duration::from_secs(5 * 60);

/// Who a room membership belongs to. A session id is a hosted session; a participant id is
/// one `efference mcp` mount's connection, minted by the host and never persisted.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Member {
    Session(String),
    Participant(String),
}

impl Member {
    /// The crate-level label a post or a presence line is attributed to. The participant
    /// id is deliberately absent: the address is a public label, not an identity.
    fn label(&self, participants: &BTreeMap<String, Participant>) -> String {
        match self {
            Member::Session(id) => format!("session[{id}]"),
            // A member whose participant record is gone has no address, and a fabricated
            // one would look routable; the bracket form reads as an unnamed MCP client and
            // is never an address a sender can target.
            Member::Participant(id) => participants
                .get(id)
                .map_or_else(|| "mcp[unknown]".to_string(), |p| p.address.clone()),
        }
    }
}

/// A room registry operation's refusal. These are the conditions a route reports as
/// `403` or `400`; nothing here refuses silently.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RoomsError {
    /// The caller is not a member of the room it tried to read or post to.
    NotMember(String),
    /// The room does not exist, or has never had a member.
    NoRoom(String),
    /// A post was empty after trimming.
    EmptyPost,
    /// A post was over [`POST_MAX_BYTES`].
    PostTooLong,
    /// The room name cannot be written into a control path: blank, too long, or carrying
    /// `/` or a control character.
    BadRoomName(String),
    /// A participant id this host does not hold, or has expired.
    UnknownParticipant,
    /// No live mount holds this public address: it disconnected, expired, or was never
    /// registered (docs/rooms.md).
    NoMount(String),
    /// Every pair for this harness's address is held by a live mount, and the host does not
    /// suffix or rename a claimed address to make room. Refused rather than handing out an
    /// address a sender cannot tell apart from another.
    NoAddress(String),
    /// The target mount's inbox is at [`DIRECT_INBOX_LIMIT`]; it must read before more
    /// can arrive.
    InboxFull(String),
    /// The session's log could not record the membership change.
    Log(String),
}

impl std::fmt::Display for RoomsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RoomsError::NotMember(room) => {
                write!(f, "not a member of room {room:?}; `rooms__join` it first")
            }
            RoomsError::NoRoom(room) => write!(f, "no room {room:?}"),
            RoomsError::BadRoomName(reason) => write!(f, "{reason}"),
            RoomsError::EmptyPost => write!(f, "a post needs text"),
            RoomsError::PostTooLong => write!(
                f,
                "a post is at most {POST_MAX_BYTES} bytes; send a shorter message or a file"
            ),
            RoomsError::UnknownParticipant => {
                write!(f, "this mount's room participant is unknown or has expired")
            }
            RoomsError::NoMount(address) => write!(
                f,
                "no live mount at address {address:?}; it may have disconnected or never existed"
            ),
            RoomsError::NoAddress(harness) => write!(
                f,
                "no free address remains for harness {harness:?}: every pair is held by a live mount"
            ),
            RoomsError::InboxFull(label) => write!(
                f,
                "{label}'s inbox already holds {DIRECT_INBOX_LIMIT} unread direct messages; it must read them before more can arrive"
            ),
            RoomsError::Log(error) => write!(f, "could not record room membership: {error}"),
        }
    }
}

impl std::error::Error for RoomsError {}

type Result<T> = std::result::Result<T, RoomsError>;

/// An external mount's temporary identity.
#[derive(Clone, Debug)]
struct Participant {
    /// The public address the host claimed for it (docs/rooms.md): the attribution its
    /// posts and direct messages carry and the address a sender names. Distinct from the
    /// private id that keys this record and authenticates the mount's calls.
    address: String,
    last_seen: Instant,
}

/// One mount's direct-message inbox: a bounded FIFO read destructively by whichever of
/// `wait` or the combined Monitor asks first (docs/rooms.md). Ephemeral: it lives only as
/// long as the participant record.
struct Inbox {
    messages: VecDeque<DirectMessage>,
    next_seq: u64,
    changed: Arc<Notify>,
}

impl Inbox {
    fn new() -> Self {
        Self {
            messages: VecDeque::new(),
            next_seq: 1,
            changed: Arc::new(Notify::new()),
        }
    }
}

/// One scrollback entry: the event a reader sees, and the member that authored it. The
/// author is host-side only — a live follow compares it with its own membership to skip
/// its own posts, and it never reaches the wire (docs/rooms.md).
#[derive(Clone, Debug)]
struct StoredEvent {
    event: RoomEvent,
    author: Option<Member>,
}

/// One room: its scrollback (bounded), the live members, the next cursor to hand out, and
/// the signal a waiting history read arms.
struct Room {
    scrollback: VecDeque<StoredEvent>,
    /// `member -> its label at join time`. A participant's label includes its client name.
    members: BTreeMap<Member, String>,
    next_cursor: u64,
    changed: Arc<Notify>,
}

impl Room {
    fn new() -> Self {
        Self {
            scrollback: VecDeque::new(),
            members: BTreeMap::new(),
            next_cursor: 1,
            changed: Arc::new(Notify::new()),
        }
    }

    /// Record one event and return it. `author` is the member that caused it, when one did;
    /// presence events and the operator's posts have none.
    fn push(
        &mut self,
        kind: RoomEventKind,
        from: String,
        author: Option<Member>,
        text: Option<String>,
    ) -> RoomEvent {
        let cursor = self.next_cursor;
        self.next_cursor += 1;
        let event = RoomEvent {
            cursor,
            at: crate::record::log::Timestamp::now().0,
            kind,
            from,
            text,
        };
        self.scrollback.push_back(StoredEvent {
            event: event.clone(),
            author,
        });
        while self.scrollback.len() > SCROLLBACK_LIMIT {
            self.scrollback.pop_front();
        }
        event
    }

    /// One bounded page: the events after `since`, oldest first, with `next` the cursor to
    /// resume from. `presence` decides whether join/leave events are included;
    /// `exclude_self` leaves posts authored by that member out of the page. `next` advances
    /// across the events read even when they are filtered out, so a reader that hides
    /// presence or its own posts cannot stall on its own cursor.
    fn history(
        &self,
        since: Option<u64>,
        limit: usize,
        presence: bool,
        exclude_self: Option<&Member>,
    ) -> RoomHistory {
        let since = since.unwrap_or(0);
        let limit = limit.max(1);
        let mut window: Vec<StoredEvent> = self
            .scrollback
            .iter()
            .filter(|stored| stored.event.cursor > since)
            .take(limit + 1)
            .cloned()
            .collect();
        let truncated = window.len() > limit;
        window.truncate(limit);
        let next = window.last().map_or(since, |stored| stored.event.cursor);
        let events = window
            .into_iter()
            .filter(|stored| {
                if !presence && !matches!(stored.event.kind, RoomEventKind::Post) {
                    return false;
                }
                !(matches!(stored.event.kind, RoomEventKind::Post)
                    && exclude_self.is_some_and(|me| stored.author.as_ref() == Some(me)))
            })
            .map(|stored| stored.event)
            .collect();
        RoomHistory {
            room: String::new(),
            events,
            next,
            truncated,
        }
    }
}

/// The host's room registry (docs/rooms.md).
#[derive(Default)]
pub struct Rooms {
    inner: Mutex<Inner>,
}

#[derive(Default)]
struct Inner {
    rooms: BTreeMap<String, Room>,
    participants: BTreeMap<String, Participant>,
    /// Public address -> the private participant id it routes to, for every live mount.
    /// This is also the claim that keeps two mounts from holding one address; the entry is
    /// removed when its participant leaves, so a released address is free to reuse.
    /// Addresses are for routing and attribution only; nothing here is a read credential
    /// (docs/rooms.md).
    addresses: BTreeMap<String, String>,
    /// Private participant id -> its inbox. Removed with the participant.
    inboxes: BTreeMap<String, Inbox>,
}

/// The harness and pair a registration proposes, canonicalized: the host does not trust a
/// client string as an address it did not shape. A well-formed address is taken apart and
/// its harness reduced to the canonical alphabet (empty, so unusable, falls back to
/// [`MOUNT_HARNESS_FALLBACK`]); anything not address-shaped does the same wholesale. A pair
/// that is not one of the host's word pairs is replaced with a fresh one, so a claim always
/// starts from a pair the collision walk knows.
fn proposed_parts(proposed: &str) -> (String, String) {
    let (reported_harness, reported_pair) =
        address_parts(proposed).unwrap_or((MOUNT_HARNESS_FALLBACK, ""));
    let harness = harness_part(reported_harness);
    let harness = if harness.is_empty() {
        MOUNT_HARNESS_FALLBACK.to_string()
    } else {
        harness
    };
    let pair = if slug::pair_index(reported_pair).is_some() {
        reported_pair.to_string()
    } else {
        slug::random_pair()
    };
    (harness, pair)
}

/// The address to give a mount: the proposed one when no live mount holds it, otherwise the
/// next free pair in list order from the proposed pair's place. Only live claims count, so a
/// released address is free again. `None` when every pair for the harness is claimed.
fn claim_address(inner: &Inner, harness: &str, pair: &str) -> Option<String> {
    let proposed = mount_address(harness, pair);
    if !inner.addresses.contains_key(&proposed) {
        return Some(proposed);
    }
    let start = slug::pair_index(pair).unwrap_or(0);
    (0..slug::PAIR_COUNT)
        .map(|offset| mount_address(harness, &slug::pair_at((start + offset) % slug::PAIR_COUNT)))
        .find(|candidate| !inner.addresses.contains_key(candidate))
}

impl Rooms {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The rooms `member` is currently in, sorted by name.
    pub fn list(&self, member: &Member) -> Vec<String> {
        let inner = self.lock();
        inner
            .rooms
            .iter()
            .filter(|(_, room)| room.members.contains_key(member))
            .map(|(name, _)| name.clone())
            .collect()
    }

    /// Whether `member` is in `room`. Never creates the room.
    pub fn is_member(&self, member: &Member, room: &str) -> bool {
        let inner = self.lock();
        inner
            .rooms
            .get(room)
            .is_some_and(|room| room.members.contains_key(member))
    }

    /// Subscribe `member` to `room`, creating the room if needed. Returns whether this was
    /// a new membership; a repeat is a no-op and emits no presence event (docs/rooms.md).
    /// `announce` records the live join in the scrollback; a host restoring its sessions at
    /// startup passes `false`, an explicit change or resume passes `true`.
    pub fn join(&self, member: &Member, room: &str, label: &str, announce: bool) -> bool {
        let mut inner = self.lock();
        let entry = inner
            .rooms
            .entry(room.to_string())
            .or_insert_with(Room::new);
        if entry.members.contains_key(member) {
            return false;
        }
        entry.members.insert(member.clone(), label.to_string());
        if announce {
            let from = label.to_string();
            entry.push(RoomEventKind::Joined, from, None, None);
            entry.changed.notify_waiters();
        }
        true
    }

    /// Drop `member` from `room`. Returns whether it was a member; a no-op emits nothing.
    pub fn leave(&self, member: &Member, room: &str, announce: bool) -> bool {
        let mut inner = self.lock();
        let Some(entry) = inner.rooms.get_mut(room) else {
            return false;
        };
        let Some(label) = entry.members.remove(member) else {
            return false;
        };
        if announce {
            entry.push(RoomEventKind::Left, label, None, None);
            entry.changed.notify_waiters();
        }
        true
    }

    /// Remove `member` from every room, announcing each live leave. What an archive or a
    /// mount disconnect does; the durable membership record is untouched (docs/rooms.md).
    pub fn depart(&self, member: &Member) {
        let mut inner = self.lock();
        let inner = &mut *inner;
        for room in inner.rooms.values_mut() {
            if let Some(label) = room.members.remove(member) {
                room.push(RoomEventKind::Left, label, None, None);
                room.changed.notify_waiters();
            }
        }
    }

    /// Post `text` to `room` as `from`. `member` is `Some` for a participant that must be
    /// a member; `None` is the operator, who posts through a selected session's membership
    /// and is not a room participant (docs/rooms.md). The second half of the answer is the
    /// live session members to deliver to, with the publisher left out.
    pub fn post(
        &self,
        member: Option<&Member>,
        room: &str,
        text: &str,
        from: String,
    ) -> Result<(RoomEvent, Vec<String>)> {
        let text = text.trim_end().to_string();
        if text.trim().is_empty() {
            return Err(RoomsError::EmptyPost);
        }
        if text.len() > POST_MAX_BYTES {
            return Err(RoomsError::PostTooLong);
        }
        let mut inner = self.lock();
        let inner = &mut *inner;
        let entry = inner
            .rooms
            .get_mut(room)
            .ok_or_else(|| RoomsError::NoRoom(room.to_string()))?;
        if let Some(member) = member
            && !entry.members.contains_key(member)
        {
            return Err(RoomsError::NotMember(room.to_string()));
        }
        let event = entry.push(RoomEventKind::Post, from, member.cloned(), Some(text));
        entry.changed.notify_waiters();
        let sessions = entry
            .members
            .keys()
            .filter(|candidate| Some(*candidate) != member)
            .filter_map(|candidate| match candidate {
                Member::Session(id) => Some(id.clone()),
                Member::Participant(_) => None,
            })
            .collect();
        Ok((event, sessions))
    }

    /// One bounded page of `room`'s scrollback, requiring membership. `presence` includes
    /// join/leave events in the page; the operator's read hides them (docs/rooms.md).
    pub fn history(
        &self,
        member: &Member,
        room: &str,
        since: Option<u64>,
        limit: usize,
        presence: bool,
        exclude_self: Option<&Member>,
    ) -> Result<RoomHistory> {
        let inner = self.lock();
        let entry = inner
            .rooms
            .get(room)
            .ok_or_else(|| RoomsError::NoRoom(room.to_string()))?;
        if !entry.members.contains_key(member) {
            return Err(RoomsError::NotMember(room.to_string()));
        }
        let mut page = entry.history(since, limit, presence, exclude_self);
        page.room = room.to_string();
        Ok(page)
    }

    /// [`history`](Self::history) for a participant's live follow, waiting up to `wait` for
    /// the page to become non-empty or for the scan to advance past events it hid. Presence
    /// events are included: a waiting read is only ever the follow, which shows them.
    /// Interest is registered before the page is read: `notify_waiters` stores no permit, so
    /// a notify between the read and the await would otherwise be lost.
    pub async fn history_waiting(
        &self,
        member: &Member,
        room: &str,
        since: Option<u64>,
        limit: usize,
        exclude_self: bool,
        wait: Option<Duration>,
    ) -> Result<RoomHistory> {
        let deadline = wait.map(|wait| Instant::now() + wait);
        loop {
            let signal = {
                let inner = self.lock();
                Arc::clone(
                    &inner
                        .rooms
                        .get(room)
                        .ok_or_else(|| RoomsError::NoRoom(room.to_string()))?
                        .changed,
                )
            };
            let mut notified = std::pin::pin!(signal.notified());
            notified.as_mut().enable();
            let page = self.history(
                member,
                room,
                since,
                limit,
                true,
                exclude_self.then_some(member),
            )?;
            let Some(deadline) = deadline else {
                return Ok(page);
            };
            // A page can hold only the follower's own posts and still have advanced the
            // cursor. Answer it so the caller resumes from `next` instead of waiting out
            // the poll for an event it will never show.
            if !page.events.is_empty() || page.next > since.unwrap_or(0) {
                return Ok(page);
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Ok(page);
            }
            if tokio::time::timeout(remaining, notified).await.is_err() {
                // Timed out: answer with what is there now (still empty).
                return Ok(page);
            }
        }
    }

    /// Register a mount's temporary identity and auto-join `default_room` when the mount's
    /// project is registered (docs/rooms.md). `proposed` is the address the client asks
    /// for; the host mints the private id and claims the address, taking the next free pair
    /// in list order if a live mount already holds it.
    pub fn register(
        &self,
        proposed: &str,
        default_room: Option<String>,
    ) -> Result<(String, String, Vec<String>)> {
        let (harness, pair) = proposed_parts(proposed);
        let id = mint_participant_id();
        let address = {
            // The claim and the participant's insertion share one lock, so two mounts can
            // never both see the same address free, and no caller can observe a claimed
            // address without the participant that holds it.
            let mut inner = self.lock();
            let address = claim_address(&inner, &harness, &pair)
                .ok_or_else(|| RoomsError::NoAddress(harness.clone()))?;
            inner.addresses.insert(address.clone(), id.clone());
            inner.inboxes.insert(id.clone(), Inbox::new());
            inner.participants.insert(
                id.clone(),
                Participant {
                    address: address.clone(),
                    last_seen: Instant::now(),
                },
            );
            address
        };
        let mut rooms = Vec::new();
        if let Some(room) = default_room {
            let member = Member::Participant(id.clone());
            // A participant's default join is a live change, so it is announced.
            self.join(&member, &room, &address, true);
            rooms.push(room);
        }
        Ok((id, address, rooms))
    }

    /// Record a call from a participant; an unknown or expired id is refused.
    pub fn touch(&self, participant: &str) -> Result<()> {
        let mut inner = self.lock();
        let entry = inner
            .participants
            .get_mut(participant)
            .ok_or(RoomsError::UnknownParticipant)?;
        entry.last_seen = Instant::now();
        Ok(())
    }

    /// Drop a participant and every membership it held, announcing each live leave. What a
    /// mount's disconnect does; nothing persists.
    pub fn disconnect(&self, participant: &str) -> bool {
        let member = Member::Participant(participant.to_string());
        let known = {
            let mut inner = self.lock();
            let removed = inner.participants.remove(participant);
            if let Some(participant) = &removed {
                inner.addresses.remove(&participant.address);
            }
            // The inbox is removed with the participant; wake a waiting read so it
            // answers "unknown" instead of sleeping out its bound.
            if let Some(inbox) = inner.inboxes.remove(participant) {
                inbox.changed.notify_waiters();
            }
            removed.is_some()
        };
        if known {
            self.depart(&member);
        }
        known
    }

    /// Drop participants whose mount has not heartbeated for [`PARTICIPANT_TTL`],
    /// announcing their leaves. The backstop for a crashed mount; a live mount
    /// heartbeats even while its client is idle, and a normal exit disconnects.
    pub fn expire(&self) {
        let stale: Vec<String> = {
            let inner = self.lock();
            let now = Instant::now();
            inner
                .participants
                .iter()
                .filter(|(_, participant)| {
                    now.saturating_duration_since(participant.last_seen) > PARTICIPANT_TTL
                })
                .map(|(id, _)| id.clone())
                .collect()
        };
        for id in stale {
            self.disconnect(&id);
        }
    }

    /// A live participant's public address, if it is still registered.
    pub fn address(&self, participant: &str) -> Option<String> {
        self.lock()
            .participants
            .get(participant)
            .map(|participant| participant.address.clone())
    }

    /// Whether `participant` is a live participant.
    pub fn is_participant(&self, participant: &str) -> bool {
        self.lock().participants.contains_key(participant)
    }

    /// Enqueue one direct message from `from` to the live mount at `address`, answering the
    /// per-inbox seq and the target's address. A full inbox and an address no live mount
    /// holds are both refused rather than dropped (docs/rooms.md). Resolution and the
    /// enqueue happen under one lock, so a single send resolves its recipient once even
    /// when the address is released and claimed again by another mount.
    pub fn send_direct(&self, from: &str, address: &str, text: &str) -> Result<(u64, String)> {
        let text = text.trim_end().to_string();
        if text.trim().is_empty() {
            return Err(RoomsError::EmptyPost);
        }
        if text.len() > POST_MAX_BYTES {
            return Err(RoomsError::PostTooLong);
        }
        // A mount that stopped heartbeating more than the TTL ago is gone even if the
        // backstop sweep has not run yet; its address must not accept a message no one
        // will read (docs/rooms.md).
        self.expire();
        let mut inner = self.lock();
        let target = inner
            .addresses
            .get(address)
            .cloned()
            .ok_or_else(|| RoomsError::NoMount(address.to_string()))?;
        let to = Member::Participant(target.clone()).label(&inner.participants);
        let inbox = inner
            .inboxes
            .get_mut(&target)
            .ok_or_else(|| RoomsError::NoMount(address.to_string()))?;
        if inbox.messages.len() >= DIRECT_INBOX_LIMIT {
            return Err(RoomsError::InboxFull(to));
        }
        let seq = inbox.next_seq;
        inbox.next_seq += 1;
        inbox.messages.push_back(DirectMessage {
            seq,
            at: crate::record::log::Timestamp::now().0,
            from: from.to_string(),
            text,
        });
        inbox.changed.notify_waiters();
        Ok((seq, to))
    }

    /// The unread direct messages for `participant`, without removing them. A consumer
    /// peeks, then takes only when it is ready to deliver: a destructive read abandoned
    /// mid-flight (a status winning `wait`, a Monitor teardown) would hand the messages to
    /// nobody. The take that follows is authoritative, so two consumers racing a peek
    /// still split one FIFO.
    pub fn peek_direct(&self, participant: &str) -> Result<DirectInbox> {
        let mut inner = self.lock();
        let entry = inner
            .participants
            .get_mut(participant)
            .ok_or(RoomsError::UnknownParticipant)?;
        entry.last_seen = Instant::now();
        let inbox = inner
            .inboxes
            .get(participant)
            .ok_or(RoomsError::UnknownParticipant)?;
        Ok(DirectInbox {
            messages: inbox.messages.iter().cloned().collect(),
        })
    }

    /// A non-destructive read that waits up to `wait` for a message to arrive. `wait` and
    /// the combined Monitor race this long peek against their other sources and take only
    /// once it answers non-empty, so no destructive read is left in flight when the other
    /// source wins (docs/rooms.md).
    pub async fn peek_direct_waiting(
        &self,
        participant: &str,
        wait: Option<Duration>,
    ) -> Result<DirectInbox> {
        self.await_direct(participant, wait, false).await
    }

    /// Take every unread direct message for `participant`, waiting up to `wait` for one to
    /// arrive. The take is destructive and atomic under the registry lock, so `wait` and
    /// the combined Monitor are competing consumers of one FIFO, not two broadcasts
    /// (docs/rooms.md).
    pub async fn take_direct(
        &self,
        participant: &str,
        wait: Option<Duration>,
    ) -> Result<DirectInbox> {
        self.await_direct(participant, wait, true).await
    }

    /// The shared wait: interest in the inbox's signal is registered before the queue is
    /// read, because `notify_waiters` stores no permit and a notify in between would be
    /// lost. A destructive read drains under the same lock; a peek clones instead.
    async fn await_direct(
        &self,
        participant: &str,
        wait: Option<Duration>,
        take: bool,
    ) -> Result<DirectInbox> {
        let deadline = wait.map(|wait| Instant::now() + wait);
        loop {
            let signal = {
                let mut inner = self.lock();
                let entry = inner
                    .participants
                    .get_mut(participant)
                    .ok_or(RoomsError::UnknownParticipant)?;
                entry.last_seen = Instant::now();
                // `register` creates the inbox beside the participant and `disconnect`
                // removes both, so a participant without one is a registration that has not
                // finished; refuse rather than mint an inbox no disconnect would remove.
                let inbox = inner
                    .inboxes
                    .get_mut(participant)
                    .ok_or(RoomsError::UnknownParticipant)?;
                Arc::clone(&inbox.changed)
            };
            let mut notified = std::pin::pin!(signal.notified());
            notified.as_mut().enable();
            {
                let mut inner = self.lock();
                let Some(inbox) = inner.inboxes.get_mut(participant) else {
                    return Err(RoomsError::UnknownParticipant);
                };
                if !inbox.messages.is_empty() {
                    let messages = if take {
                        inbox.messages.drain(..).collect()
                    } else {
                        inbox.messages.iter().cloned().collect()
                    };
                    return Ok(DirectInbox { messages });
                }
            }
            let Some(deadline) = deadline else {
                return Ok(DirectInbox::default());
            };
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Ok(DirectInbox::default());
            }
            if tokio::time::timeout(remaining, notified).await.is_err() {
                return Ok(DirectInbox::default());
            }
        }
    }

    /// The display label of `member`, for a tool answer or a test.
    pub fn label(&self, member: &Member) -> String {
        let inner = self.lock();
        member.label(&inner.participants)
    }
}

/// Drop participants whose mount stopped heartbeating (docs/rooms.md). A host-wide task
/// under the host's `Swansong`, started when the host serves, so a crashed mount is cleaned
/// up even when no other room call happens. A live mount heartbeats from its own task, so
/// this never removes a connected mount that is merely quiet.
pub(crate) async fn expiry_sweep(host: std::sync::Weak<Host>) {
    let mut tick = tokio::time::interval(PARTICIPANT_TTL / 2);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tick.tick().await;
        let Some(host) = host.upgrade() else {
            return;
        };
        host.rooms.expire();
    }
}

/// A participant id: `mcp_` and 128 bits of URL-safe randomness. Opaque: the client's
/// reported name is a label, and the id is the only thing that keys a membership.
fn mint_participant_id() -> String {
    use base64::Engine;
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    let mut bytes = [0u8; 16];
    rand::fill(&mut bytes);
    format!("mcp_{}", URL_SAFE_NO_PAD.encode(bytes))
}

impl Host {
    /// Install what builds the in-session room verbs, before the first session boots
    /// (docs/rooms.md). The first install stands.
    pub fn set_room_control(&self, mount: MountRoomControl) {
        let _ = self.room_control.set(mount);
    }

    /// The in-session room server for the session `caller` (docs/rooms.md): built over
    /// this host with `caller` as the identity its calls carry. `None` when no mount was
    /// installed.
    pub(crate) fn room_control_server(
        self: &Arc<Self>,
        caller: &str,
    ) -> Option<Box<dyn crate::tools::RoomServer>> {
        let mount = self.room_control.get()?;
        Some(mount(self, caller.to_string()))
    }

    /// The rooms `caller` is subscribed to (docs/rooms.md). A caller that is not a hosted
    /// session has no memberships.
    pub fn session_rooms(&self, caller: &str) -> Vec<String> {
        self.rooms.list(&Member::Session(caller.to_string()))
    }

    /// Subscribe `caller` to `room` by exact name, creating the room if needed. Only a
    /// successful join is recorded in the session log (docs/rooms.md); a repeat is a
    /// no-op with no record and no presence event.
    pub fn session_join_room(&self, caller: &str, room: &str) -> Result<()> {
        let session = self
            .session(caller)
            .ok_or_else(|| RoomsError::Log(format!("session {caller:?} is not hosted")))?;
        if let Some(reason) = crate::protocol::rooms::room_name_error(room) {
            return Err(RoomsError::BadRoomName(reason));
        }
        let member = Member::Session(caller.to_string());
        if self.rooms.is_member(&member, room) {
            return Ok(());
        }
        session
            .append(
                session.latest_turn(),
                Payload::Telemetry(crate::record::log::Telemetry::RoomJoined {
                    room: room.to_string(),
                }),
            )
            .map_err(|error| RoomsError::Log(error.to_string()))?;
        self.rooms
            .join(&member, room, &format!("session[{caller}]"), true);
        Ok(())
    }

    /// Drop `caller`'s subscription to `room`. A leave that was not a membership records
    /// nothing; "a left default stays left" is the fold over the log (docs/rooms.md).
    pub fn session_leave_room(&self, caller: &str, room: &str) -> Result<()> {
        let session = self
            .session(caller)
            .ok_or_else(|| RoomsError::Log(format!("session {caller:?} is not hosted")))?;
        let member = Member::Session(caller.to_string());
        if !self.rooms.is_member(&member, room) {
            return Ok(());
        }
        session
            .append(
                session.latest_turn(),
                Payload::Telemetry(crate::record::log::Telemetry::RoomLeft {
                    room: room.to_string(),
                }),
            )
            .map_err(|error| RoomsError::Log(error.to_string()))?;
        self.rooms.leave(&member, room, true);
        Ok(())
    }

    /// Post to `room` as `caller`. Requires the caller's membership, records nothing in
    /// the session log (the scrollback is ephemeral), and delivers to every other live
    /// session member's inbox without a wake (docs/rooms.md).
    pub fn session_post_room(&self, caller: &str, room: &str, text: &str) -> Result<u64> {
        let member = Member::Session(caller.to_string());
        let (event, sessions) =
            self.rooms
                .post(Some(&member), room, text, format!("session[{caller}]"))?;
        self.deliver_room_post(room, &event, sessions, Some(&member));
        Ok(event.cursor)
    }

    /// A bounded page of `room`'s scrollback for `caller`, requiring membership.
    pub fn session_room_history(
        &self,
        caller: &str,
        room: &str,
        since: Option<u64>,
        limit: usize,
    ) -> Result<RoomHistory> {
        self.rooms.history(
            &Member::Session(caller.to_string()),
            room,
            since,
            limit.clamp(1, HISTORY_MAX),
            true,
            None,
        )
    }

    /// An operator's post through the selected session `as_session`, whose membership
    /// authorizes the write (docs/rooms.md). Attributed to the operator, not the session;
    /// human clients generate no presence.
    pub fn operator_post_room(&self, as_session: &str, room: &str, text: &str) -> Result<u64> {
        let session = Member::Session(as_session.to_string());
        if !self.rooms.is_member(&session, room) {
            return Err(RoomsError::NotMember(room.to_string()));
        }
        let (event, sessions) = self.rooms.post(None, room, text, "operator".to_string())?;
        self.deliver_room_post(room, &event, sessions, None);
        Ok(event.cursor)
    }

    /// The operator's read of `room` through the selected session's membership.
    pub fn operator_room_history(
        &self,
        as_session: &str,
        room: &str,
        since: Option<u64>,
        limit: usize,
    ) -> Result<RoomHistory> {
        self.rooms.history(
            &Member::Session(as_session.to_string()),
            room,
            since,
            limit.clamp(1, HISTORY_MAX),
            false,
            None,
        )
    }

    /// Deliver a post to live session members' inboxes. Never to the publisher, and never
    /// with a wake: a room post is observation, not an obligation (docs/rooms.md).
    fn deliver_room_post(
        &self,
        room: &str,
        event: &RoomEvent,
        sessions: Vec<String>,
        publisher: Option<&Member>,
    ) {
        let source = format!("room {room}");
        let body = event.attributed();
        for id in sessions {
            if publisher == Some(&Member::Session(id.clone())) {
                continue;
            }
            if let Some(session) = self.session(&id) {
                session.notify(Notification::new(source.clone(), body.clone(), None));
            }
        }
    }

    /// Register an external mount's participant identity and auto-join its project's
    /// default room when the launch directory resolves to a registered project
    /// (docs/rooms.md). `proposed` is the address the mount asks for; the ticket carries the
    /// one the host claimed. A mount outside a registered project starts with no rooms.
    pub fn register_room_participant(
        &self,
        proposed: &str,
        cwd: &Path,
    ) -> Result<crate::protocol::rooms::ParticipantTicket> {
        let default = self.project_room_for(cwd);
        let (participant, address, rooms) = self.rooms.register(proposed, default)?;
        Ok(crate::protocol::rooms::ParticipantTicket {
            participant,
            address,
            rooms,
        })
    }

    /// A mount's liveness call, sent by its heartbeat task whether or not its client is
    /// using a room. A quiet mount is not idle in this sense: the process is alive, so its
    /// memberships stand until it exits or crashes (docs/rooms.md).
    pub fn heartbeat_room_participant(&self, participant: &str) -> Result<()> {
        self.rooms.touch(participant)
    }

    /// The rooms a participant is in, after recording its call.
    pub fn participant_rooms(&self, participant: &str) -> Result<Vec<String>> {
        self.rooms.touch(participant)?;
        self.rooms.expire();
        Ok(self
            .rooms
            .list(&Member::Participant(participant.to_string())))
    }

    /// A participant's join, answered with its memberships. The room is created if needed;
    /// a repeat is a no-op.
    pub fn participant_join_room(&self, participant: &str, room: &str) -> Result<Vec<String>> {
        self.rooms.touch(participant)?;
        if let Some(reason) = crate::protocol::rooms::room_name_error(room) {
            return Err(RoomsError::BadRoomName(reason));
        }
        let member = Member::Participant(participant.to_string());
        self.rooms
            .join(&member, room, &self.rooms.label(&member), true);
        Ok(self.rooms.list(&member))
    }

    /// A participant's leave, answered with its remaining memberships.
    pub fn participant_leave_room(&self, participant: &str, room: &str) -> Result<Vec<String>> {
        self.rooms.touch(participant)?;
        let member = Member::Participant(participant.to_string());
        self.rooms.leave(&member, room, true);
        Ok(self.rooms.list(&member))
    }

    /// A participant's post.
    pub fn participant_post_room(&self, participant: &str, room: &str, text: &str) -> Result<u64> {
        self.rooms.touch(participant)?;
        let member = Member::Participant(participant.to_string());
        let (event, sessions) =
            self.rooms
                .post(Some(&member), room, text, self.rooms.label(&member))?;
        self.deliver_room_post(room, &event, sessions, Some(&member));
        Ok(event.cursor)
    }

    /// A participant's bounded history read.
    pub fn participant_room_history(
        &self,
        participant: &str,
        room: &str,
        since: Option<u64>,
        limit: usize,
    ) -> Result<RoomHistory> {
        self.rooms.touch(participant)?;
        self.rooms.history(
            &Member::Participant(participant.to_string()),
            room,
            since,
            limit.clamp(1, HISTORY_MAX),
            true,
            None,
        )
    }

    /// A participant's history read that may wait for a new event: the long poll a mount
    /// follows a room with (docs/rooms.md). `exclude_self` leaves the mount's own posts out
    /// of the page; the excluded author is derived from the authorized participant, never
    /// from anything the caller sends.
    pub async fn participant_room_history_waiting(
        &self,
        participant: &str,
        room: &str,
        since: Option<u64>,
        limit: usize,
        exclude_self: bool,
        wait: Option<Duration>,
    ) -> Result<RoomHistory> {
        self.rooms.touch(participant)?;
        self.rooms
            .history_waiting(
                &Member::Participant(participant.to_string()),
                room,
                since,
                limit.clamp(1, HISTORY_MAX),
                exclude_self,
                wait,
            )
            .await
    }

    /// A live participant's public address. The mount uses it to show its identity, and it
    /// is the attribution its posts and direct messages carry (docs/rooms.md).
    pub fn participant_address(&self, participant: &str) -> Result<String> {
        self.rooms.touch(participant)?;
        self.rooms
            .address(participant)
            .ok_or(RoomsError::UnknownParticipant)
    }

    /// A hosted session's direct message to the mount at `address`. The sender's label is
    /// the session's; the target is resolved and its inbox filled under one lock.
    pub fn session_send_direct(
        &self,
        caller: &str,
        address: &str,
        text: &str,
    ) -> Result<(u64, String)> {
        self.rooms
            .send_direct(&format!("session[{caller}]"), address, text)
    }

    /// A mount's direct message to the mount at `address`, attributed to the sender's own
    /// address. The sender's private id authenticates the call.
    pub fn participant_send_direct(
        &self,
        participant: &str,
        address: &str,
        text: &str,
    ) -> Result<(u64, String)> {
        self.rooms.touch(participant)?;
        let from = self
            .rooms
            .label(&Member::Participant(participant.to_string()));
        self.rooms.send_direct(&from, address, text)
    }

    /// The operator's direct message to the mount at `address`, through the stateless CLI
    /// or an in-session operator client. Attributed to the operator.
    pub fn operator_send_direct(&self, address: &str, text: &str) -> Result<(u64, String)> {
        self.rooms.send_direct("operator", address, text)
    }

    /// Take a mount's unread direct messages, waiting up to `wait` for one to arrive. The
    /// read is destructive and is the handoff boundary (docs/rooms.md): after it, only the
    /// caller holds the messages.
    pub async fn participant_direct(
        &self,
        participant: &str,
        wait: Option<Duration>,
    ) -> Result<DirectInbox> {
        self.rooms.expire();
        self.rooms.take_direct(participant, wait).await
    }
    /// A mount's unread direct messages without removing them (docs/rooms.md).
    pub fn participant_peek_direct(&self, participant: &str) -> Result<DirectInbox> {
        self.rooms.expire();
        self.rooms.peek_direct(participant)
    }

    /// A mount's unread direct messages without removing them, waiting up to `wait` for one
    /// to arrive (docs/rooms.md). The non-destructive long-poll the combined Monitor and
    /// `wait` race.
    pub async fn participant_peek_direct_waiting(
        &self,
        participant: &str,
        wait: Option<Duration>,
    ) -> Result<DirectInbox> {
        self.rooms.expire();
        self.rooms.peek_direct_waiting(participant, wait).await
    }

    /// Disconnect a mount's participant: leave every room and drop the identity.
    pub fn disconnect_room_participant(&self, participant: &str) -> bool {
        self.rooms.disconnect(participant)
    }

    /// Remove a session's live room presence, announcing each leave. What the end watcher
    /// calls: an archive removes presence, never the recorded subscription (docs/rooms.md).
    pub fn session_left_rooms(&self, id: &str) {
        self.rooms.depart(&Member::Session(id.to_string()));
    }

    /// Restore a session's room presence from its log on adopt (docs/rooms.md).
    /// `announce` is false for the host's own startup restore, which must not flood the
    /// rooms with join lines, and true for a creation and an explicit resume.
    pub(crate) fn restore_session_rooms(&self, session: &Session, announce: bool) {
        let Some(id) = session.id().map(str::to_string) else {
            return;
        };
        let member = Member::Session(id.clone());
        for room in session.room_memberships() {
            self.rooms
                .join(&member, &room, &format!("session[{id}]"), announce);
        }
    }

    /// The default room of the project a launch directory resolves to, when the host
    /// registers that project (docs/rooms.md). The project root comes from the same
    /// worktree lookup a session uses; `None` when the directory resolves to no project
    /// the host has seen.
    pub fn project_room_for(&self, cwd: &Path) -> Option<String> {
        let cwd = crate::platform::home::canonical_here(cwd);
        if !cwd.is_absolute() {
            return None;
        }
        let project = crate::record::session_dir::worktree::project_of(&cwd).unwrap_or(cwd);
        self.registered_project(&project)
            .then(|| crate::record::names::rooms::default_room_name(&project))
    }

    /// Whether `project` is one the host has seen: a hosted or starting session is rooted
    /// there, or the remembered launch index names it (possibly by one of its worktrees).
    fn registered_project(&self, project: &Path) -> bool {
        // `entry` takes the sessions lock too, so snapshot the ids and release it first.
        let ids = self.sessions.lock().unwrap().ids();
        let live = ids.into_iter().any(|id| {
            self.entry(&id).is_some_and(|entry| match entry {
                Entry::Hosted(hosted) => hosted.session.directories().project() == project,
                Entry::Starting(starting) => starting.project() == project,
            })
        });
        live || self.remembered.roots().iter().any(|root| {
            let root = crate::platform::home::canonical_here(root);
            let root_project = crate::record::session_dir::worktree::project_of(&root)
                .unwrap_or_else(|| root.clone());
            root_project == project
        })
    }
}

#[cfg(test)]
mod test;
