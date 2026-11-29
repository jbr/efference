use super::*;

/// Ten-byte lines (`xxxxxxxxx\n`) — a stream of known-size lines.
const LINE: &[u8] = b"xxxxxxxxx\n";

/// A registry with one background process that has already written `bytes`.
fn fed(bytes: &[u8]) -> (ProcessMonitor, u64) {
    let mut s = ProcessMonitor::new();
    let id = s.register_background("chatty".into(), None, None);
    s.push_chunk(id, bytes);
    (s, id)
}

/// A handle-only read over a large capture: the newest page, not the buffer, with
/// the cursor for following new output and the cursor to read the older retained
/// bytes forward from (docs/process-monitor.md).
#[test]
fn cursorless_read_is_the_newest_page_and_names_the_older_cursor() {
    let mut body = b"the-oldest-line\n".to_vec();
    body.extend_from_slice(&LINE.repeat(19_997));
    body.extend_from_slice(b"the-newest-line\n");
    let (s, id) = fed(&body); // ~200 KiB, under the capture cap
    let read = s.read_since(id, None, None).unwrap();
    assert!(read.contains("the-newest-line"), "{read}");
    assert!(
        !read.contains("the-oldest-line"),
        "a page, not the whole buffer: {read}"
    );
    assert!(
        read.contains("older bytes are still retained; read them forward from cursor 0"),
        "{read}"
    );
    let page = s.read_page(id, None, None).unwrap();
    assert_eq!(
        page.cursor, page.total,
        "the cursor for following new output"
    );
    assert_eq!(page.older, Some(0));
    assert!(page.total - page.from <= PAGE_BYTES as u64, "one page");
    assert!(page.from > 0, "the newest page, not the first");
}

/// Cursor reads chained one after another cover the whole stream exactly once —
/// each page starts where the last ended, and only the last page reaches the end
/// (docs/process-monitor.md).
#[test]
fn cursor_reads_page_forward_without_gaps() {
    let (s, id) = fed(&LINE.repeat(20_000)); // 200_000 bytes
    let mut cursor = 0;
    let mut pages = 0;
    loop {
        let page = s.read_page(id, Some(cursor), Some(32 * 1024)).unwrap();
        assert_eq!(page.from, cursor, "each page starts where the last ended");
        pages += 1;
        if page.cursor == page.total {
            break;
        }
        cursor = page.cursor;
    }
    assert_eq!(pages, 7, "32768-byte pages over 200000 bytes");
    // The prose marks a mid-stream read with the resume hint, and the last page
    // without one.
    let mid = s.read_since(id, Some(0), Some(32 * 1024)).unwrap();
    assert!(mid.contains("more: 167232 bytes remain"), "{mid}");
    assert!(mid.contains("pass cursor 32768"), "{mid}");
    let last = s.read_since(id, Some(196_608), Some(32 * 1024)).unwrap();
    assert!(!last.contains("more:"), "{last}");
    assert!(last.contains("cursor: 200000"), "{last}");
}

/// A single line longer than a page: the byte limit binds mid-line and every read
/// still advances (docs/process-monitor.md).
#[test]
fn a_long_line_pages_by_bytes() {
    let mut line = "z".repeat(100_000);
    line.push('\n');
    let (s, id) = fed(line.as_bytes());
    // The default forward read stops at the byte limit, mid-line.
    let page = s.read_page(id, Some(0), None).unwrap();
    assert_eq!(page.cursor, PAGE_BYTES as u64);
    // The default cursorless read is the newest page of that line.
    let newest = s.read_page(id, None, None).unwrap();
    assert_eq!(
        newest.cursor, 100_001,
        "the cursor for following new output"
    );
    assert_eq!(newest.total - newest.from, PAGE_BYTES as u64);
}

