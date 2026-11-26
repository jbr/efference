//! The mount's follow streams (docs/rooms.md): one read-only WebSocket per room, served on
//! loopback so a client can point a notification pump at it (Claude Code's `Monitor`).
//!
//! The server binds `127.0.0.1:0` when the first follow URL is asked for and serves until
//! the mount exits. A room's stream is the path of one random token, minted on the first
//! request for that room and reused after. Any other path is a 404. The handshake checks
//! that the mount's participant is still a member of the room, so a connection cannot read
//! a room it joined and then left: a non-member is refused with a 403, and a host that
//! cannot be read with a 503. Each connection follows by long-polling the participant's
//! history route with its own cursor, so the socket is a notification channel and the
//! caller's `history` call remains the catch-up. Leaving the room closes that room's
//! connections with 1000, and a membership lost while connected does too; a host that
//! cannot be read closes with 1011. A `Monitor` closing its connection is not a leave.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::Duration;

use anyhow::{Context, Result};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use futures_lite::StreamExt;
use tokio::sync::broadcast;
use trillium::{Conn, Status};
use trillium_tokio::Swansong;
use trillium_websockets::tungstenite::protocol::CloseFrame;
use trillium_websockets::tungstenite::protocol::frame::coding::CloseCode;
use trillium_websockets::{Message, WebSocket, WebSocketConfig, WebSocketConn};

use super::super::mount::Participant;
use crate::clients::client::Client;
use crate::protocol::rooms::{HISTORY_MAX, HistoryWindow};

/// A token's random bytes: 256 bits, 43 characters of URL-safe base64.
const TOKEN_BYTES: usize = 32;

/// How long a stream that sent its close waits for the client's reply before it drops the
/// connection.
const CLOSE_GRACE: Duration = Duration::from_secs(5);

/// The largest message a client may send. A stream takes no input, so this only bounds
/// what a client can make the mount buffer.
const MAX_INBOUND: usize = 4096;

/// How long each upstream read waits for a new event, and so how long the host keeps one
/// request open before answering empty.
const POLL_WAIT: Duration = Duration::from_secs(30);

/// The close reason when the mount left the room. A close reason is at most 123 bytes.
const LEFT: &str = "the mount left this room";

/// The close reason when the connection's membership is gone but the host answers: the room
/// was left, or the participant was expired or reset while connected.
const REVOKED: &str = "this mount is no longer a member of this room";

/// The close reason when the room cannot be read.
const UNREACHABLE: &str = "the efference host is unreachable, so room posts are not being read";

/// A mount's follow streams, shared by every clone of its participant. The server is bound
/// on first use.
#[derive(Default)]
pub(crate) struct Streams {
    server: tokio::sync::OnceCell<Server>,
}

impl Streams {
    /// `room`'s follow URL, `ws://127.0.0.1:<port>/<token>?since=<cursor>`. The first call
    /// binds the server, which reads the room through `participant`'s host client. `since`
    /// is the cursor the caller's history page ended at; without it the stream starts at
    /// the room's current head.
    pub(crate) async fn url(
        &self,
        participant: &Arc<Participant>,
        room: &str,
        since: Option<u64>,
    ) -> Result<String> {
        let server = self
            .server
            .get_or_try_init(|| async { Server::bind(participant) })
            .await?;
        let token = server.routes.token(room);
        Ok(match since {
            Some(since) => format!("ws://127.0.0.1:{}/{token}?since={since}", server.port),
            None => format!("ws://127.0.0.1:{}/{token}", server.port),
        })
    }

    /// The mount left `room`: close that room's connections. A later connection is
    /// refused by the handshake's membership check, so the token stays minted.
    pub(crate) fn close(&self, room: &str) {
        if let Some(server) = self.server.get() {
            server.routes.close(room);
        }
    }
}

/// The bound server.
struct Server {
    port: u16,
    routes: Arc<Routes>,
    /// Shut down when the mount drops its streams, which ends every connection.
    swansong: Swansong,
}

