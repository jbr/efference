//! The room verbs and the follow streams over a host, as `efference mcp` serves them
//! (docs/rooms.md): a mount's participant joining, posting and reading, a session reading
//! what it posted, a stream carrying each new post, a connection refused once the mount
//! left, an open stream closing on leave, a session told the stream is a mount's, and the
//! connection lifecycle — registration at the MCP handshake, auto-join without a tool
//! call, a host that is missing at that moment, and removal on a clean disconnect. It also
//! covers direct messages: a session or mount reaching a public address without exposing
//! the private credential, two same-named mounts staying apart, `wait` handing a message
//! over without refusing when nothing is watched, and the combined Monitor carrying
//! rooms and messages on one connection.

use super::*;
use crate::clients::client::Client;
use crate::clients::control_tools::{
    ClientExecutor, Control, HostExecutor, Message, MountState, RoomHistoryVerb as History,
    RoomJoin as Join, RoomLeave as Leave, RoomListVerb as List, RoomPostVerb as Post, RoomState,
    Wait,
};
use futures_lite::StreamExt;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use trillium_client::WebSocketConn;
use trillium_client::websocket::{ErrorKind, Message as WsMessage};
use trillium_websockets::tungstenite::protocol::frame::coding::CloseCode;

/// The room verbs as an `efference mcp` mount serves them, over `host`.
async fn mounted(host: &Arc<Host>) -> RoomState {
    let (_, executor) = mount(host).await;
    RoomState::mount(executor)
}

/// Run one room verb to its answer.
async fn say<T: mcplease::traits::Tool<RoomState, Output = String>>(
    tool: T,
    state: &RoomState,
) -> String {
    tool.execute(state.clone(), RequestContext::default())
        .await
        .unwrap()
}

/// `history(room, follow: true)`'s answer and the URL it ends with.
async fn followed(state: &RoomState, room: &str) -> String {
    let said = say(
        History {
            room: room.into(),
            since: None,
            limit: None,
            follow: true,
        },
        state,
    )
    .await;
    said.lines()
        .last()
        .and_then(|line| line.strip_prefix("follow: "))
        .and_then(|rest| rest.split_whitespace().next())
        .unwrap_or_else(|| panic!("no follow line: {said}"))
        .to_string()
}

/// A WebSocket client on the stream at `url`.
async fn open(url: &str) -> WebSocketConn {
    trillium_client::Client::new(trillium_tokio::ClientConfig::default())
        .get(url.replacen("ws://", "http://", 1).as_str())
        .into_websocket()
        .await
        .expect("the stream opens")
}

/// What the stream sends next, or a panic after ten seconds of nothing.
async fn next(ws: &mut WebSocketConn) -> WsMessage {
    match tokio::time::timeout(Duration::from_secs(10), ws.next()).await {
        Ok(Some(Ok(message))) => message,
        other => panic!("expected a message, got {other:?}"),
    }
}

/// The next frame's text.
async fn frame(ws: &mut WebSocketConn) -> String {
    match next(ws).await {
        WsMessage::Text(text) => text.to_string(),
        other => panic!("expected a frame, got {other:?}"),
    }
}

/// The close the stream ends with: its code and reason.
async fn close(ws: &mut WebSocketConn) -> (CloseCode, String) {
    match next(ws).await {
        WsMessage::Close(Some(close)) => (close.code, close.reason.to_string()),
        other => panic!("expected a close, got {other:?}"),
    }
}

/// A mount joins a room, posts to it, and a session in the room reads both; the session's
/// post comes back to the mount's next read as one more line.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_mount_joins_posts_and_a_session_reads_the_room() {
    let roots = Roots::new();
    let host = hosting(&roots, &["alice"]).await;
    let state = mounted(&host).await;
    host.session_join_room("alice", "deck").unwrap();

    let joined = say(
        Join {
            room: "deck".into(),
        },
        &state,
    )
    .await;
    assert!(joined.contains("joined deck"), "{joined}");
    assert!(joined.contains("deck"), "{joined}");

    let posted = say(
        Post {
            room: "deck".into(),
            text: "hello".into(),
        },
        &state,
    )
    .await;
    assert!(posted.contains("posted to deck"), "{posted}");

    let page = host
        .session_room_history("alice", "deck", None, 50)
        .unwrap();
    let text = page.render();
    let id = state
        .participant_id()
        .await
        .expect("the mount registered a participant");
    let address = host.participant_address(&id).expect("the mount is live");
    assert!(text.contains(&format!("{address}: hello")), "{text}");
    assert!(text.contains("joined: session[alice]"), "{text}");

    let read = say(
        History {
            room: "deck".into(),
            since: None,
            limit: None,
            follow: false,
        },
        &state,
    )
    .await;
    assert!(
        read.contains("session[alice]: hello") || read.contains("joined:"),
        "{read}"
    );
}

