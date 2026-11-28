//! The room verbs (docs/rooms.md): `rooms__list`, `rooms__join`, `rooms__leave`,
//! `rooms__post`, `rooms__history`.
//!
//! One verb set serves both places a model calls from. In a session, the state folds
//! through the host in-process and the caller is the session. In an `efference mcp` mount,
//! it goes over the control channel as the mount's ephemeral participant, so a mount that
//! is not registered says that rather than posting as nobody. A mount's `list` also names
//! its own public address and, with `follow`, the URL of its combined Monitor (`stream.rs`):
//! one connection carrying direct messages and joined-room posts, which a client opens to
//! be notified.

pub(super) mod stream;

use anyhow::{Result, anyhow};
use mcplease::traits::ToolMeta;
use mcplease::types::{RequestContext, ToolAnnotations};
use serde::{Deserialize, Serialize};

use super::mount::Participant;
use super::{ClientExecutor, Executor, HostExecutor};
use crate::protocol::rooms::{RoomHistory, participant_label_with_address};
use crate::tools::rooms::RoomsControl;
use std::sync::Arc;

/// The room verbs' state: which executor answers, and — over the control channel — the
/// participant identity the mount registered.
#[derive(Clone)]
pub struct RoomState {
    executor: Executor,
    /// The mount's ephemeral identity (docs/rooms.md). `None` in a session, where the
    /// caller's membership is the session's.
    participant: Option<Arc<Participant>>,
}

impl RoomState {
    /// The state a hosted session's toolbox mounts: the host in-process, as the session.
    pub fn in_session(executor: HostExecutor) -> Self {
        Self {
            executor: Executor::Host(executor),
            participant: None,
        }
    }

    /// The state an external mount serves: the control channel, as `participant`.
    pub(crate) fn mount(executor: ClientExecutor) -> Self {
        let cwd = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
        Self::mount_at(executor, cwd)
    }

    /// [`Self::mount`] with the launch directory named rather than read.
    pub(crate) fn mount_at(executor: ClientExecutor, cwd: std::path::PathBuf) -> Self {
        Self {
            participant: Some(Participant::new(executor.clone(), cwd)),
            executor: Executor::Client(executor),
        }
    }

    /// The mount's identity holder, or `None` in a session.
    pub(super) fn participant(&self) -> Option<&Arc<Participant>> {
        self.participant.as_ref()
    }

    /// The participant id once the handshake's registration completed (crate tests).
    #[cfg(test)]
    pub(crate) async fn participant_id(&self) -> Option<String> {
        match &self.participant {
            Some(participant) => participant.held_id().await,
            None => None,
        }
    }

    /// Note the client's reported name, so registration uses it as the display label, and
    /// start the mount's heartbeat (docs/rooms.md). A session's state has nothing to do.
    pub fn observe(&self, name: Option<String>) {
        if let Some(participant) = &self.participant {
            participant.observe(name);
        }
    }

    /// The mount is exiting: drop its participant identity now.
    pub async fn shutdown(&self) {
        if let Some(participant) = &self.participant {
            participant.disconnect().await;
        }
    }

    async fn call(self, call: Call) -> Result<String> {
        match &self.executor {
            Executor::Host(executor) => call.host(executor),
            Executor::Client(executor) => {
                let participant = self
                    .participant
                    .as_ref()
                    .ok_or_else(|| anyhow!("this mount has no room identity"))?;
                let id = participant.id().await?;
                call.client(executor, &id, participant).await
            }
        }
    }
}

impl RoomsControl for RoomState {
    type Verbs = Tools;
}

fn render_list(rooms: &[String]) -> String {
    if rooms.is_empty() {
        "not in any room".to_string()
    } else {
        format!("rooms: {}", rooms.join(", "))
    }
}

/// The mount's own attribution, `mcp[<name> <address>]`, as a post or a direct message
/// carries it. `list` and `join` print it so the mount can tell a sender where to reach it
/// (docs/rooms.md).
async fn identity(participant: &Arc<Participant>) -> Result<String> {
    let address = participant.address().await?;
    Ok(participant_label_with_address(
        &participant.display_name(),
        &address,
    ))
}

/// The line a follow request adds: the URL, and what to do with it.
fn follow_line(url: &str) -> String {
    format!(
        "follow: {url} — in Claude Code, open a Monitor on it (ws) to read each new post and \
         presence change"
    )
}

/// One verb call, as both executors read it.
enum Call {
    List {
        follow: bool,
    },
    Join(String),
    Leave(String),
    Post {
        room: String,
        text: String,
    },
    History {
        room: String,
        since: Option<u64>,
        limit: Option<usize>,
        follow: bool,
    },
}

