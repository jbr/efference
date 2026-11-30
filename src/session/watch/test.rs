//! The config watcher's handling of `spotter-notes` and the marker for a changed config
//! file (docs/permissions.md, docs/log-and-projection.md). Each test drives
//! `refresh_and_emit`, the synchronous core the notify thread calls, so no filesystem-event
//! timing is involved.

use super::*;
use crate::config::{Config, ConfigSource, LoadedConfig};
use crate::record::log::Telemetry;
use std::path::Path;

fn session_on(path: &Path, text: &str) -> Arc<Session> {
    std::fs::write(path, text).unwrap();
    session_with_log(path, text, Log::in_memory())
}

fn session_with_log(path: &Path, text: &str, log: Log) -> Arc<Session> {
    let (shared, _rx) = Session::with_role(
        std::env::current_dir().unwrap(),
        log,
        LoadedConfig {
            role: Config::from_toml(text).unwrap(),
            source: ConfigSource::Path(path.to_path_buf()),
        },
    );
    shared
}

fn notes(shared: &Session) -> Vec<String> {
    shared.effective_config().spotter_notes.clone()
}

fn markers(shared: &Session) -> usize {
    shared
        .log_for_test()
        .lock()
        .unwrap()
        .entries()
        .iter()
        .filter(|entry| {
            matches!(
                entry.payload,
                Payload::Telemetry(Telemetry::ConfigFileChanged { .. })
            )
        })
        .count()
}

fn edit(shared: &Session, path: &Path, text: &str) {
    std::fs::write(path, text).unwrap();
    refresh_and_emit(shared);
}

/// A valid refresh replaces the effective list as a whole: an addition, a replacement and
/// a removal each take effect, and so does clearing it, which the additive diff cannot
/// express.
#[test]
fn a_valid_refresh_replaces_the_list_including_removal_and_clear() {
    let dir = crate::platform::testing::temp_dir("watch-notes");
    let path = dir.path().join("config.toml");
    let shared = session_on(&path, "scope = \"s\"\n");
    assert!(notes(&shared).is_empty());

    edit(
        &shared,
        &path,
        "scope = \"s\"\nspotter-notes = [\"a\", \"b\"]\n",
    );
    assert_eq!(notes(&shared), ["a", "b"], "added");
    edit(
        &shared,
        &path,
        "scope = \"s\"\nspotter-notes = [\"c\", \"b\"]\n",
    );
    assert_eq!(notes(&shared), ["c", "b"], "replaced");
    edit(&shared, &path, "scope = \"s\"\nspotter-notes = [\"b\"]\n");
    assert_eq!(notes(&shared), ["b"], "one removed");
    edit(&shared, &path, "scope = \"s\"\nspotter-notes = []\n");
    assert!(notes(&shared).is_empty(), "cleared");
    edit(&shared, &path, "scope = \"s\"\nspotter-notes = [\"d\"]\n");
    edit(&shared, &path, "scope = \"s\"\n");
    assert!(notes(&shared).is_empty(), "the key deleted");
}

/// The older `watch-for` key still counts, ahead of `spotter-notes`, as the parse merges
/// them.
#[test]
fn watch_for_is_read_with_spotter_notes() {
    let dir = crate::platform::testing::temp_dir("watch-notes-compat");
    let path = dir.path().join("config.toml");
    let shared = session_on(&path, "");
    edit(&shared, &path, "watch-for = [\"old key\"]\n");
    assert_eq!(notes(&shared), ["old key"]);
    edit(
        &shared,
        &path,
        "watch-for = [\"old key\"]\nspotter-notes = [\"new key\"]\n",
    );
    assert_eq!(notes(&shared), ["old key", "new key"]);
    edit(&shared, &path, "spotter-notes = [\"new key\"]\n");
    assert_eq!(notes(&shared), ["new key"]);
}

/// An edit that does not parse leaves the last good list in force, restores the file, and
/// writes no marker.
#[test]
fn an_invalid_edit_keeps_the_last_good_list() {
    let dir = crate::platform::testing::temp_dir("watch-notes-invalid");
    let path = dir.path().join("config.toml");
    let good = "spotter-notes = [\"keep\"]\n";
    let shared = session_on(&path, good);
    edit(&shared, &path, "spotter-notes = \"not a list\"\n");
    assert_eq!(notes(&shared), ["keep"]);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), good);
    assert_eq!(markers(&shared), 0);
}

/// An edit made while the host was down is the file a resumed session starts from: the
/// log's earlier config edits fold over it, no earlier notes list comes back, and nothing
/// marks the session.
#[test]
fn a_resume_reads_the_notes_from_the_file_as_it_is() {
    let dir = crate::platform::testing::temp_dir("watch-notes-resume");
    let path = dir.path().join("config.toml");
    let first = session_on(&path, "spotter-notes = [\"first\"]\n");
    edit(
        &first,
        &path,
        "spotter-notes = [\"second\"]\nscope = \"narrow\"\n",
    );
    assert_eq!(markers(&first), 1);
    let log = std::mem::replace(&mut *first.log_for_test().lock().unwrap(), Log::in_memory());

    // The file changes with no host running, then the session resumes from its log.
    let offline = "spotter-notes = [\"third\"]\nscope = \"narrow\"\n";
    std::fs::write(&path, offline).unwrap();
    let resumed = session_with_log(&path, offline, log);
    assert_eq!(notes(&resumed), ["third"]);
    assert_eq!(resumed.effective_config().scope.as_deref(), Some("narrow"));
    assert_eq!(
        markers(&resumed),
        1,
        "the earlier marker; none for the offline edit"
    );
    refresh_and_emit(&resumed);
    assert_eq!(
        markers(&resumed),
        1,
        "the file the resume read is not a change"
    );
}

