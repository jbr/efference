//! A surviving `efference mcp` mount after the host restarts (docs/rooms.md): its first
//! outbound send registers on demand, a credential the host refuses before delivery is
//! renewed once and retried, and an ambiguous failure is not resent.

use super::super::executor::MountIdentity;
use super::*;
use crate::clients::client::Client;
use crate::protocol::rooms::{DirectSent, ParticipantTicket};
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

/// One send the mock host answered.
#[derive(Clone, Debug)]
struct Attempt {
    /// The private participant id in the send.
    credential: String,
    /// `Some(target)` for a direct send, `None` for a hosted-session turn.
    direct: Option<String>,
    /// The attribution a hosted-session turn carried.
    source: Option<String>,
}

/// A host that records the participants it minted and the addresses a live mount holds.
/// A credential absent from that set is refused before delivery; an injected fault
/// produces a server error and delivers nothing, leaving delivery unknown.
struct Host {
    registrations: AtomicUsize,
    minted: AtomicUsize,
    live: Mutex<HashSet<String>>,
    addresses: Mutex<HashSet<String>>,
    attempts: Mutex<Vec<Attempt>>,
    ambiguous: AtomicBool,
    /// Answer a stale credential with a bare `not_delivered` and no `detail.reason`,
    /// the refusal a client must not treat as recoverable.
    generic_not_delivered: AtomicBool,
}

struct Fixture {
    executor: ClientExecutor,
    /// Held so the participant — the registration owner the executor holds weakly —
    /// outlives the send.
    _rooms: RoomState,
    host: Arc<Host>,
}

impl Fixture {
    fn new(claim: &str) -> Self {
        let host = Arc::new(Host {
            registrations: AtomicUsize::new(0),
            minted: AtomicUsize::new(0),
            live: Mutex::new(HashSet::new()),
            addresses: Mutex::new(HashSet::new()),
            attempts: Mutex::new(Vec::new()),
            ambiguous: AtomicBool::new(false),
            generic_not_delivered: AtomicBool::new(false),
        });
        let handler = {
            let host = Arc::clone(&host);
            let claim = claim.to_string();
            move |mut conn: trillium::Conn| {
                let host = Arc::clone(&host);
                let claim = claim.clone();
                async move {
                    let body = conn.request_body_string().await.unwrap_or_default();
                    let path = conn.path().to_string();
                    if path == "/v1/rooms/participants" {
                        return register(conn, &host, &claim);
                    }
                    if path.contains("/direct/") {
                        return direct(conn, &host, &path);
                    }
                    if path.ends_with("/v1/turns") {
                        return turn(conn, &host, &body);
                    }
                    // The session's `/state`, and anything else a send reads.
                    conn.with_status(200).with_body("{}").halt()
                }
            }
        };
        let client = Client::with_connector(trillium_testing::ServerConnector::new(handler));
        let executor = ClientExecutor::defaulting_to(client, "child");
        let rooms = RoomState::mount_at(executor.clone(), PathBuf::from("/project"));
        Self {
            executor,
            _rooms: rooms,
            host,
        }
    }

    fn control(&self) -> Control {
        Control::new(Executor::Client(self.executor.clone()), false)
    }

    async fn send(&self, agent: &str, text: &str) -> Result<String> {
        Message {
            agent: agent.into(),
            text: text.into(),
            words: Vec::new(),
            reply_to: None,
        }
        .execute(self.control(), from_client("claude-code"))
        .await
    }

    fn registrations(&self) -> usize {
        self.host.registrations.load(Ordering::SeqCst)
    }

    fn attempts(&self) -> Vec<Attempt> {
        self.host.attempts.lock().unwrap().clone()
    }

    /// A credential already recorded as live, as one a previous registration minted.
    fn held(&self, credential: &str) {
        self.host
            .live
            .lock()
            .unwrap()
            .insert(credential.to_string());
    }

    /// An address a live mount holds, so a direct send can be addressed to it.
    fn live_peer(&self, address: &str) {
        self.host
            .addresses
            .lock()
            .unwrap()
            .insert(address.to_string());
    }
}

fn register(conn: trillium::Conn, host: &Host, claim: &str) -> trillium::Conn {
    host.registrations.fetch_add(1, Ordering::SeqCst);
    let n = host.minted.fetch_add(1, Ordering::SeqCst);
    let credential = format!("cred{n}");
    host.live.lock().unwrap().insert(credential.clone());
    host.addresses.lock().unwrap().insert(claim.to_string());
    let ticket = ParticipantTicket {
        participant: credential,
        address: claim.to_string(),
        rooms: Vec::new(),
    };
    conn.with_status(200)
        .with_body(serde_json::to_string(&ticket).unwrap())
        .halt()
}