impl Server {
    /// Bind `127.0.0.1:0` and serve. The listener is bound here rather than by the server
    /// builder so its port is known without awaiting the server's handle, whose wait is
    /// not `Send` and so cannot sit inside a tool call.
    fn bind(participant: &Arc<Participant>) -> Result<Self> {
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0))
            .context("binding the room stream server on 127.0.0.1")?;
        let port = listener.local_addr()?.port();
        listener.set_nonblocking(true)?;
        let listener = tokio::net::TcpListener::from_std(listener)?;
        let routes = Arc::new(Routes {
            client: participant.client()?,
            participant: Arc::downgrade(participant),
            tokens: Mutex::default(),
            signals: Mutex::default(),
        });
        let swansong = Swansong::new();
        // The token is the credential: a page without it is granted no access by opening
        // the socket, so the handshake's origin is not what admits it.
        let upgrade = WebSocket::new(follow)
            .allow_any_origin()
            .with_protocol_config(
                WebSocketConfig::default()
                    .max_message_size(Some(MAX_INBOUND))
                    .max_frame_size(Some(MAX_INBOUND)),
            )
            .required();
        trillium_tokio::config()
            // The mount's process owns its signals; this server ends with it.
            .without_signals()
            .with_swansong(swansong.clone())
            .listeners()
            .bind_server(listener)
            .spawn((route(Arc::clone(&routes)), upgrade));
        Ok(Self {
            port,
            routes,
            swansong,
        })
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        drop(self.swansong.shut_down());
    }
}

/// What the server's handler reads: the host client, the mount whose membership each
/// connection checks, and each token's room.
struct Routes {
    client: Client,
    participant: Weak<Participant>,
    tokens: Mutex<HashMap<String, String>>,
    /// One leave signal per room, so a leave closes that room's connections.
    signals: Mutex<HashMap<String, broadcast::Sender<()>>>,
}

impl Routes {
    fn tokens(&self) -> MutexGuard<'_, HashMap<String, String>> {
        self.tokens
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn signals(&self) -> MutexGuard<'_, HashMap<String, broadcast::Sender<()>>> {
        self.signals
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// `room`'s token: the one already minted for it, else a new one.
    fn token(&self, room: &str) -> String {
        let mut tokens = self.tokens();
        if let Some((token, _)) = tokens.iter().find(|(_, minted)| minted.as_str() == room) {
            return token.clone();
        }
        let mut bytes = [0u8; TOKEN_BYTES];
        rand::fill(&mut bytes);
        let token = URL_SAFE_NO_PAD.encode(bytes);
        tokens.insert(token.clone(), room.to_string());
        token
    }

    /// The leave signal for `room`, made at the first connection.
    fn signal(&self, room: &str) -> broadcast::Sender<()> {
        self.signals()
            .entry(room.to_string())
            .or_insert_with(|| broadcast::channel(1).0)
            .clone()
    }

    /// Close `room`'s connections.
    fn close(&self, room: &str) {
        if let Some(sender) = self.signals().get(room) {
            let _ = sender.send(());
        }
    }
}

/// A connection's room and cursor, carried from the route to the upgrade.
struct Following {
    client: Client,
    /// The participant id the connection reads as.
    id: String,
    room: String,
    /// Where to resume; `None` starts at the room's head.
    since: Option<u64>,
    /// Fires when the mount leaves the room.
    left: broadcast::Receiver<()>,
}

/// The handler in front of the upgrade: a path without a matching stream is a 404, a
/// handshake from a non-member is a 403, and a matching member is passed on to the
/// upgrade with its cursor.
fn route(routes: Arc<Routes>) -> impl trillium::Handler {
    move |conn: Conn| {
        let routes = Arc::clone(&routes);
        async move {
            let found = conn
                .path()
                .strip_prefix('/')
                .and_then(|token| routes.tokens().get(token).cloned());
            let Some(room) = found else {
                return conn.with_status(Status::NotFound).halt();
            };
            let Ok(since) = since(conn.querystring()) else {
                return conn.with_status(Status::BadRequest).halt();
            };
            let Some(participant) = routes.participant.upgrade() else {
                return conn.with_status(Status::NotFound).halt();
            };
            let id = match member(&routes.client, &participant, &room).await {
                Ok(Some(id)) => id,
                Ok(None) => return conn.with_status(Status::Forbidden).halt(),
                Err(_) => return conn.with_status(Status::ServiceUnavailable).halt(),
            };
            let left = routes.signal(&room).subscribe();
            conn.with_state(Following {
                client: routes.client.clone(),
                id,
                room,
                since,
                left,
            })
        }
    }
}

/// The `since` query value. A malformed one is the caller's error; an absent one starts at
/// the head.
fn since(query: &str) -> Result<Option<u64>> {
    for (name, value) in trillium_client::url::form_urlencoded::parse(query.as_bytes()) {
        if name == "since" {
            return value
                .parse()
                .map(Some)
                .map_err(|_| anyhow::anyhow!("`since` is not a cursor: {value}"));
        }
    }
    Ok(None)
}

