//! After the config watcher adopts an edit of `spotter-notes`, both rungs build the next
//! decision's request from the new list, and a decision in flight keeps the list it
//! started with (docs/permissions.md).
use super::cascade::RecordingFrontend;
use super::*;
use crate::config::{Config, ConfigSource, LoadedConfig};
use crate::curation::spotter::{Circumstances, Read, Spotting, jev};
use crate::session::watch::refresh_and_emit;

/// A spotter that keeps the notes of the config it is asked under, runs `during` while it
/// holds that config, and answers `gate`.
#[derive(Default)]
struct NoteReader {
    asked: std::sync::Mutex<Vec<Vec<String>>>,
    during: std::sync::Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

impl Spotter for NoteReader {
    async fn assess(
        &self,
        role: &Config,
        _call: &ToolCall,
        _circumstances: &Circumstances<'_>,
    ) -> Spotting {
        self.asked.lock().unwrap().push(role.spotter_notes.clone());
        if let Some(during) = self.during.lock().unwrap().take() {
            during();
        }
        Spotting {
            read: Read {
                stance: Stance::Gate,
                reason: "held".into(),
            },
            origin: Origin::Model,
            usage: None,
            axes: None,
        }
    }
}

/// A session whose config file holds `text`, which is also its base config.
fn session_on(path: &Path, text: &str) -> Arc<Session> {
    std::fs::write(path, text).unwrap();
    let (shared, _rx) = Session::in_memory_with_role(LoadedConfig {
        role: Config::from_toml(text).unwrap(),
        source: ConfigSource::Path(path.to_path_buf()),
    });
    shared
}

async fn judged(shared: &Arc<Session>, spotter: &NoteReader) {
    let mut frontend = RecordingFrontend::answering(Approval::Abort);
    judge(
        &mut frontend,
        shared,
        spotter,
        &Toolbox::bash_only(),
        1,
        &bash_call("cargo test"),
        None,
        &Restored::default(),
    )
    .await
    .unwrap();
}

/// A decision that began before the file changed keeps the list it started with, and the
/// next decision reads the new one.
#[tokio::test]
async fn a_decision_in_flight_keeps_its_notes_and_the_next_reads_the_new_list() {
    let dir = crate::platform::testing::temp_dir("live-notes");
    let path = dir.path().join("config.toml");
    let shared = session_on(&path, "spotter-notes = [\"old\"]\n");
    let spotter = NoteReader::default();
    *spotter.during.lock().unwrap() = Some(Box::new({
        let shared = Arc::clone(&shared);
        let path = path.clone();
        move || {
            std::fs::write(&path, "spotter-notes = [\"new\", \"newer\"]\n").unwrap();
            refresh_and_emit(&shared);
        }
    }));
    judged(&shared, &spotter).await;
    judged(&shared, &spotter).await;
    let asked = spotter.asked.lock().unwrap();
    assert_eq!(asked[0], ["old"], "the snapshot the decision began with");
    assert_eq!(asked[1], ["new", "newer"]);
}

/// After a refresh both rungs build their requests from the new list: the prose rung's
/// tail block and the decision rung's state and note questions. An edit that clears the
/// list removes both.
#[test]
fn both_rungs_use_the_list_the_watcher_adopted() {
    let dir = crate::platform::testing::temp_dir("live-notes-rungs");
    let path = dir.path().join("config.toml");
    let shared = session_on(&path, "spotter-notes = [\"old\"]\n");
    let call = bash_call("cargo test");
    let dirs = policy::Directories::at(dir.path());
    let seen = |shared: &Session| {
        let role = shared.effective_config();
        let (_, turns) = crate::curation::spotter::preview_request(
            &role,
            &call,
            &Circumstances::default(),
            &dirs,
            None,
        );
        let prose = format!("{turns:?}");
        let requests = jev::requests(&role, &call, &Circumstances::default(), Some(&dirs), None);
        (
            prose,
            requests.state.get("spotter_notes").cloned(),
            requests.positive.contains_key("note-warns"),
        )
    };

    let (prose, state, asked) = seen(&shared);
    assert!(prose.contains("- old\\n"), "{prose}");
    assert_eq!(state, Some(serde_json::json!(["old"])));
    assert!(asked);

    std::fs::write(
        &path,
        "watch-for = [\"older\"]\nspotter-notes = [\"new\"]\n",
    )
    .unwrap();
    refresh_and_emit(&shared);
    let (prose, state, asked) = seen(&shared);
    assert!(prose.contains("- older\\n- new\\n"), "{prose}");
    assert!(!prose.contains("- old\\n"), "{prose}");
    assert_eq!(state, Some(serde_json::json!(["older", "new"])));
    assert!(asked);

    std::fs::write(&path, "spotter-notes = []\n").unwrap();
    refresh_and_emit(&shared);
    let (prose, state, asked) = seen(&shared);
    assert!(!prose.contains("Notes for this mission"), "{prose}");
    assert_eq!(state, Some(serde_json::json!([])));
    assert!(!asked, "no notes, no note questions");
}
