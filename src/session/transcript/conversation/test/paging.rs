//! The `transcript` tool's pages (docs/control-api.md): the caps, the cut between
//! items, runs of pages, and the newest page.

use super::*;

/// The first forward page of a long catch-up: forty items, and the header names the
/// `since` that reads on.
#[test]
fn a_page_carries_forty_lines_and_names_what_follows() {
    let mut log = Fixture::new();
    for i in 0..50 {
        log.user(&format!("message {i}"), None);
    }
    let page = page(&log, &child(None));
    assert_eq!(
        page.next(),
        Some(Handle {
            seq: 40,
            call: None
        })
    );
    let (header, body) = page.text.split_once('\n').unwrap();
    assert_eq!(
        header,
        "transcript of child, seq 0–39: the first 40 lines; 10 lines follow \
         — since: 40"
    );
    assert_eq!(body.lines().next(), Some("0  operator: message 0"));
    assert_eq!(body.lines().last(), Some("39  operator: message 39"));

    // The page the header named: what follows, with nothing cut and no continuation.
    let rest = page_from(&log, 40, &child(None));
    assert_eq!(rest.next(), None);
    assert_eq!(
        rest.text,
        "transcript of child, seq 40–49\n\
         40  operator: message 40\n\
         41  operator: message 41\n\
         42  operator: message 42\n\
         43  operator: message 43\n\
         44  operator: message 44\n\
         45  operator: message 45\n\
         46  operator: message 46\n\
         47  operator: message 47\n\
         48  operator: message 48\n\
         49  operator: message 49\n"
    );
}

/// Consecutive catch-up pages cover the conversation once: no line repeats, none is
/// lost, and the caps hold on every page even where the cut falls inside a turn of
/// parallel calls.
#[test]
fn catch_up_pages_have_no_gaps_or_repeats() {
    let mut log = Fixture::new();
    // Thirty-eight single-line messages leave room for exactly one more item; the
    // turn after them renders three lines at one seq and the cut falls inside it,
    // between two of its calls.
    for i in 0..38 {
        log.user(&format!("m{i}"), None);
    }
    log.add(turn(
        "splitting.",
        vec![bash("toolu_1", "one", "go"), bash("toolu_2", "two", "go")],
    ));
    log.user("after", None);
    let reading = child(None);

    let pages: Vec<String> = run_of_pages(&log, &reading)
        .into_iter()
        .map(|page| page.text)
        .collect();
    assert_eq!(pages.len(), 2, "{pages:#?}");
    assert!(
        pages[0].starts_with(
            "transcript of child, seq 0–38: the first 40 lines; 2 lines follow \
             — since: 38.2\n"
        ),
        "{}",
        pages[0]
    );
    assert!(
        pages[1].contains("38.2  bash `two` — go → running"),
        "{}",
        pages[1]
    );
    let mut paged: Vec<&str> = pages.iter().flat_map(|t| t.lines().skip(1)).collect();
    let whole = whole(&log, &reading);
    let expected: Vec<&str> = whole.lines().skip(1).collect();
    assert_eq!(paged.len(), expected.len(), "{paged:#?}");
    paged.sort_unstable();
    let mut expected = expected;
    expected.sort_unstable();
    assert_eq!(paged, expected, "no gaps or repeats across pages");
}