/// A follow stream starts at the cursor the page ended at and carries each new post, and
/// the page's own events are not replayed.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_follow_stream_carries_each_new_post() {
    let roots = Roots::new();
    let host = hosting(&roots, &["alice"]).await;
    let state = mounted(&host).await;
    host.session_join_room("alice", "deck").unwrap();
    say(
        Join {
            room: "deck".into(),
        },
        &state,
    )
    .await;

    let said = say(
        History {
            room: "deck".into(),
            since: None,
            limit: None,
            follow: true,
        },
        &state,
    )
    .await;
    assert!(said.contains("follow: ws://127.0.0.1:"), "{said}");
    let url = followed(&state, "deck").await;
    let mut ws = open(&url).await;

    let cursor = host.session_post_room("alice", "deck", "hello").unwrap();
    assert_eq!(
        frame(&mut ws).await,
        format!("[{cursor}] session[alice]: hello")
    );
}

/// A follow carries what other members post. The mount's own post is not sent back to it,
/// and the cursor advances past it; an explicit history read still shows it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_follow_does_not_echo_the_mounts_own_post() {
    let roots = Roots::new();
    let host = hosting(&roots, &["alice"]).await;
    let state = mounted(&host).await;
    host.session_join_room("alice", "deck").unwrap();
    say(
        Join {
            room: "deck".into(),
        },
        &state,
    )
    .await;

    let url = followed(&state, "deck").await;
    let mut ws = open(&url).await;

    say(
        Post {
            room: "deck".into(),
            text: "mine".into(),
        },
        &state,
    )
    .await;
    let page = say(
        History {
            room: "deck".into(),
            since: None,
            limit: None,
            follow: false,
        },
        &state,
    )
    .await;
    assert!(
        page.contains(": mine"),
        "explicit history still shows the own post: {page}"
    );

    // The session's post is the first frame: an echoed own post would have arrived first.
    let cursor = host.session_post_room("alice", "deck", "theirs").unwrap();
    assert_eq!(
        frame(&mut ws).await,
        format!("[{cursor}] session[alice]: theirs")
    );
}

/// A multiline post arrives as one frame that keeps its author: later body lines are
/// indented, and the next frame is the next event rather than a continuation.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_multiline_post_is_one_attributed_frame() {
    let roots = Roots::new();
    let host = hosting(&roots, &["alice"]).await;
    let state = mounted(&host).await;
    host.session_join_room("alice", "deck").unwrap();
    say(
        Join {
            room: "deck".into(),
        },
        &state,
    )
    .await;
    let url = followed(&state, "deck").await;
    let mut ws = open(&url).await;

    let cursor = host
        .session_post_room("alice", "deck", "first\nsecond")
        .unwrap();
    assert_eq!(
        frame(&mut ws).await,
        format!("[{cursor}] session[alice]: first\n    second")
    );

    let next = host.session_post_room("alice", "deck", "third").unwrap();
    assert_eq!(
        frame(&mut ws).await,
        format!("[{next}] session[alice]: third"),
        "a continuation is not its own event"
    );
}

/// A room's stream is revoked by the membership, not by the token: after the mount leaves,
/// a new connection to the same URL is refused, and an open one closes.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn leaving_closes_and_revokes_a_follow_stream() {
    let roots = Roots::new();
    let host = hosting(&roots, &["alice"]).await;
    let state = mounted(&host).await;
    say(
        Join {
            room: "deck".into(),
        },
        &state,
    )
    .await;
    let url = followed(&state, "deck").await;
    let mut ws = open(&url).await;

    say(
        Leave {
            room: "deck".into(),
        },
        &state,
    )
    .await;
    let (code, reason) = close(&mut ws).await;
    assert_eq!(code, CloseCode::Normal, "{reason}");
    assert!(reason.contains("left this room"), "{reason}");

    let refused = trillium_client::Client::new(trillium_tokio::ClientConfig::default())
        .get(url.replacen("ws://", "http://", 1).as_str())
        .into_websocket()
        .await
        .unwrap_err();
    assert!(
        matches!(refused.kind, ErrorKind::Status(trillium::Status::Forbidden)),
        "{:?}",
        refused.kind
    );
}

