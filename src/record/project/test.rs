use super::*;
use crate::record::log::Telemetry;
use crate::record::log::context::Item;
use crate::record::log::{
    AssistantOutput, CallId, ContentBlock, Disposition, Keep, LogEntry, Notification, Payload,
    RawResult, Retained, SaveOutcome, Summary, Timestamp, ToolCall, Triage, Triaged, WireState,
};
use serde_json::json;

fn entry(seq: u64, turn: u32, payload: Payload) -> LogEntry {
    LogEntry::new(seq, payload)
        .with_turn(turn)
        .with_at(Timestamp(1000 + seq))
}

/// A small log exercising the three core payloads: a user turn, an assistant
/// turn with prose + a tool call, and that call's raw result.
fn sample_log() -> Vec<LogEntry> {
    vec![
        entry(0, 0, Payload::user("hello")),
        entry(
            1,
            1,
            Payload::assistant(AssistantOutput::from_legacy_messages(
                vec![],
                vec![ContentBlock::Text("let me check".into())],
                // Insertion order == sorted order, so the expected-bytes
                // assertion is robust whether serde_json is BTreeMap- or
                // (under `preserve_order`) IndexMap-backed.
                vec![ToolCall::new(
                    "bash",
                    "toolu_1",
                    json!({ "command": "ls", "timeout": 5 }),
                )],
            )),
        ),
        entry(
            2,
            1,
            Payload::tool_result("toolu_1", RawResult::text("file.txt"), WireState::Raw),
        ),
    ]
}

/// `serde_json::Map` must be a `BTreeMap` — the sorted key order every other
/// determinism guarantee here is built on (docs/log-and-projection.md). Tool-call
/// `input` is a `Value` *for* this: a map that preserved insertion order would take
/// its order from whatever built it, and anything built from a `HashMap` would
/// randomize per process and silently move the cached prefix.
///
/// This is a property of a **cargo feature**, not of this crate: serde_json's
/// `preserve_order` swaps in an `IndexMap`, and cargo unifies features across the
/// whole runtime graph, so any dependency turning it on flips the behavior here with
/// no compile error. A copy of serde_json with `indexmap` is already in this build's
/// *build-dependency* graph (resolved separately, so it does not reach the binary) —
/// the flip is one normal dependency away. Nothing else would catch it: both
/// projection pins would keep passing, because a single process is self-consistent.
#[test]
fn json_object_keys_serialize_in_sorted_order() {
    let out_of_order = serde_json::json!({ "zeta": 1, "alpha": 2, "mu": 3 });
    assert_eq!(
        serde_json::to_string(&out_of_order).unwrap(),
        r#"{"alpha":2,"mu":3,"zeta":1}"#,
        "serde_json is preserving insertion order — a dependency has enabled the \
         `preserve_order` feature, and the cache-prefix invariant no longer holds"
    );
}

#[test]
fn projection_is_byte_stable() {
    let log = sample_log();
    let a = serde_json::to_string(&project(&log)).unwrap();
    let b = serde_json::to_string(&project(&log)).unwrap();
    assert_eq!(
        a, b,
        "re-projecting an identical log must yield identical bytes"
    );
}

/// Pins the exact wire encoding. If a field is reordered, renamed, or
/// added, this fails — which is the point: such a change silently breaks the
/// cache prefix in production, so we want it to break a test first.
///
/// Each tool result is prefixed with [seq] on the wire so results are
/// describable as 'reread 14' / 'branch from 14' — the entry's stable seq.
#[test]
fn projection_matches_expected_wire_bytes() {
    let wire = serde_json::to_string(&project(&sample_log())).unwrap();
    let expected = r#"[{"role":"user","content":[{"type":"text","text":"hello"}]},{"role":"assistant","content":[{"type":"text","text":"let me check"},{"type":"tool_use","id":"toolu_1","name":"bash","input":{"command":"ls","timeout":5}}]},{"role":"user","content":[{"type":"tool_result","tool_use_id":"toolu_1","content":"[2] file.txt"}]}]"#;
    assert_eq!(wire, expected);
}

/// Pins the sourced case: a `User` entry carrying a `source` opens its wire
/// block with the `source:` prefix (docs/control-api.md), and that is the only
/// byte difference from the unsourced pin above — every other block is
/// identical. The prefix is what lets the model tell voices apart when more
/// than one client submits into a session.
#[test]
fn projection_with_source_matches_expected_wire_bytes() {
    let mut log = sample_log();
    log[0].source = Some("mcp[claude-code]".into());
    let wire = serde_json::to_string(&project(&log)).unwrap();
    let expected = r#"[{"role":"user","content":[{"type":"text","text":"mcp[claude-code]: hello"}]},{"role":"assistant","content":[{"type":"text","text":"let me check"},{"type":"tool_use","id":"toolu_1","name":"bash","input":{"command":"ls","timeout":5}}]},{"role":"user","content":[{"type":"tool_result","tool_use_id":"toolu_1","content":"[2] file.txt"}]}]"#;
    assert_eq!(wire, expected);
}

