//! The resume at boot (docs/resumption.md): a restarted host reopens the sessions that
//! were open, creators before the children that end with them, and leaves archived ones
//! and ones that cannot start dormant.
//!
//! Sessions are minted by `boot::prepare` on the seeded Codex catalog, so nothing here
//! is sent to a provider; the state database and every root are under a temp directory.

use super::*;
use crate::host::boot::test::{Root, codex_registry, drop_boot, request};
use crate::record::log::{AssistantOutput, Payload, Telemetry};

/// A session left on disk as a host that stopped would leave it: a turn said, and
/// `archived` when it was archived on purpose.
async fn left(
    root: &Root,
    id: &str,
    created_by: Option<&str>,
    archived: bool,
    extra: impl FnOnce(&mut Log),
) {
    let mut asked = request(root.path(), id, None);
    asked.lineage.created_by = created_by.map(String::from);
    let mut boot = boot::prepare(asked, &locks::Locks::default())
        .await
        .expect("the session mints");
    boot.log.append(1, Payload::user("hi")).unwrap();
    extra(&mut boot.log);
    if archived {
        boot.log.append(1, Payload::archived(None)).unwrap();
    }
    drop_boot(boot);
}

/// An answered assistant turn appended to a log, so a resumed session's projected wire
/// carries conversation content beyond the greeting.
fn answered_turn(log: &mut Log) {
    log.append(
        1,
        Payload::assistant(AssistantOutput::from_legacy_messages(
            vec![],
            vec![ContentBlock::Text("noted".into())],
            vec![],
        )),
    )
    .unwrap();
}

/// A reopened session's full projected wire carries no reopen notice: the `Resumed`
/// entry is in the recovered log, but the wire is byte-equal to the projection of the
/// same log with every `Resumed` entry removed, and carries no notice text anywhere
/// (docs/resumption.md).
fn assert_reopen_notice_unprojected(session: &Session) {
    let entries = session.snapshot();
    assert!(
        entries
            .iter()
            .any(|e| matches!(e.payload, Payload::Resumed(_))),
        "the resume logged its Resumed entry"
    );
    let stripped: Vec<LogEntry> = entries
        .into_iter()
        .filter(|e| !matches!(e.payload, Payload::Resumed(_)))
        .collect();
    let wire = serde_json::to_string(&session.project_messages()).unwrap();
    let without = serde_json::to_string(&crate::record::project::project(&stripped)).unwrap();
    assert_eq!(
        wire, without,
        "a resume adds no bytes to the projected wire"
    );
    assert!(
        !wire.contains("session resumed") && !wire.contains("did not end cleanly"),
        "no notice text on the wire: {wire}"
    );
}

/// A host over a state database remembering `root`, on the registry the sessions were
/// minted against.
fn host_over(root: &Root) -> Arc<Host> {
    let state = root.path().join("state.db");
    remembered::Projects::at(state.clone()).record(&remembered::Project {
        last_used_at: 1,
        cwd: root.path().to_path_buf(),
        config_key: "test".into(),
        config: None,
    });
    Host::new(
        codex_registry(root.path(), "boot")
            .with_history(crate::config::history::History::at(state)),
        baseline_env(),
    )
}

/// [`host_over`], with the connection the sessions were minted on, `oai`, a ChatGPT
/// login read from `secrets` rather than the Codex CLI's cache.
fn login_host_over(root: &Root, secrets: &Arc<crate::platform::secrets::Secrets>) -> Arc<Host> {
    let state = root.path().join("state.db");
    remembered::Projects::at(state.clone()).record(&remembered::Project {
        last_used_at: 1,
        cwd: root.path().to_path_buf(),
        config_key: "test".into(),
        config: None,
    });
    let config = crate::config::user_config::InferenceConfig::from_toml(
        r#"
[connections.oai]
provider = "openai-codex"
auth = { kind = "oauth" }
"#,
    )
    .unwrap();
    let registry = crate::inference::InferenceRegistry::from_config(
        config,
        Path::new("/host"),
        &crate::config::env_table::EnvSnapshot::new(Default::default()).unwrap(),
        secrets,
    )
    .unwrap()
    .with_history(crate::config::history::History::at(state));
    Host::new(registry, baseline_env())
}

fn sorted(mut ids: Vec<String>) -> Vec<String> {
    ids.sort();
    ids
}