/// An outcome that lands between two pages of a run is not lost. The run's later page
/// reads the window its first page fixed, so the outcome — after that window — is not
/// folded into a call's line the reader already has; the next run reads it on its own
/// line under the call's handle, once.
#[test]
fn an_outcome_landing_between_pages_reads_on_the_next_run() {
    let mut log = Fixture::new();
    for i in 0..38 {
        log.user(&format!("m{i}"), None);
    }
    log.add(turn(
        "splitting.",
        vec![bash("toolu_1", "one", "go"), bash("toolu_2", "two", "go")],
    ));
    log.user("after", None);
    let reading = child(None);
    let start = Handle { seq: 0, call: None };

    // The first page delivers 38.1 while it is running, and stops inside its entry.
    let first = page_resume(&log, start, &reading);
    assert_eq!(
        first.next(),
        Some(Handle {
            seq: 38,
            call: Some(2)
        })
    );
    assert!(
        first.text.contains("38.1  bash `one` — go → running\n"),
        "{}",
        first.text
    );

    // 38.1's result lands between the two reads, after the run's window.
    log.add(Payload::tool_result(
        "toolu_1",
        RawResult::text("done"),
        WireState::Raw,
    ));
    let second = page_in_run(
        &log,
        Handle {
            seq: 38,
            call: Some(2),
        },
        start,
        40,
        &reading,
    );
    assert_eq!(
        second.text,
        "transcript of child, seq 38–39\n\
         38.2  bash `two` — go → running\n\
         39  operator: after\n"
    );

    // The next run starts past the window, and the outcome states itself there.
    let third = page_from(&log, 40, &reading);
    assert_eq!(
        third.text,
        "transcript of child, seq 40\n\
         38.1  result: ok, it saw all of it\n"
    );
}

/// The byte cap cuts a page before its forty lines, and the header says so.
#[test]
fn a_page_stops_at_the_byte_cap() {
    let mut log = Fixture::new();
    for _ in 0..30 {
        log.user(&format!("{}\n", "x".repeat(200)), None);
    }
    let page = page(&log, &child(None));
    let (header, body) = page.text.split_once('\n').unwrap();
    assert_eq!(
        header,
        "transcript of child, seq 0–18: the first 19 lines, 4.0 KB; 11 lines follow \
         — since: 19"
    );
    assert_eq!(
        page.next(),
        Some(Handle {
            seq: 19,
            call: None
        })
    );
    assert!(
        body.lines()
            .last()
            .unwrap()
            .starts_with("18  operator: xxxxxxxxxx"),
        "{}",
        body.lines().last().unwrap()
    );
}

/// A line that cannot fit on an otherwise empty page is excerpted within the cap and
/// ends with its handle; the entry it belongs to opens in full by `seq`. A multibyte
/// character is not split.
#[test]
fn an_oversized_line_is_excerpted_within_the_cap() {
    let mut log = Fixture::new();
    log.user(&format!("{}é", "é".repeat(3000)), None);
    let page = page(&log, &child(None));
    // The log ends with the excerpted entry, so the page names nothing to continue
    // with; the excerpt's own handle is how the entry opens in full.
    assert_eq!(page.next(), None);
    let line = page.text.lines().nth(1).unwrap();
    assert!(line.starts_with("0  operator: éé"), "{line}");
    assert!(line.ends_with("… (seq 0 in full)"), "{line}");
    assert!(line.len() < PAGE_BYTES, "{} bytes", line.len());
    // The cut is on a character boundary: the body before the suffix is whole `é`s.
    let body = line
        .strip_suffix("… (seq 0 in full)")
        .and_then(|l| l.strip_prefix("0  operator: "))
        .unwrap();
    assert!(body.trim_end_matches('é').is_empty(), "{body}");

    log.user("next", None);
    // The next page starts past the excerpted entry: the cursor never stalls on it.
    let next = page_from(&log, 1, &child(None));
    assert_eq!(next.next(), None);
    assert_eq!(next.text, "transcript of child, seq 1\n1  operator: next\n");
}

/// An ASCII line far over the cap is excerpted so that it and its newline fit the
/// page's bytes.
#[test]
fn an_excerpt_and_its_newline_fit_the_byte_cap() {
    let mut log = Fixture::new();
    log.user(&"x".repeat(5000), None);
    let page = page(&log, &child(None));
    let body_bytes: usize = page.text.lines().skip(1).map(|l| l.len() + 1).sum();
    assert_eq!(body_bytes, PAGE_BYTES, "{}", page.text);
}