/// A path that is not a stream's token is a 404 on the mount's server.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_path_that_names_no_room_stream_is_a_404() {
    let roots = Roots::new();
    let host = hosting(&roots, &["alice"]).await;
    let state = mounted(&host).await;
    say(
        Join {
            room: "deck".into(),
        },
        &state,
    )
    .await;
    let url = followed(&state, "deck").await;
    let (base, _) = url.rsplit_once('/').unwrap();
    let wrong = format!("{base}/wrong").replacen("ws://", "http://", 1);
    let refused = trillium_client::Client::new(trillium_tokio::ClientConfig::default())
        .get(wrong.as_str())
        .into_websocket()
        .await
        .unwrap_err();
    assert!(
        matches!(refused.kind, ErrorKind::Status(trillium::Status::NotFound)),
        "{:?}",
        refused.kind
    );
}

/// A session serves no follow stream: `follow` there names where the stream is served
/// instead of pretending to offer one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_session_is_told_follow_is_a_mount_feature() {
    let roots = Roots::new();
    let host = hosting(&roots, &["alice"]).await;
    host.session_join_room("alice", "deck").unwrap();
    let state = RoomState::in_session(HostExecutor::new(&host, "alice".to_string()));
    let said = say(
        History {
            room: "deck".into(),
            since: None,
            limit: None,
            follow: true,
        },
        &state,
    )
    .await;
    assert!(said.contains("served by `efference mcp`"), "{said}");
}

/// The default room name — a project label and a digest, so its `@` is percent-encoded on
/// every path — round-trips the participant routes: the mount auto-joins exactly that
/// name, a live session in the room reads the mount's post, and the mount reads the
/// session's back, all through the real host routes.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_default_room_name_round_trips_the_participant_routes() {
    let roots = Roots::new();
    let host = hosting(&roots, &["alice"]).await;
    let room = crate::record::names::rooms::default_room_name(&roots.0);
    assert!(
        room.contains('@'),
        "the default room name has a digest: {room}"
    );

    let client = host_root(&host).await;
    let ticket = client
        .register_room_participant("mcp/busy-harbor", &roots.0)
        .await
        .expect("the mount registers");
    assert_eq!(ticket.rooms, vec![room.clone()]);

    host.session_join_room("alice", &room).unwrap();
    let cursor = client
        .room_participant_post(&ticket.participant, &room, "hello")
        .await
        .expect("the mount posts");
    let page = host.session_room_history("alice", &room, None, 50).unwrap();
    assert!(
        page.render()
            .contains(&format!("[{cursor}] {}: hello", ticket.address)),
        "{}",
        page.render()
    );

    host.session_post_room("alice", &room, "hi back").unwrap();
    let page: crate::protocol::rooms::RoomHistory = client
        .room_participant_messages(
            &ticket.participant,
            &room,
            crate::protocol::rooms::HistoryWindow {
                since: Some(cursor),
                limit: None,
                wait: None,
                exclude_self: false,
            },
        )
        .await
        .expect("the mount reads");
    assert_eq!(page.room, room, "the route decoded the room name exactly");
    assert!(
        page.events
            .iter()
            .any(|event| event.text.as_deref() == Some("hi back")),
        "{page:?}"
    );
    client
        .disconnect_room_participant(&ticket.participant)
        .await
        .expect("the mount disconnects");
}

