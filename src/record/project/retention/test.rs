use super::*;
use crate::record::log::{Keep, RawResult, Resumed, Timestamp, Triaged};

/// A tool result of `lines` numbered lines, under the given verdict.
fn result(seq: u64, lines: usize, wire: WireState) -> LogEntry {
    let content = (1..=lines)
        .map(|i| format!("line {i}"))
        .collect::<Vec<_>>()
        .join("\n");
    LogEntry::new(
        seq,
        Payload::tool_result(format!("call_{seq}"), RawResult::text(content), wire),
    )
    .with_at(Timestamp(1000 + seq))
}

/// The two shapes of one session's log (docs/triage.md): a result whose
/// verdict rides its own entry — logs that predate capture, and every
/// fixture — and a result captured `Pending` with the verdict appended after it. Which
/// one wrote the session is not something the ratio may depend on.
#[test]
fn a_captured_result_counts_as_the_same_result_logged_with_its_verdict() {
    let verdict = WireState::from(Triaged::new(Keep::Ranges(vec![(1, 10), (91, 100)])));
    let decided = [result(0, 100, verdict.clone())];

    let direct = Retention::of(&decided);

    let captured = [
        result(0, 100, WireState::Pending),
        verdict_for(1, 0, verdict),
    ];

    let deferred = Retention::of(&captured);

    assert_eq!(direct, deferred);
    assert_eq!((direct.kept_lines, direct.shown_lines), (20, 100));
}

/// The verdict decides a captured result; one naming a result already logged with a
/// final wire is not a second decision, and does not count again.
#[test]
fn a_verdict_for_an_already_decided_result_does_not_count_twice() {
    let verdict = WireState::from(Triaged::new(Keep::Ranges(vec![(1, 10)])));
    let log = [result(0, 100, verdict.clone()), verdict_for(1, 0, verdict)];

    let r = Retention::of(&log);

    assert_eq!((r.kept_lines, r.shown_lines), (10, 100));
}

/// A result whose verdict is still in flight counts as nothing yet: no ratio is
/// better than one built on an undecided line count.
#[test]
fn a_result_awaiting_its_verdict_counts_as_nothing() {
    let log = [result(0, 100, WireState::Pending)];
    let r = Retention::of(&log);
    assert_eq!(r, Retention::default());
    assert_eq!(r.ratio(), None);
}

/// The `ResultVerdict` a captured result waits for (docs/triage.md).
fn verdict_for(seq: u64, for_result: u64, wire: WireState) -> LogEntry {
    LogEntry::new(seq, Payload::result_verdict(for_result, wire)).with_at(Timestamp(1000 + seq))
}

#[test]
fn nothing_folded_has_no_ratio() {
    // Zero shown is *unknown*, not 0% — the sidebar renders it as absent.
    assert_eq!(Retention::default().ratio(), None);
}

#[test]
fn ranges_sum_across_results() {
    let log = [
        result(
            0,
            100,
            WireState::from(Triaged::new(Keep::Ranges(vec![(1, 10), (91, 100)]))),
        ),
        result(1, 100, WireState::from(Triaged::new(Keep::All))),
    ];
    let r = Retention::of(&log);
    assert_eq!(r.kept_lines, 120);
    assert_eq!(r.shown_lines, 200);
    assert_eq!(r.ratio(), Some(0.6));
}

#[test]
fn kept_lines_match_the_rendered_selection() {
    // The one invariant worth pinning: this must not become a second definition of
    // "kept" that drifts from what the transcript's gutter shows.
    let entry = result(
        0,
        50,
        WireState::from(Triaged::new(Keep::Ranges(vec![(5, 9), (20, 20)]))),
    );
    let Payload::ToolResult { raw, wire, .. } = &entry.payload else {
        unreachable!()
    };
    let WireState::Triaged(Triaged { keep, .. }) = wire else {
        unreachable!()
    };
    let r = Retention::of(std::slice::from_ref(&entry));
    assert_eq!(
        r.kept_lines as usize,
        selection(&raw.content, keep).numbered_lines().len()
    );
}

#[test]
fn overlapping_ranges_are_not_double_counted() {
    // The verdict is normalized before counting, as it is before rendering — a model
    // that writes `1-10,5-15` kept 15 lines, not 25.
    let entry = result(
        0,
        100,
        WireState::from(Triaged::new(Keep::Ranges(vec![(1, 10), (5, 15)]))),
    );
    let r = Retention::of(std::slice::from_ref(&entry));
    assert_eq!(r.kept_lines, 15);
}

#[test]
fn a_withheld_result_is_counted_apart_from_the_ratio() {
    // A failed gate must not read as excellent compression.
    let log = [
        result(
            0,
            100,
            WireState::from(Triaged::new(Keep::Ranges(vec![(1, 50)]))),
        ),
        result(
            1,
            900,
            WireState::TriageFailed {
                why: "transport".into(),
            },
        ),
    ];
    let r = Retention::of(&log);
    assert_eq!(r.withheld, 1);
    assert_eq!((r.kept_lines, r.shown_lines), (50, 100));
    assert_eq!(r.ratio(), Some(0.5));
}

#[test]
fn untriaged_and_elided_results_contribute_nothing() {
    let log = [
        result(0, 100, WireState::Raw),
        result(1, 100, WireState::Elided),
    ];
    let r = Retention::of(&log);
    assert_eq!(r, Retention::default());
}