/// A page whose entries say nothing still names the seqs it read, as a route's window
/// does, at a forward page and at the newest end.
#[test]
fn a_page_of_mechanism_names_its_seqs() {
    let mut log = Fixture::new();
    log.user("hello", None);
    log.add(spot("toolu_1", Stance::Gate, "level 2: needs an approval"));
    let forward = page_from(&log, 1, &child(None));
    assert_eq!(
        forward.text,
        "transcript of child, seq 1\n(nothing said or done in this range)\n"
    );
    let entries = log.entries();
    let newest = render_tail_page(entries, &entries[1..], None, &child(None));
    assert_eq!(
        newest.text,
        "transcript of child, seq 1\n(nothing said or done in this range)\n"
    );
}

/// The first read is the newest page, and the header says how many lines came before.
#[test]
fn a_first_read_is_the_newest_page() {
    let mut log = Fixture::new();
    for i in 0..45 {
        log.user(&format!("m{i}"), None);
    }
    let page = newest(&log, None, &child(None));
    assert_eq!(page.next(), None);
    let (header, body) = page.text.split_once('\n').unwrap();
    assert_eq!(
        header,
        "transcript of child, seq 5–44: the last 40 lines; 5 lines before \
         — since: 0 reads from the start"
    );
    assert_eq!(body.lines().next(), Some("5  operator: m5"));
    assert_eq!(body.lines().last(), Some("44  operator: m44"));
}

/// An explicit tail selects from the newest end within the caps: the byte cap cuts it
/// back from the front, and the header says how many lines came before.
#[test]
fn an_explicit_tail_stays_within_the_page_caps() {
    let mut log = Fixture::new();
    for _ in 0..30 {
        log.user(&format!("{}\n", "x".repeat(200)), None);
    }
    let page = newest(&log, Some(40), &child(None));
    assert_eq!(page.next(), None);
    let (header, body) = page.text.split_once('\n').unwrap();
    assert_eq!(
        header,
        "transcript of child, seq 11–29: the last 19 lines, 4.0 KB; 11 lines before \
         — since: 0 reads from the start"
    );
    assert!(
        body.lines()
            .next()
            .unwrap()
            .starts_with("11  operator: xxxxxxxxxx")
    );
    assert!(
        body.lines()
            .last()
            .unwrap()
            .starts_with("29  operator: xxxxxxxxxx")
    );
}

/// A page's outcome line keeps what the session saw of a result and omits the result's
/// size — a partial triage selection names the lines it kept — the same words a
/// route's window reads.
#[test]
fn a_page_reads_the_outcome_the_route_reads() {
    let mut log = Fixture::new();
    log.add(turn(
        "",
        vec![bash("toolu_1", "cargo test", "run the tests")],
    ));
    log.add(Payload::tool_result(
        "toolu_1",
        RawResult::text(lines(120)),
        Triaged::new(Keep::Ranges(vec![(1, 3), (7, 7)]))
            .with_note("2 failures")
            .into(),
    ));
    let page = page(&log, &child(None));
    assert_eq!(
        page.text,
        // The one line is the call's, and the header names the entries its lines came
        // from; what the session saw merges in from wherever it landed in the log.
        "transcript of child, seq 0\n\
         0  bash `cargo test` — run the tests → ok, it saw 4 lines: 2 failures\n"
    );
    assert_eq!(page.next(), None);

    // No output and images stay with the outcome; the size goes.
    let mut other = Fixture::new();
    other.add(turn("", vec![bash("toolu_2", "true", "do nothing")]));
    other.add(Payload::tool_result(
        "toolu_2",
        RawResult::text(""),
        WireState::Raw,
    ));
    assert!(
        self::page(&other, &child(None))
            .text
            .contains("→ ok, no output\n")
    );
}