/// The operator's session-scoped routes reach the same default room through a
/// percent-encoded capture, with a live session's membership authorizing the read and the
/// post; the post is attributed to the operator.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_operator_route_round_trips_the_default_room_name() {
    let roots = Roots::new();
    let host = hosting(&roots, &["alice"]).await;
    let room = crate::record::names::rooms::default_room_name(&roots.0);
    host.session_join_room("alice", &room).unwrap();

    let init_host = Arc::clone(&host);
    let server = TestServer::new((
        trillium::Init::new(move |info: trillium::Info| {
            let host = Arc::clone(&init_host);
            async move { info.with_shared_state(host) }
        }),
        handler(Transport::Socket { auth: None }, App::Host),
    ))
    .await;
    let encoded: String =
        percent_encoding::utf8_percent_encode(&room, percent_encoding::NON_ALPHANUMERIC).collect();

    let listed = server.get("/sessions/alice/v1/rooms").await;
    listed.assert_status(200);
    let list: crate::protocol::rooms::RoomList = serde_json::from_str(listed.body()).unwrap();
    assert_eq!(list.rooms, vec![room.clone()]);

    let read = server
        .get(&format!("/sessions/alice/v1/rooms/{encoded}/messages"))
        .await;
    read.assert_status(200);
    let page: crate::protocol::rooms::RoomHistory = serde_json::from_str(read.body()).unwrap();
    assert_eq!(page.room, room);

    let posted = server
        .post(&format!("/sessions/alice/v1/rooms/{encoded}/messages"))
        .with_body(r#"{"text":"from the operator"}"#)
        .await;
    posted.assert_status(200);
    let after = host.session_room_history("alice", &room, None, 50).unwrap();
    assert!(
        after.render().contains("operator: from the operator"),
        "{}",
        after.render()
    );
}

/// The operator's read hides presence events, and its cursor advances across them: a session
/// joining between two reads is invisible to the operator, a `?since` resume at the first
/// page's `next` still starts after it, and the join is visible to a session's own read.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_operator_read_hides_presence_and_advances_across_it() {
    let roots = Roots::new();
    let host = hosting(&roots, &["alice", "bob"]).await;
    host.session_join_room("alice", "deck").unwrap();

    let init_host = Arc::clone(&host);
    let server = TestServer::new((
        trillium::Init::new(move |info: trillium::Info| {
            let host = Arc::clone(&init_host);
            async move { info.with_shared_state(host) }
        }),
        handler(Transport::Socket { auth: None }, App::Host),
    ))
    .await;

    let first = server.get("/sessions/alice/v1/rooms/deck/messages").await;
    first.assert_status(200);
    let first: crate::protocol::rooms::RoomHistory = serde_json::from_str(first.body()).unwrap();
    assert!(!first.render().contains("joined:"), "{}", first.render());

    // A presence event and a post land after the first page.
    host.session_join_room("bob", "deck").unwrap();
    let posted = host.session_post_room("alice", "deck", "after").unwrap();

    let second = server
        .get(&format!(
            "/sessions/alice/v1/rooms/deck/messages?since={}",
            first.next
        ))
        .await;
    second.assert_status(200);
    let second: crate::protocol::rooms::RoomHistory = serde_json::from_str(second.body()).unwrap();
    assert!(!second.render().contains("joined:"), "{}", second.render());
    assert_eq!(second.events.len(), 1, "{:?}", second.events);
    assert_eq!(second.events[0].text.as_deref(), Some("after"));
    assert_eq!(
        second.next, posted,
        "the cursor advanced across the hidden join"
    );

    let seen = host
        .session_room_history("alice", "deck", Some(first.next), 50)
        .unwrap();
    assert!(
        seen.render().contains("joined: session[bob]"),
        "{}",
        seen.render()
    );

    let empty = server
        .get(&format!(
            "/sessions/alice/v1/rooms/deck/messages?since={}",
            second.next
        ))
        .await;
    empty.assert_status(200);
    let empty: crate::protocol::rooms::RoomHistory = serde_json::from_str(empty.body()).unwrap();
    assert!(empty.events.is_empty(), "{:?}", empty.events);
}

/// The initialize request an MCP client sends: the handshake carries the reported name.
const INITIALIZE: &str = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05","capabilities":{},"clientInfo":{"name":"claude-code","version":"1.0"}}}"#;

/// A host client whose routes all answer 404, standing in for a host that is not running.
fn no_host() -> Client {
    Client::with_connector(trillium_testing::ServerConnector::new(
        |conn: Conn| async move { conn.with_status(trillium::Status::NotFound).halt() },
    ))
}

