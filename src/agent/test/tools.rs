//! Tests for the advertised tool surface and the loop-owned tools.
use super::*;

use crate::record::names::tools::{
    ASK, BASH, CHECK_INBOX, CONSOLIDATE, KILL_PROCESS, LIST_PROCESSES, READ_PROCESS, RETAIN,
    TRIAGE, WAIT, WATCH_PROCESS, is_triage_tool,
};

/// `tool_catalog` covers every name `tool_definitions` advertises — the gap
/// review found: a catalog built from `Toolbox::tool_catalog` alone answered
/// only the mounted providers, so `GET /v1/tools/check_inbox` 404'd for a
/// tool the session's own `tools[]` carried.
#[test]
fn tool_catalog_covers_every_advertised_name() {
    let toolbox = Toolbox::bash_only();
    let advertised: std::collections::HashSet<String> = tool_definitions(&toolbox)
        .iter()
        .filter_map(|d| d.get("name")?.as_str().map(str::to_string))
        .collect();
    let catalog = tool_catalog(&toolbox);
    let cataloged: std::collections::HashSet<String> = catalog.keys().cloned().collect();
    assert_eq!(
        advertised, cataloged,
        "every wire name in tools[] has a catalog entry, and vice versa"
    );
}
/// The triage tools lead every advertised array, `retain` then `triage`, ahead of the
/// mounted toolbox and the loop-owned tail (docs/tools.md): a model reading a long
/// `tools[]` has answered a triage believing `retain` was not among its tools. The whole
/// sequence is pinned, so a dropped or duplicated toolbox tool fails here too.
#[test]
fn the_triage_tools_are_the_first_two_advertised() {
    let toolbox = Toolbox::bash_only();
    let names: Vec<String> = tool_definitions(&toolbox)
        .iter()
        .filter_map(|d| d.get("name")?.as_str().map(str::to_string))
        .collect();
    assert_eq!(
        names.iter().map(String::as_str).collect::<Vec<_>>(),
        vec![
            RETAIN,
            TRIAGE,
            BASH,
            CONSOLIDATE,
            LIST_PROCESSES,
            READ_PROCESS,
            KILL_PROCESS,
            WATCH_PROCESS,
            CHECK_INBOX,
            WAIT,
            ASK,
        ],
        "triage tools first, then the mounted toolbox in mount order, then the loop-owned tail"
    );
}

/// A `Toolbox`-mounted tool's served schema carries the `intent` `with_intent`
/// injected on the real wire; a loop-owned tool's does not — `tool_definitions`
/// pushes `consolidate`/the process monitor family/the triage tools onto the array
/// *after* `with_intent` already ran over the toolbox half, so the model never
/// saw `intent` declared on any of them.
#[test]
fn only_the_toolbox_half_of_the_catalog_carries_injected_intent() {
    let toolbox = Toolbox::bash_only();
    let catalog = tool_catalog(&toolbox);

    let bash = &catalog[BASH];
    assert!(
        bash.input_schema["properties"]["intent"].is_object(),
        "a toolbox-mounted tool's served schema matches the wire, intent included"
    );

    for name in [
        CONSOLIDATE,
        CHECK_INBOX,
        crate::curation::triage::retain_tool()["name"]
            .as_str()
            .unwrap(),
        crate::curation::triage::triage_tool()["name"]
            .as_str()
            .unwrap(),
    ] {
        let entry = &catalog[name];
        assert!(
            entry.server.is_none(),
            "{name} is the harness's own, not a mounted server's"
        );
        assert!(
            entry
                .input_schema
                .get("properties")
                .is_none_or(|p| p.get("intent").is_none()),
            "{name} was never sent an injected intent on the wire: {entry:?}"
        );
    }
}

#[tokio::test]
async fn wait_refuses_when_no_known_source_can_wake_it() {
    let (shared, _rx) = Session::in_memory();
    let result = process_monitor_tool_result(&shared, &call(WAIT))
        .await
        .expect("wait is a process monitor tool");

    assert!(result.is_error, "a wait with no wake source must refuse");
    assert!(result.content.contains("nothing can wake"), "{result:?}");
    assert!(
        result.content.contains("pending notification"),
        "{result:?}"
    );
    assert!(
        result.content.contains("running background process"),
        "{result:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn wait_wakes_for_a_notification_and_returns_its_body() {
    let (shared, _rx) = Session::in_memory();
    let handle = shared
        .spawn_background("sleep 1".into(), None)
        .expect("background process makes wait safe");
    let sender = Arc::clone(&shared);
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        sender.notify(Notification::new("ci", "build completed", None));
    });

    let result = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        process_monitor_tool_result(&shared, &call(WAIT)),
    )
    .await
    .expect("wait wakes when notify enqueues")
    .expect("wait is a process monitor tool");
    assert!(!result.is_error, "notification wakes wait: {result:?}");
    assert!(
        result.content.contains("ci · build completed"),
        "{result:?}"
    );
    assert!(shared.kill_bg(&handle), "clean up the test process");
}

