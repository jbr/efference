//! `/v1/rooms/participants`: the ephemeral identity an `efference mcp` mount holds for its
//! connection (docs/rooms.md). A participant is a mount process, not a session: it reaches
//! rooms at the host root, auto-joins its registered project's default room, and leaves
//! every room when it disconnects. Nothing here is persisted.

use super::*;
use crate::protocol::rooms::{
    HISTORY_DEFAULT, HISTORY_MAX, ParticipantRegistration, RoomList, RoomPost,
};
use crate::routes::http::parse_u64_param;
use crate::routes::rooms::{capture, refused};
use std::time::Duration;

fn failed(conn: Conn, error: &crate::host::rooms::RoomsError) -> Conn {
    let code = refused(error);
    fail(conn, code, error.to_string())
}

fn participant(conn: &Conn) -> Option<String> {
    capture(conn, "participant")
}

fn room(conn: &Conn) -> Option<String> {
    capture(conn, "room")
}
fn address(conn: &Conn) -> Option<String> {
    capture(conn, "address")
}

/// `POST /v1/rooms/participants`: claim this mount's temporary identity and auto-join its
/// registered project's default room. The proposed address is a public label, not an
/// identity key; the launch directory is the same one sessions resolve their project from.
/// The ticket answers with the address the host claimed, which may be a different pair.
pub(crate) async fn register(mut conn: Conn) -> Conn {
    let Some(host) = host_of(&conn) else {
        return missing_host(conn);
    };
    let body = conn.request_body_string().await.unwrap_or_default();
    let body: ParticipantRegistration = match serde_json::from_str(&body) {
        Ok(body) => body,
        Err(error) => {
            return fail(
                conn,
                ErrorCode::BadRequest,
                format!("bad participant registration: {error}"),
            );
        }
    };
    match host.register_room_participant(&body.address, std::path::Path::new(&body.cwd)) {
        Ok(ticket) => views::answer(conn, 200, ticket),
        Err(error) => failed(conn, &error),
    }
}

/// `POST /v1/rooms/participants/:participant/heartbeat`: the mount's liveness call. A
/// connected but quiet mount stays a member; only a mount that stops heartbeating is
/// expired (docs/rooms.md).
pub(crate) async fn heartbeat(conn: Conn) -> Conn {
    let Some(host) = host_of(&conn) else {
        return missing_host(conn);
    };
    let Some(participant) = participant(&conn) else {
        return fail(conn, ErrorCode::BadRequest, "a participant id is required");
    };
    match host.heartbeat_room_participant(&participant) {
        Ok(()) => views::answer(
            conn,
            200,
            RoomList {
                rooms: host.participant_rooms(&participant).unwrap_or_default(),
            },
        ),
        Err(error) => failed(conn, &error),
    }
}

/// `GET /v1/rooms/participants/:participant`: the mount's memberships.
pub(crate) async fn list(conn: Conn) -> Conn {
    let Some(host) = host_of(&conn) else {
        return missing_host(conn);
    };
    let Some(participant) = participant(&conn) else {
        return fail(conn, ErrorCode::BadRequest, "a participant id is required");
    };
    match host.participant_rooms(&participant) {
        Ok(rooms) => views::answer(conn, 200, RoomList { rooms }),
        Err(error) => failed(conn, &error),
    }
}

/// `POST /v1/rooms/participants/:participant/rooms/:room/join`.
pub(crate) async fn join(conn: Conn) -> Conn {
    let Some(host) = host_of(&conn) else {
        return missing_host(conn);
    };
    let (Some(participant), Some(room)) = (participant(&conn), room(&conn)) else {
        return fail(
            conn,
            ErrorCode::BadRequest,
            "a participant and room are required",
        );
    };
    match host.participant_join_room(&participant, &room) {
        Ok(rooms) => views::answer(conn, 200, RoomList { rooms }),
        Err(error) => failed(conn, &error),
    }
}

