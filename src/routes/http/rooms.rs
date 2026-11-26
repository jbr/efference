//! `/rooms`: the selected session's room memberships and messages (docs/rooms.md).
//!
//! The rooms are host state, and the operator acts through the selected session's
//! membership rather than joining as a participant of its own. A post is attributed to the
//! operator; a read is authorized by the session's membership but hides presence, so the
//! operator sees posts and not joins or leaves. Human clients generate no presence events.

use super::*;
use crate::host::rooms::RoomsError;
use crate::protocol::rooms::{HISTORY_DEFAULT, HISTORY_MAX, RoomList, RoomPost};
use crate::routes::host_http::{host_of, missing_host};

/// Answer a registry refusal with the status mapping the participant routes use too.
fn refused(conn: Conn, error: &RoomsError) -> Conn {
    fail(
        conn,
        crate::routes::rooms::refused(error),
        error.to_string(),
    )
}

/// The selected session's id. A session that is still being prepared has no session state
/// yet, so its routes answer the shared `409 starting` every other session-scoped route
/// gives (docs/control-api.md) rather than a 404.
fn selected(conn: &Conn) -> Option<String> {
    shared_of(conn)?.id().map(str::to_string)
}

/// The answer for a conn that has no selected session: `409 starting` for a session still
/// being prepared, and the shared wiring-bug answer otherwise.
fn missing_selection(conn: Conn) -> Conn {
    missing_state(conn)
}

/// `GET /v1/rooms`: the selected session's memberships.
pub(super) async fn list(conn: Conn) -> Conn {
    let Some(host) = host_of(&conn) else {
        return missing_host(conn);
    };
    let Some(id) = selected(&conn) else {
        return missing_selection(conn);
    };
    views::answer(
        conn,
        200,
        RoomList {
            rooms: host.session_rooms(&id),
        },
    )
}

/// `GET /v1/rooms/:room/messages`: one bounded page of the room's scrollback, requiring the
/// selected session's membership. `?since=<cursor>` resumes after the last event the caller
/// saw; `?limit=` caps the page at [`HISTORY_MAX`].
pub(super) async fn messages(conn: Conn) -> Conn {
    let Some(host) = host_of(&conn) else {
        return missing_host(conn);
    };
    let Some(id) = selected(&conn) else {
        return missing_selection(conn);
    };
    let Some(room) = crate::routes::rooms::capture(&conn, "room") else {
        return fail(conn, ErrorCode::BadRequest, "a room name is required");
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
    match host.operator_room_history(&id, &room, since, limit) {
        Ok(page) => views::answer(conn, 200, page),
        Err(error) => refused(conn, &error),
    }
}

/// `POST /v1/rooms/:room/messages`: post as the operator through the selected session's
/// membership (docs/rooms.md). The event is attributed to `operator`.
pub(super) async fn post(mut conn: Conn) -> Conn {
    let Some(host) = host_of(&conn) else {
        return missing_host(conn);
    };
    let Some(id) = selected(&conn) else {
        return missing_selection(conn);
    };
    let Some(room) = crate::routes::rooms::capture(&conn, "room") else {
        return fail(conn, ErrorCode::BadRequest, "a room name is required");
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
    match host.operator_post_room(&id, &room, &body.text) {
        Ok(cursor) => views::answer(conn, 200, crate::protocol::rooms::Posted { cursor }),
        Err(error) => refused(conn, &error),
    }
}