#[test]
fn lines_past_the_cap_are_truncated_not_dropped_silently() {
    // Beyond the cap the lines were never offered, so they belong to neither side of
    // the ratio — but they are reported, not silently absent.
    let entry = result(
        0,
        super::super::TRIAGE_LINE_CAP + 25,
        WireState::from(Triaged::new(Keep::All)),
    );
    let r = Retention::of(std::slice::from_ref(&entry));
    assert_eq!(r.shown_lines as usize, super::super::TRIAGE_LINE_CAP);
    assert_eq!(r.kept_lines as usize, super::super::TRIAGE_LINE_CAP);
    assert_eq!(r.truncated_lines, 25);
    assert_eq!(r.ratio(), Some(1.0));
}

/// A log whose rolled-back span holds a counted result and a captured result with its
/// verdict, between two results that stay on the wire.
fn log_with_a_rolled_back_span() -> Vec<LogEntry> {
    let keep_ten = || WireState::from(Triaged::new(Keep::Ranges(vec![(1, 10)])));
    vec![
        result(0, 100, keep_ten()),
        result(1, 100, keep_ten()),
        result(2, 100, WireState::Pending),
        verdict_for(3, 2, keep_ten()),
        LogEntry::new(
            4,
            Payload::Resumed(Resumed::new(1).with_resumes_after(Some(0))),
        )
        .with_at(Timestamp(1004)),
        result(5, 50, WireState::from(Triaged::new(Keep::All))),
    ]
}

/// Every way of cutting `log` into two consecutive chunks, folded in turn, equals the
/// fold of the whole log.
fn assert_chunking_changes_nothing(log: &[LogEntry]) {
    let whole = Retention::of(log);
    for cut in 0..=log.len() {
        let mut fold = RetentionFold::default();
        fold.advance(&log[..cut]);
        assert_eq!(fold.advance(log), whole, "cut at {cut}");
    }
    let mut fold = RetentionFold::default();
    let last = (1..=log.len()).map(|end| fold.advance(&log[..end])).last();
    assert_eq!(last, Some(whole), "one entry at a time");
}

/// The projection takes the first verdict for a result and ignores the rest
/// (`later_verdict_cannot_change_an_accepted_prefix`), so the result counts once, with
/// the first verdict's wire.
#[test]
fn two_verdicts_for_one_result_count_once_with_the_first() {
    let first = WireState::from(Triaged::new(Keep::Ranges(vec![(1, 10)])));
    let second = WireState::from(Triaged::new(Keep::All));
    let log = [
        result(0, 100, WireState::Pending),
        verdict_for(1, 0, first),
        verdict_for(2, 0, second),
    ];

    let r = Retention::of(&log);
    assert_eq!((r.kept_lines, r.shown_lines), (10, 100));
    assert_chunking_changes_nothing(&log);
}

/// A verdict that is itself `Pending` applies to nothing, so a final verdict after it
/// still counts (the projection's rule, `result_verdicts`).
#[test]
fn a_pending_verdict_does_not_use_up_the_result() {
    let log = [
        result(0, 100, WireState::Pending),
        verdict_for(1, 0, WireState::Pending),
        verdict_for(2, 0, WireState::from(Triaged::new(Keep::All))),
    ];
    let r = Retention::of(&log);
    assert_eq!((r.kept_lines, r.shown_lines), (100, 100));
    assert_chunking_changes_nothing(&log);
}

/// A verdict applies to a result captured before it; one for a later seq is not
/// resolved by the projection, and does not count.
#[test]
fn a_verdict_naming_a_later_result_does_not_count() {
    let log = [
        verdict_for(0, 1, WireState::from(Triaged::new(Keep::All))),
        result(1, 100, WireState::Pending),
    ];
    assert_eq!(Retention::of(&log), Retention::default());
}

/// Results in a span a `Resumed` entry rolled back are not on the wire, so they are
/// not counted — whether they carry their own wire or were decided by a verdict.
#[test]
fn results_in_a_rolled_back_span_are_not_counted() {
    let log = log_with_a_rolled_back_span();
    let r = Retention::of(&log);
    // Results 0 (10 of 100) and 5 (50 of 50) survive; 1, 2 and 3 were rolled back.
    assert_eq!((r.kept_lines, r.shown_lines), (60, 150));
    assert_chunking_changes_nothing(&log);
}

/// A `Resumed` entry that arrives after entries were already counted restarts the
/// fold, so a result it rolls back is no longer in the totals.
#[test]
fn a_later_resumed_entry_removes_what_it_rolled_back() {
    let log = log_with_a_rolled_back_span();
    let mut fold = RetentionFold::default();
    let before = fold.advance(&log[..4]);
    assert_eq!((before.kept_lines, before.shown_lines), (30, 300));
    let after = fold.advance(&log);
    assert_eq!((after.kept_lines, after.shown_lines), (60, 150));
}

#[test]
fn folding_incrementally_equals_folding_the_whole_span() {
    // What lets the daemon keep a cursor instead of rewalking the log each poll.
    let log = [
        result(
            0,
            40,
            WireState::from(Triaged::new(Keep::Ranges(vec![(1, 10)]))),
        ),
        result(1, 60, WireState::from(Triaged::new(Keep::None))),
        result(
            2,
            10,
            WireState::TriageFailed {
                why: "retries exhausted".into(),
            },
        ),
        result(3, 80, WireState::from(Triaged::new(Keep::All))),
        result(4, 20, WireState::Pending),
        verdict_for(5, 4, WireState::from(Triaged::new(Keep::All))),
        verdict_for(6, 4, WireState::from(Triaged::new(Keep::None))),
    ];
    assert_chunking_changes_nothing(&log);
}