/// `POST /v1/rooms/participants/:participant/rooms/:room/leave`.
pub(crate) async fn leave(conn: Conn) -> Conn {
    let Some(host) = host_of(&conn) else {
        return missing_host(conn);
    };
    let (Some(participant), Some(room)) = (participant(&conn), room(&conn)) else {
        return fail(
            conn,
            ErrorCode::BadRequest,
            "a participant and room are required",
        );
    };
    match host.participant_leave_room(&participant, &room) {
        Ok(rooms) => views::answer(conn, 200, RoomList { rooms }),
        Err(error) => failed(conn, &error),
    }
}

/// `POST /v1/rooms/participants/:participant/rooms/:room/messages`.
pub(crate) async fn post(mut conn: Conn) -> Conn {
    let Some(host) = host_of(&conn) else {
        return missing_host(conn);
    };
    let (Some(participant), Some(room)) = (participant(&conn), room(&conn)) else {
        return fail(
            conn,
            ErrorCode::BadRequest,
            "a participant and room are required",
        );
    };
    let body = conn.request_body_string().await.unwrap_or_default();
    let body: RoomPost = match serde_json::from_str(&body) {
        Ok(body) => body,
        Err(error) => {
            return fail(
                conn,
                ErrorCode::BadRequest,
                format!("bad room message body: {error}"),
            );
        }
    };
    match host.participant_post_room(&participant, &room, &body.text) {
        Ok(cursor) => views::answer(conn, 200, crate::protocol::rooms::Posted { cursor }),
        Err(error) => failed(conn, &error),
    }
}

/// `GET /v1/rooms/participants/:participant/rooms/:room/messages`: one bounded page, with
/// `?wait=<seconds>` for a long-poll. The MCP mount's follow stream is a WebSocket over
/// this read; a Monitor closing it does not itself leave the room (docs/rooms.md).
pub(crate) async fn messages(conn: Conn) -> Conn {
    let Some(host) = host_of(&conn) else {
        return missing_host(conn);
    };
    let (Some(participant), Some(room)) = (participant(&conn), room(&conn)) else {
        return fail(
            conn,
            ErrorCode::BadRequest,
            "a participant and room are required",
        );
    };
    let since = match parse_u64_param(conn.querystring(), "since") {
        Ok(since) => since,
        Err(message) => return fail(conn, ErrorCode::BadRequest, message),
    };
    let limit = match parse_u64_param(conn.querystring(), "limit") {
        Ok(Some(limit)) => (limit as usize).clamp(1, HISTORY_MAX),
        Ok(None) => HISTORY_DEFAULT,
        Err(message) => return fail(conn, ErrorCode::BadRequest, message),
    };
    let wait = match parse_u64_param(conn.querystring(), "wait") {
        Ok(Some(seconds)) => Some(Duration::from_secs(seconds.min(30))),
        Ok(None) => None,
        Err(message) => return fail(conn, ErrorCode::BadRequest, message),
    };
    match host
        .participant_room_history_waiting(
            &participant,
            &room,
            since,
            limit,
            wants_exclude_self(conn.querystring()),
            wait,
        )
        .await
    {
        Ok(page) => views::answer(conn, 200, page),
        Err(error) => failed(conn, &error),
    }
}

/// Whether a history read asked to leave the reader's own posts out (`?exclude_self`, with
/// the same accepted spellings as [`wants_peek`]). Only a live follow sets it.
fn wants_exclude_self(query: &str) -> bool {
    trillium_client::url::form_urlencoded::parse(query.as_bytes()).any(|(name, value)| {
        name == "exclude_self" && (value.is_empty() || value == "true" || value == "1")
    })
}