impl Call {
    fn host(self, executor: &HostExecutor) -> Result<String> {
        let host = executor.host()?;
        let caller = executor.caller().to_string();
        match self {
            Call::List { follow } => {
                let mut answer = render_list(&host.session_rooms(&caller));
                if follow {
                    answer.push_str(
                        "\nfollow: served by `efference mcp`; a session reads rooms through \
                         `rooms__history`",
                    );
                }
                Ok(answer)
            }
            Call::Join(room) => {
                host.session_join_room(&caller, &room)?;
                Ok(format!(
                    "joined {room}; {}",
                    render_list(&host.session_rooms(&caller))
                ))
            }
            Call::Leave(room) => {
                host.session_leave_room(&caller, &room)?;
                Ok(format!(
                    "left {room}; {}",
                    render_list(&host.session_rooms(&caller))
                ))
            }
            Call::Post { room, text } => {
                let cursor = host.session_post_room(&caller, &room, &text)?;
                Ok(format!("posted to {room} (cursor {cursor})"))
            }
            Call::History {
                room,
                since,
                limit,
                follow,
            } => {
                let page = host.session_room_history(
                    &caller,
                    &room,
                    since,
                    limit.unwrap_or(crate::protocol::rooms::HISTORY_DEFAULT),
                )?;
                let mut answer = page.render();
                if follow {
                    answer.push_str(
                        "\nfollow: served by `efference mcp`; a session reads the room through \
                         `rooms__history`",
                    );
                }
                Ok(answer)
            }
        }
    }

    async fn client(
        self,
        executor: &ClientExecutor,
        id: &str,
        participant: &Arc<Participant>,
    ) -> Result<String> {
        let client = executor.host_client()?;
        match self {
            Call::List { follow } => {
                let rooms = client.room_participant_rooms(id).await?;
                let mut answer = format!(
                    "you are {}\n{}",
                    identity(participant).await?,
                    render_list(&rooms)
                );
                if follow {
                    let url = participant.monitor_url().await?;
                    answer.push_str(&format!(
                        "\nmonitor: {url} — open a Monitor on it (ws) to read direct messages \
                         and joined-room posts on one connection"
                    ));
                }
                Ok(answer)
            }
            Call::Join(room) => {
                let rooms = client.room_participant_join(id, &room).await?;
                participant.remember_join(&room);
                Ok(format!(
                    "joined {room}; {}\nyou are {}",
                    render_list(&rooms),
                    identity(participant).await?
                ))
            }
            Call::Leave(room) => {
                // Stop following before the host drops the membership, so an in-flight read
                // that starts failing cannot be mistaken for a membership revoked behind the
                // mount's back.
                participant.leaving(&room);
                let rooms = client.room_participant_leave(id, &room).await?;
                participant.remember_leave(&room);
                Ok(format!("left {room}; {}", render_list(&rooms)))
            }
            Call::Post { room, text } => {
                let cursor = client.room_participant_post(id, &room, &text).await?;
                Ok(format!("posted to {room} (cursor {cursor})"))
            }
            Call::History {
                room,
                since,
                limit,
                follow,
            } => {
                let page: RoomHistory = client
                    .room_participant_messages(
                        id,
                        &room,
                        crate::protocol::rooms::HistoryWindow {
                            since,
                            limit,
                            wait: None,
                            exclude_self: false,
                        },
                    )
                    .await?;
                let mut answer = page.render();
                if follow {
                    let url = participant.follow_url(&room, Some(page.next)).await?;
                    answer.push_str(&format!("\n{}", follow_line(&url)));
                }
                Ok(answer)
            }
        }
    }
}

/// The rooms this session or mount is in. Membership and scrollback live in the host
/// process: the scrollback lasts for the host's lifetime. A mount also learns its own
/// `mcp[<label> <address>]` identity here.
#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename = "list")]
pub struct List {
    /// Also answer with the combined Monitor URL for this mount: direct messages and every
    /// joined room's new posts on one connection. Offered by an `efference mcp` mount.
    #[serde(default)]
    pub follow: bool,
}

impl ToolMeta for List {
    fn title() -> Option<&'static str> {
        Some("List the rooms you are in")
    }

    fn annotations() -> Option<ToolAnnotations> {
        Some(ToolAnnotations {
            read_only_hint: Some(true),
            destructive_hint: Some(false),
            idempotent_hint: Some(true),
            open_world_hint: Some(false),
            ..Default::default()
        })
    }
}