/// Pins a turn from another session: its stored `session[<id>]` source opens the
/// block as `<id> (agent):` (docs/log-and-projection.md), the spelling the preamble
/// teaches (`assets/prompts/session.md`).
#[test]
fn projection_with_agent_source_matches_expected_wire_bytes() {
    let mut log = sample_log();
    log[0].source = Some(crate::record::names::sources::session_source(
        "parent", None,
    ));
    let wire = serde_json::to_string(&project(&log)).unwrap();
    let expected = r#"[{"role":"user","content":[{"type":"text","text":"parent (agent): hello"}]},{"role":"assistant","content":[{"type":"text","text":"let me check"},{"type":"tool_use","id":"toolu_1","name":"bash","input":{"command":"ls","timeout":5}}]},{"role":"user","content":[{"type":"tool_result","tool_use_id":"toolu_1","content":"[2] file.txt"}]}]"#;
    assert_eq!(wire, expected);
}

/// A sourced turn and its unsourced twin differ on the wire only by the
/// prefix line, so a log with no source projects byte-for-byte as one that
/// predates the field.
#[test]
fn source_does_not_move_unsourced_bytes() {
    let unsourced = serde_json::to_string(&project(&sample_log())).unwrap();
    let mut sourced = sample_log();
    sourced[0].source = Some("web".into());
    let sourced = serde_json::to_string(&project(&sourced)).unwrap();
    assert_ne!(unsourced, sourced);
    assert!(sourced.contains(r#""text":"web: hello""#));
}

/// An attachment a turn carried projects as its notice — what arrived and
/// where — in its own text block after the turn's prose, never as its bytes
/// (docs/inbox.md). Pins the log shape too: the block round-trips through the
/// jsonl, so a renamed field here would silently drop attachments from old logs.
#[test]
fn attachment_projects_as_its_notice() {
    let arrival = crate::record::log::attachment::Arrival {
        name: "shot.png".into(),
        path: ".efference/s1/attachments/composer/shot.png".into(),
        kind: crate::record::log::attachment::Kind::Image {
            format: "PNG".into(),
            width: 1280,
            height: 800,
            bytes: 245_760,
        },
    };
    let payload = Payload::User(vec![
        ContentBlock::Text("why is this red".into()),
        ContentBlock::Attachment(arrival),
    ]);
    let log = vec![entry(0, 0, payload)];
    let wire = serde_json::to_string(&project(&log)).unwrap();
    let expected = r#"[{"role":"user","content":[{"type":"text","text":"why is this red"},{"type":"text","text":"⟢ attached: shot.png — PNG image, 1280×800, 240.0 KB — at .efference/s1/attachments/composer/shot.png"}]}]"#;
    assert_eq!(wire, expected);
    let json = serde_json::to_string(&log[0].payload).unwrap();
    assert_eq!(
        json,
        r#"{"User":[{"Text":"why is this red"},{"Attachment":{"name":"shot.png","path":".efference/s1/attachments/composer/shot.png","kind":{"Image":{"format":"PNG","width":1280,"height":800,"bytes":245760}}}}]}"#
    );
}

/// A sourced turn carrying only attachments has no prose for its `source:` to open, so the
/// source takes a line of its own and the harness's `⟢` note still starts a line.
#[test]
fn a_sourced_attachment_only_turn_keeps_the_sigil_at_a_line_start() {
    let arrival = crate::record::log::attachment::Arrival {
        name: "a.txt".into(),
        path: "att/composer/a.txt".into(),
        kind: crate::record::log::attachment::Kind::Binary { bytes: 3 },
    };
    let mut log = vec![entry(
        0,
        0,
        Payload::User(vec![ContentBlock::Attachment(arrival)]),
    )];
    log[0].source = Some("web".into());
    let wire = serde_json::to_string(&project(&log)).unwrap();
    assert!(
        wire.contains(r#""text":"web:\n⟢ attached: a.txt — binary, 3 B — at att/composer/a.txt""#),
        "{wire}"
    );
}

/// A log whose tool result carries one image, in the given wire state.
fn image_log(wire: WireState) -> Vec<LogEntry> {
    use crate::record::log::ResultImage;
    let mut log = sample_log();
    if let Payload::ToolResult { raw, wire: w, .. } = &mut log[2].payload {
        raw.content = "1456×819 image/webp, 1560 visual tokens".into();
        raw.images = vec![ResultImage {
            media_type: "image/webp".into(),
            data: "UklGRg==".into(),
            width: 1456,
            height: 819,
        }];
        *w = wire;
    }
    log
}

/// Pins the exact wire encoding of an image-bearing tool result: `content`
/// takes the block-array form — the `[seq]`-prefixed text block first, then one
/// `image` block per stored image, `source` spelled
/// `{"type":"base64","media_type":…,"data":…}` with the stored base64 projected
/// verbatim (docs/log-and-projection.md). This is the byte pin the image slice
/// moved deliberately; reorder or rename a field here and production cache
/// breaks silently, so it must break here first.
#[test]
fn image_tool_result_matches_expected_wire_bytes() {
    let wire = serde_json::to_string(&project(&image_log(WireState::Raw))).unwrap();
    let expected = r#"[{"role":"user","content":[{"type":"text","text":"hello"}]},{"role":"assistant","content":[{"type":"text","text":"let me check"},{"type":"tool_use","id":"toolu_1","name":"bash","input":{"command":"ls","timeout":5}}]},{"role":"user","content":[{"type":"tool_result","tool_use_id":"toolu_1","content":[{"type":"text","text":"[2] 1456×819 image/webp, 1560 visual tokens"},{"type":"image","source":{"type":"base64","media_type":"image/webp","data":"UklGRg=="}}]}]}]"#;
    assert_eq!(wire, expected);
}

/// A log whose tool result carries a multi-line body under the given verdict.
fn triaged_log(keep: Keep, note: Option<&str>) -> Vec<LogEntry> {
    let mut log = sample_log();
    if let Payload::ToolResult { raw, wire, .. } = &mut log[2].payload {
        raw.content = "alpha\nbeta\ngamma\ndelta".into();
        let mut verdict = Triaged::new(keep);
        if let Some(note) = note {
            verdict = verdict.with_note(note);
        }
        *wire = verdict.into();
    }
    log
}

/// The boot identity is metadata, not wire content. A projection change that
/// starts emitting it or changing the messages for it must fail here first.
#[test]
fn boot_inference_identity_does_not_project() {
    let identity = crate::record::log::LoggedInference::new(
        "router",
        crate::record::log::Provider::OpenRouter,
        "google/gemini-3.7-flash",
    );
    let mut with_identity = sample_log();
    with_identity.insert(
        0,
        entry(
            0,
            0,
            Payload::preamble("", "sys", Default::default(), Some(identity)),
        ),
    );
    assert_eq!(
        serde_json::to_string(&project(&with_identity)).unwrap(),
        serde_json::to_string(&project(&sample_log())).unwrap(),
        "boot inference identity is metadata, not wire content"
    );
}

/// Pins the exact wire bytes of a **triaged** tool result — the shape most
/// results take once their triage has run, and the one the other pins miss: the
/// shared fixture's only result is `WireState::Raw`, so a render change to the
/// triaged shape would otherwise pass every byte pin.
///
/// Four properties are fixed here. A partial verdict carries `@@ lines a-b @@` per
/// span and, when it stops before the last line, a closing `@@ n lines total @@`. A
/// verdict that keeps nothing opens with `(output dropped by triage)` ahead of its note. A verdict spanning the whole result carries **no header** — the marker exists
/// to show where curation cut, and one that spans everything states only "all of it"
/// (docs/triage.md). A note renders as a trailing `⟢` breadcrumb.
///
/// Triaged results sit in `messages`, ahead of the cache breakpoint, so a change here
/// moves the production prefix silently. It must break this test first.
#[test]
fn triaged_tool_result_matches_expected_wire_bytes() {
    let partial = serde_json::to_string(&project(&triaged_log(
        Keep::Ranges(vec![(2, 3)]),
        Some("the middle mattered"),
    )))
    .unwrap();
    assert_eq!(
        partial,
        r#"[{"role":"user","content":[{"type":"text","text":"hello"}]},{"role":"assistant","content":[{"type":"text","text":"let me check"},{"type":"tool_use","id":"toolu_1","name":"bash","input":{"command":"ls","timeout":5}}]},{"role":"user","content":[{"type":"tool_result","tool_use_id":"toolu_1","content":"[2] @@ lines 2-3 @@\nbeta\ngamma\n@@ 4 lines total @@\n⟢ the middle mattered"}]}]"#
    );

    let whole = serde_json::to_string(&project(&triaged_log(Keep::All, None))).unwrap();
    assert_eq!(
        whole,
        r#"[{"role":"user","content":[{"type":"text","text":"hello"}]},{"role":"assistant","content":[{"type":"text","text":"let me check"},{"type":"tool_use","id":"toolu_1","name":"bash","input":{"command":"ls","timeout":5}}]},{"role":"user","content":[{"type":"tool_result","tool_use_id":"toolu_1","content":"[2] alpha\nbeta\ngamma\ndelta"}]}]"#
    );

    let nothing =
        serde_json::to_string(&project(&triaged_log(Keep::None, Some("no signal")))).unwrap();
    assert_eq!(
        nothing,
        r#"[{"role":"user","content":[{"type":"text","text":"hello"}]},{"role":"assistant","content":[{"type":"text","text":"let me check"},{"type":"tool_use","id":"toolu_1","name":"bash","input":{"command":"ls","timeout":5}}]},{"role":"user","content":[{"type":"tool_result","tool_use_id":"toolu_1","content":"[2] (output dropped by triage)\n⟢ no signal"}]}]"#
    );
}

/// The log fixture behind the retained pins: the result at seq 2 has a
/// preview as its content and a `Retained` record naming where the whole
/// output went. The projection never reads that file — these fixtures build
/// no file at all, so every pin below holds with nothing on disk.
fn retained_log(retained: Retained, wire: WireState) -> Vec<LogEntry> {
    let mut log = sample_log();
    if let Payload::ToolResult {
        raw,
        wire: entry_wire,
        ..
    } = &mut log[2].payload
    {
        raw.content = "alpha\nbeta".into();
        raw.retained = Some(Box::new(retained));
        *entry_wire = wire;
    }
    log
}

/// Pins the exact wire bytes of a **retained** result (docs/triage.md): the
/// preview stands in for the output, and a `⟢` line after it states that the
/// text is a preview and where the whole output is saved — here uncut, so the
/// line states the full output is saved at the path the model addresses. The
/// same log re-projected yields the same bytes: nothing in the render reads
/// the file the entry names, so replay reproduces the wire from the log
/// alone.
#[test]
fn a_retained_result_announces_its_preview_and_the_saved_file() {
    let log = retained_log(
        Retained {
            original_bytes: 200,
            omitted_bytes: 0,
            save: SaveOutcome::Saved {
                path: ".efference/s/results/2.txt".into(),
            },
        },
        WireState::Raw,
    );
    let a = serde_json::to_string(&project(&log)).unwrap();
    let b = serde_json::to_string(&project(&log)).unwrap();
    assert_eq!(a, b, "re-projecting a retained entry must not move a byte");
    assert_eq!(
        a,
        r#"[{"role":"user","content":[{"type":"text","text":"hello"}]},{"role":"assistant","content":[{"type":"text","text":"let me check"},{"type":"tool_use","id":"toolu_1","name":"bash","input":{"command":"ls","timeout":5}}]},{"role":"user","content":[{"type":"tool_result","tool_use_id":"toolu_1","content":"[2] alpha\nbeta\n⟢ this result is a preview; the full output (200 bytes) is saved at .efference/s/results/2.txt"}]}]"#
    );
}

/// The undecided fallback elides the text outright, and there the notice is
/// the only pointer to the output: it is appended to the `[elided]` stand-in,
/// so the path survives a triage that produced no verdict (docs/triage.md).
#[test]
fn an_elided_retained_result_still_states_where_the_output_is() {
    let log = retained_log(
        Retained {
            original_bytes: 200,
            omitted_bytes: 0,
            save: SaveOutcome::Saved {
                path: ".efference/s/results/2.txt".into(),
            },
        },
        WireState::Elided,
    );
    assert_eq!(
        serde_json::to_string(&project(&log)).unwrap(),
        r#"[{"role":"user","content":[{"type":"text","text":"hello"}]},{"role":"assistant","content":[{"type":"text","text":"let me check"},{"type":"tool_use","id":"toolu_1","name":"bash","input":{"command":"ls","timeout":5}}]},{"role":"user","content":[{"type":"tool_result","tool_use_id":"toolu_1","content":"[2] [elided]\n⟢ this result is a preview; the full output (200 bytes) is saved at .efference/s/results/2.txt"}]}]"#
    );
}

/// The notice survives a verdict that kept nothing (docs/triage.md): the
/// model is told the text was a preview and where the rest went even when it
/// saw no line of it.
#[test]
fn a_retained_result_announces_the_preview_even_when_the_verdict_kept_nothing() {
    let log = retained_log(
        Retained {
            original_bytes: 200,
            omitted_bytes: 0,
            save: SaveOutcome::Saved {
                path: ".efference/s/results/2.txt".into(),
            },
        },
        Triaged::new(Keep::None).with_note("no signal").into(),
    );
    let wire = serde_json::to_string(&project(&log)).unwrap();
    assert_eq!(
        wire,
        r#"[{"role":"user","content":[{"type":"text","text":"hello"}]},{"role":"assistant","content":[{"type":"text","text":"let me check"},{"type":"tool_use","id":"toolu_1","name":"bash","input":{"command":"ls","timeout":5}}]},{"role":"user","content":[{"type":"tool_result","tool_use_id":"toolu_1","content":"[2] (output dropped by triage)\n⟢ no signal\n⟢ this result is a preview; the full output (200 bytes) is saved at .efference/s/results/2.txt"}]}]"#
    );
}

/// The notice states a save failure as a fact of the entry, so the model
/// knows the rest is gone, not merely unstated (docs/triage.md).
#[test]
fn a_retained_result_announces_when_the_output_was_not_saved() {
    let log = retained_log(
        Retained {
            original_bytes: 200,
            omitted_bytes: 0,
            save: SaveOutcome::NotSaved {
                reason: "no results directory for this session".into(),
            },
        },
        WireState::Raw,
    );
    let wire = serde_json::to_string(&project(&log)).unwrap();
    assert_eq!(
        wire,
        r#"[{"role":"user","content":[{"type":"text","text":"hello"}]},{"role":"assistant","content":[{"type":"text","text":"let me check"},{"type":"tool_use","id":"toolu_1","name":"bash","input":{"command":"ls","timeout":5}}]},{"role":"user","content":[{"type":"tool_result","tool_use_id":"toolu_1","content":"[2] alpha\nbeta\n⟢ this result is a preview; the full output (200 bytes) was not saved: no results directory for this session"}]}]"#
    );
}

/// Past the retention ceiling the line states what the file holds — the first
/// bytes — and what no file holds (docs/triage.md).
#[test]
fn a_truncated_retained_result_says_what_the_file_holds_and_what_no_file_holds() {
    let log = retained_log(
        Retained {
            original_bytes: 300,
            omitted_bytes: 100,
            save: SaveOutcome::Saved {
                path: ".efference/s/results/2.txt".into(),
            },
        },
        WireState::Raw,
    );
    let wire = serde_json::to_string(&project(&log)).unwrap();
    assert_eq!(
        wire,
        r#"[{"role":"user","content":[{"type":"text","text":"hello"}]},{"role":"assistant","content":[{"type":"text","text":"let me check"},{"type":"tool_use","id":"toolu_1","name":"bash","input":{"command":"ls","timeout":5}}]},{"role":"user","content":[{"type":"tool_result","tool_use_id":"toolu_1","content":"[2] alpha\nbeta\n⟢ this result is a preview; the first 200 bytes are saved at .efference/s/results/2.txt; 100 bytes past the retention ceiling are not"}]}]"#
    );
}

/// The retention record is log metadata, not wire text: it serializes in a
/// fixed shape a later version of the projection can still read, and
/// round-trips exactly.
#[test]
fn retained_metadata_round_trips_through_the_log() {
    let saved = Retained {
        original_bytes: 10_000,
        omitted_bytes: 2_000,
        save: SaveOutcome::Saved {
            path: ".efference/s/results/3.txt".into(),
        },
    };
    let json = serde_json::to_string(&saved).unwrap();
    assert_eq!(
        json,
        r#"{"original_bytes":10000,"omitted_bytes":2000,"save":{"Saved":{"path":".efference/s/results/3.txt"}}}"#
    );
    assert_eq!(serde_json::from_str::<Retained>(&json).unwrap(), saved);

    let not_saved = Retained {
        original_bytes: 1,
        omitted_bytes: 0,
        save: SaveOutcome::NotSaved {
            reason: "the disk was full".into(),
        },
    };
    let json = serde_json::to_string(&not_saved).unwrap();
    assert_eq!(
        json,
        r#"{"original_bytes":1,"omitted_bytes":0,"save":{"NotSaved":{"reason":"the disk was full"}}}"#
    );
    assert_eq!(serde_json::from_str::<Retained>(&json).unwrap(), not_saved);
}

/// Pins the `FollowingUserBlock` placement's exact wire bytes: the
/// Pins the `FollowingUserBlock` placement's exact wire bytes: the
/// `tool_result` keeps the bare-string content form (byte-identical to a
/// text-only result), and each image trails it as a top-level `image` block in
/// the same user message — the portable shape for bridged providers
/// (docs/log-and-projection.md).
#[test]
fn following_user_block_matches_expected_wire_bytes() {
    let wire = serde_json::to_string(&project_with(
        &image_log(WireState::Raw),
        ImagePlacement::FollowingUserBlock,
    ))
    .unwrap();
    let expected = r#"[{"role":"user","content":[{"type":"text","text":"hello"}]},{"role":"assistant","content":[{"type":"text","text":"let me check"},{"type":"tool_use","id":"toolu_1","name":"bash","input":{"command":"ls","timeout":5}}]},{"role":"user","content":[{"type":"tool_result","tool_use_id":"toolu_1","content":"[2] 1456×819 image/webp, 1560 visual tokens"},{"type":"image","source":{"type":"base64","media_type":"image/webp","data":"UklGRg=="}}]}]"#;
    assert_eq!(wire, expected);
}

/// Elision and gate failure shed the trailing image block in the
/// `FollowingUserBlock` placement too, and a text-only log projects
/// byte-identically under either placement.
#[test]
fn following_user_block_sheds_on_elision_and_is_identity_for_text() {
    let has_image = |state: WireState| {
        serde_json::to_string(&project_with(
            &image_log(state),
            ImagePlacement::FollowingUserBlock,
        ))
        .unwrap()
        .contains(r#""type":"image""#)
    };
    assert!(has_image(WireState::Raw));
    assert!(!has_image(WireState::Elided));
    assert!(!has_image(WireState::TriageFailed {
        why: "triage died".into(),
    }));
    let log = sample_log();
    assert_eq!(
        serde_json::to_string(&project(&log)).unwrap(),
        serde_json::to_string(&project_with(&log, ImagePlacement::FollowingUserBlock)).unwrap(),
    );
}

/// Pins the `AfterInterposedTurn` placement's exact wire bytes: the `tool_result`
/// keeps the bare-string form, then an assistant turn naming the result's `seq`
/// handle, then the images in their own user message. Gemini rejects a replayed
/// thought signature when an image sits between the signed `tool_use` and the next
/// assistant turn, and this is the only shape that clears it
/// (docs/log-and-projection.md).
#[test]
fn after_interposed_turn_matches_expected_wire_bytes() {
    let wire = serde_json::to_string(&project_with(
        &image_log(WireState::Raw),
        ImagePlacement::AfterInterposedTurn,
    ))
    .unwrap();
    let expected = r#"[{"role":"user","content":[{"type":"text","text":"hello"}]},{"role":"assistant","content":[{"type":"text","text":"let me check"},{"type":"tool_use","id":"toolu_1","name":"bash","input":{"command":"ls","timeout":5}}]},{"role":"user","content":[{"type":"tool_result","tool_use_id":"toolu_1","content":"[2] 1456×819 image/webp, 1560 visual tokens"}]},{"role":"assistant","content":[{"type":"text","text":"…receiving the image from [2]…"}]},{"role":"user","content":[{"type":"image","source":{"type":"base64","media_type":"image/webp","data":"UklGRg=="}}]}]"#;
    assert_eq!(wire, expected);
}

/// The interposed turn exists only when images survive to the wire: a state that
/// sheds them (elision, a failed triage) leaves no fabricated assistant turn behind,
/// and a text-only log projects byte-identically under this placement too — so
/// sessions that never pull an image see the same bytes as before the arm existed.
#[test]
fn after_interposed_turn_is_absent_without_images() {
    let projected = |state: WireState| {
        serde_json::to_string(&project_with(
            &image_log(state),
            ImagePlacement::AfterInterposedTurn,
        ))
        .unwrap()
    };
    assert!(projected(WireState::Raw).contains("…receiving the image from [2]…"));
    for shed in [
        WireState::Elided,
        WireState::TriageFailed {
            why: "triage died".into(),
        },
    ] {
        let wire = projected(shed);
        assert!(!wire.contains(r#""type":"image""#));
        assert!(!wire.contains("…receiving"));
    }
    let log = sample_log();
    assert_eq!(
        serde_json::to_string(&project(&log)).unwrap(),
        serde_json::to_string(&project_with(&log, ImagePlacement::AfterInterposedTurn)).unwrap(),
    );
}

/// Role alternation holds under `AfterInterposedTurn`: the projected wire never
/// puts two same-role messages back to back. A bare second user message is one of
/// the shapes Gemini rejects, so this is the invariant the interposed turn buys.
#[test]
fn after_interposed_turn_keeps_roles_alternating() {
    let wire = project_with(
        &image_log(WireState::Raw),
        ImagePlacement::AfterInterposedTurn,
    );
    assert!(
        wire.windows(2).all(|pair| pair[0].role != pair[1].role),
        "consecutive same-role messages: {:?}",
        wire.iter().map(|m| m.role).collect::<Vec<_>>()
    );
}

/// Images ride `Raw` and `Triaged` (a triage verdict addresses text lines,
/// not the image the model pulled on purpose) and are shed by `Elided` and
/// `TriageFailed` — whose results project in the bare-string form, byte-identical
/// to a text-only result in the same state.
#[test]
fn image_survives_triage_and_is_shed_by_elision() {
    let keeps = |state: WireState| {
        serde_json::to_string(&project(&image_log(state)))
            .unwrap()
            .contains(r#""type":"image""#)
    };
    assert!(keeps(WireState::Raw));
    assert!(keeps(WireState::from(
        Triaged::new(Keep::Ranges(vec![(1, 1)])).with_note("kept the header")
    )));
    assert!(!keeps(WireState::Elided));
    assert!(!keeps(WireState::TriageFailed {
        why: "triage died".into(),
    }));
}

/// A `RawResult` without images serializes byte-identically to before the
/// `images` field existed, and a pre-images log line still deserializes — the
/// additive-schema guarantee that keeps every existing log readable and its
/// projection unmoved.
#[test]
fn imageless_raw_result_serialization_is_unchanged() {
    let raw = RawResult::text("file.txt");
    assert_eq!(
        serde_json::to_string(&raw).unwrap(),
        r#"{"content":"file.txt","is_error":false}"#
    );
    let old: RawResult =
        serde_json::from_str(r#"{"content":"file.txt","is_error":false}"#).unwrap();
    assert!(old.images.is_empty());
}

/// A record-only partial (docs/transport.md) projects to **nothing**: appending one
/// leaves the wire byte-identical to the log without it. Both properties this unit
/// rests on live here — the retry that follows an aborted stream re-sends the same
/// bytes (riding the cached prefix), and a thinking-only partial cannot project as a
/// dangling thinking block.
#[test]
fn record_only_partial_projects_to_nothing() {
    let clean = serde_json::to_string(&project(&sample_log())).unwrap();
    let mut log = sample_log();
    log.push(entry(
        3,
        2,
        Payload::record_only(
            AssistantOutput::from_legacy_messages(
                vec![ContentBlock::Thinking {
                    text: "eleven thousand characters of thinking".into(),
                    signature: "".into(),
                }],
                vec![],
                vec![],
            ),
            crate::record::log::Exclusion::Upstream(
                "stream ended before finalizing (no message_stop)".into(),
            ),
        ),
    ));
    // An empty one too — the durable record of a pre-stream request failure.
    log.push(entry(
        4,
        3,
        Payload::record_only(
            AssistantOutput::Messages(vec![]),
            crate::record::log::Exclusion::Upstream(
                "upstream API returned 429: rate limited".into(),
            ),
        ),
    ));
    let with_partials = serde_json::to_string(&project(&log)).unwrap();
    assert_eq!(clean, with_partials);
}

/// A failed HTTP attempt the retry handler absorbed gets the same treatment
/// (docs/transport.md): the loop drains the body out of the client's queue, appends
/// it as a record-only entry, and the wire is byte-identical to a log without it —
/// so recording a 429 that recovered cannot move the cached prefix. Round-trips the
/// entry through the log's own serialization first, since the record's whole point
/// is being readable back out of the jsonl.
#[test]
fn an_absorbed_attempt_record_round_trips_and_projects_to_nothing() {
    let clean = serde_json::to_string(&project(&sample_log())).unwrap();

    let failure = crate::inference::api::UpstreamAttemptFailure {
        status: 429,
        body: r#"{"error":{"message":"rate limited"}}"#.into(),
    };
    let appended = entry(
        3,
        2,
        Payload::record_only(
            AssistantOutput::Messages(vec![]),
            crate::record::log::Exclusion::Upstream(failure.record_text().into()),
        ),
    );

    let line = serde_json::to_string(&appended).unwrap();
    let read_back: LogEntry = serde_json::from_str(&line).unwrap();
    match &read_back.payload {
        Payload::Assistant {
            excluded: Some(crate::record::log::Exclusion::Upstream(why)),
            ..
        } => {
            assert!(why.why().contains("HTTP 429"), "{why}");
            assert!(why.why().contains("rate limited"), "{why}");
        }
        other => panic!("expected a record-only assistant entry, got {other:?}"),
    }

    let mut log = sample_log();
    log.push(read_back);
    assert_eq!(clean, serde_json::to_string(&project(&log)).unwrap());
}

/// Pins the exact wire encoding of a thinking-bearing assistant turn
/// (docs/transport.md): thinking leads (before text, before `tool_use`), the
/// `signature` rides verbatim, and `redacted_thinking` renders its opaque `data`. This is
/// the byte pin the thinking slice moves — reorder/rename a thinking field and it fails
/// here first, before it can silently break the cache.
#[test]
fn thinking_turn_matches_expected_wire_bytes() {
    let log = vec![
        entry(0, 1, Payload::user("go")),
        entry(
            1,
            1,
            Payload::assistant(AssistantOutput::from_legacy_messages(
                vec![
                    ContentBlock::Thinking {
                        text: "let me weigh it".into(),
                        signature: "SiG==".into(),
                    },
                    ContentBlock::RedactedThinking {
                        data: "ENC==".into(),
                    },
                ],
                vec![ContentBlock::Text("running it".into())],
                vec![ToolCall::new("bash", "toolu_1", json!({ "command": "ls" }))],
            )),
        ),
    ];
    let wire = serde_json::to_string(&project(&log)).unwrap();
    let expected = r#"[{"role":"user","content":[{"type":"text","text":"go"}]},{"role":"assistant","content":[{"type":"thinking","thinking":"let me weigh it","signature":"SiG=="},{"type":"redacted_thinking","data":"ENC=="},{"type":"text","text":"running it"},{"type":"tool_use","id":"toolu_1","name":"bash","input":{"command":"ls"}}]}]"#;
    assert_eq!(wire, expected);
}

/// A `ConfigEdit` is audit-only **in every lifecycle state**: appending a `Proposed`,
/// `Committed`, or `Cancelled` entry anywhere in the log must not change a single projected
/// byte (its effect reaches the model through the classifier, not the wire). If this ever
/// fails, a config edit has leaked onto the cached prefix (docs/log-and-projection.md).
#[test]
fn config_edit_projects_to_nothing() {
    use crate::record::log::{ConfigChange, ConfigEdit, EditState};
    let without = serde_json::to_string(&project(&sample_log())).unwrap();

    for state in [
        EditState::Proposed,
        EditState::Committed,
        EditState::Cancelled,
    ] {
        let mut with = sample_log();
        with.push(entry(
            3,
            1,
            Payload::ConfigEdit(
                ConfigEdit::new(
                    state,
                    ConfigChange::Command {
                        command: "cargo nextest".into(),
                    },
                )
                .with_note("promoted: standing-safe in scope".into()),
            ),
        ));
        let with = serde_json::to_string(&project(&with)).unwrap();
        assert_eq!(
            without, with,
            "a {state:?} config edit must not perturb the projected wire"
        );
    }
}

/// The boot preamble snapshot is replay/audit only: appending one anywhere in the log
/// must not change a single projected byte — the system prompt is carried by the
/// request's `system` field, never the `messages` array (docs/context.md).
#[test]
fn preamble_snapshot_projects_to_nothing() {
    let without = serde_json::to_string(&project(&sample_log())).unwrap();
    let mut with = sample_log();
    with.push(entry(
        3,
        1,
        Payload::preamble(
            "",
            "You are an agent.\n\n<CLAUDE>\nthe whole repo map\n</CLAUDE>",
            Default::default(),
            None,
        ),
    ));
    let with = serde_json::to_string(&project(&with)).unwrap();
    assert_eq!(
        without, with,
        "a preamble snapshot must not perturb the projected wire"
    );
}

mod cache;
mod coalesce;
mod consolidate;
mod dialect;
mod kept_thinking;
mod metadata;
mod notifications;
mod resumed;
mod triaged;

/// A restart's reopen notice belongs to the operator transcript alone: appending a
/// `Resumed` entry with its full notice payload leaves the projected wire byte-identical,
/// and nothing narrower takes its place (docs/resumption.md).
#[test]
fn a_restart_notice_does_not_project() {
    let before = serde_json::to_string(&project(&sample_log())).unwrap();
    let mut log = sample_log();
    log.push(entry(
        3,
        2,
        Payload::Resumed(
            crate::record::log::Resumed::new(90_000).with_lost_processes(vec!["p#1".into()]),
        ),
    ));
    let after = serde_json::to_string(&project(&log)).unwrap();
    assert_eq!(after, before, "the reopen notice adds no wire bytes");
    assert!(
        !after.contains("session resumed") && !after.contains("did not end cleanly"),
        "{after}"
    );
}

/// The old-log pending path, carried to completion: two calls recorded before the
/// restart, one result already in, the `Resumed` naming the rest pending, and the last
/// result landing afterwards. Once every call is answered the wire carries exactly the
/// bytes the same log projects without the `Resumed` entry — no notice follows the final
/// result, where the earlier implementation put one, and both completed results ride
/// normally (docs/resumption.md).
#[test]
fn a_resumed_pending_batch_projects_only_its_results() {
    let call = |id: &str| ToolCall::new("bash", id, json!({ "command": "ls" }));
    let plain = vec![
        entry(0, 1, Payload::user("go")),
        entry(
            1,
            1,
            Payload::assistant(AssistantOutput::from_legacy_messages(
                vec![],
                vec![],
                vec![call("a"), call("b")],
            )),
        ),
        entry(
            2,
            1,
            Payload::tool_result("a", RawResult::text("one"), WireState::Raw),
        ),
        entry(
            4,
            1,
            Payload::tool_result("b", RawResult::text("two"), WireState::Raw),
        ),
    ];
    let without = serde_json::to_string(&project(&plain)).unwrap();

    // The resume lands between the first result and the second, as it does when the
    // host restarts mid-batch and the remaining result arrives after.
    let mut log = plain.clone();
    log.insert(
        3,
        entry(
            3,
            1,
            Payload::Resumed(
                crate::record::log::Resumed::new(5_000).with_pending_calls(vec!["b".into()]),
            ),
        ),
    );
    let bytes = serde_json::to_string(&project(&log)).unwrap();
    assert!(bytes.contains("one") && bytes.contains("two"), "{bytes}");
    assert!(
        !bytes.contains("session resumed") && !bytes.contains("tool call pending"),
        "{bytes}"
    );
    assert_eq!(bytes.matches("\"role\":\"user\"").count(), 2, "{bytes}");
    // Nothing else reads the seq space here, so the gap left by the removed entry is
    // invisible and the two projections match byte for byte.
    assert_eq!(bytes, without, "the `Resumed` entry projects nothing");
}

/// A `Resumed` entry with `resumes_after` drops the entries between: the range leaves no
/// trace on the wire — the rolled-back calls are absent and nothing marks their removal —
/// while the bytes before the range stay byte-identical (docs/resumption.md). A second
/// `Resumed` skips its own range independently.
#[test]
fn a_rolled_back_range_is_not_projected() {
    let mut log = sample_log();
    log.push(entry(3, 2, Payload::user("next")));
    let before = project(&log);
    let before_bytes = serde_json::to_string(&before).unwrap();
    let before_turns = project_semantic(&log);

    // seq 4..=5 are the rolled-back range: a call and its undecided result.
    log.push(entry(
        4,
        2,
        Payload::assistant(AssistantOutput::from_legacy_messages(
            vec![],
            vec![],
            vec![ToolCall::new(
                "bash",
                "toolu_2",
                json!({ "command": "rm x" }),
            )],
        )),
    ));
    log.push(entry(
        5,
        2,
        Payload::tool_result("toolu_2", RawResult::text("gone"), WireState::Pending),
    ));
    log.push(entry(
        6,
        2,
        Payload::Resumed(crate::record::log::Resumed::new(5_000).with_resumes_after(Some(3))),
    ));
    let wire = project(&log);
    let bytes = serde_json::to_string(&wire).unwrap();
    assert!(
        !bytes.contains("toolu_2") && !bytes.contains("rm x"),
        "{bytes}"
    );
    assert!(
        !bytes.contains("were not restored") && !bytes.contains("may include tool calls"),
        "no marker takes the range's place: {bytes}"
    );
    assert_eq!(
        bytes, before_bytes,
        "the range leaves no trace and the projection is otherwise unchanged: {bytes}"
    );

    // Every tool_use is answered in the turn after it, in both dialects' shared fold.
    let turns = project_semantic(&log);
    assert_eq!(turns, before_turns, "the skipped range adds no turn");

    // A later range skips independently of the first, and a rolled-back mark does not
    // fold anything.
    log.push(entry(7, 2, Payload::user("again")));
    log.push(entry(
        8,
        3,
        Payload::Summary(Summary::consolidation(0, 3, "replaced")),
    ));
    log.push(entry(
        9,
        3,
        Payload::Resumed(crate::record::log::Resumed::new(1_000).with_resumes_after(Some(7))),
    ));
    let bytes = serde_json::to_string(&project(&log)).unwrap();
    assert!(
        bytes.contains("again") && bytes.contains("hello"),
        "{bytes}"
    );
    assert!(
        !bytes.contains("replaced")
            && !bytes.contains("toolu_2")
            && !bytes.contains("were not restored"),
        "{bytes}"
    );
}