/// A decision's message rides its call's line wherever in the log the decision
/// landed, and the next page starts past the page's last line, so nothing repeats.
#[test]
fn a_page_pulls_a_decisions_message_in_with_it() {
    let mut log = Fixture::new();
    for i in 0..39 {
        log.user(&format!("m{i}"), None);
    }
    log.add(turn("", vec![bash("toolu_1", "rm -rf tmp", "clear it")]));
    log.add(spot("toolu_1", Stance::Gate, "level 3: destructive"));
    log.add(decision(
        "toolu_1",
        Approval::Redirect("use trash instead".into()),
        Some("session[parent]"),
    ));
    log.add(Payload::tool_result(
        "toolu_1",
        RawResult::error("Not run — the session went on under the message."),
        WireState::Raw,
    ));
    log.steer("use trash instead", Some("session[parent]"));
    log.user("ok", None);

    let page = page(&log, &child(None));
    assert_eq!(
        page.next(),
        Some(Handle {
            seq: 44,
            call: None
        })
    );
    assert!(
        page.text
            .contains("39  bash `rm -rf tmp` — clear it → denied by parent: use trash instead\n"),
        "{}",
        page.text
    );
    // The next page starts past the decision's message; it does not repeat it.
    let rest = page_from(&log, 44, &child(None));
    assert_eq!(rest.text, "transcript of child, seq 44\n44  operator: ok\n");
}

/// A redirect whose turn lands long after the decision: the call's line carries the
/// decision and its message wherever in the log they landed, and the message's turn
/// renders no line of its own on any page — said once, on the call's line.
#[test]
fn a_distant_redirect_reads_on_the_calls_line_once() {
    let mut log = Fixture::new();
    for i in 0..35 {
        log.user(&format!("m{i}"), None);
    }
    log.add(turn("", vec![bash("toolu_1", "rm -rf tmp", "clear it")]));
    log.add(spot("toolu_1", Stance::Gate, "level 3: destructive"));
    log.add(decision(
        "toolu_1",
        Approval::Redirect("use trash instead".into()),
        Some("session[parent]"),
    ));
    log.add(Payload::tool_result(
        "toolu_1",
        RawResult::error("Not run — the session went on under the message."),
        WireState::Raw,
    ));
    for i in 0..40 {
        log.user(&format!("later {i}"), None);
    }
    log.steer("use trash instead", Some("session[parent]"));
    log.user("after", None);
    let reading = child(None);

    // The page stops at its forty lines; the caps held.
    let page = page(&log, &reading);
    let (header, body) = page.text.split_once('\n').unwrap();
    assert_eq!(
        page.next(),
        Some(Handle {
            seq: 43,
            call: None
        })
    );
    assert_eq!(
        header,
        "transcript of child, seq 0–42: the first 40 lines; 37 lines follow \
         — since: 43"
    );
    assert!(
        body.contains("35  bash `rm -rf tmp` — clear it → denied by parent: use trash instead\n"),
        "{}",
        page.text
    );

    // Across a run's pages the message says itself once: on the call's line, never
    // as a line of its own.
    let said: usize = run_of_pages(&log, &reading)
        .iter()
        .map(|p| p.text.matches("use trash instead").count())
        .sum();
    assert_eq!(
        said, 1,
        "the redirect's message says itself once across a run"
    );
}

/// The same, for an allow's note: the note rides the allow's call line wherever in
/// the log its turn landed, and says itself once across the pages.
#[test]
fn a_distant_allow_note_reads_on_the_calls_line_once() {
    let mut log = Fixture::new();
    for i in 0..35 {
        log.user(&format!("m{i}"), None);
    }
    log.add(turn(
        "",
        vec![bash("toolu_1", "cargo test", "run the tests")],
    ));
    log.add(spot("toolu_1", Stance::Gate, "level 2: needs an approval"));
    log.add(allow_noted("toolu_1", Some("session[parent]"), "sub-note"));
    log.add(Payload::tool_result(
        "toolu_1",
        RawResult::text("a\nb"),
        WireState::Raw,
    ));
    // The note's turn lands forty entries after the allow that names it.
    for i in 0..40 {
        log.user(&format!("later {i}"), None);
    }
    log.user_as("run it with --quiet", Some("session[parent]"), "sub-note");
    log.user("after", None);
    let reading = child(None);

    let page = page(&log, &reading);
    let (header, body) = page.text.split_once('\n').unwrap();
    assert_eq!(
        page.next(),
        Some(Handle {
            seq: 43,
            call: None
        })
    );
    assert_eq!(
        header,
        "transcript of child, seq 0–42: the first 40 lines; 37 lines follow \
         — since: 43"
    );
    assert!(
        body.contains(
            "35  bash `cargo test` — run the tests → allowed by parent, with \
             \"run it with --quiet\" → ok, it saw all of it\n"
        ),
        "{}",
        page.text
    );

    let said: usize = run_of_pages(&log, &reading)
        .iter()
        .map(|p| p.text.matches("--quiet").count())
        .sum();
    assert_eq!(said, 1, "the allow's note says itself once across a run");
}