/// A marker follows each refresh that adopts a different policy, and only those: not a
/// repeated notification, a comment-only save, an invalid save and its revert, nor the
/// write-back of a grant the harness made itself.
#[test]
fn the_marker_follows_adopted_changes_only() {
    let dir = crate::platform::testing::temp_dir("watch-marker");
    let path = dir.path().join("config.toml");
    let shared = session_on(&path, "# mine\nscope = \"s\"\n");

    refresh_and_emit(&shared);
    refresh_and_emit(&shared);
    assert_eq!(markers(&shared), 0, "repeated notifications");

    edit(&shared, &path, "# renamed comment\nscope = \"s\"\n\n");
    assert_eq!(markers(&shared), 0, "a comment or whitespace save");

    edit(&shared, &path, "scope = [\"nope\"\n");
    assert_eq!(
        markers(&shared),
        0,
        "an invalid save and the revert's write"
    );
    refresh_and_emit(&shared);
    assert_eq!(markers(&shared), 0, "the revert's own echo");

    edit(&shared, &path, "scope = \"s\"\nspotter-notes = [\"n\"]\n");
    assert_eq!(markers(&shared), 1, "a notes edit");
    refresh_and_emit(&shared);
    assert_eq!(markers(&shared), 1, "its duplicate notification");
    edit(
        &shared,
        &path,
        "scope = \"s\"\nspotter-notes = [\"  n \", \"\", \" \"]\n",
    );
    assert_eq!(
        markers(&shared),
        1,
        "a note's own whitespace and blank notes change nothing shown"
    );

    shared
        .apply_config_change(&crate::record::log::ConfigChange::Command {
            command: "cargo".into(),
        })
        .unwrap();
    refresh_and_emit(&shared);
    assert_eq!(markers(&shared), 1, "the harness's write-back echo");

    edit(
        &shared,
        &path,
        "scope = \"t\"\nspotter-notes = [\"n\"]\n[commands]\ncargo = true\n",
    );
    assert_eq!(markers(&shared), 2, "a scope edit");
}

/// The list and the marker stay out of what the acting session sees: no notification, and
/// the wire projection is what it was.
#[test]
fn a_notes_edit_reaches_neither_the_notifications_nor_the_wire() {
    let dir = crate::platform::testing::temp_dir("watch-notes-actor");
    let path = dir.path().join("config.toml");
    let shared = session_on(&path, "");
    shared.append(0, Payload::user("hello")).unwrap();
    let before = shared.project_turns();
    edit(&shared, &path, "spotter-notes = [\"quiet\"]\n");
    assert_eq!(markers(&shared), 1);
    assert_eq!(shared.project_turns(), before);
    assert!(!shared.has_pending_notifications());
}

/// Arm a reader of the effective config at every committed append from here on, each read
/// pushed onto `seen`.
fn read_at_each_append(shared: &Session, seen: Arc<Mutex<Vec<Arc<Config>>>>) {
    *shared.between_append_and_fold.lock().unwrap() = Some(Box::new(move |shared: &Session| {
        seen.lock().unwrap().push(shared.effective_config());
        read_at_each_append(shared, seen);
    }));
}

/// A refresh puts its deltas and its notes in force as one replacement of the effective
/// config, so a decision reading it while the pass is appending is given the policy from
/// before the pass or after it. Here the old file denies `a` and grants `b`, the new one the
/// reverse: under a config read between the pass's two appends with `a` granted and `b` not
/// yet denied, a read of both would clear, which neither file allows (docs/permissions.md).
#[test]
fn a_reader_during_a_refresh_sees_the_old_policy_or_the_new() {
    let dir = crate::platform::testing::temp_dir("watch-atomic");
    let path = dir.path().join("config.toml");
    let shared = session_on(
        &path,
        "spotter-notes = [\"old\"]\n[paths]\na = false\nb = true\n",
    );
    let before = shared.effective_config();
    let seen = Arc::new(Mutex::new(Vec::new()));
    read_at_each_append(&shared, Arc::clone(&seen));
    edit(
        &shared,
        &path,
        "spotter-notes = [\"new\"]\n[paths]\na = true\nb = false\n",
    );
    shared.between_append_and_fold.lock().unwrap().take();
    let after = shared.effective_config();

    let policy = |config: &Config| {
        (
            config.paths.get("a").copied(),
            config.paths.get("b").copied(),
            config.spotter_notes.clone(),
        )
    };
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 2, "each delta is still its own entry");
    for (at, read) in seen.iter().enumerate() {
        assert_eq!(
            policy(read),
            policy(&before),
            "the read at append {at} sees the old policy"
        );
    }
    assert_eq!(
        policy(&after),
        (
            Some(crate::config::Perms {
                read: true,
                write: true
            }),
            Some(crate::config::Perms::default()),
            vec!["new".to_string()],
        )
    );
}