/// A turn queued while the agent waits ends the wait (docs/process-monitor.md): the
/// juncture after the result delivers it, so a wait can no longer sleep through it.
#[tokio::test(start_paused = true)]
async fn wait_wakes_when_a_turn_is_queued() {
    let (shared, _rx) = Session::in_memory();
    let handle = shared
        .spawn_background("sleep 5".into(), None)
        .expect("background process makes wait safe");
    let sender = Arc::clone(&shared);
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        sender
            .submit_named_turn(SubmittedTurn::new("are you there?", "sub-1"), None, None)
            .expect("no question pending");
    });

    let result = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        process_monitor_tool_result(&shared, &call(WAIT)),
    )
    .await
    .expect("a queued turn wakes wait")
    .expect("wait is a process monitor tool");
    assert!(!result.is_error, "{result:?}");
    assert_eq!(result.content, TURN_ARRIVED);
    assert!(shared.kill_bg(&handle), "clean up the test process");
}

/// `read_process`'s `max_bytes`: a mistyped value is an error result that says so —
/// not a silently ignored key — and a valid one reads through
/// (docs/process-monitor.md).
#[tokio::test(start_paused = true)]
async fn read_process_validates_max_bytes_instead_of_ignoring_it() {
    let (shared, _rx) = Session::in_memory();
    let handle = shared
        .spawn_background("sleep 5".into(), None)
        .expect("spawn");
    let read_with = |max: Value| {
        ToolCall::new(
            READ_PROCESS,
            "toolu_r",
            serde_json::json!({ "handle": handle.as_str(), "max_bytes": max }),
        )
    };
    // 1–3 are rejected too, not clamped: the smallest byte limit a read honors
    // without exceeding it is one UTF-8 character.
    for bad in [
        serde_json::json!(0),
        serde_json::json!(1),
        serde_json::json!(3),
        serde_json::json!(-1),
        serde_json::json!("big"),
    ] {
        let result = process_monitor_tool_result(&shared, &read_with(bad.clone()))
            .await
            .expect("read_process is a process monitor tool");
        assert!(result.is_error, "{bad}: {result:?}");
        assert!(
            result.content.contains("max_bytes"),
            "the error names the field: {result:?}"
        );
    }
    let good = process_monitor_tool_result(&shared, &read_with(serde_json::json!(100)))
        .await
        .expect("read_process is a process monitor tool");
    assert!(!good.is_error, "{good:?}");
    assert!(
        good.content.contains(handle.as_str()),
        "the read answers for the process: {good:?}"
    );
    assert!(shared.kill_bg(&handle), "clean up the test process");
}

/// A turn that arrived while the step was generating returns the wait at once — ahead
/// of the refusal, which here would otherwise answer (no other wake source).
#[tokio::test]
async fn wait_returns_at_once_for_a_turn_already_queued() {
    let (shared, _rx) = Session::in_memory();
    shared.submit_turn(SubmittedTurn::new("are you there?", "sub-1"));
    let result = process_monitor_tool_result(&shared, &call(WAIT))
        .await
        .expect("wait is a process monitor tool");
    assert!(!result.is_error, "{result:?}");
    assert_eq!(result.content, TURN_ARRIVED);
}

/// An agent's turn held back behind the operator's hold is not delivered at the
/// juncture, so it does not end a wait; the release that sends it does.
#[tokio::test(start_paused = true)]
async fn a_held_back_turn_wakes_wait_only_when_released() {
    let (shared, _rx) = Session::in_memory();
    let handle = shared
        .spawn_background("sleep 5".into(), None)
        .expect("background process makes wait safe");
    shared.set_pace(None, Some(true));
    shared.submit_turn(
        SubmittedTurn::new("from a peer", "sub-1").sourced(Some("session[peer]".into())),
    );

    let waiter = Arc::clone(&shared);
    let wait = tokio::spawn(async move { process_monitor_tool_result(&waiter, &call(WAIT)).await });
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert!(
        !wait.is_finished(),
        "a held-back turn leaves the wait asleep"
    );

    shared.set_pace(None, Some(false));
    let result = tokio::time::timeout(std::time::Duration::from_secs(2), wait)
        .await
        .expect("the release wakes wait")
        .unwrap()
        .expect("wait is a process monitor tool");
    assert!(!result.is_error, "{result:?}");
    assert_eq!(result.content, TURN_ARRIVED);
    assert!(shared.kill_bg(&handle), "clean up the test process");
}

#[test]
pub(super) fn cap_passes_through_results_under_the_limit() {
    let (shared, _rx) = Session::in_memory();
    let r = RawResult::text("a".repeat(MAX_TOOL_RESULT_BYTES));
    let capped = cap_tool_result(&shared, &call("search"), r);
    assert!(!capped.is_error);
    assert_eq!(capped.content.len(), MAX_TOOL_RESULT_BYTES);
}