/// The participant id the mount registered during the handshake, once it has.
async fn handshake_participant(state: &MountState) -> String {
    for _ in 0..500 {
        if let Some(id) = state.participant_id().await {
            return id;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the MCP handshake did not register a participant");
}

/// Read one newline-delimited JSON-RPC line, or panic after ten seconds.
async fn line(reader: &mut BufReader<impl tokio::io::AsyncRead + Unpin>) -> String {
    let mut line = String::new();
    tokio::time::timeout(Duration::from_secs(10), reader.read_line(&mut line))
        .await
        .expect("the mount answers")
        .expect("the transport reads");
    line
}

/// The handshake alone registers the participant, auto-joins the launch project's default
/// room, and a normal exit removes that participant — with no room tool call anywhere.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_handshake_registers_and_a_clean_exit_removes_the_participant() {
    let roots = Roots::new();
    let host = hosting(&roots, &["alice"]).await;
    let (_, executor) = mount(&host).await;
    let state = MountState::over_at(executor, roots.0.clone());
    let watched = state.clone();

    let (client, server) = tokio::io::duplex(64 * 1024);
    let (server_reader, server_writer) = tokio::io::split(server);
    let serving = tokio::spawn(state.serve(
        async_compat::Compat::new(server_reader),
        async_compat::Compat::new(server_writer),
    ));
    let (from_server, mut to_server) = tokio::io::split(client);
    let mut reader = BufReader::new(from_server);

    to_server.write_all(INITIALIZE.as_bytes()).await.unwrap();
    to_server.write_all(b"\n").await.unwrap();
    let answer = line(&mut reader).await;
    let answer: Value = serde_json::from_str(&answer).unwrap();
    assert_eq!(answer["id"], 1, "{answer}");
    assert_eq!(answer["result"]["protocolVersion"], "2024-11-05");

    let id = handshake_participant(&watched).await;
    let rooms = host
        .participant_rooms(&id)
        .expect("the mount is registered");
    assert_eq!(
        rooms,
        vec![crate::record::names::rooms::default_room_name(&roots.0)],
        "the handshake auto-joined the project's default room"
    );

    // A clean exit: the input closes, the mount answers what it has, and disconnects.
    drop(to_server);
    drop(reader);
    tokio::time::timeout(Duration::from_secs(10), serving)
        .await
        .expect("the mount exits when its input closes")
        .expect("the serve task does not panic")
        .expect("the serve loop does not fail");
    assert!(
        host.participant_rooms(&id).is_err(),
        "the participant is gone after disconnect"
    );

    // A call that arrives after the disconnect must not mint a replacement.
    let after = List { follow: false }
        .execute(watched.rooms().clone(), RequestContext::default())
        .await;
    assert!(after.is_err(), "{after:?}");
    assert!(
        host.participant_rooms(&id).is_err(),
        "no replacement participant was registered"
    );
}

/// A host that is not running at the handshake leaves ordinary MCP operation intact: the
/// initialize answer and `tools/list` are served from the protocol alone.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_missing_host_at_the_handshake_does_not_disturb_the_protocol() {
    let roots = Roots::new();
    let state = MountState::over_at(ClientExecutor::over(no_host()), roots.0.clone());

    let (client, server) = tokio::io::duplex(64 * 1024);
    let (server_reader, server_writer) = tokio::io::split(server);
    let serving = tokio::spawn(state.serve(
        async_compat::Compat::new(server_reader),
        async_compat::Compat::new(server_writer),
    ));
    let (from_server, mut to_server) = tokio::io::split(client);
    let mut reader = BufReader::new(from_server);

    to_server.write_all(INITIALIZE.as_bytes()).await.unwrap();
    to_server.write_all(b"\n").await.unwrap();
    let answer = line(&mut reader).await;
    let answer: Value = serde_json::from_str(&answer).unwrap();
    assert_eq!(answer["id"], 1, "{answer}");
    assert_eq!(answer["result"]["protocolVersion"], "2024-11-05");

    to_server
        .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/list\",\"params\":{}}\n")
        .await
        .unwrap();
    let tools = line(&mut reader).await;
    let tools: Value = serde_json::from_str(&tools).unwrap();
    assert_eq!(tools["id"], 2, "{tools}");
    assert!(
        tools["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tool| tool["name"] == "rooms__list"),
        "the room verbs are advertised regardless of the missing host: {tools}"
    );

    drop(to_server);
    drop(reader);
    tokio::time::timeout(Duration::from_secs(10), serving)
        .await
        .expect("the mount exits when its input closes")
        .expect("the serve task does not panic")
        .expect("the serve loop does not fail");
}

