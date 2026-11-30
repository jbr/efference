//! Tests for `entry_view.rs`.

use super::*;
use crate::record::log::ToolCall;
use crate::record::log::{
    ContentBlock, ContentElision, Retained, SaveOutcome, Timestamp, Triaged, WireState,
};
use serde_json::Value;

fn entry(seq: u64, submission_id: Option<&str>, payload: Payload) -> LogEntry {
    LogEntry::new(seq, payload)
        .with_turn(1)
        .with_at(Timestamp(1_700_000_000_000))
        .with_submission_id(submission_id.map(String::from))
}

fn result_with_images(images: Vec<ResultImage>) -> Payload {
    Payload::tool_result(
        "toolu_img",
        RawResult::text("1×1 image/webp, 1 visual tokens").with_images(images),
        WireState::Raw,
    )
}

/// The mirror pin: an image-free entry **under the threshold** serializes
/// byte-identically through the view and the derived path, across every payload shape
/// the view touches or delegates.
/// A field added to `LogEntry`/`RawResult` without updating `entry_view.rs` fails here.
#[test]
fn view_of_an_image_free_entry_is_the_derived_bytes() {
    // Every optional `LogEntry` field set somewhere below: an unset one serializes
    // to nothing on both paths, so a case without it cannot catch its omission.
    let mut sourced = entry(4, Some("sub-4"), Payload::user("from a script"));
    sourced.source = Some("agent[abc]".into());
    let cases = [
        entry(0, None, Payload::user("hi")),
        sourced,
        entry(
            1,
            Some("sub-1"),
            Payload::assistant(crate::record::log::AssistantOutput::from_legacy_messages(
                vec![],
                vec![ContentBlock::Text("ok".into())],
                vec![ToolCall::new(
                    "bash",
                    "toolu_1",
                    serde_json::json!({ "command": "ls" }),
                )],
            )),
        ),
        entry(2, None, result_with_images(Vec::new())),
        entry(
            3,
            None,
            Payload::tool_result("toolu_2", RawResult::error("gone"), WireState::Elided),
        ),
        // A retained result: the `retained` record serializes on the view in
        // declaration order, so a client reading `/log` or a frame is shown
        // that the content is a preview and where the rest is
        // (docs/triage.md).
        entry(
            12,
            None,
            Payload::tool_result(
                "toolu_ret",
                RawResult::text("the preview's lines").with_retained(Some(Retained {
                    original_bytes: 20_000,
                    omitted_bytes: 5_000,
                    save: SaveOutcome::Saved {
                        path: ".efference/s/results/12.txt".into(),
                    },
                })),
                WireState::Raw,
            ),
        ),
    ];
    for case in &cases {
        assert_eq!(
            serde_json::to_string(&EntryView::new(case)).unwrap(),
            serde_json::to_string(case).unwrap(),
            "diverged on seq {}",
            case.seq
        );
    }
}