/// Three logs — archived, open, and open with a child — and the host resumes the
/// second and third, child included, and not the first. The child's creator is hosted
/// by the time the child is, so the relation holds.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_restarted_host_resumes_what_was_open_and_not_what_was_archived() {
    let root = Root::new("boot-resume");
    left(&root, "closed", None, true, |_| {}).await;
    // An answered exchange in the log, so the reopened session's projected wire carries
    // conversation content when we assert the notice is absent from it.
    left(&root, "plain", None, false, answered_turn).await;
    left(&root, "parent", None, false, |_| {}).await;
    // Written last, so the scan encounters the child before its creator.
    tokio::time::sleep(Duration::from_millis(20)).await;
    left(&root, "kid", Some("parent"), false, |_| {}).await;
    let host = host_over(&root);

    let started = sorted(host.resume_open_sessions().await);

    assert_eq!(started, ["kid", "parent", "plain"]);
    assert_eq!(sorted(host.ids()), ["kid", "parent", "plain"]);
    assert_eq!(
        host.created_by("kid").as_deref(),
        Some("parent"),
        "the child was adopted after its creator was hosted"
    );
    {
        // The restart reopened the log and logged its `Resumed`; none of that reaches
        // the wire. The handle is scoped so the session drops before the shutdown.
        let plain = host.session("plain").expect("the restarted host hosts it");
        assert_reopen_notice_unprojected(&plain);
    }
    host.swansong().shut_down().await;
}

/// A session that cannot be reopened stays dormant with its reason and the pass goes on;
/// archiving a resumed session and restarting leaves it dormant, and a resume after that
/// makes it open again.
/// Room membership is restored from the log at a resume, not rewritten: a startup restore
/// joins each recorded room without a presence event, a recorded leave of the default room
/// stays left, and an explicit resume announces the join.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_resume_restores_rooms_without_announcing_a_startup() {
    let root = Root::new("boot-resume-rooms");
    let default = crate::record::names::rooms::default_room_name(root.path());
    left(&root, "startup", None, false, |log| {
        log.append(
            1,
            Payload::Telemetry(Telemetry::RoomJoined {
                room: "deck".into(),
            }),
        )
        .unwrap();
    })
    .await;
    left(&root, "left", None, false, |log| {
        log.append(
            1,
            Payload::Telemetry(Telemetry::RoomJoined {
                room: default.clone(),
            }),
        )
        .unwrap();
        log.append(
            1,
            Payload::Telemetry(Telemetry::RoomLeft {
                room: default.clone(),
            }),
        )
        .unwrap();
    })
    .await;
    left(&root, "explicit", None, true, |log| {
        log.append(
            1,
            Payload::Telemetry(Telemetry::RoomJoined {
                room: "deck".into(),
            }),
        )
        .unwrap();
    })
    .await;

    let host = host_over(&root);
    assert_eq!(
        sorted(host.resume_open_sessions().await),
        ["left", "startup"],
        "the archived session waits for an explicit resume"
    );
    assert_eq!(host.session_rooms("startup"), ["deck"]);
    let page = host
        .session_room_history("startup", "deck", None, 50)
        .unwrap();
    assert!(
        page.events.is_empty(),
        "a startup restore announced a join: {page:?}"
    );
    assert!(
        host.session_rooms("left").is_empty(),
        "a recorded leave of the default room was rejoined"
    );

    let server = host_server(&host).await;

    // A resumed session enters the registry before its rooms are restored, so the
    // explicit join is awaited as a room event rather than read back from the map.
    let observer = host.register_room_participant("boot/o", root.path());
    let observer = observer.expect("the observer registers");
    host.participant_join_room(&observer.participant, "deck")
        .expect("the observer joins deck");
    let base = host
        .participant_room_history(&observer.participant, "deck", None, 50)
        .expect("the observer reads deck")
        .next;

    server
        .patch("/sessions/explicit")
        .with_json_body(&serde_json::json!({
            "state": "active", "cwd": root.path(), "env": {"HOME": "/h"},
        }))
        .await
        .assert_status(200);
    let announced = tokio::time::timeout(
        Duration::from_secs(30),
        host.participant_room_history_waiting(
            &observer.participant,
            "deck",
            Some(base),
            50,
            false, // exclude_self; a join is not a post
            Some(Duration::from_secs(10)),
        ),
    )
    .await
    .unwrap_or_else(|_| {
        panic!(
            "the explicit resume did not announce its join; rooms: {:?}",
            host.session_rooms("explicit")
        )
    })
    .expect("the waiting read is served");
    assert!(
        announced.render().contains("joined: session[explicit]"),
        "an explicit resume announces its join: {}",
        announced.render()
    );
    assert!(host.session("explicit").is_some(), "the resume adopted it");
    assert_eq!(host.session_rooms("explicit"), ["deck"]);
    host.swansong().shut_down().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_session_that_fails_to_resume_stays_dormant_and_the_pass_goes_on() {
    let root = Root::new("boot-resume-fail");
    // An answered exchange in "good"'s log, so the explicit resume below has a wire to
    // assert omission against.
    left(&root, "good", None, false, answered_turn).await;
    left(&root, "broken", None, false, |_| {}).await;
    std::fs::remove_file(root.session_dir("broken").join("config.toml")).unwrap();
    let host = host_over(&root);

    assert_eq!(host.resume_open_sessions().await, ["good"]);
    assert_eq!(host.ids(), ["good"]);
    let server = host_server(&host).await;
    let rows = json(
        server
            .get(&format!(
                "/sessions?state=archived&cwd={}",
                root.path().to_string_lossy().replace('/', "%2F")
            ))
            .await
            .body(),
    );
    let broken = rows
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == "broken")
        .expect("the broken session is listed dormant");
    assert!(
        broken["resume_failure"]
            .as_str()
            .is_some_and(|reason| reason.contains("config.toml is missing")),
        "{broken}"
    );

    // Archived on purpose: the next host leaves it be.
    let ended = host.end("good").expect("hosted").await;
    assert!(!ended.discarded);
    host.swansong().shut_down().await;
    let next = host_over(&root);
    assert_eq!(
        next.resume_open_sessions().await,
        Vec::<String>::new(),
        "an archived session is not resumed, and a broken one fails again"
    );
    assert!(next.ids().is_empty());

    // A resume by hand opens it again, and it is open for the host after.
    host_server(&next)
        .await
        .patch("/sessions/good")
        .with_json_body(&serde_json::json!({
            "state": "active", "cwd": root.path(), "env": {"HOME": "/h"},
        }))
        .await
        .assert_status(200);
    for _ in 0..200 {
        if next.session("good").is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    {
        // Archive and explicit resume went through the same boot::resume a restart does:
        // the wire again carries no notice for any of the session's `Resumed` entries.
        let reopened = next.session("good").expect("the manual resume opened it");
        assert_reopen_notice_unprojected(&reopened);
    }
    next.swansong().shut_down().await;
    let after = host_over(&root);
    assert_eq!(after.resume_open_sessions().await, ["good"]);
    after.swansong().shut_down().await;
}