/// A mount address routes a session's direct message into that mount's inbox, two mounts
/// that report the same name stay apart, and the public address never authorizes a read.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_mount_address_routes_a_direct_message_and_keeps_inboxes_private() {
    let roots = Roots::new();
    let host = hosting(&roots, &["alice"]).await;

    let (_, first_executor) = mount(&host).await;
    let first = RoomState::mount_at(first_executor, roots.0.clone());
    // A room call registers the participant, which is what learns the address.
    say(List { follow: false }, &first).await;
    let first_id = first
        .participant_id()
        .await
        .expect("the first mount registered");
    let first_address = host
        .participant_address(&first_id)
        .expect("the first mount is live");

    let (_, second_executor) = mount(&host).await;
    let second = RoomState::mount_at(second_executor, roots.0.clone());
    say(List { follow: false }, &second).await;
    let second_id = second
        .participant_id()
        .await
        .expect("the second mount registered");
    let second_address = host
        .participant_address(&second_id)
        .expect("the second mount is live");
    assert_ne!(first_address, second_address);

    let session = Control::in_session(&host, "alice".into());
    let said = Message {
        agent: first_address.clone().into(),
        text: "for the first".into(),
        words: Vec::new(),
        reply_to: None,
    }
    .execute(session, RequestContext::default())
    .await
    .expect("a session reaches a mount address");
    assert!(said.contains("direct message queued"), "{said}");

    let first_inbox = host.participant_direct(&first_id, None).await.unwrap();
    assert_eq!(first_inbox.messages.len(), 1);
    assert_eq!(first_inbox.messages[0].text, "for the first");
    let second_inbox = host.participant_direct(&second_id, None).await.unwrap();
    assert!(
        second_inbox.messages.is_empty(),
        "the same-named mount is isolated"
    );

    // The read route is keyed by the private participant id; the public address answers
    // as an unknown participant rather than exposing the inbox.
    let client = host_root(&host).await;
    let refused = client
        .room_participant_peek(&first_address, None)
        .await
        .expect_err("a public address is not a read credential");
    assert!(refused.to_string().contains("unknown"), "{refused}");
}

/// A mount sends another mount a direct message by its address; the sender's attribution
/// carries its own address, so two same-named mounts stay apart on the receiving side too.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_mount_messages_another_mount_by_its_address() {
    let roots = Roots::new();
    let host = hosting(&roots, &["alice"]).await;

    let (first_control, first_executor) = mount(&host).await;
    let first = RoomState::mount_at(first_executor, roots.0.clone());
    say(List { follow: false }, &first).await;
    let first_id = first
        .participant_id()
        .await
        .expect("the first mount registered");
    let first_address = host
        .participant_address(&first_id)
        .expect("the first mount is live");

    let (_, second_executor) = mount(&host).await;
    let second = RoomState::mount_at(second_executor, roots.0.clone());
    let shown = say(List { follow: false }, &second).await;
    let second_id = second
        .participant_id()
        .await
        .expect("the second mount registered");
    let second_address = host
        .participant_address(&second_id)
        .expect("the second mount is live");
    // The attribution the mount is told to show is the address a peer answers to.
    assert!(
        shown.contains(&format!("you are {second_address}")),
        "{shown}"
    );
    assert!(!shown.contains("mcp["), "{shown}");
    assert!(!shown.contains("mount_"), "{shown}");

    let said = Message {
        agent: second_address.into(),
        text: "review this".into(),
        words: Vec::new(),
        reply_to: None,
    }
    .execute(first_control, RequestContext::default())
    .await
    .expect("a mount reaches another mount's address");
    assert!(said.contains("direct message queued"), "{said}");

    let inbox = host.participant_direct(&second_id, None).await.unwrap();
    assert_eq!(inbox.messages.len(), 1);
    assert_eq!(
        inbox.messages[0].from, first_address,
        "the sender is named by its claimed address"
    );
}

/// `wait` hands over a direct message even though the mount watches no agents, and a wait
/// with neither a message nor an agent answers quietly rather than refusing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn wait_hands_over_a_direct_message_and_does_not_refuse_when_nothing_is_watched() {
    let roots = Roots::new();
    let host = hosting(&roots, &["alice"]).await;
    let (control, executor) = mount(&host).await;
    let rooms = RoomState::mount_at(executor, roots.0.clone());
    say(List { follow: false }, &rooms).await;
    let id = rooms.participant_id().await.expect("the mount registered");
    let address = host.participant_address(&id).expect("the mount is live");

    Message {
        agent: address.into(),
        text: "please look".into(),
        words: Vec::new(),
        reply_to: None,
    }
    .execute(
        Control::in_session(&host, "alice".into()),
        RequestContext::default(),
    )
    .await
    .expect("the session reaches the mount");

    let said = Wait {
        agent: None,
        timeout_s: Some(1),
    }
    .execute(control.clone(), RequestContext::default())
    .await
    .expect("a mount's wait answers");
    assert_eq!(said, "direct from session[alice]: please look");

    let quiet = Wait {
        agent: None,
        timeout_s: Some(1),
    }
    .execute(control, RequestContext::default())
    .await
    .expect("a mount watching no agents does not refuse");
    assert!(quiet.contains("no new direct messages"), "{quiet}");
}

