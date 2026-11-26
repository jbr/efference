//! The client half of the ephemeral rooms (docs/rooms.md): an `efference mcp` mount's
//! participant identity and the room verbs it calls. The routes are host-root, so a client
//! reached through [`Client::at`](crate::clients::client::Client::at) is not the one used
//! here; a mount dials the socket root.

use super::*;
use crate::protocol::rooms::{
    HistoryWindow, ParticipantRegistration, ParticipantTicket, RoomHistory, RoomList, RoomPost,
};

/// One path segment, percent-encoded: a room name may contain spaces or a `#`, and a
/// participant id is opaque.
fn segment(value: &str) -> String {
    percent_encoding::utf8_percent_encode(value, percent_encoding::NON_ALPHANUMERIC).collect()
}

fn participant_path(participant: &str) -> String {
    format!("/rooms/participants/{}", segment(participant))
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
    format!(
        "{}/rooms/{}/messages?{}",
        participant_path(participant),
        segment(room),
        query.finish()
    )
}

impl Client {
    /// Register this mount for the connection (`POST /v1/rooms/participants`): the host
    /// mints an ephemeral id and auto-joins the registered project's default room.
    pub async fn register_room_participant(
        &self,
        name: &str,
        cwd: &std::path::Path,
    ) -> Result<ParticipantTicket> {
        let body = serde_json::to_string(&ParticipantRegistration {
            name: name.to_string(),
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

    /// This mount is exiting (`DELETE /v1/rooms/participants/:participant`): drop every
    /// membership now instead of leaving them to the crash TTL.
    pub async fn disconnect_room_participant(&self, participant: &str) -> Result<()> {
        self.delete(&participant_path(participant)).await.map(drop)
    }
}