/// A session whose resume at boot failed because its connection needed login stays
/// dormant with that reason, and resumes by itself once a login is stored for the
/// connection (docs/transport.md). The renewal task reads the store once a minute: the
/// clock is paused for that minute only, since preparing a session runs blocking work a
/// paused clock would race.
#[tokio::test]
async fn a_session_that_failed_for_a_login_resumes_once_one_is_stored() {
    use crate::inference::chatgpt::test_support::{Stored, access_token, store};
    let root = Root::new("boot-resume-login");
    left(&root, "waiting", None, false, |_| {}).await;
    let secrets = Arc::new(crate::platform::secrets::Secrets::in_memory());
    let host = login_host_over(&root, &secrets);
    host.keep_logins_renewed();

    assert_eq!(host.resume_open_sessions().await, Vec::<String>::new());
    let failure = host
        .resume_failure(root.path(), "waiting")
        .expect("the failure is recorded");
    assert!(failure.contains("needs login"), "{failure}");

    // The account the catalog was seeded for when the session was minted.
    let token = access_token("acct-waiting", "plus");
    tokio::time::pause();
    store(
        &secrets,
        "oai",
        Stored {
            access_token: &token,
            refresh_token: "rt",
            account: "acct-waiting",
            expires_in: Duration::from_secs(60 * 60 * 24),
        },
    );
    tokio::time::advance(Duration::from_secs(61)).await;
    tokio::time::resume();
    host.wait_until("the session resumes", || host.session("waiting").is_some())
        .await;
    assert!(host.resume_failure(root.path(), "waiting").is_none());
    host.swansong().shut_down().await;
}