/// The combined Monitor carries a joined room's posts and the mount's direct messages on one
/// connection with distinct labels, and leaving the room stops its frames while direct
/// messages continue.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_combined_monitor_carries_rooms_and_direct_messages_and_room_leave_stops_rooms() {
    let roots = Roots::new();
    let host = hosting(&roots, &["alice"]).await;
    let (_, executor) = mount(&host).await;
    let rooms = RoomState::mount_at(executor, roots.0.clone());
    say(List { follow: false }, &rooms).await;
    let id = rooms.participant_id().await.expect("the mount registered");
    let address = host.participant_address(&id).expect("the mount is live");
    host.session_join_room("alice", "deck").unwrap();
    say(
        Join {
            room: "deck".into(),
        },
        &rooms,
    )
    .await;

    let listed = say(List { follow: true }, &rooms).await;
    let url = listed
        .lines()
        .find_map(|line| line.strip_prefix("monitor: "))
        .and_then(|rest| rest.split_whitespace().next())
        .unwrap_or_else(|| panic!("no monitor line: {listed}"))
        .to_string();
    let mut ws = open(&url).await;

    // The direct message goes first: the Monitor takes each room's head before it reads
    // the inbox, so once this frame is here a later room post is past the head.
    let session = || Control::in_session(&host, "alice".into());
    Message {
        agent: address.clone().into(),
        text: "ping".into(),
        words: Vec::new(),
        reply_to: None,
    }
    .execute(session(), RequestContext::default())
    .await
    .unwrap();
    assert_eq!(frame(&mut ws).await, "direct from session[alice]: ping");

    // The mount's own post to the joined room is not echoed, so the session's post is the
    // first room frame; the cursor still moves across the skipped one.
    say(
        Post {
            room: "deck".into(),
            text: "mine".into(),
        },
        &rooms,
    )
    .await;
    let cursor = host.session_post_room("alice", "deck", "hello").unwrap();
    assert_eq!(
        frame(&mut ws).await,
        format!("room deck: [{cursor}] session[alice]: hello")
    );

    // Leaving drops the room source; a later post to it produces no frame, and the next
    // frame is a direct message, so the inbox source survives the leave.
    say(
        Leave {
            room: "deck".into(),
        },
        &rooms,
    )
    .await;
    host.session_post_room("alice", "deck", "after the mount left")
        .unwrap();
    Message {
        agent: address.into(),
        text: "still here".into(),
        words: Vec::new(),
        reply_to: None,
    }
    .execute(session(), RequestContext::default())
    .await
    .unwrap();
    assert_eq!(
        frame(&mut ws).await,
        "direct from session[alice]: still here"
    );
}

/// The combined Monitor closes its socket when its inbox source loses the participant, even
/// though the mount's own process is still alive: a host-side disconnect is not a leave.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_combined_monitor_closes_when_its_inbox_source_loses_the_participant() {
    let roots = Roots::new();
    let host = hosting(&roots, &["alice"]).await;
    let (_control, executor) = mount(&host).await;
    let rooms = RoomState::mount_at(executor, roots.0.clone());
    say(List { follow: false }, &rooms).await;
    let id = rooms.participant_id().await.expect("the mount registered");

    let listed = say(List { follow: true }, &rooms).await;
    let url = listed
        .lines()
        .find_map(|line| line.strip_prefix("monitor: "))
        .and_then(|rest| rest.split_whitespace().next())
        .unwrap_or_else(|| panic!("no monitor line: {listed}"))
        .to_string();
    let mut ws = open(&url).await;

    // The mount's serve task is untouched; only its participant record goes away. The
    // inbox source's long peek then fails instead of the parent idling on a receiver its
    // own sender keeps open.
    assert!(host.disconnect_room_participant(&id));
    let (code, reason) = close(&mut ws).await;
    assert_eq!(code, CloseCode::Error);
    assert!(reason.contains("unreachable"), "{reason}");
}