fn direct(conn: trillium::Conn, host: &Host, path: &str) -> trillium::Conn {
    // `/v1/rooms/participants/{credential}/direct/{address}`; both segments are
    // percent-encoded by the client.
    let parts: Vec<&str> = path.split('/').collect();
    let credential = decode(parts.get(4).copied().unwrap_or_default());
    let address = decode(parts.get(6).copied().unwrap_or_default());
    host.attempts.lock().unwrap().push(Attempt {
        credential: credential.clone(),
        direct: Some(address.clone()),
        source: None,
    });
    if host.ambiguous.load(Ordering::SeqCst) {
        return conn
            .with_status(500)
            .with_body(r#"{"code":"internal","message":"no answer"}"#)
            .halt();
    }
    if !host.live.lock().unwrap().contains(&credential) {
        return conn
            .with_status(403)
            .with_body(
                r#"{"code":"forbidden","message":"this mount's room participant is unknown or has expired"}"#,
            )
            .halt();
    }
    if !host.addresses.lock().unwrap().contains(&address) {
        return conn
            .with_status(404)
            .with_body(r#"{"code":"not_found","message":"no live mount at address"}"#)
            .halt();
    }
    let sent = DirectSent {
        seq: 1,
        to: address,
    };
    conn.with_status(200)
        .with_body(serde_json::to_string(&sent).unwrap())
        .halt()
}

fn turn(conn: trillium::Conn, host: &Host, body: &str) -> trillium::Conn {
    let parsed: Value = serde_json::from_str(body).unwrap_or(Value::Null);
    host.attempts.lock().unwrap().push(Attempt {
        credential: parsed
            .get("participant")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        direct: None,
        source: parsed
            .get("source")
            .and_then(Value::as_str)
            .map(str::to_string),
    });
    if host.ambiguous.load(Ordering::SeqCst) {
        return conn
            .with_status(500)
            .with_body(r#"{"code":"internal","message":"no answer"}"#)
            .halt();
    }
    let credential = parsed
        .get("participant")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if !host.live.lock().unwrap().contains(credential) {
        // The host's definite pre-delivery refusal of a stale mount credential. Only
        // the marked form is recoverable; the bare form is a refusal the client must
        // pass on without renewing or resending.
        let detail = if host.generic_not_delivered.load(Ordering::SeqCst) {
            Value::Null
        } else {
            serde_json::json!({ "reason": "unknown_participant" })
        };
        return conn
            .with_status(409)
            .with_body(
                serde_json::json!({
                    "code": "not_delivered",
                    "message": "not delivered: this mount's room participant is unknown or has expired",
                    "detail": detail,
                })
                .to_string(),
            )
            .halt();
    }
    conn.with_status(202).with_body("{}").halt()
}

fn decode(segment: &str) -> String {
    percent_encoding::percent_decode_str(segment)
        .decode_utf8_lossy()
        .into_owned()
}

/// A hosted-session send with no held credential registers on demand instead of asking
/// for a room call first.
#[tokio::test]
async fn a_first_turn_send_registers_without_a_room_call() {
    let fixture = Fixture::new("claude-code/quiet-otter");
    fixture
        .send("child", "hello")
        .await
        .expect("the send queues");
    assert_eq!(fixture.registrations(), 1, "registered on demand");
    let attempts = fixture.attempts();
    assert_eq!(attempts.len(), 1, "{attempts:#?}");
    assert_eq!(attempts[0].credential, "cred0");
    assert_eq!(attempts[0].direct, None);
    assert_eq!(
        attempts[0].source.as_deref(),
        Some("claude-code/quiet-otter"),
        "attributed to the claimed address"
    );
}

/// A direct send with no held credential registers on demand too.
#[tokio::test]
async fn a_first_direct_send_registers_without_a_room_call() {
    let fixture = Fixture::new("claude-code/quiet-otter");
    fixture.live_peer("claude-code/brave-otter");
    fixture
        .send("claude-code/brave-otter", "hello")
        .await
        .expect("the direct message queues");
    assert_eq!(fixture.registrations(), 1, "registered on demand");
    let attempts = fixture.attempts();
    assert_eq!(attempts.len(), 1, "{attempts:#?}");
    assert_eq!(attempts[0].credential, "cred0");
    assert_eq!(
        attempts[0].direct.as_deref(),
        Some("claude-code/brave-otter")
    );
}

/// A surviving mount still holding a credential absent from the restarted host's
/// registry: the server refuses it before delivery, the mount renews once, and the resend
/// proves the new claim.
#[tokio::test]
async fn a_turn_send_with_an_old_credential_renews_once_and_resends() {
    let fixture = Fixture::new("claude-code/quiet-otter");
    fixture
        .executor
        .set_mount_identity(MountIdentity::new("old", "claude-code/old-name"));
    fixture
        .send("child", "hello")
        .await
        .expect("the resend queues");
    assert_eq!(fixture.registrations(), 1, "one renewal");
    let attempts = fixture.attempts();
    assert_eq!(attempts.len(), 2, "{attempts:#?}");
    assert_eq!(attempts[0].credential, "old");
    assert_eq!(attempts[1].credential, "cred0");
    assert_eq!(
        attempts[1].source.as_deref(),
        Some("claude-code/quiet-otter"),
        "the resend is attributed to the renewed claim"
    );
}

/// The same recovery on the direct path.
#[tokio::test]
async fn a_direct_send_with_an_old_credential_renews_once_and_resends() {
    let fixture = Fixture::new("claude-code/quiet-otter");
    fixture.live_peer("claude-code/brave-otter");
    fixture
        .executor
        .set_mount_identity(MountIdentity::new("old", "claude-code/old-name"));
    fixture
        .send("claude-code/brave-otter", "hello")
        .await
        .expect("the resend queues");
    assert_eq!(fixture.registrations(), 1, "one renewal");
    let attempts = fixture.attempts();
    assert_eq!(attempts.len(), 2, "{attempts:#?}");
    assert_eq!(attempts[0].credential, "old");
    assert_eq!(attempts[1].credential, "cred0");
}

/// A failure that leaves delivery unknown is not retried: the turn may have landed.
#[tokio::test]
async fn an_ambiguous_turn_failure_is_not_resent() {
    let fixture = Fixture::new("claude-code/quiet-otter");
    fixture.host.ambiguous.store(true, Ordering::SeqCst);
    fixture
        .send("child", "hello")
        .await
        .expect_err("an ambiguous failure surfaces");
    assert_eq!(fixture.registrations(), 1, "registered on demand first");
    let attempts = fixture.attempts();
    assert_eq!(attempts.len(), 1, "not resent: {attempts:#?}");
    assert_eq!(attempts[0].credential, "cred0");
}
/// A `not_delivered` without the `unknown_participant` marker is an ordinary refusal:
/// the mount neither renews its credential nor resends. Only the marked body is
/// recoverable, so the client must not infer stale identity from the code alone.
#[tokio::test]
async fn a_generic_not_delivered_is_not_resent() {
    let fixture = Fixture::new("claude-code/quiet-otter");
    fixture
        .host
        .generic_not_delivered
        .store(true, Ordering::SeqCst);
    fixture
        .executor
        .set_mount_identity(MountIdentity::new("old", "claude-code/old-name"));
    fixture
        .send("child", "hello")
        .await
        .expect_err("an unmarked not_delivered surfaces as a refusal");
    assert_eq!(fixture.registrations(), 0, "not renewed");
    let attempts = fixture.attempts();
    assert_eq!(attempts.len(), 1, "not resent: {attempts:#?}");
    assert_eq!(attempts[0].credential, "old");
}

/// A recipient address no live mount holds is not a stale sender: it is not retried.
#[tokio::test]
async fn a_direct_send_to_a_missing_mount_is_not_retried() {
    let fixture = Fixture::new("claude-code/quiet-otter");
    fixture.held("sender");
    fixture
        .executor
        .set_mount_identity(MountIdentity::new("sender", "claude-code/quiet-otter"));
    fixture
        .send("claude-code/absent-mount", "hello")
        .await
        .expect_err("no live mount at the address");
    assert_eq!(
        fixture.registrations(),
        0,
        "the sender was already registered"
    );
    let attempts = fixture.attempts();
    assert_eq!(attempts.len(), 1, "not retried: {attempts:#?}");
}

/// Concurrent sends that hold no credential share one registration.
#[tokio::test]
async fn concurrent_first_sends_share_one_registration() {
    let fixture = Fixture::new("claude-code/quiet-otter");
    let (a, b) = tokio::join!(async { fixture.send("child", "one").await }, async {
        fixture.send("child", "two").await
    });
    a.expect("the first send queues");
    b.expect("the second send queues");
    assert_eq!(fixture.registrations(), 1, "one registration, shared");
    let attempts = fixture.attempts();
    assert_eq!(attempts.len(), 2, "{attempts:#?}");
    assert!(
        attempts.iter().all(|attempt| attempt.credential == "cred0"),
        "{attempts:#?}"
    );
}

/// Concurrent sends that lost the same credential share one renewal.
#[tokio::test]
async fn concurrent_stale_sends_share_one_renewal() {
    let fixture = Fixture::new("claude-code/quiet-otter");
    fixture.live_peer("claude-code/brave-otter");
    fixture
        .executor
        .set_mount_identity(MountIdentity::new("old", "claude-code/old-name"));
    let (a, b) = tokio::join!(
        async { fixture.send("claude-code/brave-otter", "one").await },
        async { fixture.send("claude-code/brave-otter", "two").await }
    );
    a.expect("the first send queues");
    b.expect("the second send queues");
    assert_eq!(fixture.registrations(), 1, "one renewal, shared");
    let attempts = fixture.attempts();
    assert_eq!(
        attempts.len(),
        4,
        "two refusals, two resends: {attempts:#?}"
    );
    let stale = attempts
        .iter()
        .filter(|attempt| attempt.credential == "old")
        .count();
    let renewed = attempts
        .iter()
        .filter(|attempt| attempt.credential == "cred0")
        .count();
    assert_eq!((stale, renewed), (2, 2), "{attempts:#?}");
}
