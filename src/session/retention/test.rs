//! Tests for retention of oversized results: the trigger, the preview bounds,
//! the saved file, and the failure paths.

use super::*;
use crate::record::log::{UserContent, WireState};
use crate::record::persist::PayloadMask;
use std::path::Path;

fn tmpdir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("efference-ret-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A session with a retention store at `dir`, addressed as `display`.
fn stored(dir: &Path, display: &str) -> Arc<Session> {
    let (shared, _rx) = Session::in_memory();
    shared.set_retention_store(Store::new(dir.to_path_buf(), display));
    shared
}

/// Append one tool result and return the seq with the entry's raw.
fn capture_text(shared: &Session, content: &str) -> Seq {
    let call = ToolCall::new("bash", "b_1", serde_json::json!({}));
    let payload = Payload::tool_result(call.id, RawResult::text(content), WireState::Pending);
    let seq = shared.append_tool_result(1, payload, None, None).unwrap();
    assert!(
        shared.entry_at(seq).is_some(),
        "the result is durable at its seq"
    );
    seq
}

/// The raw the log holds for a result, with its wire.
fn raw_at(shared: &Session, seq: Seq) -> (RawResult, WireState) {
    let entry = shared.entry_at(seq).unwrap();
    match entry.payload {
        Payload::ToolResult { raw, wire, .. } => (raw, wire),
        other => panic!("expected a tool result at {seq}, got {other:?}"),
    }
}

#[test]
fn plan_stops_at_the_trigger() {
    let at = RawResult::text("x".repeat(RETAINED_TRIGGER_BYTES));
    assert!(
        plan_for(&at).is_none(),
        "at the trigger, the entry keeps the text"
    );
    let over = RawResult::text("x".repeat(RETAINED_TRIGGER_BYTES + 1));
    let plan = plan_for(&over).expect("above the trigger, retention plans");
    assert_eq!(plan.original_bytes, RETAINED_TRIGGER_BYTES + 1);
    assert_eq!(plan.omitted_bytes, 0);
}

#[test]
fn a_result_with_a_document_is_never_retained() {
    let mut raw = RawResult::text("x".repeat(RETAINED_TRIGGER_BYTES * 2));
    raw.document = Some(Box::new(UserContent::text("the answer")));
    assert!(
        plan_for(&raw).is_none(),
        "an ask reply's document is an answer, not output to page through"
    );
}

/// The preview keeps the first and last lines and counts what it leaves out:
/// `head … [n lines omitted] … tail`, one marker, no original numbering.
#[test]
fn preview_keeps_first_and_last_lines_and_counts_the_rest() {
    let body: String = (1..=25)
        .map(|i| format!("line {i}"))
        .collect::<Vec<_>>()
        .join("\n");
    let preview = preview_of(&body);
    assert!(preview.starts_with("line 1\nline 2\n"), "{preview}");
    assert!(preview.ends_with("line 24\nline 25"), "{preview}");
    assert!(preview.contains("… [5 lines omitted] …"), "{preview}");
    assert!(preview.len() <= PREVIEW_BYTES);
}

#[test]
fn a_short_output_has_no_marker() {
    let body = "a\nb\nc";
    assert_eq!(preview_of(body), "a\nb\nc");
    // Twenty lines fit whole: head and tail meet, nothing is left out.
    let twenty: String = (1..=20)
        .map(|i| i.to_string())
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(preview_of(&twenty), twenty);
}

/// Within the byte budget, whole lines go from the larger portion's inner
/// edge — ties from the tail — so both ends keep their place.
#[test]
fn an_overlong_preview_drops_whole_lines_from_the_larger_portion() {
    // Head lines are heavy; the tail is light. The head must shed lines until
    // the assembled preview fits, and the dropped lines join the count.
    let mut lines: Vec<String> = (1..=10).map(|_| "h".repeat(500)).collect();
    lines.push("tail".to_string());
    let body = lines.join("\n");
    let preview = preview_of(&body);
    assert!(preview.contains("tail"), "the light tail survives whole");
    let shown_head = preview.lines().filter(|l| l.starts_with('h')).count();
    assert!(
        shown_head < 10,
        "the heavy head shed lines: {shown_head} remain"
    );
    assert!(
        preview.contains("lines omitted] …"),
        "the dropped head lines are counted: {preview}"
    );
    assert!(preview.len() <= PREVIEW_BYTES);
}

/// One line over the whole budget is cut at a character boundary, not dropped:
/// the reader still sees where the output began or ended.
#[test]
fn a_single_huge_line_is_cut_not_dropped() {
    let body = "🦀".repeat(6000); // 4 bytes each: well over the preview budget
    let preview = preview_of(&body);
    assert!(preview.contains('🦀'), "whole crabs, never a split one");
    assert!(preview.len() <= PREVIEW_BYTES);
    assert_eq!(
        std::str::from_utf8(preview.as_bytes()),
        Ok(preview.as_str())
    );
}

/// A cut never splits a character, wherever it lands.
#[test]
fn char_prefix_stays_on_a_character_boundary() {
    let text = "abc🦀🦀🦀xyz";
    for limit in 0..=text.len() {
        let cut = char_prefix(text, limit);
        assert_eq!(std::str::from_utf8(cut.as_bytes()), Ok(cut));
    }
    assert_eq!(char_prefix(text, 4), "abc");
    assert_eq!(char_prefix(text, 5), "abc"); // the crab's first byte backs off
    assert_eq!(char_prefix(text, 100), text);
}

/// Past the ceiling the file holds the head, the entry counts the tail as
/// omitted, and the preview's tail comes from what the file holds — every
/// line the model sees is a line the file has.
#[test]
fn past_the_ceiling_the_preview_tail_comes_from_the_file_body() {
    // Lines of ~64 bytes, enough to pass the 2 MiB ceiling mid-stream.
    let lines: Vec<String> = (0..40_000)
        .map(|i| format!("{i:07} {}", "p".repeat(56)))
        .collect();
    let body = lines.join("\n");
    assert!(body.len() > RETAINED_FILE_LIMIT);
    let plan = plan_for(&RawResult::text(body)).expect("retention plans");
    let file_last = plan.file_body.lines().last().expect("the file holds lines");
    assert_eq!(
        plan.omitted_bytes,
        plan.original_bytes - plan.file_body.len()
    );
    let preview_tail = plan
        .preview
        .lines()
        .last()
        .expect("the preview holds lines");
    assert_eq!(
        preview_tail, file_last,
        "the preview's last line is the file's last line"
    );
    assert_eq!(
        std::str::from_utf8(plan.file_body.as_bytes()),
        Ok(plan.file_body.as_str())
    );
}

/// The full flow under the trigger: an ordinary entry, byte for byte.
#[test]
fn an_ordinary_result_is_unchanged() {
    let dir = tmpdir("ordinary");
    let shared = stored(&dir, ".efference/s/results");
    let text = "ordinary output";
    let (raw, _) = raw_at(&shared, capture_text(&shared, text));
    assert_eq!(raw.content, text);
    assert!(raw.retained.is_none());
    assert!(
        std::fs::read_dir(&dir)
            .expect("the store dir exists")
            .next()
            .is_none(),
        "nothing was saved"
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

/// The full flow above the trigger: the entry holds the preview, the file
/// holds the whole output, and the entry names the file as the model
/// addresses it.
#[test]
fn an_oversized_result_is_captured_as_a_preview_with_the_rest_saved() {
    let dir = tmpdir("oversized");
    let shared = stored(&dir, ".efference/s/results");
    // A noisy output with a distinctive failure in the middle — the shape the
    // corpus actually produces.
    let mut lines: Vec<String> = Vec::new();
    for i in 0..=300 {
        if i == 150 {
            lines.push("DISTINCTIVE FAILURE: the config did not load".to_string());
        } else {
            lines.push(format!("padding line {i} {}", "x".repeat(36)));
        }
    }
    let noisy = lines.join("\n");
    let seq = capture_text(&shared, &noisy);
    let (raw, _) = raw_at(&shared, seq);
    let retained = raw.retained.as_ref().expect("the entry records retention");
    assert_eq!(retained.original_bytes, noisy.len());
    assert_eq!(retained.omitted_bytes, 0);
    let SaveOutcome::Saved { path } = &retained.save else {
        panic!("the save succeeded: {:?}", retained.save)
    };
    assert_eq!(path, &format!(".efference/s/results/{seq}.txt"));
    assert!(
        !raw.content.contains("DISTINCTIVE FAILURE"),
        "the preview holds the ends, not the middle: {}",
        raw.content
    );
    assert!(raw.content.contains("padding line 0"));
    assert!(raw.content.contains("padding line 300"));
    // The file holds what the entry does not — recovered without rerunning.
    let saved = std::fs::read_to_string(dir.join(format!("{seq}.txt"))).unwrap();
    assert!(
        saved.contains("DISTINCTIVE FAILURE"),
        "the middle is on disk"
    );
    assert_eq!(saved, noisy, "masked whole, byte for byte");
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Masking is applied before anything is measured, previewed, or written:
/// the file and the entry hold the same masked bytes.
#[test]
fn the_saved_text_is_masked_before_the_write() {
    struct MasksSecret;
    impl PayloadMask for MasksSecret {
        fn mask_payload(&self, payload: &mut Payload) {
            if let Payload::ToolResult { raw, .. } = payload {
                raw.content = raw.content.replace("hunter2", "⟦redacted⟧");
            }
        }
    }
    let dir = tmpdir("masked");
    let (shared, _rx) = Session::in_memory();
    shared.log.lock().unwrap().set_masker(Arc::new(MasksSecret));
    shared.set_retention_store(Store::new(&dir, ".efference/s/results"));
    let noisy = format!(
        "{}{}",
        "hunter2\npadding\n",
        "x".repeat(RETAINED_TRIGGER_BYTES)
    );
    let seq = capture_text(&shared, &noisy);
    let (raw, _) = raw_at(&shared, seq);
    assert!(raw.content.contains("⟦redacted⟧"), "the entry is masked");
    let saved = std::fs::read_to_string(dir.join(format!("{seq}.txt"))).unwrap();
    assert!(
        saved.contains("⟦redacted⟧") && !saved.contains("hunter2"),
        "the file is masked: {saved}"
    );
    let retained = raw.retained.as_ref().unwrap();
    assert_eq!(
        retained.original_bytes,
        noisy.len() - "hunter2".len() + "⟦redacted⟧".len()
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

/// No store at all — a test or offline session: the preview still triages, and
/// the entry says the rest was not saved rather than naming a file that
/// isn't there.
#[test]
fn without_a_store_the_preview_still_tries() {
    let (shared, _rx) = Session::in_memory();
    let noisy = "x".repeat(RETAINED_TRIGGER_BYTES + 10);
    let (raw, _) = raw_at(&shared, capture_text(&shared, &noisy));
    let retained = raw.retained.as_ref().expect("retention is recorded");
    assert_eq!(retained.original_bytes, noisy.len());
    let SaveOutcome::NotSaved { reason } = &retained.save else {
        panic!("there is nowhere to save: {:?}", retained.save)
    };
    assert_eq!(reason, "no results directory for this session");
}

/// A save that cannot write still captures the preview and records the
/// error's text — the log records why, rather than leaving it to stderr.
#[test]
fn a_failed_save_records_the_error_and_keeps_the_preview() {
    let dir = tmpdir("failed-save");
    // A file where the store's directory should be: create_dir_all cannot succeed.
    let blocker = dir.join("results");
    std::fs::write(&blocker, b"occupied").unwrap();
    let shared = stored(&blocker, ".efference/s/results");
    let noisy = "y".repeat(RETAINED_TRIGGER_BYTES + 10);
    let (raw, _) = raw_at(&shared, capture_text(&shared, &noisy));
    let retained = raw.retained.as_ref().unwrap();
    let SaveOutcome::NotSaved { reason } = &retained.save else {
        panic!("the save could not run: {:?}", retained.save)
    };
    assert!(
        !reason.is_empty() && reason != "no results directory for this session",
        "the entry carries the write error's text: {reason}"
    );
    assert!(
        raw.content.contains('y') && raw.content.len() < noisy.len(),
        "the preview is what triages, and it is bounded: {}",
        raw.content.len()
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

/// The file is written before the entry that names it: a failed append after
/// a successful save leaves a file no entry references — an orphan the next
/// capture at that seq overwrites.
#[test]
fn a_failed_append_after_a_save_leaves_an_orphan_the_next_capture_owns() {
    let dir = tmpdir("orphan");
    let shared = stored(&dir, ".efference/s/results");
    *shared.fail_log_append.lock().unwrap() = Some("test: the append failed".into());
    let call = ToolCall::new("bash", "b_1", serde_json::json!({}));
    let payload = Payload::tool_result(
        call.id,
        RawResult::text("z".repeat(RETAINED_TRIGGER_BYTES + 1)),
        WireState::Pending,
    );
    let err = shared
        .append_tool_result(1, payload, None, None)
        .expect_err("the append was marked to fail");
    assert!(err.to_string().contains("test: the append failed"));
    // The save happened — a file exists that no entry names.
    assert!(dir.join("0.txt").exists(), "the orphan is on disk");
    assert!(shared.entry_at(0).is_none(), "no entry landed");
    // The next capture at that seq is the orphan's owner.
    let second = "w".repeat(RETAINED_TRIGGER_BYTES + 2);
    let seq = capture_text(&shared, &second);
    assert_eq!(seq, 0);
    let saved = std::fs::read_to_string(dir.join("0.txt")).unwrap();
    assert_eq!(saved, second, "the orphan was overwritten by its owner");
    std::fs::remove_dir_all(&dir).unwrap();
}
