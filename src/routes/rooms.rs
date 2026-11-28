//! The room surface's one error mapping (docs/rooms.md): the session-scoped operator
//! routes and the host-root participant routes answer the same registry refusal with the
//! same status.

use crate::host::rooms::RoomsError;
use crate::routes::errors::ErrorCode;
use trillium::Conn;
use trillium_router::RouterConnExt;

/// A path capture, percent-decoded once: the router hands captures over still encoded (the
/// attachment-name convention), and a room name or a participant id travels as one path
/// segment. Decoding here, at the one place both room route families read a capture, keeps
/// the name the route joins or reads identical to the name the client sent.
pub(crate) fn capture(conn: &Conn, name: &str) -> Option<String> {
    conn.param(name).map(|raw| {
        percent_encoding::percent_decode_str(raw)
            .decode_utf8_lossy()
            .into_owned()
    })
}

/// The status a registry refusal answers with. `NotMember` is a 403 rather than a 404: the
/// room may exist and the caller simply has not joined it.
pub(crate) fn refused(error: &RoomsError) -> ErrorCode {
    match error {
        RoomsError::NotMember(_) | RoomsError::UnknownParticipant => ErrorCode::Forbidden,
        RoomsError::NoRoom(_) | RoomsError::NoMount(_) => ErrorCode::NotFound,
        RoomsError::EmptyPost | RoomsError::PostTooLong | RoomsError::BadRoomName(_) => {
            ErrorCode::BadRequest
        }
        // The target is alive but its bounded inbox is full; the body says which mount and
        // that it must read first. 413 is the one non-2xx capacity status the API has.
        RoomsError::InboxFull(_) => ErrorCode::TooLarge,
        // The host cannot claim an address the caller could tell apart from a live mount's.
        // 503: a capacity refusal, not a malformed registration.
        RoomsError::NoAddress(_) => ErrorCode::Exhausted,
        RoomsError::Log(_) => ErrorCode::Internal,
    }
}
