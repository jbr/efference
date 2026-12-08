//! The login routes (docs/control-api.md, docs/transport.md): start a connection's
//! device-code login, and cancel one that is pending. The state is the host's
//! (`host/logins.rs`); these answer for it.

use super::{ErrorCode, fail, host_of, missing_host};
use crate::host::{CancelRefused, StartRefused};
use crate::routes::views;
use trillium::Conn;
use trillium_router::RouterConnExt;

/// `POST /inference/:connection/login`: start a login on an `oauth` connection and answer
/// with the code the person enters and where to enter it,
/// `{verification_url, user_code, expires_at}`. While one is already pending, answers
/// with that one. Allowed whether or not the connection needs login. `404` for no such
/// connection, `400` for a connection that does not log in, and `502`
/// (`login_unavailable`) when the issuer gave no code.
pub(crate) async fn start_login(conn: Conn) -> Conn {
    let Some(host) = host_of(&conn) else {
        return missing_host(conn);
    };
    let name = conn.param("connection").unwrap_or_default().to_string();
    match host.start_login(&name).await {
        Ok(pending) => views::answer(conn, 200, pending),
        Err(StartRefused::NoSuchConnection) => fail(
            conn,
            ErrorCode::NotFound,
            format!("no connection named {name:?}"),
        ),
        Err(StartRefused::NotALogin(kind)) => fail(
            conn,
            ErrorCode::BadRequest,
            format!(
                "connection {name:?} has auth kind {kind:?}; only an \"oauth\" connection logs in"
            ),
        ),
        Err(StartRefused::Unavailable(why)) => fail(conn, ErrorCode::BadRequest, why),
        Err(StartRefused::NotOffered) => fail(
            conn,
            ErrorCode::LoginUnavailable,
            "OpenAI is not offering device login; run `efference setup` on the host's machine \
             to log in with a browser",
        ),
        Err(StartRefused::Failed(why)) => fail(conn, ErrorCode::LoginUnavailable, why),
    }
}

/// `DELETE /inference/:connection/login`: cancel the pending login. `204`, or `404` when
/// the connection has none pending or does not exist.
pub(crate) async fn cancel_login(conn: Conn) -> Conn {
    let Some(host) = host_of(&conn) else {
        return missing_host(conn);
    };
    let name = conn.param("connection").unwrap_or_default().to_string();
    match host.cancel_login(&name) {
        Ok(()) => conn.with_status(204).halt(),
        Err(CancelRefused::NoSuchConnection) => fail(
            conn,
            ErrorCode::NotFound,
            format!("no connection named {name:?}"),
        ),
        Err(CancelRefused::NotPending) => fail(
            conn,
            ErrorCode::NotFound,
            format!("no login is pending on connection {name:?}"),
        ),
    }
}