/// `GET /v1/rooms/participants/:participant/direct`: take this mount's unread direct
/// messages, with `?wait=<seconds>` for a long-poll. The read is destructive — the
/// handoff boundary (docs/rooms.md) — and only the private participant id reaches it. A
/// public address in this position answers as an unknown participant.
pub(crate) async fn direct(conn: Conn) -> Conn {
    let Some(host) = host_of(&conn) else {
        return missing_host(conn);
    };
    let Some(participant) = participant(&conn) else {
        return fail(conn, ErrorCode::BadRequest, "a participant id is required");
    };
    let wait = match parse_u64_param(conn.querystring(), "wait") {
        Ok(Some(seconds)) => Some(Duration::from_secs(seconds.min(30))),
        Ok(None) => None,
        Err(message) => return fail(conn, ErrorCode::BadRequest, message),
    };
    // `peek` answers without removing; a take is the destructive read that follows. Both
    // accept `wait`, so a consumer can hold a non-destructive read open and take only once
    // it answers non-empty (docs/rooms.md).
    if wants_peek(conn.querystring()) {
        return match host
            .participant_peek_direct_waiting(&participant, wait)
            .await
        {
            Ok(inbox) => views::answer(conn, 200, inbox),
            Err(error) => failed(conn, &error),
        };
    }
    match host.participant_direct(&participant, wait).await {
        Ok(inbox) => views::answer(conn, 200, inbox),
        Err(error) => failed(conn, &error),
    }
}

/// Whether the inbox read asked for the non-destructive peek (`?peek`, `?peek=true`, or
/// `?peek=1`).
fn wants_peek(query: &str) -> bool {
    trillium_client::url::form_urlencoded::parse(query.as_bytes()).any(|(name, value)| {
        name == "peek" && (value.is_empty() || value == "true" || value == "1")
    })
}

/// `POST /v1/rooms/participants/:participant/direct/:address`: this mount's direct message
/// to the mount at `address`. The sender's private id authenticates; the address routes.
pub(crate) async fn send_direct(mut conn: Conn) -> Conn {
    let Some(host) = host_of(&conn) else {
        return missing_host(conn);
    };
    let (Some(participant), Some(address)) = (participant(&conn), address(&conn)) else {
        return fail(
            conn,
            ErrorCode::BadRequest,
            "a participant and an address are required",
        );
    };
    let body = conn.request_body_string().await.unwrap_or_default();
    let body: RoomPost = match serde_json::from_str(&body) {
        Ok(body) => body,
        Err(error) => {
            return fail(
                conn,
                ErrorCode::BadRequest,
                format!("bad direct message body: {error}"),
            );
        }
    };
    match host.participant_send_direct(&participant, &address, &body.text) {
        Ok((seq, to)) => views::answer(conn, 200, crate::protocol::rooms::DirectSent { seq, to }),
        Err(error) => failed(conn, &error),
    }
}

/// `POST /v1/rooms/direct/:address`: the operator's direct message to a mount, through the
/// stateless CLI or an in-session operator client. Attributed to the operator.
pub(crate) async fn operator_send_direct(mut conn: Conn) -> Conn {
    let Some(host) = host_of(&conn) else {
        return missing_host(conn);
    };
    let Some(address) = address(&conn) else {
        return fail(conn, ErrorCode::BadRequest, "an address is required");
    };
    let body = conn.request_body_string().await.unwrap_or_default();
    let body: RoomPost = match serde_json::from_str(&body) {
        Ok(body) => body,
        Err(error) => {
            return fail(
                conn,
                ErrorCode::BadRequest,
                format!("bad direct message body: {error}"),
            );
        }
    };
    match host.operator_send_direct(&address, &body.text) {
        Ok((seq, to)) => views::answer(conn, 200, crate::protocol::rooms::DirectSent { seq, to }),
        Err(error) => failed(conn, &error),
    }
}

/// `DELETE /v1/rooms/participants/:participant`: the mount is exiting. Every membership is
/// dropped and each live leave is announced; nothing persists.
pub(crate) async fn disconnect(conn: Conn) -> Conn {
    let Some(host) = host_of(&conn) else {
        return missing_host(conn);
    };
    let Some(participant) = participant(&conn) else {
        return fail(conn, ErrorCode::BadRequest, "a participant id is required");
    };
    host.disconnect_room_participant(&participant);
    views::answer(conn, 200, serde_json::json!({ "disconnected": true }))
}
