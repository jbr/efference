//! The client half of the ephemeral rooms (docs/rooms.md): an `efference mcp` mount's
//! participant identity and the room verbs it calls. The routes are host-root, so a client
//! reached through [`Client::at`](crate::clients::client::Client::at) is not the one used
//! here; a mount dials the socket root.

use super::*;
use crate::protocol::rooms::{
    DirectInbox, DirectSent, HistoryWindow, ParticipantRegistration, ParticipantTicket,
    RoomHistory, RoomList, RoomPost,
};

/// One path segment, percent-encoded: a room name may contain spaces or a `#`, and a
/// participant id is opaque.
fn segment(value: &str) -> String {
    percent_encoding::utf8_percent_encode(value, percent_encoding::NON_ALPHANUMERIC).collect()
}

fn participant_path(participant: &str) -> String {
    format!("/rooms/participants/{}", segment(participant))
}
fn direct_path(participant: &str, wait: Option<std::time::Duration>) -> String {
    let mut path = format!("{}/direct", participant_path(participant));
    if let Some(wait) = wait {
        path.push_str(&format!("?wait={}", wait.as_secs()));
    }
    path
}
/// The non-destructive read's path: `?peek=true`, with the same bounded `?wait` the take
/// accepts.
fn peek_path(participant: &str, wait: Option<std::time::Duration>) -> String {
    let mut path = format!("{}/direct?peek=true", participant_path(participant));
    if let Some(wait) = wait {
        path.push_str(&format!("&wait={}", wait.as_secs()));
    }
    path
}

/// The bounded-read path: `?since`, `?limit` and `?wait` in the order the route parses them.
fn messages_path(participant: &str, room: &str, window: HistoryWindow) -> String {
    let mut query = trillium_client::url::form_urlencoded::Serializer::new(String::new());
    if let Some(since) = window.since {
        query.append_pair("since", &since.to_string());
    }
    if let Some(limit) = window.limit {
        query.append_pair("limit", &limit.to_string());
    }
    if let Some(wait) = window.wait {
        query.append_pair("wait", &wait.as_secs().to_string());
    }
    if window.exclude_self {
        query.append_pair("exclude_self", "true");
    }
    format!(
        "{}/rooms/{}/messages?{}",
        participant_path(participant),
        segment(room),
        query.finish()
    )
}

/// What a participant's direct send came back with: delivered, or this route's typed
/// `forbidden` (403) refusing the sender's own participant id as unknown or expired
/// before delivery (docs/rooms.md). The other failures arrive as an error, so only
/// this one is worth registering again and retrying.
pub enum ParticipantDirectSend {
    Sent(DirectSent),
    UnknownParticipant { message: String },
}

impl Client {
    /// Register this mount for the connection (`POST /v1/rooms/participants`): the host
    /// claims the proposed address, mints an ephemeral id, and auto-joins the registered
    /// project's default room. The ticket's `address` is the one actually claimed.
    pub async fn register_room_participant(
        &self,
        address: &str,
        cwd: &std::path::Path,
    ) -> Result<ParticipantTicket> {
        let body = serde_json::to_string(&ParticipantRegistration {
            address: address.to_string(),
            cwd: cwd.display().to_string(),
        })?;
        let answer = self.post("/rooms/participants", body).await?;
        serde_json::from_str(&answer)
            .with_context(|| format!("parsing the participant registration: {answer}"))
    }

    /// This mount's memberships, also the heartbeat's answer
    /// (`POST /v1/rooms/participants/:participant/heartbeat`). A connected but quiet
    /// mount stays a member as long as it keeps calling this.
    pub async fn room_participant_heartbeat(&self, participant: &str) -> Result<Vec<String>> {
        let path = format!("{}/heartbeat", participant_path(participant));
        let answer = self.post(&path, "{}".to_string()).await?;
        let list: RoomList = serde_json::from_str(&answer)
            .with_context(|| format!("parsing the heartbeat response: {answer}"))?;
        Ok(list.rooms)
    }

    /// This mount's memberships (`GET /v1/rooms/participants/:participant`).
    pub async fn room_participant_rooms(&self, participant: &str) -> Result<Vec<String>> {
        let answer = self.get(&participant_path(participant)).await?;
        let list: RoomList = serde_json::from_str(&answer)
            .with_context(|| format!("parsing the participant rooms: {answer}"))?;
        Ok(list.rooms)
    }

    /// Join `room` as this mount
    /// (`POST /v1/rooms/participants/:participant/rooms/:room/join`).
    pub async fn room_participant_join(
        &self,
        participant: &str,
        room: &str,
    ) -> Result<Vec<String>> {
        let path = format!(
            "{}/rooms/{}/join",
            participant_path(participant),
            segment(room)
        );
        let answer = self.post(&path, "{}".to_string()).await?;
        let list: RoomList = serde_json::from_str(&answer)
            .with_context(|| format!("parsing the join response: {answer}"))?;
        Ok(list.rooms)
    }

    /// Leave `room` as this mount
    /// (`POST /v1/rooms/participants/:participant/rooms/:room/leave`).
    pub async fn room_participant_leave(
        &self,
        participant: &str,
        room: &str,
    ) -> Result<Vec<String>> {
        let path = format!(
            "{}/rooms/{}/leave",
            participant_path(participant),
            segment(room)
        );
        let answer = self.post(&path, "{}".to_string()).await?;
        let list: RoomList = serde_json::from_str(&answer)
            .with_context(|| format!("parsing the leave response: {answer}"))?;
        Ok(list.rooms)
    }

