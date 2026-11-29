//! Cursor reads over a process's captured output (docs/process-monitor.md): the
//! whole-window read `GET /processes/:id/output` serves, and the paged read
//! rendered as `read_process` prose. A page is bounded; the route's capture read
//! is not.

use super::*;

/// A default `read_process` page holds at most this many lines…
const PAGE_LINES: usize = 40;
/// …or this many bytes of output, whichever comes first (docs/process-monitor.md).
const PAGE_BYTES: usize = 4 * 1024;
/// An explicit `max_bytes` replaces both default limits with a byte-only limit of
/// up to this (docs/process-monitor.md).
const PAGE_BYTES_MAX: usize = 32 * 1024;

/// One whole-window read of a process's retained output — what
/// `GET /processes/:id/output` serves (docs/control-api.md). Not paged: its reader
/// is a client rendering a capture, and the capture itself is already bounded at
/// [`BUFFER_CAP`]. The model's `read_process` reads
/// [`read_page`](ProcessMonitor::read_page) instead.
pub struct OutputRead {
    /// The retained bytes from the caller's cursor to the end, lossily decoded.
    /// Escapes and carriage returns are kept; clients clean them for display.
    /// Empty when the cursor is already at the end.
    pub content: String,
    /// The logical start of `content` — the caller's cursor, clamped forward past
    /// anything dropped at the cap.
    pub from: u64,
    /// Pass back as the next cursor to resume after what this read returned.
    pub cursor: u64,
    /// Bytes between the caller's cursor and the earliest retained byte — dropped at
    /// the cap, reported rather than silently skipped.
    pub lost: u64,
    pub running: bool,
}

/// One paged read of a process's retained output — the structured core
/// [`read_since`](ProcessMonitor::read_since) renders as `read_process` prose
/// (docs/process-monitor.md). Cursors are logical offsets in the original byte
/// stream, dropped bytes included — not offsets in the decoded text.
#[derive(Debug)]
pub struct OutputPage {
    /// The page's bytes, lossily decoded. Escapes and carriage returns are kept;
    /// `read_since` strips them for the model. Empty when the read is already at
    /// the end of the stream.
    pub content: String,
    /// The logical byte the page starts at — the requested cursor clamped into the
    /// retained window, then rounded forward to a character boundary.
    pub from: u64,
    /// Pass back as the next cursor. A cursorless read answers with the end of the
    /// stream — the cursor for *following new output*; a cursor read, with the byte
    /// just after the page, which is the end of the stream only when the page
    /// reaches it.
    pub cursor: u64,
    /// Total logical bytes ever written — the end of the stream.
    pub total: u64,
    /// Bytes between this read's start of record and the earliest retained byte —
    /// dropped at the cap, unrecoverable, reported rather than silently skipped. A
    /// cursorless read counts everything the cap has dropped so far.
    pub lost: u64,
    /// Where the oldest still-retained byte sits, when a cursorless read leaves
    /// older bytes behind the page it returned — the cursor the result names for
    /// reading them forward. `None` when nothing older is retained, or when the
    /// read paged forward from a cursor: its own start is then the answer.
    pub older: Option<u64>,
    pub running: bool,
}

impl ProcessMonitor {
    /// One whole-window read of a process's retained output, structured — the
    /// `GET /processes/:id/output` core (docs/control-api.md). `cursor` is a byte
    /// offset into the *logical* stream; `None` reads from the earliest
    /// still-retained byte — which is what seeds a cold-opened client's tail. Bytes
    /// dropped off the front at the cap (and thus before the cursor) are counted in
    /// `lost`, not silently skipped. `None` if the id is unknown.
    pub fn read_output(&self, id: u64, cursor: Option<u64>) -> Option<OutputRead> {
        let p = self.find(id)?;
        let dropped = p.dropped as u64;
        let total = dropped + p.buffer.len() as u64;
        // Can't read before what we still hold; track anything lost before the cursor.
        let from = cursor.unwrap_or(dropped).max(dropped);
        let lost = match cursor {
            Some(c) if c < dropped => dropped - c,
            _ => 0,
        };
        let content = match from < total {
            true => String::from_utf8_lossy(&p.buffer[(from - dropped) as usize..]).into_owned(),
            false => String::new(),
        };
        Some(OutputRead {
            content,
            from,
            cursor: total,
            lost,
            running: p.running,
        })
    }