/// Join a room by its exact name. A hosted session's starting room is named in its
/// instructions; a mount starts in its registered project's default room. Another room's
/// name is what its members use, and `list` shows the rooms you are already in. A name no
/// room uses yet creates the room. A mount's answer also prints its own
/// `mcp[<label> <address>]` identity.
#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename = "join")]
pub struct Join {
    /// The room's exact name.
    pub room: String,
}

impl ToolMeta for Join {
    fn title() -> Option<&'static str> {
        Some("Join a room")
    }

    fn annotations() -> Option<ToolAnnotations> {
        Some(ToolAnnotations {
            read_only_hint: Some(false),
            destructive_hint: Some(false),
            idempotent_hint: Some(true),
            open_world_hint: Some(false),
            ..Default::default()
        })
    }
}

/// Leave a room. Its history stays for the members still there; you can rejoin later.
#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename = "leave")]
pub struct Leave {
    /// The room's exact name.
    pub room: String,
}

impl ToolMeta for Leave {
    fn title() -> Option<&'static str> {
        Some("Leave a room")
    }

    fn annotations() -> Option<ToolAnnotations> {
        Some(ToolAnnotations {
            read_only_hint: Some(false),
            destructive_hint: Some(false),
            idempotent_hint: Some(true),
            open_world_hint: Some(false),
            ..Default::default()
        })
    }
}

/// Post to a room you are in. The other members see it at their next triage point rather
/// than mid-turn; it does not wake a parked session.
#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename = "post")]
pub struct Post {
    /// The room's exact name.
    pub room: String,
    /// The message. One post is one message; keep it short enough to read at a glance.
    pub text: String,
}

impl ToolMeta for Post {
    fn title() -> Option<&'static str> {
        Some("Post to a room")
    }

    fn annotations() -> Option<ToolAnnotations> {
        Some(ToolAnnotations {
            read_only_hint: Some(false),
            destructive_hint: Some(false),
            idempotent_hint: Some(false),
            open_world_hint: Some(false),
            ..Default::default()
        })
    }
}

/// Read a room's recent history: one bounded page of posts, joins and leaves. `since` is the
/// cursor the last read ended at (`next cursor` in its result), so it reads only what is new.
#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename = "history")]
pub struct History {
    /// The room's exact name.
    pub room: String,
    /// Read after this cursor; absent starts from the oldest event still retained.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub since: Option<u64>,
    /// The most events to return (the server caps it).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<usize>,
    /// Also answer with a WebSocket URL following this room: each new post and presence
    /// change as one frame. Offered by an `efference mcp` mount, for a `Monitor`.
    #[serde(default)]
    pub follow: bool,
}

impl ToolMeta for History {
    fn title() -> Option<&'static str> {
        Some("Read a room's history")
    }

    fn annotations() -> Option<ToolAnnotations> {
        Some(ToolAnnotations {
            read_only_hint: Some(true),
            destructive_hint: Some(false),
            idempotent_hint: Some(true),
            open_world_hint: Some(false),
            ..Default::default()
        })
    }
}

mcplease::tools!(
    cli = false,
    modules = false,
    RoomState,
    (List, "list"),
    (Join, "join"),
    (Leave, "leave"),
    (Post, "post"),
    (History, "history"),
);

impl mcplease::traits::Tool<RoomState> for List {
    type Output = String;

    async fn execute(self, state: RoomState, _context: RequestContext) -> Result<String> {
        state
            .call(Call::List {
                follow: self.follow,
            })
            .await
    }
}

impl mcplease::traits::Tool<RoomState> for Join {
    type Output = String;

    async fn execute(self, state: RoomState, _context: RequestContext) -> Result<String> {
        state.call(Call::Join(self.room)).await
    }
}

impl mcplease::traits::Tool<RoomState> for Leave {
    type Output = String;

    async fn execute(self, state: RoomState, _context: RequestContext) -> Result<String> {
        state.call(Call::Leave(self.room)).await
    }
}

impl mcplease::traits::Tool<RoomState> for Post {
    type Output = String;

    async fn execute(self, state: RoomState, _context: RequestContext) -> Result<String> {
        state
            .call(Call::Post {
                room: self.room,
                text: self.text,
            })
            .await
    }
}

impl mcplease::traits::Tool<RoomState> for History {
    type Output = String;

    async fn execute(self, state: RoomState, _context: RequestContext) -> Result<String> {
        state
            .call(Call::History {
                room: self.room,
                since: self.since,
                limit: self.limit,
                follow: self.follow,
            })
            .await
    }
}
