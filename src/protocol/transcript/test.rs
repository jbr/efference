use super::*;

const RENDERED: &str = "transcript of child, seq 5–9\n5  child: done\n";
const CUT: &str = "transcript of child, seq 60–99: the last 40 lines; 12 lines before \
                   — since: 0 reads from the start\n5  child: done\n";

/// The handle `seq`, or `seq.n`.
fn at(seq: Seq, call: Option<usize>) -> Handle {
    Handle { seq, call }
}

/// A cursor at the start of entry `seq`, between runs of pages.
fn next(seq: Seq) -> PageStart {
    PageStart::from(at(seq, None))
}

/// A reader with no cursor gets the tail of the conversation; the render's header says
/// what was cut and the plan adds that it is the first read. The cursor lands past the
/// last seq.
#[test]
fn a_first_read_is_the_tail() {
    let plan = ReadPlan::new(None, None, None, Some(99));
    assert_eq!(
        (plan.since, plan.before, plan.tail),
        (None, Some(100), Some(FIRST_READ_TAIL))
    );
    assert_eq!(plan.cursor_after(CUT, None), Some(next(100)));
    assert_eq!(
        plan.framed("transcript of child", CUT.into()),
        "transcript of child, seq 60–99: the last 40 lines; 12 lines before \
         — since: 0 reads from the start (your first read)\n5  child: done\n"
    );

    let short = ReadPlan::new(None, None, None, Some(9));
    assert_eq!(
        short.framed("transcript of child", RENDERED.into()),
        "transcript of child, seq 5–9 (your first read)\n5  child: done\n"
    );
}

/// A reader with a cursor reads what came after it, and the cursor moves past the end.
#[test]
fn a_later_read_is_what_is_new() {
    let plan = ReadPlan::new(Some(next(5)), None, None, Some(9));
    assert_eq!(
        (plan.since, plan.window_start, plan.before, plan.tail),
        (Some(at(5, None)), None, Some(10), None)
    );
    assert_eq!(plan.cursor_after(RENDERED, Some(next(5))), Some(next(10)));
    assert_eq!(
        plan.framed("transcript of child", RENDERED.into()),
        "transcript of child, new since your last read: seq 5–9\n5  child: done\n"
    );

    let nothing = ReadPlan::new(Some(next(10)), None, None, Some(9));
    assert_eq!(
        nothing.cursor_after("transcript of child (no entries)\n", Some(next(10))),
        Some(next(10))
    );
    assert_eq!(
        nothing.framed(
            "transcript of child",
            "transcript of child (no entries)\n".into()
        ),
        "transcript of child: nothing new since your last read (seq 9)\n"
    );
}

/// An explicit window is read as asked and keeps the render's own header. It moves the
/// cursor only when it starts at or before it: a `since` past the cursor or a `tail`
/// leaves out what lies between, and the cursor stays for the next default read.
#[test]
fn an_asked_window_moves_the_cursor_only_from_it() {
    let behind = ReadPlan::new(Some(next(7)), Some(at(5, None)), None, Some(9));
    assert_eq!(
        (behind.since, behind.window_start, behind.tail),
        (Some(at(5, None)), None, None)
    );
    assert_eq!(behind.cursor_after(RENDERED, Some(next(7))), Some(next(10)));
    assert_eq!(
        behind.framed("transcript of child", RENDERED.into()),
        RENDERED
    );

    // Past the cursor: what lies between was not delivered.
    let ahead = ReadPlan::new(Some(next(3)), Some(at(5, None)), None, Some(9));
    assert_eq!(ahead.cursor_after(RENDERED, Some(next(3))), Some(next(3)));

    // A tail peeks at the newest end and leaves a cursor where it was; with no cursor
    // it sets one, as a first read does.
    let tail = ReadPlan::new(Some(next(3)), None, Some(3), Some(9));
    assert_eq!(tail.cursor_after(CUT, Some(next(3))), Some(next(3)));
    let first = ReadPlan::new(None, None, Some(3), Some(9));
    assert_eq!(first.cursor_after(CUT, None), Some(next(10)));
    let first_since = ReadPlan::new(None, Some(at(5, None)), None, Some(9));
    assert_eq!(first_since.cursor_after(RENDERED, None), Some(next(10)));

    // A window past the end returns nothing, and leaves the cursor where it was.
    let past = ReadPlan::new(Some(next(3)), Some(at(12, None)), None, Some(9));
    assert_eq!(past.cursor_after(RENDERED, Some(next(3))), Some(next(3)));
}