    /// One paged read of a process's retained output, structured — the core
    /// [`read_since`](Self::read_since) renders (docs/process-monitor.md). A
    /// default read is at most [`PAGE_LINES`] lines or
    /// [`PAGE_BYTES`] bytes, whichever comes first, counting any partial line, and an
    /// explicit `max_bytes` replaces both with a byte-only limit, clamped into
    /// 4..=[`PAGE_BYTES_MAX`]: 4 is the smallest limit that holds one UTF-8
    /// character (the `read_process` tool rejects smaller values instead), and
    /// larger values are clamped down. Without a cursor the read returns the
    /// **newest** page of the retained window; with one, the **next contiguous
    /// page** after it, so chained reads cover the stream without gaps and
    /// without re-reading. Every page edge is a character boundary, so paging
    /// never splits a character. `None` if the id is unknown.
    pub fn read_page(
        &self,
        id: u64,
        cursor: Option<u64>,
        max_bytes: Option<u64>,
    ) -> Option<OutputPage> {
        let p = self.find(id)?;
        let dropped = p.dropped as u64;
        let total = dropped + p.buffer.len() as u64;
        // An explicit byte limit replaces both default limits, clamped into
        // 4..=`PAGE_BYTES_MAX`: 4 is the smallest limit that holds one UTF-8
        // character (the `read_process` tool rejects smaller values instead),
        // and larger values clamp down.
        let cap =
            max_bytes.map_or(PAGE_BYTES as u64, |n| n.clamp(4, PAGE_BYTES_MAX as u64)) as usize;
        // A default read respects the line limit; an explicit one is byte-only.
        let count_lines = max_bytes.is_none();
        // Without a cursor the page is the newest one; with one, it continues from
        // the cursor, clamped into the retained window. Either way the start rounds
        // forward to a character boundary — a hand-supplied cursor can sit inside a
        // multi-byte character, and the tail of a character decodes to garbage on
        // its own anyway. At most three bytes move, and the forward chain from the
        // oldest retained byte still covers them.
        let s = match cursor {
            None => newest_page_start(&p.buffer, cap, count_lines),
            Some(c) => {
                let start = (c.clamp(dropped, total) - dropped) as usize;
                split_character(&p.buffer, start).map_or(start, |(_, end)| end)
            }
        };
        // A cursor read cuts forward at the limits; a cursorless read's start was
        // already chosen within one page of the end, so its page always runs to
        // the end of the stream.
        let end = match (cursor.is_none(), s < p.buffer.len()) {
            (true, _) | (false, false) => total,
            (false, true) => dropped + (s + page_end(&p.buffer[s..], cap, count_lines)) as u64,
        };
        let from = dropped + s as u64;
        let content = String::from_utf8_lossy(&p.buffer[s..(end - dropped) as usize]).into_owned();
        Some(OutputPage {
            content,
            from,
            // A cursorless read answers with the cursor for *following new output*
            // — the end of the stream — rather than the page's own end.
            cursor: match cursor.is_none() {
                true => total,
                false => end,
            },
            total,
            // A cursorless read starts at the stream's beginning of record, so
            // everything the cap has dropped so far is lost to it; a cursor read
            // loses only what sat before its cursor.
            lost: dropped.saturating_sub(cursor.unwrap_or(0)),
            older: (cursor.is_none() && from > dropped).then_some(dropped),
            running: p.running,
        })
    }

