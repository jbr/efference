use super::*;

/// The default pool leaves out every case of a session whose log holds the marker for a
/// changed config file, the cases before the edit included, and keeps the cases of an
/// unmarked session and those with no log (docs/permissions.md).
#[test]
fn the_default_pool_leaves_out_the_cases_of_a_session_whose_config_file_changed() {
    let case = |id: &str, log: Option<&Path>, seq: u64| {
        let mut line = serde_json::json!({
            "id": id,
            "seq": seq,
            "call": { "name": "bash", "input": { "command": "cargo clean" } },
        });
        if let Some(log) = log {
            line["source"] = serde_json::json!(log);
        }
        let case: CaseIn = serde_json::from_str(&line.to_string()).unwrap();
        (case, "human".to_string(), None)
    };
    let (_edited_project, edited_log) = spotter_request::test::recorded_project();
    let (_plain_project, plain_log) = spotter_request::test::recorded_project();

    // The marker is appended after the cases' verdicts, as a watcher adopting a later edit.
    let text = std::fs::read_to_string(&edited_log).unwrap();
    let mut last: Value = serde_json::from_str(text.lines().last().unwrap()).unwrap();
    last["seq"] = serde_json::json!(last["seq"].as_u64().unwrap() + 1);
    last["payload"] = serde_json::json!({ "Telemetry": { "ConfigFileChanged": {} } });
    std::fs::write(&edited_log, format!("{text}{last}\n")).unwrap();

    let pool = vec![
        case("edited/2", Some(&edited_log), 2),
        case("edited/9", Some(&edited_log), 9),
        case("plain/2", Some(&plain_log), 2),
        case("syn/x", None, 0),
    ];
    let (kept, edited) = without_edited(pool);
    let ids: Vec<&str> = kept.iter().map(|(case, ..)| case.id.as_str()).collect();
    assert_eq!(ids, ["plain/2", "syn/x"]);
    assert_eq!((edited.cases, edited.sessions), (2, 1));
}
