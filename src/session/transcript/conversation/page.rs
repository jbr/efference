//! The `transcript` tool's page of the conversation grain (docs/control-api.md): at
//! most [`PAGE_ITEMS`] conversation items or [`PAGE_BYTES`] of rendered conversation,
//! read forward through a run of pages or from the newest end, cut between items.

use super::*;

/// The most conversation lines a page of the `transcript` tool carries
/// (docs/control-api.md). The tool's page, not the route's window: a first read takes
/// the newest page and later reads page forward within these caps.
pub(crate) const PAGE_ITEMS: usize = 40;
/// The most rendered bytes a page carries, alongside [`PAGE_ITEMS`], whichever comes
/// first.
pub(crate) const PAGE_BYTES: usize = 4 * 1024;

/// A page of the conversation grain. When items follow it in the selected range, its
/// header ends with the `since` that fetches the next one (docs/control-api.md).
pub(crate) struct Page {
    pub(crate) text: String,
}

/// The page of `log` read forward from `at` (docs/control-api.md): at most
/// [`PAGE_ITEMS`] conversation items or [`PAGE_BYTES`] of rendered conversation,
/// whichever comes first — a call and its outcome are one item, and no page exceeds
/// either cap. `log` ends where the reader's run of pages fixed it, and the page is cut
/// from the window starting at `window_start` — where the run's first page started —
/// or at `at` for a run's first page: the window is rendered whole, each outcome the
/// log holds folded into its call's line, and the page is the lines from `at` on. So
/// every page of a run folds alike, and an outcome folded on an earlier page is not
/// stated again (`PageWindow`).
///
/// The cut falls between items: between entries, or between two calls of one entry —
/// a batch of parallel calls — where the header's `since` names the next call by its
/// `seq.n` handle. A cut that cannot name its position, inside an entry's prose or
/// attachments, backs up to the entry; an entry that overruns an otherwise empty page
/// delivers the lines that fit and hands the rest to the zoom, the cursor moving past
/// it, never stalling on it.
pub(crate) fn render_forward(
    log: &[LogEntry],
    reading: &Reading,
    at: Handle,
    window_start: Option<Handle>,
) -> Page {
    let start = window_start.unwrap_or(at);
    let range = &log[log.partition_point(|entry| entry.seq < start.seq)..];
    if range.is_empty() {
        return Page {
            text: format!("{} (no entries)\n", reading.title()),
        };
    }
    let mut out = Out::run(log, range, reading, true, Some(start));
    // The lines before `at` are an earlier page's. A call's lines — an ask's reply
    // after its question — follow the call, so the page starts at the first line of
    // `at`'s entry, or of its call.
    let first = out
        .lines
        .iter()
        .position(|line| match at.call {
            None => line.seq >= at.seq,
            Some(n) => line.seq > at.seq || (line.seq == at.seq && line.call >= Some(n)),
        })
        .unwrap_or(out.lines.len());
    out.lines.drain(..first);
    if out.lines.is_empty() {
        // Entries from `at` on that say nothing are still the range the page read.
        let from = &range[range.partition_point(|entry| entry.seq < at.seq)..];
        let span = from
            .first()
            .and_then(|first| from.last().map(|last| (first.seq, last.seq)));
        return Page {
            text: finish(out, span, None, None),
        };
    }
    let total = out.lines.len();
    let (mut kept, mut bytes, byte_cut) = page_cut(&out.lines);
    let (next, oversized) = match kept == total {
        true => (None, None),
        false => {
            let (cut, next, oversized) = resolve_cut(&out, kept);
            bytes = out.lines[..cut].iter().map(|l| l.text.len() + 1).sum();
            kept = cut;
            (next, oversized)
        }
    };
    out.lines.truncate(kept);
    out.bytes = bytes;
    let span = out
        .lines
        .first()
        .and_then(|first| out.lines.last().map(|last| (first.seq, last.seq)));
    let note = (next.is_some() || oversized.is_some()).then(|| {
        page_note(
            out.lines.len(),
            out.bytes,
            byte_cut,
            total - kept,
            oversized,
        )
    });
    Page {
        text: finish(out, span, note.as_deref(), next),
    }
}

/// Where a page of a rendered range stops: how many of `lines` it keeps, the bytes
/// they carry, and whether the byte cap is what stopped it. The first line always
/// fits — a line longer than the cap is excerpted to it — and every line after rides
/// only while both caps allow.
fn page_cut(lines: &[Line]) -> (usize, usize, bool) {
    let mut kept = 0usize;
    let mut bytes = 0usize;
    while kept < lines.len() {
        let line_bytes = lines[kept].text.len() + 1;
        let first = kept == 0;
        if first || (kept < PAGE_ITEMS && bytes + line_bytes <= PAGE_BYTES) {
            bytes += line_bytes;
            kept += 1;
        } else {
            return (kept, bytes, kept < PAGE_ITEMS);
        }
    }
    (kept, bytes, false)
}