#[test]
pub(super) fn cap_turns_oversized_results_into_a_hard_error_with_a_head() {
    let (shared, _rx) = Session::in_memory();
    let huge = "x".repeat(MAX_TOOL_RESULT_BYTES + 1);
    let capped = cap_tool_result(&shared, &call("search"), RawResult::text(huge));
    assert!(capped.is_error, "over-cap result must be a hard error");
    // The result carries the explanation + head, not the megabytes.
    assert!(
        capped.content.len() < 4096,
        "the error is small, not the raw payload"
    );
    assert!(
        capped.content.contains("search"),
        "names the offending tool"
    );
    assert!(
        capped.content.contains("over the"),
        "states it crossed the limit"
    );
}

/// The head is cut on a char boundary, never mid-codepoint (it would panic / produce
/// invalid UTF-8 otherwise).
#[test]
pub(super) fn cap_head_is_char_boundary_safe() {
    // 4-byte chars straddling the 1KB head boundary.
    let (shared, _rx) = Session::in_memory();
    let huge = "🦀".repeat(MAX_TOOL_RESULT_BYTES); // 4 bytes each → well over the cap
    let capped = cap_tool_result(&shared, &call("read"), RawResult::text(huge));
    assert!(capped.is_error);
    // Round-trips as valid UTF-8 (the test would not even construct otherwise, but
    // assert the head contains whole crabs).
    assert!(capped.content.contains('🦀'));
}

/// A noisy foreground bash run above the retention trigger: what `capture`
/// appends is the preview, the whole output is saved beside the log, and the
/// file is named by the seq the entry landed at (docs/triage.md).
#[tokio::test]
async fn a_noisy_bash_run_is_captured_as_a_retained_preview() {
    use crate::record::log::SaveOutcome;
    use crate::session::retention::Store;

    let dir = std::env::temp_dir().join(format!("eff-ret-bash-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let (shared, _rx) = Session::in_memory();
    shared.set_retention_store(Store::new(dir.clone(), ".efference/s/results"));

    // A real foreground run — 200 lines, well past the trigger.
    let toolbox = Toolbox::bash_only();
    let call = bash_call(
        r#"for i in $(seq 1 200); do echo "noisy line $i xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx"; done"#,
    );
    let outcome = toolbox
        .run(
            &call,
            std::future::pending::<crate::tools::Interrupt>(),
            crate::platform::children::unowned_spawn,
            |_| {},
            |_| {},
        )
        .await;
    let bash::Outcome::Done(result) = outcome else {
        panic!("the noisy run completed in the foreground");
    };

    let (seq, raw) = capture(&shared, 1, &call, result, None).expect("the capture lands");

    let retained = raw.retained.as_ref().expect("the entry records retention");
    let SaveOutcome::Saved { path } = &retained.save else {
        panic!("the save succeeded: {:?}", retained.save)
    };
    assert_eq!(path, &format!(".efference/s/results/{seq}.txt"));
    assert!(raw.content.contains("noisy line 1"), "the head is kept");
    assert!(raw.content.contains("noisy line 200"), "the tail is kept");
    assert!(raw.content.contains("omitted]"), "the middle is counted");
    assert!(
        raw.content.lines().count() <= 21,
        "the preview holds two ends and a marker: {}",
        raw.content
    );
    let saved = std::fs::read_to_string(dir.join(format!("{seq}.txt"))).unwrap();
    assert!(saved.contains("noisy line 1"), "the head is on disk");
    assert!(saved.contains("noisy line 100"), "the middle is on disk");
    assert!(saved.contains("noisy line 200"), "the end is on disk");
    std::fs::remove_dir_all(&dir).unwrap();
}

/// The callable set is read off the turn's own `tools[]`, minus the triage tools — which
/// stand in every array for cache-lineage reasons but are never asked for on an agent
/// turn (docs/triage.md). Reading the same array is what keeps the check from
/// rejecting a tool the model was just shown.
#[test]
pub(super) fn callable_names_are_the_advertised_ones_minus_the_triage_tools() {
    let toolbox = Toolbox::bash_only();
    let callable = callable_names(&toolbox);
    for advertised in [BASH, CONSOLIDATE] {
        assert!(
            callable.iter().any(|n| n == advertised),
            "{advertised} is advertised, so a call may name it: {callable:?}"
        );
    }
    for triage in tool_definitions(&toolbox)
        .iter()
        .filter_map(|d| d.get("name")?.as_str())
        .filter(|n| is_triage_tool(n))
    {
        assert!(
            !callable.iter().any(|n| n == triage),
            "{triage} is advertised but never asked for on an agent turn"
        );
    }
}