/// The participant id to read `room` with, when the host lists it as a member; `Ok(None)`
/// when it does not. A failed listing re-registers once: the host may have restarted or
/// expired the mount while it was quiet, and the mount's next call would register anyway.
async fn member(
    client: &Client,
    participant: &Arc<Participant>,
    room: &str,
) -> Result<Option<String>> {
    let id = participant.id().await?;
    match client.room_participant_rooms(&id).await {
        Ok(rooms) => Ok(rooms.iter().any(|known| known == room).then_some(id)),
        Err(_) => {
            let id = participant.reregister().await?;
            let rooms = client.room_participant_rooms(&id).await?;
            Ok(rooms.iter().any(|known| known == room).then_some(id))
        }
    }
}

/// How a connection's stream ends.
enum Close {
    /// The mount left the room: 1000.
    Left,
    /// The mount's membership is gone while the host answers: 1000, with `REVOKED`.
    Revoked,
    /// The room could not be read: 1011.
    Unreachable,
}

/// One connection: each new event as one text frame, until the client closes, the mount
/// leaves, or the host cannot be read. The client's frames are read only to answer its
/// pings and hear its close.
async fn follow(mut conn: WebSocketConn) {
    let Some(Following {
        client,
        id,
        room,
        since,
        mut left,
    }) = conn.take_state::<Following>()
    else {
        return;
    };
    let Ok(mut cursor) = (match since {
        Some(since) => Ok(since),
        None => head(&client, &id, &room).await,
    }) else {
        close(&mut conn, CloseCode::Error, UNREACHABLE).await;
        return;
    };
    let ending = loop {
        let polled = client.room_participant_messages(
            &id,
            &room,
            HistoryWindow {
                since: Some(cursor),
                limit: Some(HISTORY_MAX),
                wait: Some(POLL_WAIT),
            },
        );
        tokio::pin!(polled);
        tokio::select! {
            inbound = conn.next() => match inbound {
                Some(Ok(Message::Close(_)) | Err(_)) | None => return,
                Some(Ok(_)) => continue,
            },
            _ = left.recv() => break Close::Left,
            answer = &mut polled => match answer {
                Ok(page) => {
                    for event in &page.events {
                        if conn.send_string(event.line()).await.is_err() {
                            return;
                        }
                    }
                    cursor = page.next;
                }
                // A leave that fired while this read was already failing is a leave, not a
                // membership revoked behind the mount's back.
                Err(_) => {
                    break if left.try_recv().is_ok() {
                        Close::Left
                    } else {
                        lost(&client, &id, &room).await
                    };
                }
            },
        }
    };
    let (code, reason) = match ending {
        Close::Left => (CloseCode::Normal, LEFT),
        Close::Revoked => (CloseCode::Normal, REVOKED),
        Close::Unreachable => (CloseCode::Error, UNREACHABLE),
    };
    close(&mut conn, code, reason).await;
}

/// Why a follow read stopped answering: the host lists the participant without the room, so
/// the membership is gone; or the host cannot be read at all. A listing that still includes
/// the room means the read failed for another reason, which is reported as unreadable.
async fn lost(client: &Client, id: &str, room: &str) -> Close {
    match client.room_participant_rooms(id).await {
        Ok(rooms) if !rooms.iter().any(|known| known == room) => Close::Revoked,
        _ => Close::Unreachable,
    }
}

/// The room's newest retained cursor, read page by page without leaving anything for the
/// socket to send: catch-up is the caller's `history` call, and the stream starts at the
/// head the page it came with ended at.
async fn head(client: &Client, id: &str, room: &str) -> Result<u64> {
    let mut since = None;
    loop {
        let page = client
            .room_participant_messages(
                id,
                room,
                HistoryWindow {
                    since,
                    limit: Some(HISTORY_MAX),
                    wait: None,
                },
            )
            .await?;
        if !page.truncated {
            return Ok(page.next);
        }
        since = Some(page.next);
    }
}

/// Send a close and wait out [`CLOSE_GRACE`] for the client's reply.
async fn close(conn: &mut WebSocketConn, code: CloseCode, reason: &str) {
    let frame = CloseFrame {
        code,
        reason: reason.into(),
    };
    if conn.send(Message::Close(Some(frame))).await.is_err() {
        return;
    }
    // The client answers a close with its own; the connection drops after it, or after
    // the grace period.
    let _ = tokio::time::timeout(CLOSE_GRACE, async {
        while let Some(Ok(message)) = conn.next().await {
            if matches!(message, Message::Close(_)) {
                break;
            }
        }
    })
    .await;
}