/// The one deliberate divergence: `data` is omitted from a result image; the layout
/// metadata survives. Everything else in the entry is untouched.
#[test]
fn view_strips_image_data_and_keeps_layout_metadata() {
    let case = entry(
        5,
        None,
        result_with_images(vec![ResultImage {
            media_type: "image/webp".into(),
            data: "AAAA".into(),
            width: 40,
            height: 30,
        }]),
    );
    let view = serde_json::to_string(&EntryView::new(&case)).unwrap();
    assert!(
        !view.contains("AAAA"),
        "base64 must not ride the view: {view}"
    );

    // Field order in the serialized bytes (a parsed `Value` re-sorts keys).
    assert!(
        view.contains(r#"{"media_type":"image/webp","width":40,"height":30}"#),
        "the reference shape, in declaration order: {view}"
    );
    let parsed: Value = serde_json::from_str(&view).unwrap();
    let image = &parsed["payload"]["ToolResult"]["raw"]["images"][0];
    assert!(image.get("data").is_none(), "data omitted, not emptied");
    assert_eq!(image["media_type"], "image/webp");
    assert_eq!(image["width"], 40);
    assert_eq!(image["height"], 30);
}

/// A stripped view round-trips into the shared [`LogEntry`] type — `data` reads back
/// empty via its serde default, so a Rust client parses the view with the log's own
/// types rather than a parallel set.
#[test]
fn stripped_view_deserializes_as_a_log_entry() {
    let case = entry(
        6,
        None,
        result_with_images(vec![ResultImage {
            media_type: "image/png".into(),
            data: "BBBB".into(),
            width: 2,
            height: 2,
        }]),
    );
    let view = serde_json::to_string(&EntryView::new(&case)).unwrap();
    let parsed: LogEntry = serde_json::from_str(&view).expect("view parses as LogEntry");
    let Payload::ToolResult { raw, .. } = &parsed.payload else {
        panic!("payload variant survived");
    };
    assert_eq!(raw.images.len(), 1);
    assert_eq!(raw.images[0].media_type, "image/png");
    assert_eq!(raw.images[0].data, "", "absent data reads back empty");
}

fn text_result(content: String) -> Payload {
    Payload::tool_result("toolu_big", RawResult::text(content), WireState::Raw)
}

/// A structured `ask` answer carries its document beside the readable text;
/// only a whole view may serialize it. A truncated view is a prefix cut from
/// `content`, so it omits the document rather than pairing a prefix with the
/// full structured text it was cut from (docs/control-api.md).
#[test]
fn a_documented_result_carries_its_document_only_unelided() {
    use crate::record::log::{ReferenceDefinition, UserContent, UserSegment};
    use std::collections::BTreeMap;
    let document = UserContent {
        content: vec![
            UserSegment::Text("the ".into()),
            UserSegment::Reference("a".into()),
        ],
        references: BTreeMap::from([(
            "a".into(),
            ReferenceDefinition::agent("reviewer", "castback"),
        )]),
    };
    let payload = |content: String| {
        Payload::tool_result(
            "toolu_ask",
            RawResult::text(content).with_document(Some(document.clone())),
            WireState::Raw,
        )
    };

    let small = entry(8, None, payload("the @castback".into()));
    let view = serde_json::to_string(&EntryView::new(&small)).unwrap();
    assert_eq!(
        view,
        serde_json::to_string(&EntryView::full(&small)).unwrap(),
        "under the threshold the view and the derived bytes agree"
    );
    let parsed: Value = serde_json::from_str(&view).unwrap();
    assert_eq!(
        parsed["payload"]["ToolResult"]["raw"]["document"],
        serde_json::to_value(&document).unwrap()
    );

    let big = entry(9, None, payload("x".repeat(MAX_INLINE_RESULT_BYTES + 1)));
    let parsed: Value =
        serde_json::from_str(&serde_json::to_string(&EntryView::new(&big)).unwrap()).unwrap();
    assert!(
        parsed["payload"]["ToolResult"]["raw"]["document"].is_null(),
        "an elided view omits the document"
    );
    assert_eq!(
        parsed["payload"]["ToolResult"]["raw"]["content_elided"]["total_bytes"],
        serde_json::json!(MAX_INLINE_RESULT_BYTES + 1)
    );
}

/// The threshold's two sides. A small result is byte-identical through the windowed
/// view, the dereference view, and the derived path — the shape the frame ≡ window
/// pin depends on (frames.rs). An oversized one diverges exactly once: the windowed
/// view carries a prefix plus the tag, `EntryView::full` (what `GET /log/:seq`
/// serves) carries the whole string and no tag.
#[test]
fn oversized_content_is_elided_in_the_window_and_whole_at_the_entry_route() {
    let small = entry(7, None, text_result("x".repeat(MAX_INLINE_RESULT_BYTES)));
    let windowed = serde_json::to_string(&EntryView::new(&small)).unwrap();
    assert_eq!(
        windowed,
        serde_json::to_string(&EntryView::full(&small)).unwrap(),
        "at the threshold the two views are the same bytes"
    );
    assert_eq!(
        windowed,
        serde_json::to_string(&small).unwrap(),
        "and both are the derived bytes"
    );
    assert!(!windowed.contains("content_elided"), "no tag when whole");

    let content = "y".repeat(MAX_INLINE_RESULT_BYTES * 2);
    let big = entry(8, None, text_result(content.clone()));
    let windowed = serde_json::to_string(&EntryView::new(&big)).unwrap();
    let full = serde_json::to_string(&EntryView::full(&big)).unwrap();

    assert!(windowed.len() < full.len(), "the window carries less");
    assert_eq!(
        full,
        serde_json::to_string(&big).unwrap(),
        "the entry route serves the entry verbatim"
    );
    assert!(!full.contains("content_elided"), "and carries no tag");

    let parsed: LogEntry = serde_json::from_str(&windowed).expect("the view parses as a LogEntry");
    let Payload::ToolResult { raw, .. } = &parsed.payload else {
        panic!("payload variant survived");
    };
    assert_eq!(raw.content.len(), MAX_INLINE_RESULT_BYTES);
    assert!(content.starts_with(&raw.content), "a prefix, not a summary");
    assert_eq!(
        raw.content_elided,
        Some(ContentElision {
            kept_bytes: MAX_INLINE_RESULT_BYTES,
            total_bytes: MAX_INLINE_RESULT_BYTES * 2,
        }),
        "tagged with what was kept and what exists"
    );
}

/// The prefix is cut at a UTF-8 boundary, so `kept_bytes` can land below the
/// threshold rather than splitting a code point into invalid bytes.
#[test]
fn an_elided_prefix_ends_on_a_character_boundary() {
    // Three-byte characters do not divide the threshold evenly, so the cut lands mid
    // character unless it is walked back.
    let content = "☃".repeat(MAX_INLINE_RESULT_BYTES);
    let case = entry(9, None, text_result(content));
    let view = serde_json::to_string(&EntryView::new(&case)).unwrap();
    let parsed: LogEntry = serde_json::from_str(&view).expect("a valid string survived the cut");
    let Payload::ToolResult { raw, .. } = &parsed.payload else {
        panic!("payload variant survived");
    };
    assert!(raw.content.len() <= MAX_INLINE_RESULT_BYTES);
    assert!(raw.content.len() > MAX_INLINE_RESULT_BYTES - 3);
    assert_eq!(
        raw.content_elided.map(|e| e.kept_bytes),
        Some(raw.content.len()),
        "kept_bytes is the prefix actually carried"
    );
}

/// A triaged result's view carries the verdict's line arithmetic over the *whole*
/// content — the same numbers the wire and the TUI render from — so a client holding
/// the truncated prefix still states them. A raw result carries no such field, which
/// keeps its view the derived bytes.
#[test]
fn a_triaged_view_carries_the_line_counts_the_prefix_cannot_yield() {
    // 400 lines of 100 bytes: well past the threshold, so the window carries a prefix.
    let content: String = (1..=400).map(|i| format!("{i:0>99}\n")).collect();
    let triaged = entry(
        10,
        None,
        Payload::tool_result(
            "toolu_triaged",
            RawResult::text(content.clone()),
            WireState::from(Triaged::new(crate::record::log::Keep::Ranges(vec![
                (300, 309),
                (350, 400),
            ]))),
        ),
    );
    let windowed: Value =
        serde_json::from_str(&serde_json::to_string(&EntryView::new(&triaged)).unwrap()).unwrap();
    let result = &windowed["payload"]["ToolResult"];
    assert!(
        result["raw"]["content_elided"].is_object(),
        "the window carries a prefix, which holds none of the kept lines"
    );
    assert_eq!(
        result["selection"],
        serde_json::json!({ "total_lines": 400, "kept_lines": 61 }),
        "the counts are over the whole content"
    );
    let full: Value =
        serde_json::from_str(&serde_json::to_string(&EntryView::full(&triaged)).unwrap()).unwrap();
    assert_eq!(
        full["payload"]["ToolResult"]["selection"], result["selection"],
        "the same on the dereference view"
    );
    let parsed: LogEntry = serde_json::from_str(&windowed.to_string()).unwrap();
    assert!(
        matches!(parsed.payload, Payload::ToolResult { .. }),
        "an extra view field still parses as a LogEntry"
    );

    let raw = entry(11, None, text_result("one\ntwo".into()));
    let view = serde_json::to_string(&EntryView::new(&raw)).unwrap();
    assert!(!view.contains("selection"), "absent on a raw result");
    assert_eq!(view, serde_json::to_string(&raw).unwrap());
}