/// Page edges are character boundaries: a cut that would land inside a multi-byte
/// character backs up to the boundary, so no page exceeds its cap, and chained
/// pages reassemble the stream (docs/process-monitor.md).
#[test]
fn pages_cut_on_char_boundaries() {
    let crab = "🦀";
    let (s, id) = fed(&crab.repeat(10_000).into_bytes()); // 40_000 bytes
    let page = s.read_page(id, Some(0), Some(4097)).unwrap();
    assert_eq!(page.cursor, 4096, "backed up to the boundary");
    assert!(!page.content.contains('\u{FFFD}'), "{page:?}");
    // A cap below one character — the tool rejects 1–3 — clamps up to one
    // character at the read itself, so the page stays within the cap.
    let page = s.read_page(id, Some(0), Some(1)).unwrap();
    assert_eq!(page.cursor, 4, "clamped to one character");
    assert_eq!(page.content, crab);
    let mut cursor = 0;
    let mut joined = String::new();
    loop {
        let page = s.read_page(id, Some(cursor), Some(4097)).unwrap();
        assert_eq!(page.from, cursor, "gapless");
        joined.push_str(&page.content);
        if page.cursor == page.total {
            break;
        }
        cursor = page.cursor;
    }
    assert_eq!(joined, crab.repeat(10_000));
}

/// The newest page's start rounds forward to a character boundary too — the bytes
/// it steps over stay reachable through the forward chain
/// (docs/process-monitor.md).
#[test]
fn a_cursorless_read_starts_on_a_char_boundary() {
    // 6_001 bytes: two-byte characters plus one ASCII byte, so the natural byte
    // start (6001 − 4096 = 1905) falls inside a character.
    let mut body = "é".repeat(3_000);
    body.push('x');
    let (s, id) = fed(body.as_bytes());
    let page = s.read_page(id, None, None).unwrap();
    assert_eq!(page.from, 1906, "rounded forward to the boundary");
    assert!(!page.content.contains('\u{FFFD}'), "{page:?}");
    // The newest page is a suffix of the stream: it runs to the end, and the one
    // byte the byte-start rounding stepped past stays in it.
    assert_eq!(page.total - page.from, 4095);
    assert!(page.content.ends_with('x'), "{page:?}");
}

/// A read with nothing new keeps the cursor in place and the status visible,
/// running or exited (docs/process-monitor.md).
#[test]
fn polling_with_no_new_output_answers_in_place() {
    let (mut s, id) = fed(b"hello\n");
    let page = s.read_page(id, Some(6), None).unwrap();
    assert_eq!(page.cursor, 6, "the cursor does not move");
    assert!(page.content.is_empty());
    let read = s.read_since(id, Some(6), None).unwrap();
    assert!(read.contains("no new output since cursor 6"), "{read}");
    assert!(read.contains("running"), "{read}");
    s.finish(id, None).unwrap();
    let read = s.read_since(id, Some(6), None).unwrap();
    assert!(
        read.contains("no new output since cursor 6 (exited)"),
        "{read}"
    );
}

/// An explicit `max_bytes` replaces both default limits with a byte-only limit of
/// up to 32 KiB (docs/process-monitor.md).
#[test]
fn an_explicit_max_bytes_replaces_both_defaults() {
    let (s, id) = fed(&"a\n".repeat(20_000).into_bytes()); // 40_000 bytes, 20_000 lines
    // Default: the line limit binds first — 40 complete lines end at byte 80.
    assert_eq!(s.read_page(id, Some(0), None).unwrap().cursor, 80);
    // Explicit: the byte limit replaces it — 150 bytes is 75 lines.
    assert_eq!(s.read_page(id, Some(0), Some(150)).unwrap().cursor, 150);
    // It clamps at 32 KiB.
    assert_eq!(
        s.read_page(id, Some(0), Some(1_000_000)).unwrap().cursor,
        PAGE_BYTES_MAX as u64
    );
    // A larger explicit read covers what several default pages would.
    assert_eq!(
        s.read_page(id, Some(0), Some(32 * 1024)).unwrap().cursor,
        PAGE_BYTES_MAX as u64
    );
}