/// An allow's note that lands after the run of pages that read its decision is not
/// lost: the next run reads it on its own line, under its sender.
#[test]
fn an_allow_note_after_the_run_reads_on_the_next_one() {
    let mut log = Fixture::new();
    log.add(turn(
        "",
        vec![bash("toolu_1", "cargo test", "run the tests")],
    ));
    log.add(spot("toolu_1", Stance::Gate, "level 2: needs an approval"));
    log.add(allow_noted("toolu_1", Some("session[parent]"), "sub-note"));
    log.add(Payload::tool_result(
        "toolu_1",
        RawResult::text("a\nb"),
        WireState::Raw,
    ));
    let reading = child(None);
    let first = page(&log, &reading);
    assert_eq!(
        first.text,
        "transcript of child, seq 0\n\
         0  bash `cargo test` — run the tests → allowed by parent → ok, it saw all of it\n"
    );

    log.user_as("run it with --quiet", Some("session[parent]"), "sub-note");
    let next = page_from(&log, 4, &reading);
    assert_eq!(
        next.text,
        "transcript of child, seq 4\n4  parent: run it with --quiet\n"
    );
}

/// A cut that cannot name its position — inside an entry's lines that name no call,
/// a message and its attachment — backs up to the entry: it starts the next page
/// whole, so no line repeats and none is lost.
#[test]
fn a_cut_inside_an_entry_backs_up_to_the_entry() {
    use crate::record::log::attachment::{Arrival, Kind};
    let mut log = Fixture::new();
    for i in 0..39 {
        log.user(&format!("m{i}"), None);
    }
    log.submitted(
        Payload::User(vec![
            ContentBlock::Text("here".into()),
            ContentBlock::Attachment(Arrival {
                name: "shot.png".into(),
                path: "att/composer/shot.png".into(),
                kind: Kind::Binary { bytes: 3 },
            }),
        ]),
        None,
    );
    log.user("after", None);
    let reading = child(None);

    // The page ends before the entry it cannot name a position inside; the entry
    // starts the next page whole.
    let page = page(&log, &reading);
    let (header, body) = page.text.split_once('\n').unwrap();
    assert_eq!(
        page.next(),
        Some(Handle {
            seq: 39,
            call: None
        })
    );
    assert_eq!(
        header,
        "transcript of child, seq 0–38: the first 39 lines; 3 lines follow \
         — since: 39"
    );
    assert_eq!(body.lines().count(), 39, "{header}");

    let rest = page_resume(
        &log,
        Handle {
            seq: 39,
            call: None,
        },
        &reading,
    );
    assert_eq!(rest.next(), None);
    assert_eq!(
        rest.text,
        "transcript of child, seq 39–40\n\
         39  operator: here\n\
         39  operator attached att/composer/shot.png\n\
         40  operator: after\n"
    );
}

