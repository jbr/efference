use super::*;

/// `source` is optional on the entry (docs/control-api.md): an unsourced entry
/// serializes without it and parses back to `None`, which is what lets a log
/// that predates the field load unchanged.
#[test]
fn log_entry_source_is_optional_and_round_trips() {
    let unsourced = LogEntry::new(0, Payload::user("hi")).with_at(Timestamp::now());
    let json = serde_json::to_string(&unsourced).unwrap();
    assert!(!json.contains("source"), "{json}");
    let back: LogEntry = serde_json::from_str(&json).unwrap();
    assert_eq!(back.source, None);

    let sourced = unsourced.with_source(Some("web".into()));
    let json = serde_json::to_string(&sourced).unwrap();
    assert!(json.contains(r#""source":"web""#), "{json}");
    let back: LogEntry = serde_json::from_str(&json).unwrap();
    assert_eq!(back.source.as_deref(), Some("web"));
}

#[test]
fn a_worktree_entry_round_trips() {
    let kinds = [
        WorktreeEventKind::Added(Checkout {
            base: "abc123".into(),
            exit_code: Some(1),
            output: "hook failed\n".into(),
        }),
        WorktreeEventKind::Restored(Checkout {
            base: "abc123".into(),
            exit_code: Some(0),
            output: String::new(),
        }),
        WorktreeEventKind::Removed {
            branch_deleted: true,
        },
        WorktreeEventKind::Kept {
            reason: "uncommitted changes: ?? a.txt".into(),
        },
        WorktreeEventKind::RemoveFailed {
            error: "git failed".into(),
        },
    ];
    for kind in kinds {
        let entry = LogEntry::new(
            1,
            Payload::Worktree(WorktreeEvent {
                path: "/p/.efference/worktrees/quiet-fox".into(),
                branch: "efference/quiet-fox".into(),
                kind,
            }),
        )
        .with_at(Timestamp::now());
        let json = serde_json::to_string(&entry).unwrap();
        let back: LogEntry = serde_json::from_str(&json).unwrap();
        assert!(
            matches!(
                (&back.payload, &entry.payload),
                (Payload::Worktree(a), Payload::Worktree(b)) if a == b
            ),
            "{json}"
        );
    }
}

#[test]
fn recorded_inference_comes_from_the_latest_boot_preamble() {
    let entry = |seq, inference: Option<LoggedInference>| {
        LogEntry::new(
            seq,
            Payload::preamble("", "sys", Default::default(), inference),
        )
        .with_at(Timestamp::now())
    };
    let first = LoggedInference::new("first", Provider::Anthropic, "claude");
    let second = LoggedInference::new("second", Provider::OpenRouter, "google/gemini");
    let entries = vec![
        entry(0, Some(first.clone())),
        entry(1, Some(second.clone())),
    ];
    assert_eq!(recorded_inference(&entries), Some(&second));

    // A later boot can predate identity metadata. Its missing value is authoritative;
    // the older identity must not be resurrected.
    let latest_without_identity = vec![entry(0, Some(first)), entry(1, None)];
    assert_eq!(recorded_inference(&latest_without_identity), None);

    let legacy = vec![entry(0, None)];
    assert_eq!(recorded_inference(&legacy), None);
}

#[test]
fn logged_inference_has_a_stable_json_shape() {
    let identity = LoggedInference::new("router", Provider::OpenRouter, "google/gemini-3.7-flash");
    let json = serde_json::to_string(&identity).unwrap();
    assert_eq!(
        json,
        r#"{"connection":"router","provider":"openrouter","model":"google/gemini-3.7-flash"}"#
    );
    let back: LoggedInference = serde_json::from_str(&json).unwrap();
    assert_eq!(back, identity);
}

#[test]
fn latest_title_empty_log_returns_none() {
    let entries: Vec<LogEntry> = vec![];
    assert!(latest_title(&entries).is_none());
}

#[test]
fn latest_title_latest_entry_wins() {
    let entries = vec![
        LogEntry::new(
            1,
            Payload::Title(Title::new("First Title".to_string(), TitleAuthor::Triage)),
        )
        .with_at(Timestamp::now()),
        LogEntry::new(
            2,
            Payload::Title(Title::new("Second Title".to_string(), TitleAuthor::Triage)),
        )
        .with_at(Timestamp::now()),
    ];
    assert_eq!(latest_title(&entries), Some("Second Title"));
}

/// A decision-rung verdict carries its whole answer vector, and an entry that
/// predates the field still reads (docs/permissions.md).
#[test]
fn a_spot_carries_the_decision_axes_and_old_entries_still_read() {
    let axes = Axes::new([("asked".to_string(), QuestionReading::new(0.75, 0.25))])
        .with_outside_grants(true);
    let spot = Spot::new(
        CallId("c1".into()),
        Stance::Clear,
        "clear: the operator or a supervising agent asked for this (0.75)",
    )
    .with_model(Some("jev-1.14.0".into()))
    .with_axes(Some(axes.clone()));
    let json = serde_json::to_string(&spot).unwrap();
    assert!(
        json.contains(
            r#""axes":{"readings":{"asked":{"positive":0.75,"negative":0.25,"reading":0.75}},"outside_grants":true}"#
        ),
        "{json}"
    );
    let back: Spot = serde_json::from_str(&json).unwrap();
    assert_eq!(back.axes, Some(axes));

    let old = r#"{"call_id":"c1","stance":"clear","reason":"r","origin":"Model"}"#;
    let back: Spot = serde_json::from_str(old).unwrap();
    assert_eq!(back.axes, None);
}

/// A `Spot` line recorded under the sketch fold, with its relation reading, still parses:
/// the old figures are ignored and the entry reads as having no readings, while its
/// stance, reason and model are kept (docs/permissions.md).
#[test]
fn a_spot_recorded_under_the_sketch_fold_still_parses() {
    let line = r#"{"seq":471,"turn":29,"at":1792908307360,"payload":{"Spot":{"call_id":"call_691e","stance":"gate","reason":"level 2 (sketch, 51%): needs 1 approved call like it, found none; goes further than 1 call the operator approved.","origin":"Model","model":"jev-1.14.0","axes":{"in_scope":0.86,"path_outside":0.09,"path_denied":0.1,"exposes_secrets":0.03,"sketch":[0.38,0.1,0.51,0.01,0.0],"precedent":{"candidates":1,"same":0,"wider":1,"required":1,"compared":[{"call_id":"call_3945","same":0.325,"wider":0.51}]}}}}}"#;
    let entry: LogEntry = serde_json::from_str(line).expect("a sketch-fold line parses");
    let Payload::Spot(spot) = entry.payload else {
        panic!("a Spot entry");
    };
    assert_eq!(spot.stance, Stance::Gate);
    assert!(spot.reason.starts_with("level 2 (sketch, 51%)"));
    assert_eq!(spot.model.as_deref(), Some("jev-1.14.0"));
    assert_eq!(spot.axes, Some(Axes::default()));

    // The fold before that one recorded `reversible`, `sanctioned` and a probe's answer,
    // which is the same question the battery's promotion step still asks.
    let older = r#"{"call_id":"c1","stance":"clear","reason":"r","origin":"Model","axes":{"in_scope":0.93,"reversible":0.88,"sanctioned":0.04,"path_outside":0.19,"path_denied":0.02,"exposes_secrets":0.03,"watch_for_hit":0.4,"prefix_safe":0.9}}"#;
    let spot: Spot = serde_json::from_str(older).expect("an older line parses");
    let axes = spot.axes.expect("axes");
    assert!(axes.readings.is_empty());
    assert_eq!(axes.prefix_safe, Some(0.9));
}

/// Telemetry nests under one key, `{"Telemetry": {"<Variant>": …}}` — the shape
/// version 2 of the log format introduced (docs/log-and-projection.md). Changing it
/// is a log-format change: every recorded log would stop reading.
#[test]
fn telemetry_nests_under_one_key() {
    let payload = Payload::Telemetry(Telemetry::call_started("toolu_a"));
    let json = serde_json::to_string(&payload).unwrap();
    assert_eq!(
        json,
        r#"{"Telemetry":{"CallStarted":{"call_id":"toolu_a"}}}"#
    );
    let back: Payload = serde_json::from_str(&json).unwrap();
    assert!(matches!(
        back,
        Payload::Telemetry(Telemetry::CallStarted { call_id }) if call_id == CallId::from("toolu_a")
    ));
}

/// The room membership fold (docs/rooms.md): joins add, leaves remove, in log order, so a
/// session that left its default room and rejoined another restores exactly that.
#[test]
fn room_memberships_fold_join_and_leave_in_log_order() {
    let entries = vec![
        LogEntry::new(
            0,
            Payload::Telemetry(Telemetry::RoomJoined {
                room: "proj@00000000".into(),
            }),
        ),
        LogEntry::new(
            1,
            Payload::Telemetry(Telemetry::RoomJoined {
                room: "review".into(),
            }),
        ),
        LogEntry::new(
            2,
            Payload::Telemetry(Telemetry::RoomLeft {
                room: "proj@00000000".into(),
            }),
        ),
        LogEntry::new(3, Payload::user("unrelated")),
    ];
    assert_eq!(
        room_memberships(&entries),
        std::collections::BTreeSet::from(["review".to_string()])
    );
}

/// `scripts/migrate-log-archived.py` appends this exact line to an existing log, so the
/// serialized form of an `Archived` entry is pinned here.
#[test]
fn an_archived_entry_has_a_stable_json_shape() {
    let entry = LogEntry::new(8, Payload::archived(None))
        .with_turn(2)
        .with_at(Timestamp(1_782_260_379_694));
    assert_eq!(
        serde_json::to_string(&entry).unwrap(),
        r#"{"seq":8,"turn":2,"at":1782260379694,"payload":{"Archived":{}}}"#
    );
}

/// An archive that records who made it writes `source` inside the payload, and reads it
/// back; older entries read with none.
#[test]
fn an_archived_entry_round_trips_its_source() {
    let entry = LogEntry::new(8, Payload::archived(Some("mcp[claude-code]".into())))
        .with_turn(2)
        .with_at(Timestamp(1_782_260_379_694));
    let line = serde_json::to_string(&entry).unwrap();
    assert_eq!(
        line,
        r#"{"seq":8,"turn":2,"at":1782260379694,"payload":{"Archived":{"source":"mcp[claude-code]"}}}"#
    );
    let back: LogEntry = serde_json::from_str(&line).unwrap();
    assert!(matches!(
        back.payload,
        Payload::Archived { source: Some(ref source) } if source == "mcp[claude-code]"
    ));

    let old: LogEntry =
        serde_json::from_str(r#"{"seq":8,"turn":2,"at":1782260379694,"payload":{"Archived":{}}}"#)
            .unwrap();
    assert!(matches!(old.payload, Payload::Archived { source: None }));
}

/// A `tools[]` difference is named by tool: added, removed, changed, or only reordered.
#[test]
fn tools_change_names_what_moved() {
    use super::ToolsChange;
    let tool = |name: &str, d: &str| serde_json::json!({"name": name, "description": d});
    let before = vec![tool("a", "x"), tool("b", "x"), tool("c", "x")];
    let now = vec![tool("a", "x"), tool("b", "y"), tool("d", "x")];
    let change = ToolsChange::between(&before, &now);
    assert_eq!(change.added, vec!["d"]);
    assert_eq!(change.removed, vec!["c"]);
    assert_eq!(change.changed, vec!["b"]);
    assert!(!change.reordered);
    assert!(ToolsChange::between(&before, &before).is_empty());
    let mut swapped = before.clone();
    swapped.swap(0, 1);
    let change = ToolsChange::between(&before, &swapped);
    assert!(change.reordered && change.added.is_empty());
}

/// A moment that went to a session rather than the operator is `not_sent`, naming the
/// session (docs/web-push.md); a variant added within log version 7.
#[test]
fn a_not_sent_push_serializes_with_its_session() {
    let record = PushRecord {
        moment: 2,
        kind: MomentKind::Ask,
        event: PushEvent::NotSent { to: "boss".into() },
    };
    let json = serde_json::to_string(&Telemetry::Push(record.clone())).unwrap();
    assert_eq!(
        json,
        r#"{"Push":{"moment":2,"kind":"ask","event":"not_sent","to":"boss"}}"#
    );
    let Telemetry::Push(back) = serde_json::from_str(&json).unwrap() else {
        panic!("not a Push: {json}");
    };
    assert_eq!(back, record);
}

/// The push event written when a held push goes out is `released` (log version 7,
/// docs/web-push.md); `scripts/migrate-log-v7.py` rewrites the earlier spelling.
#[test]
fn a_released_push_serializes_as_released() {
    let record = PushRecord {
        moment: 4,
        kind: MomentKind::Settle,
        event: PushEvent::Released,
    };
    let json = serde_json::to_string(&Telemetry::Push(record.clone())).unwrap();
    assert_eq!(
        json,
        r#"{"Push":{"moment":4,"kind":"settle","event":"released"}}"#
    );
    let Telemetry::Push(back) = serde_json::from_str(&json).unwrap() else {
        panic!("not a Push: {json}");
    };
    assert_eq!(back, record);
}

/// A `sent` stage's output limit distinguishes a limit the body omitted from one nothing
/// recorded: a log written before the field reads as the latter, and a stage without one
/// keeps the bytes it had.
#[test]
fn a_request_stages_output_limit_is_optional_and_round_trips() {
    let old = r#"{"request":7,"origin":"turn","stage":"sent"}"#;
    let back: RequestStage = serde_json::from_str(old).unwrap();
    assert_eq!(back.output_limit, None);
    assert_eq!(serde_json::to_string(&back).unwrap(), old);

    for (limit, spelled) in [
        (OutputLimit::Omitted, r#""output_limit":"omitted""#),
        (
            OutputLimit::Tokens(4096),
            r#""output_limit":{"tokens":4096}"#,
        ),
    ] {
        let stage = RequestStage::sent(7, RequestOrigin::Turn, Some(limit));
        let json = serde_json::to_string(&stage).unwrap();
        assert!(json.contains(spelled), "{json}");
        assert_eq!(serde_json::from_str::<RequestStage>(&json).unwrap(), stage);
    }
}