/// An island reopens nothing: an interrupted session under a remembered root stays
/// dormant, its log untouched and its row still `interrupted`, and a host that is not
/// an island, started after, resumes it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_island_leaves_an_interrupted_session_dormant_and_another_host_resumes_it() {
    let root = Root::new("boot-resume-island");
    left(&root, "open", None, false, |_| {}).await;
    let log = root
        .session_dir("open")
        .join(crate::record::session_dir::LOG_NAME);
    let before = std::fs::read(&log).unwrap();
    let island = host_over(&root);
    let (reader, owner) = io::pipe().unwrap();
    let watch =
        crate::host::island::OwnerWatch::spawn(reader, || panic!("the host already existed"));
    watch.adopt(&island);

    assert_eq!(island.resume_open_sessions().await, Vec::<String>::new());
    assert!(island.ids().is_empty());
    assert_eq!(std::fs::read(&log).unwrap(), before, "the log is untouched");
    let rows = json(
        host_server(&island)
            .await
            .get(&format!(
                "/sessions?state=archived&cwd={}",
                root.path().to_string_lossy().replace('/', "%2F")
            ))
            .await
            .body(),
    );
    let row = rows
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == "open")
        .expect("the session is listed dormant");
    assert_eq!(row["interrupted"], true, "{row}");
    drop(owner);
    tokio::time::timeout(Duration::from_secs(10), island.swansong().shutting_down())
        .await
        .expect("the island shut down when its owner went");

    let host = host_over(&root);
    assert_eq!(host.resume_open_sessions().await, ["open"]);
    assert_eq!(host.ids(), ["open"]);
    host.swansong().shut_down().await;
}

/// A session that never had a turn, left by a host that stopped, is not removed at
/// start: a host that is not an island reopens it as interrupted, and archiving it
/// discards the directory and releases its id (docs/resumption.md).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_empty_session_a_host_left_is_reopened_and_discarded_at_archive() {
    let root = Root::new("boot-resume-empty");
    let boot = boot::prepare(request(root.path(), "stub", None), &locks::Locks::default())
        .await
        .expect("the session mints");
    drop_boot(boot);
    let dir = root.session_dir("stub");
    // The scaffold's `first-turn` kickoff would give the reopened session a turn of
    // its own; the operator deleting that line is the session this test is about.
    let config = dir.join("config.toml");
    let text = std::fs::read_to_string(&config).unwrap();
    let waiting: Vec<&str> = text
        .lines()
        .filter(|line| !line.starts_with("first-turn"))
        .collect();
    assert_ne!(
        waiting.len(),
        text.lines().count(),
        "the scaffold has a kickoff"
    );
    std::fs::write(&config, waiting.join("\n")).unwrap();
    // Older than any host that starts now; nothing may remove it on that account.
    tokio::time::sleep(Duration::from_millis(50)).await;
    let host = host_over(&root);

    assert_eq!(host.resume_open_sessions().await, ["stub"]);
    assert!(dir.join(crate::record::session_dir::LOG_NAME).is_file());
    let register = session_ids::SessionIds::at(root.path().join("state.db"));
    assert!(
        register.holder("stub").is_some(),
        "the backfill registered it"
    );

    let ended = host.end("stub").expect("hosted").await;
    assert!(ended.discarded);
    assert!(!dir.exists());
    assert_eq!(register.holder("stub"), None, "the id can be minted again");
    host.swansong().shut_down().await;
}

/// A resume starts nothing: a restored notification no triage showed leaves the log as
/// the resume wrote it.
#[tokio::test(start_paused = true)]
async fn a_resume_over_an_unshown_notification_appends_nothing() {
    let root = Root::new("boot-resume-quiet");
    left(&root, "quiet", None, false, |log| {
        log.append(
            1,
            Payload::Ambient(Notification::new("ci", "build failed", None)),
        )
        .unwrap();
    })
    .await;
    let host = host_over(&root);
    assert_eq!(host.resume_open_sessions().await, ["quiet"]);
    let session = host.session("quiet").unwrap();
    let before = session.snapshot().len();

    tokio::time::sleep(Duration::from_millis(600)).await;

    assert_eq!(
        session.snapshot().len(),
        before,
        "nothing ran after the resume"
    );
    assert!(
        session.has_pending_notifications(),
        "the notification is still unshown"
    );
    host.swansong().shut_down().await;
}