/// A page cut before the window's end names the `since` that continues it in its
/// header, and the cursor stops at that page rather than past the window: the reader
/// advances through what was delivered, not what was selected. The default read's
/// header keeps the page's own facts under the reader's framing.
#[test]
fn a_page_moves_the_cursor_through_what_it_delivered() {
    let plan = ReadPlan::new(Some(next(5)), None, None, Some(99));
    let page = "transcript of child, seq 5–44: the first 40 lines; 55 lines follow \
                — since: 45\n5  child: done\n";
    assert_eq!(continuation(page), Some(at(45, None)));
    let continued = PageStart {
        at: at(45, None),
        window: Some(PageWindow {
            start: at(5, None),
            before: 100,
        }),
    };
    assert_eq!(plan.cursor_after(page, Some(next(5))), Some(continued));
    assert_eq!(
        plan.framed("transcript of child", page.into()),
        "transcript of child, new since your last read: seq 5–44: the first 40 lines; \
         55 lines follow — since: 45\n5  child: done\n"
    );

    // A page through the window's end has no continuation, and the cursor moves past
    // the end.
    let whole = "transcript of child, seq 5–99\n5  child: done\n";
    assert_eq!(continuation(whole), None);
    assert_eq!(plan.cursor_after(whole, Some(next(5))), Some(next(100)));
}

/// A default read that continues a run of pages reads the window the run's first page
/// fixed — where the run began, and the log's end then — even after the log has grown;
/// the run's last page moves the cursor past that end, where the next run begins.
#[test]
fn a_run_of_pages_keeps_its_window() {
    let cursor = PageStart {
        at: at(45, None),
        window: Some(PageWindow {
            start: at(5, None),
            before: 100,
        }),
    };
    let plan = ReadPlan::new(Some(cursor), None, None, Some(120));
    assert_eq!(
        (plan.since, plan.window_start, plan.before, plan.tail),
        (Some(at(45, None)), Some(at(5, None)), Some(100), None)
    );
    let more = "transcript of child, seq 45–84: the first 40 lines; 15 lines follow \
                — since: 85\n45  child: done\n";
    assert_eq!(
        plan.cursor_after(more, Some(cursor)),
        Some(PageStart {
            at: at(85, None),
            ..cursor
        })
    );
    let last = "transcript of child, seq 85–99\n85  child: done\n";
    assert_eq!(plan.cursor_after(last, Some(cursor)), Some(next(100)));

    // Passing the handle the last page ended with continues the run; any other
    // `since` starts a run of its own, over the log as it is now.
    let named = ReadPlan::new(Some(cursor), Some(at(45, None)), None, Some(120));
    assert_eq!(
        (named.since, named.window_start, named.before),
        (Some(at(45, None)), Some(at(5, None)), Some(100))
    );
    let elsewhere = ReadPlan::new(Some(cursor), Some(at(46, None)), None, Some(120));
    assert_eq!(
        (elsewhere.window_start, elsewhere.before),
        (None, Some(121))
    );
}

/// A page that cut inside an entry's calls continues by the call's `seq.n` handle, and
/// the next default read resumes there, in the same window.
#[test]
fn a_page_cut_inside_an_entry_continues_by_the_calls_handle() {
    let page = "transcript of child, seq 7: the first 40 lines; 6 lines follow \
                — since: 7.40\n7.1  bash `one`\n";
    assert_eq!(continuation(page), Some(at(7, Some(40))));
    let plan = ReadPlan::new(Some(next(7)), None, None, Some(99));
    let continued = PageStart {
        at: at(7, Some(40)),
        window: Some(PageWindow {
            start: at(7, None),
            before: 100,
        }),
    };
    assert_eq!(plan.cursor_after(page, Some(next(7))), Some(continued));
    let resumed = ReadPlan::new(Some(continued), None, None, Some(99));
    assert_eq!(
        (resumed.since, resumed.window_start),
        (Some(at(7, Some(40))), Some(at(7, None)))
    );
    // Positions order the places a page can start: an entry's start, then its calls.
    assert!(at(7, None).position() < at(7, Some(1)).position());
    assert!(at(7, Some(40)).position() < at(8, None).position());
}

/// A tail cut's `— since: 0 reads from the start` reads backward, and is not a
/// continuation.
#[test]
fn a_tail_cut_names_no_continuation() {
    assert_eq!(continuation(CUT), None);
    let plan = ReadPlan::new(None, None, None, Some(99));
    assert_eq!(plan.cursor_after(CUT, None), Some(next(100)));
}

/// An empty log has nothing to frame and no cursor to set.
#[test]
fn an_empty_log() {
    let plan = ReadPlan::new(None, None, None, None);
    assert_eq!(plan.before, None);
    assert_eq!(plan.cursor_after(RENDERED, None), None);
    let empty = "transcript of child (no entries)\n";
    assert_eq!(plan.framed("transcript of child", empty.into()), empty);
}