/// An entry that overruns an otherwise empty page — the cut backing up to it lands
/// at nothing — keeps the lines that fit, and the cursor moves past it: the rest of
/// the entry opens in full by seq, never stalling the reader on it.
#[test]
fn an_entry_that_overruns_the_page_hands_its_rest_to_the_zoom() {
    use crate::record::log::attachment::{Arrival, Kind};
    let mut log = Fixture::new();
    log.submitted(
        Payload::User(vec![
            ContentBlock::Text("x".repeat(4060)),
            ContentBlock::Attachment(Arrival {
                name: "big.bin".into(),
                path: "att/composer/big.bin".into(),
                kind: Kind::Binary { bytes: 9 },
            }),
        ]),
        None,
    );
    log.user("after", None);
    let reading = child(None);

    // The message's line rides within the cap and the attachment line does not fit
    // beside it; the page names where the cursor moves and where the rest opens.
    let page = page(&log, &reading);
    let (header, body) = page.text.split_once('\n').unwrap();
    assert_eq!(page.next(), Some(Handle { seq: 1, call: None }));
    assert_eq!(
        header,
        "transcript of child, seq 0: the first 1 line, 4.0 KB; the rest of seq 0 \
         opens in full by seq — since: 1"
    );
    assert_eq!(body.lines().count(), 1, "{header}");

    // The cursor moved past the oversized entry: the next page starts after it.
    let rest = page_resume(&log, Handle { seq: 1, call: None }, &reading);
    assert_eq!(
        rest.text,
        "transcript of child, seq 1\n1  operator: after\n"
    );
}

/// A turn whose own lines run past a page — a batch of parallel calls — pages within
/// its own sequence: the cut falls between two of its calls, the header names the
/// call that opens the next page by its `seq.n` handle, and both caps hold on every
/// page. Each call and its outcome says itself exactly once, merged into the call's
/// line.
#[test]
fn a_batch_bigger_than_a_page_pages_within_its_own_sequence() {
    let mut log = Fixture::new();
    for i in 0..10 {
        log.user(&format!("m{i}"), None);
    }
    let calls: Vec<ToolCall> = (0..45)
        .map(|i| {
            bash(
                &format!("toolu_{i}"),
                &format!("cmd {i}"),
                &format!("fan out across the whole tree and report back, call {i}"),
            )
        })
        .collect();
    log.add(turn("Fan out.", calls));
    for i in 0..45 {
        log.add(Payload::tool_result(
            format!("toolu_{i}"),
            RawResult::text("ok"),
            WireState::Raw,
        ));
    }
    log.user("after", None);
    let reading = child(None);

    // The first page runs to its item cap and stops between two of the batch's
    // calls; the header names the call that opens the next page.
    let first = page(&log, &reading);
    let (header, body) = first.text.split_once('\n').unwrap();
    assert_eq!(
        first.next(),
        Some(Handle {
            seq: 10,
            call: Some(30)
        })
    );
    assert_eq!(
        header,
        "transcript of child, seq 0–10: the first 40 lines; 17 lines follow \
         — since: 10.30"
    );
    assert_eq!(body.lines().count(), 40, "{header}");
    assert!(body.contains("10  child: Fan out.\n"), "{header}");
    assert!(
        body.contains("10.1  bash `cmd 0` — fan out across the whole tree and report back, call 0 → ok, it saw all of it\n"),
        "{header}"
    );
    assert!(
        body.lines()
            .last()
            .unwrap()
            .starts_with("10.29  bash `cmd 28`"),
        "{header}"
    );

    // The page the header named, in the run's window: the batch's rest with outcomes
    // merged, then the line after the batch.
    let rest = page_in_run(
        &log,
        Handle {
            seq: 10,
            call: Some(30),
        },
        Handle { seq: 0, call: None },
        57,
        &reading,
    );
    let (rest_header, rest_body) = rest.text.split_once('\n').unwrap();
    assert_eq!(rest.next(), None);
    assert_eq!(rest_header, "transcript of child, seq 10–56");
    assert_eq!(rest_body.lines().count(), 17, "{}", rest.text);
    assert!(
        rest_body
            .lines()
            .next()
            .unwrap()
            .starts_with("10.30  bash `cmd 29`"),
        "{}",
        rest.text
    );
    assert!(
        rest.text.ends_with("56  operator: after\n"),
        "{}",
        rest.text
    );

    // Every page is within both caps, and every call says itself exactly once.
    let mut paged = String::new();
    for p in run_of_pages(&log, &reading) {
        let lines = p.text.lines().count() - 1;
        assert!(lines <= PAGE_ITEMS, "{lines} lines on a page");
        let body_bytes: usize = p.text.lines().skip(1).map(|l| l.len() + 1).sum();
        assert!(body_bytes <= PAGE_BYTES, "{body_bytes} B on a page");
        paged.push_str(&p.text);
    }
    for i in 0..45 {
        assert_eq!(
            paged.matches(&format!("10.{} ", i + 1)).count(),
            1,
            "call {i} says itself once"
        );
    }
}

