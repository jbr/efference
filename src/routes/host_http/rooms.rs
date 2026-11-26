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

/// `POST /v1/rooms/participants`: mint this mount's temporary identity and auto-join its
/// registered project's default room. The reported name is a display label, not an
/// identity key; the launch directory is the same one sessions resolve their project from.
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
    let ticket = host.register_room_participant(&body.name, std::path::Path::new(&body.cwd));
    views::answer(conn, 200, ticket)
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
        .participant_room_history_waiting(&participant, &room, since, limit, wait)
        .await
    {
        Ok(page) => views::answer(conn, 200, page),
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