/// What a page's cut resumes with, read off the first unkept line: between entries,
/// the next entry's seq; between two calls of one entry, the next call's `seq.n`
/// handle. A cut inside an entry's prose or attachments — lines that name no call —
/// backs up to the entry, which starts the next page whole; an entry that overruns
/// an otherwise empty page keeps the lines that fit and hands its rest to the zoom,
/// the cursor moving past it. Returns the cut to keep, the `since` that continues
/// the page, and the entry whose rest opens by seq, when the page cut inside one.
fn resolve_cut(out: &Out, cut: usize) -> (usize, Option<Handle>, Option<Seq>) {
    let first_unkept = &out.lines[cut];
    if cut == 0 || out.lines[cut - 1].seq != first_unkept.seq {
        return (
            cut,
            Some(Handle {
                seq: first_unkept.seq,
                call: None,
            }),
            None,
        );
    }
    match first_unkept.call {
        // Between two calls of one entry — a batch of parallel calls: the next call
        // names the page.
        Some(n) if n >= 2 => (
            cut,
            Some(Handle {
                seq: first_unkept.seq,
                call: Some(n),
            }),
            None,
        ),
        // Inside the entry's prose, or before its first call: the entry starts the
        // next page whole — back up over the entry's lines the page counted.
        _ => {
            let mut back = cut;
            while back > 0 && out.lines[back - 1].seq == first_unkept.seq {
                back -= 1;
            }
            match back {
                0 => {
                    // The entry owns the page's start and overruns it. The page
                    // keeps what fit; the rest of the entry opens in full by seq,
                    // and the cursor moves past it when anything rendered follows.
                    let follows = out.lines[cut..]
                        .iter()
                        .any(|line| line.seq > first_unkept.seq);
                    (
                        cut,
                        follows.then(|| Handle {
                            seq: first_unkept.seq + 1,
                            call: None,
                        }),
                        Some(first_unkept.seq),
                    )
                }
                back => (
                    back,
                    Some(Handle {
                        seq: first_unkept.seq,
                        call: None,
                    }),
                    None,
                ),
            }
        }
    }
}

/// The newest page of `range` (docs/control-api.md): the last `tail` conversation
/// items — `tail` absent takes [`PAGE_ITEMS`] — within the page caps, cut back from
/// the front when the bytes run out. The newest end is what a page of a busy session
/// is for; the header says how many lines came before.
pub(crate) fn render_tail_page(
    log: &[LogEntry],
    range: &[LogEntry],
    tail: Option<u64>,
    reading: &Reading,
) -> Page {
    if tail == Some(0) {
        return Page {
            text: format!("{} (no entries)\n", reading.title()),
        };
    }
    let mut out = Out::run(log, range, reading, true, None);
    let total = out.lines.len();
    let items = tail.unwrap_or(PAGE_ITEMS as u64).min(PAGE_ITEMS as u64);
    let mut start = total.saturating_sub(usize::try_from(items).unwrap_or(usize::MAX));
    let mut bytes: usize = out.lines[start..].iter().map(|l| l.text.len() + 1).sum();
    let mut byte_cut = false;
    while bytes > PAGE_BYTES && start + 1 < total {
        bytes -= out.lines[start].text.len() + 1;
        start += 1;
        byte_cut = true;
    }
    out.lines.drain(..start);
    out.bytes = bytes;
    // A range whose entries say nothing still names the seqs it read.
    let span = match (out.lines.first(), out.lines.last()) {
        (Some(first), Some(last)) => Some((first.seq, last.seq)),
        _ => range
            .first()
            .and_then(|first| range.last().map(|last| (first.seq, last.seq))),
    };
    let note = (start > 0).then(|| tail_note(out.lines.len(), start, byte_cut.then_some(bytes)));
    Page {
        text: finish(out, span, note.as_deref(), None),
    }
}

/// `the last 43 lines; 57 lines before — since: 0 reads from the start` — what a tail
/// left out, and how to read it; `bytes` states the page's size when the byte cap cut
/// it back.
pub(super) fn tail_note(kept: usize, earlier: usize, bytes: Option<usize>) -> String {
    let mut note = match bytes {
        Some(bytes) => format!("the last {}, {}", count(kept, "line"), size(bytes)),
        None => format!("the last {}", count(kept, "line")),
    };
    let _ = write!(
        note,
        "; {} before — since: 0 reads from the start",
        count(earlier, "line")
    );
    note
}

/// `the first 40 lines; 12 lines follow` — what a page delivered and what remains;
/// `byte_cut` states the page's size when the byte cap is what stopped it. An entry
/// whose rest the page could not carry reads where the rest opens instead.
fn page_note(
    kept: usize,
    bytes: usize,
    byte_cut: bool,
    more: usize,
    by_seq: Option<Seq>,
) -> String {
    let mut note = format!("the first {}", count(kept, "line"));
    if byte_cut {
        let _ = write!(note, ", {}", size(bytes));
    }
    match by_seq {
        Some(seq) => {
            let _ = write!(note, "; the rest of seq {seq} opens in full by seq");
        }
        None => match more {
            1 => note.push_str("; 1 line follows"),
            more => {
                let _ = write!(note, "; {more} lines follow");
            }
        },
    }
    note
}

/// A line cut so that it and its newline fit a page ([`PAGE_BYTES`]), at a character
/// boundary, ending with its handle so the entry it belongs to can be opened in full by
/// `seq` (docs/control-api.md). The cut never splits a multibyte character.
pub(super) fn excerpt(line: &str) -> String {
    let Some((label, _)) = line.split_once("  ") else {
        return line.to_string();
    };
    let suffix = format!("… (seq {label} in full)");
    // The line and its newline fit the page's bytes.
    let mut end = (PAGE_BYTES - 1).saturating_sub(suffix.len());
    while end > 0 && !line.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}{suffix}", &line[..end])
}