/// The newest page selects from the newest end within the caps: a batch at the
/// newest end shows the calls that fit, cut between calls, and an explicit tail
/// takes exactly the lines it names. A newer line after the batch is what the caps
/// keep instead.
#[test]
fn the_newest_page_selects_its_lines_within_the_caps() {
    let mut log = Fixture::new();
    for i in 0..5 {
        log.user(&format!("m{i}"), None);
    }
    let calls: Vec<ToolCall> = (0..45)
        .map(|i| {
            bash(
                &format!("toolu_{i}"),
                &format!("cmd {i}"),
                "fan out across the whole tree and report back in detail",
            )
        })
        .collect();
    log.add(turn("Fan out.", calls));
    for i in 0..45 {
        log.add(Payload::tool_result(
            format!("toolu_{i}"),
            RawResult::text("ok"),
            WireState::Raw,
        ));
    }
    let reading = child(None);

    // The newest page: the byte cap is what binds — the item cap's 40 lines would
    // carry 4191 bytes — so the last 39 lines are the batch's calls 5.7 through
    // 5.45, outcomes merged, all from the one entry the lines name.
    let page = newest(&log, None, &reading);
    let (header, body) = page.text.split_once('\n').unwrap();
    assert_eq!(page.next(), None);
    assert_eq!(
        header,
        "transcript of child, seq 5: the last 39 lines, 4.0 KB; 12 lines before \
         — since: 0 reads from the start"
    );
    assert_eq!(body.lines().count(), 39, "{header}");
    assert!(
        body.lines()
            .next()
            .unwrap()
            .starts_with("5.7  bash `cmd 6`")
    );
    assert!(
        body.lines()
            .last()
            .unwrap()
            .starts_with("5.45  bash `cmd 44`")
    );

    // An explicit tail takes exactly the lines it names, within the caps.
    let tailed = newest(&log, Some(10), &reading);
    let (tailed_header, tailed_body) = tailed.text.split_once('\n').unwrap();
    assert_eq!(
        tailed_header,
        "transcript of child, seq 5: the last 10 lines; 41 lines before \
         — since: 0 reads from the start"
    );
    assert_eq!(tailed_body.lines().count(), 10, "{tailed_header}");
    assert!(
        tailed_body
            .lines()
            .next()
            .unwrap()
            .starts_with("5.36  bash `cmd 35`"),
        "{tailed_header}"
    );
    assert!(tailed_body.lines().last().unwrap().starts_with("5.45 "));

    // A newer line after the batch is what the caps keep: the selection is trimmed
    // from the front by whole items — the newest calls and the newer line stay —
    // and the header says how many lines came before.
    log.user("after", None);
    let trimmed = newest(&log, None, &reading);
    assert_eq!(trimmed.next(), None);
    let (trimmed_header, trimmed_body) = trimmed.text.split_once('\n').unwrap();
    assert_eq!(
        trimmed_header,
        "transcript of child, seq 5–51: the last 39 lines, 3.9 KB; 13 lines before \
         — since: 0 reads from the start"
    );
    assert_eq!(trimmed_body.lines().count(), 39, "{trimmed_header}");
    assert!(
        trimmed_body
            .lines()
            .next()
            .unwrap()
            .starts_with("5.8  bash `cmd 7`"),
        "{trimmed_header}"
    );
    assert!(
        trimmed.text.ends_with("51  operator: after\n"),
        "{}",
        trimmed.text
    );
}