    /// Cursor-based reading of one process's output as `read_process` prose
    /// (docs/process-monitor.md) — [`read_page`](Self::read_page) rendered for the
    /// model. `None` if the id is unknown.
    pub fn read_since(
        &self,
        id: u64,
        cursor: Option<u64>,
        max_bytes: Option<u64>,
    ) -> Option<String> {
        let page = self.read_page(id, cursor, max_bytes)?;
        let p = self.find(id)?;
        let handle = handle(p.id);
        let status = if p.running {
            format!(
                "running · idle {}",
                humanize(Instant::now().saturating_duration_since(p.last_chunk_at))
            )
        } else {
            "exited".to_string()
        };
        let OutputPage {
            content,
            from,
            cursor,
            total,
            lost,
            older,
            ..
        } = page;
        if content.is_empty() {
            return Some(format!(
                "{handle}: no new output since cursor {from} ({status}). cursor: {cursor}"
            ));
        }
        let mut out = String::new();
        if lost > 0 {
            out.push_str(&format!(
                "… [{lost} bytes before this read were dropped at the cap and cannot be read]\n"
            ));
        }
        if let Some(older) = older {
            out.push_str(&format!(
                "… [{} older bytes are still retained; read them forward from cursor {older}]\n",
                from - older
            ));
        }
        out.push_str(&format!(
            "{handle} output [bytes {from}–{cursor} of {total}] ({status}):\n"
        ));
        out.push_str(&strip_formatting(&content));
        out.push_str(&format!("\ncursor: {cursor}"));
        if cursor < total {
            out.push_str(&format!(
                "\nmore: {} bytes remain; pass cursor {cursor} to read_process for the next page",
                total - cursor
            ));
        }
        Some(out)
    }
}

/// How far into `window` one page reaches: the earlier of the [`PAGE_LINES`]th
/// newline (default reads only — an explicit `max_bytes` replaces the line limit)
/// and the `cap`-byte limit, then backed up to a character boundary, so a read
/// never exceeds the cap and always returns at least one character
/// (docs/process-monitor.md). `cap` is at least 4 — one UTF-8 character — which
/// `read_page` clamps to; that is what makes the back-up safe: the first
/// character ends within the first four bytes, at or before any cap.
fn page_end(window: &[u8], cap: usize, count_lines: bool) -> usize {
    debug_assert!(cap >= 4, "a cap must hold one UTF-8 character");
    let mut end = cap.min(window.len());
    if count_lines {
        let mut remaining = PAGE_LINES;
        for (i, b) in window.iter().take(end).enumerate() {
            if *b == b'\n' {
                remaining -= 1;
                if remaining == 0 {
                    end = i + 1;
                    break;
                }
            }
        }
    }
    split_character(window, end).map_or(end, |(start, _)| start)
}

/// The newest contiguous suffix within the byte and optional line limits.
fn newest_page_start(window: &[u8], cap: usize, count_lines: bool) -> usize {
    let mut start = window.len().saturating_sub(cap);
    if count_lines {
        // The final newline terminates the last line rather than starting one.
        let end = window.len() - usize::from(window.ends_with(b"\n"));
        if let Some((i, _)) = window[start.min(end)..end]
            .iter()
            .enumerate()
            .rev()
            .filter(|&(_, b)| *b == b'\n')
            .nth(PAGE_LINES - 1)
        {
            start += i + 1;
        }
    }
    split_character(window, start).map_or(start, |(_, end)| end)
}

/// Find the edges of a valid UTF-8 character straddling `at`. Stray continuation
/// bytes don't move the cut; each page still accounts for those raw bytes.
fn split_character(bytes: &[u8], at: usize) -> Option<(usize, usize)> {
    if !bytes.get(at).is_some_and(|b| b & 0xc0 == 0x80) {
        return None;
    }
    let start = (at.saturating_sub(3)..at)
        .rev()
        .find(|&i| bytes[i] & 0xc0 != 0x80)?;
    let width = match bytes[start] {
        0xc2..=0xdf => 2,
        0xe0..=0xef => 3,
        0xf0..=0xf4 => 4,
        _ => return None,
    };
    let end = start + width;
    (at < end && std::str::from_utf8(bytes.get(start..end)?).is_ok()).then_some((start, end))
}

#[cfg(test)]
mod test;
