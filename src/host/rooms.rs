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

use super::*;
use crate::protocol::rooms::{
    HISTORY_MAX, POST_MAX_BYTES, RoomEvent, RoomEventKind, RoomHistory, SCROLLBACK_LIMIT,
};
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
    /// id is deliberately absent: the reported name is a display label, not an identity.
    fn label(&self, participants: &BTreeMap<String, Participant>) -> String {
        match self {
            Member::Session(id) => format!("session[{id}]"),
            Member::Participant(id) => {
                let name = participants
                    .get(id)
                    .map_or("mcp", |participant| participant.name.as_str());
                format!("mcp[{name}]")
            }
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
            RoomsError::Log(error) => write!(f, "could not record room membership: {error}"),
        }
    }
}

impl std::error::Error for RoomsError {}

type Result<T> = std::result::Result<T, RoomsError>;

/// An external mount's temporary identity.
#[derive(Clone, Debug)]
struct Participant {
    name: String,
    last_seen: Instant,
}

/// One room: its scrollback (bounded), the live members, the next cursor to hand out, and
/// the signal a waiting history read arms.
struct Room {
    scrollback: VecDeque<RoomEvent>,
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

    /// Record one event and return it.
    fn push(&mut self, kind: RoomEventKind, from: String, text: Option<String>) -> RoomEvent {
        let cursor = self.next_cursor;
        self.next_cursor += 1;
        let event = RoomEvent {
            cursor,
            at: crate::record::log::Timestamp::now().0,
            kind,
            from,
            text,
        };
        self.scrollback.push_back(event.clone());
        while self.scrollback.len() > SCROLLBACK_LIMIT {
            self.scrollback.pop_front();
        }
        event
    }

    /// One bounded page: the events after `since`, oldest first, with `next` the cursor to
    /// resume from. `presence` decides whether join/leave events are included; `next`
    /// advances across the events read even when they are filtered out, so a reader that
    /// hides presence cannot stall on its own cursor.
    fn history(&self, since: Option<u64>, limit: usize, presence: bool) -> RoomHistory {
        let since = since.unwrap_or(0);
        let limit = limit.max(1);
        let mut window: Vec<RoomEvent> = self
            .scrollback
            .iter()
            .filter(|event| event.cursor > since)
            .take(limit + 1)
            .cloned()
            .collect();
        let truncated = window.len() > limit;
        window.truncate(limit);
        let next = window.last().map_or(since, |event| event.cursor);
        let events = if presence {
            window
        } else {
            window
                .into_iter()
                .filter(|event| matches!(event.kind, RoomEventKind::Post))
                .collect()
        };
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
            entry.push(RoomEventKind::Joined, from, None);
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
            entry.push(RoomEventKind::Left, label, None);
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
                room.push(RoomEventKind::Left, label, None);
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
        let event = entry.push(RoomEventKind::Post, from, Some(text));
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
    ) -> Result<RoomHistory> {
        let inner = self.lock();
        let entry = inner
            .rooms
            .get(room)
            .ok_or_else(|| RoomsError::NoRoom(room.to_string()))?;
        if !entry.members.contains_key(member) {
            return Err(RoomsError::NotMember(room.to_string()));
        }
        let mut page = entry.history(since, limit, presence);
        page.room = room.to_string();
        Ok(page)
    }

    /// [`history`](Self::history), waiting up to `wait` for the page to become non-empty.
    /// Interest is registered before the page is read: `notify_waiters` stores no permit,
    /// so a notify between the read and the await would otherwise be lost.
    pub async fn history_waiting(
        &self,
        member: &Member,
        room: &str,
        since: Option<u64>,
        limit: usize,
        presence: bool,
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
            let page = self.history(member, room, since, limit, presence)?;
            let Some(deadline) = deadline else {
                return Ok(page);
            };
            if !page.events.is_empty() {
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
    /// project is registered (docs/rooms.md). The reported `name` is a display label; the
    /// host mints the id.
    pub fn register(&self, name: &str, default_room: Option<String>) -> (String, Vec<String>) {
        let name = crate::protocol::rooms::participant_label(name);
        let id = mint_participant_id();
        {
            let mut inner = self.lock();
            inner.participants.insert(
                id.clone(),
                Participant {
                    name: name.to_string(),
                    last_seen: Instant::now(),
                },
            );
        }
        let mut rooms = Vec::new();
        if let Some(room) = default_room {
            let member = Member::Participant(id.clone());
            // A participant's default join is a live change, so it is announced.
            self.join(&member, &room, &format!("mcp[{name}]"), true);
            rooms.push(room);
        }
        (id, rooms)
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
            inner.participants.remove(participant).is_some()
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
    /// (docs/rooms.md). A mount outside one starts with no rooms.
    pub fn register_room_participant(
        &self,
        name: &str,
        cwd: &Path,
    ) -> crate::protocol::rooms::ParticipantTicket {
        let name = crate::protocol::rooms::participant_label(name);
        let default = self.project_room_for(cwd);
        let (participant, rooms) = self.rooms.register(&name, default);
        crate::protocol::rooms::ParticipantTicket {
            participant,
            name,
            rooms,
        }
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
        )
    }

    /// A participant's history read that may wait for a new event: the long poll a mount
    /// follows a room with (docs/rooms.md).
    pub async fn participant_room_history_waiting(
        &self,
        participant: &str,
        room: &str,
        since: Option<u64>,
        limit: usize,
        wait: Option<Duration>,
    ) -> Result<RoomHistory> {
        self.rooms.touch(participant)?;
        self.rooms
            .history_waiting(
                &Member::Participant(participant.to_string()),
                room,
                since,
                limit.clamp(1, HISTORY_MAX),
                true,
                wait,
            )
            .await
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