    /// Post `text` to `room` as this mount
    /// (`POST /v1/rooms/participants/:participant/rooms/:room/messages`).
    pub async fn room_participant_post(
        &self,
        participant: &str,
        room: &str,
        text: &str,
    ) -> Result<u64> {
        let path = format!(
            "{}/rooms/{}/messages",
            participant_path(participant),
            segment(room)
        );
        let body = serde_json::to_string(&RoomPost {
            text: text.to_string(),
        })?;
        let answer = self.post(&path, body).await?;
        let posted: crate::protocol::rooms::Posted = serde_json::from_str(&answer)
            .with_context(|| format!("parsing the post response: {answer}"))?;
        Ok(posted.cursor)
    }

    /// One bounded page of `room`
    /// (`GET /v1/rooms/participants/:participant/rooms/:room/messages`). `wait` is the
    /// long-poll bound; absent answers immediately.
    pub async fn room_participant_messages(
        &self,
        participant: &str,
        room: &str,
        window: HistoryWindow,
    ) -> Result<RoomHistory> {
        let path = messages_path(participant, room, window);
        let answer = self.get(&path).await?;
        serde_json::from_str(&answer)
            .with_context(|| format!("parsing the room messages: {answer}"))
    }

    /// Take this mount's unread direct messages
    /// (`GET /v1/rooms/participants/:participant/direct`), waiting up to `wait` for one to
    /// arrive. The read is destructive: after it the messages are this caller's.
    pub async fn room_participant_direct(
        &self,
        participant: &str,
        wait: Option<std::time::Duration>,
    ) -> Result<DirectInbox> {
        let answer = self.get(&direct_path(participant, wait)).await?;
        serde_json::from_str(&answer).with_context(|| format!("parsing the direct inbox: {answer}"))
    }

    /// This mount's unread direct messages without removing them
    /// (`GET /v1/rooms/participants/:participant/direct?peek=true`), waiting up to `wait`
    /// for one to arrive. A consumer races this long peek, then takes only when it is ready
    /// to deliver (docs/rooms.md).
    pub async fn room_participant_peek(
        &self,
        participant: &str,
        wait: Option<std::time::Duration>,
    ) -> Result<DirectInbox> {
        let path = peek_path(participant, wait);
        let answer = self.get(&path).await?;
        serde_json::from_str(&answer)
            .with_context(|| format!("parsing the direct inbox peek: {answer}"))
    }

    /// Send `text` from this mount to the mount at `address`
    /// (`POST /v1/rooms/participants/:participant/direct/:address`). A `403` is this
    /// route refusing the sender's own participant id as unknown or expired, before any
    /// delivery: a missing recipient is `404`, a full inbox `413` and a bad body `400`
    /// (docs/rooms.md). The caller decides whether to recover from the stale id.
    pub async fn room_participant_send_direct(
        &self,
        participant: &str,
        address: &str,
        text: &str,
    ) -> Result<ParticipantDirectSend> {
        let path = self.versioned(&format!(
            "{}/direct/{}",
            participant_path(participant),
            segment(address)
        ));
        let body = serde_json::to_string(&RoomPost {
            text: text.to_string(),
        })?;
        let mut conn = self.exchange(Method::Post, &path, Some(body)).await?;
        let status = conn.status();
        let answer = conn
            .response_body()
            .read_string()
            .await
            .with_context(|| format!("reading the response to POST {path}"))?;
        if status.is_some_and(|status| status.is_success()) {
            let sent = serde_json::from_str(&answer)
                .with_context(|| format!("parsing the direct send answer: {answer}"))?;
            return Ok(ParticipantDirectSend::Sent(sent));
        }
        // On this route a `403` is the sender's own participant id missing from the
        // host's registry — the typed `forbidden` error, and the only producer of this
        // status here: a missing recipient is `404`, a full inbox `413`, a bad body
        // `400` (docs/rooms.md). Requiring the typed code keeps a bare 403 from another
        // layer from reading as a stale credential.
        if status.is_some_and(|status| status.code() == "403")
            && json_field(&answer, "code").is_ok_and(|code| code == "forbidden")
        {
            return Ok(ParticipantDirectSend::UnknownParticipant {
                message: json_field(&answer, "message").unwrap_or(answer),
            });
        }
        Err(anyhow!(
            "POST {path} → {}: {answer}",
            status.map_or_else(|| "no status".to_string(), |s| s.code().to_string())
        ))
    }

    /// Send `text` to the mount at `address` as the operator
    /// (`POST /v1/rooms/direct/:address`), for the stateless CLI. The operator holds no
    /// inbox and receives no reply here.
    pub async fn room_operator_send_direct(&self, address: &str, text: &str) -> Result<DirectSent> {
        let path = format!("/rooms/direct/{}", segment(address));
        let body = serde_json::to_string(&RoomPost {
            text: text.to_string(),
        })?;
        let answer = self.post(&path, body).await?;
        serde_json::from_str(&answer)
            .with_context(|| format!("parsing the direct send answer: {answer}"))
    }

    /// This mount is exiting (`DELETE /v1/rooms/participants/:participant`): drop every
    /// membership now instead of leaving them to the crash TTL.
    pub async fn disconnect_room_participant(&self, participant: &str) -> Result<()> {
        self.delete(&participant_path(participant)).await.map(drop)
    }
}