/// A cursor the cap has overtaken: the read starts at the oldest retained byte,
/// counts what it cannot reach, and paging forward from there still covers the
/// stream (docs/process-monitor.md).
#[test]
fn a_cursor_behind_the_cap_reports_the_loss_and_reads_on() {
    let mut s = ProcessMonitor::new();
    let id = s.register_background("noisy".into(), None, None);
    s.push_chunk(id, &vec![b'.'; BUFFER_CAP + 10]); // 10 bytes drop off the front
    s.push_chunk(id, b"tail\n");
    let page = s.read_page(id, Some(0), Some(4096)).unwrap();
    assert_eq!(page.from, 15, "clamped past what was dropped");
    assert_eq!(page.lost, 15);
    assert!(
        !page.content.is_empty(),
        "a cursor behind the cap reads the oldest retained bytes — \
         an empty page would have hidden the loss: {page:?}"
    );
    assert_eq!(page.older, None, "nothing older is still retained");
    let read = s.read_since(id, Some(5), Some(4096)).unwrap();
    assert!(
        read.contains("10 bytes before this read were dropped at the cap"),
        "{read}"
    );
    assert!(read.contains("more:"), "{read}");
    // Paging forward from the oldest retained byte reaches the end — eight 32 KiB
    // pages over the 256 KiB capture.
    let mut cursor = 15;
    let last = loop {
        let page = s.read_page(id, Some(cursor), Some(32 * 1024)).unwrap();
        if page.cursor == page.total {
            break page;
        }
        cursor = page.cursor;
    };
    assert!(last.content.ends_with("tail\n"), "{last:?}");
    // A cursorless read over the same buffer reports the loss without a cursor of
    // its own — and the older bytes between the loss and the newest page are still
    // retained, with their starting cursor.
    let page = s.read_page(id, None, None).unwrap();
    assert_eq!(page.lost, 15);
    assert_eq!(page.older, Some(15));
    assert!(page.content.ends_with("tail\n"), "{page:?}");
}

/// The line limit includes an unterminated final line.
#[test]
fn the_newest_page_counts_a_trailing_partial_line() {
    // 45 complete lines plus an unterminated one.
    let mut body = "a\n".repeat(45);
    body.push_str("tail");
    let (s, id) = fed(body.as_bytes());
    let page = s.read_page(id, None, None).unwrap();
    assert_eq!(page.from, 12, "39 full lines and the final partial line");
    assert_eq!(
        page.content.matches('\n').count(),
        39,
        "39 complete lines: {page:?}"
    );
    assert!(page.content.ends_with("tail"), "{page:?}");

    // The same stream ending in a newline renders exactly the limit, no partial.
    let (s, id) = fed("a\n".repeat(45).as_bytes());
    let page = s.read_page(id, None, None).unwrap();
    assert_eq!(page.from, 10);
    assert_eq!(page.content.matches('\n').count(), 40);
    assert!(page.content.ends_with('\n'), "{page:?}");
}

/// A hand-supplied cursor sitting inside a character rounds forward to the
/// boundary: it skips the tail of the one character it points into the middle of,
/// and reading from that character's own boundary renders it whole
/// (docs/process-monitor.md).
#[test]
fn a_mid_character_cursor_rounds_forward_without_losing_the_character() {
    let (s, id) = fed("é".repeat(10).as_bytes()); // 20 bytes, 10 two-byte chars
    let page = s.read_page(id, Some(5), None).unwrap();
    assert_eq!(page.from, 6, "rounded forward to the boundary");
    assert_eq!(page.content, "é".repeat(7), "everything from the boundary");
    // The character the cursor sat inside is intact one boundary earlier.
    let whole = s.read_page(id, Some(4), None).unwrap();
    assert_eq!(whole.content, "é".repeat(8), "{whole:?}");
}

/// Invalid bytes decode to replacement characters in place — `from_utf8_lossy`
/// never swallows the valid output after them, and the read still covers the
/// whole stream (docs/process-monitor.md).
#[test]
fn invalid_bytes_replace_in_place_and_lose_nothing_after() {
    let (s, id) = fed(b"ok \xff fine\n");
    let read = s.read_since(id, None, None).unwrap();
    assert!(read.contains("ok \u{FFFD} fine"), "{read}");
    let page = s.read_page(id, Some(0), None).unwrap();
    assert_eq!(page.from, 0);
    assert_eq!(page.cursor, page.total, "the whole stream was covered");
}

#[test]
fn stray_continuation_bytes_do_not_move_page_boundaries() {
    let (s, id) = fed(b"a\x80\x80\x80\x80\x80\x80z");
    let first = s.read_page(id, Some(0), Some(4)).unwrap();
    let second = s.read_page(id, Some(first.cursor), Some(4)).unwrap();
    assert_eq!((first.cursor, second.from, second.cursor), (4, 4, 8));
    assert_eq!(second.content, "���z");
}

#[test]
fn read_page_unknown_id_is_none() {
    assert!(ProcessMonitor::new().read_page(99, None, None).is_none());
    assert!(ProcessMonitor::new().read_since(99, None, None).is_none());
}
