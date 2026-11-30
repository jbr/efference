//! Reading a session's transcript (docs/control-api.md, docs/tools.md): which
//! `GET /transcript` read to make, the handle that names one entry or call, and a
//! reader's default read — what is new since its last one.
//!
//! The read cursor is where a reader's next page of a session starts — an entry's seq,
//! or a call's `seq.n` — with the window of the run of pages it continues, held by
//! whoever serves the reader — the host for a session reading another, the mount for
//! an MCP client — and never logged.
//! [`ReadPlan`] is the arithmetic both share: which window a read covers, the cursor
//! after it, and the header that says what the window is.

use crate::record::log::Seq;

/// Which `GET /transcript` read to make (docs/control-api.md).
#[derive(Clone, Copy, Debug, Default)]
pub struct TranscriptRead<'a> {
    /// The page reads forward from here: an entry's `seq`, or a call's `seq.n` when
    /// the page cut inside the entry's calls.
    pub since: Option<Handle>,
    /// Where the window a continued page is cut from starts, when the page continues
    /// a run of pages that began before `since` ([`PageWindow`]); absent, the window
    /// starts at `since`.
    pub window_start: Option<Handle>,
    /// Only entries with `seq < before`.
    pub before: Option<u64>,
    /// Only the last `tail` entries.
    pub tail: Option<u64>,
    /// One entry in full by its handle (`8`, `8.2`), in place of a window.
    pub seq: Option<&'a str>,
    /// The entry-by-entry audit render (`grain=audit`) instead of the conversation.
    pub audit: bool,
    /// The reader, as a `source` (a mount's `<harness>/<pair>`, `session[<id>]`) or a session id: a
    /// sender or decider by that name reads "you".
    pub me: Option<&'a str>,
    /// The tool's page read: the conversation within the page caps (40 items or
    /// 4 KiB), read forward from `since` or from the newest end — what the in-session
    /// tool serves, over the wire. The header's trailing `since: <seq>` — or
    /// `since: <seq.n>`, when the page cut inside an entry's calls — names the next
    /// page, when one follows.
    pub page: bool,
}

/// A transcript handle: an entry's `seq`, or `seq.n` for the n-th call (1-based) of
/// an entry that issued several (`call_label`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Handle {
    pub seq: Seq,
    pub call: Option<usize>,
}

impl Handle {
    /// `8` or `8.2`, or what was wrong with it.
    pub fn parse(text: &str) -> Result<Self, String> {
        let bad =
            || format!("seq must be an entry's seq or a call's seq.n, like 8 or 8.2; got {text:?}");
        let (seq, call) = match text.split_once('.') {
            Some((seq, n)) => (seq, Some(n)),
            None => (text, None),
        };
        let seq = seq.parse().map_err(|_| bad())?;
        let call = call
            .map(|n| n.parse::<usize>().ok().filter(|n| *n >= 1).ok_or_else(bad))
            .transpose()?;
        Ok(Self { seq, call })
    }
}

impl std::fmt::Display for Handle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.call {
            Some(n) => write!(f, "{}.{n}", self.seq),
            None => write!(f, "{}", self.seq),
        }
    }
}

impl Handle {
    /// Where this position falls among the places a page can start: the `seq`, then
    /// the call within it, the entry's own start before its first call. The order a
    /// cursor moves in.
    pub(crate) fn position(self) -> (Seq, usize) {
        (self.seq, self.call.unwrap_or(0))
    }
}

/// A reader's cursor: where its next forward page starts, and — while the reader is
/// partway through a run of pages — the window that run is cut from (docs/tools.md).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PageStart {
    /// The next page reads forward from here.
    pub at: Handle,
    /// The window of the run of pages `at` continues, absent once the run is done.
    pub window: Option<PageWindow>,
}

/// The window a run of forward pages is cut from, fixed when its first page was read:
/// where the run began, and the log's end then. A page folds each call's outcome into
/// the call's line when the outcome is inside the window, so every page of a run folds
/// alike — an outcome folded on an earlier page is not repeated on a later one, and
/// one that landed after the window states itself on the reader's next read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PageWindow {
    /// Where the run's first page started.
    pub start: Handle,
    /// One past the last seq the window holds.
    pub before: Seq,
}

impl From<Handle> for PageStart {
    fn from(at: Handle) -> Self {
        Self { at, window: None }
    }
}

/// How many conversation items a reader with no cursor is shown: the tail of the
/// conversation, since a first read of a long session in full would be most of a
/// context window. The page caps bound it as they bound every page.
pub const FIRST_READ_TAIL: u64 = 40;

/// One read, planned: the window to render and what its header says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReadPlan {
    /// The page reads forward from here: an entry's seq, or a call's `seq.n` when
    /// the page cut inside the entry's calls.
    pub since: Option<Handle>,
    /// Where the window the page is cut from starts, when the page continues a run
    /// of pages begun before `since` ([`PageWindow`]).
    pub window_start: Option<Handle>,
    /// Entries with `seq < before`: the log's last seq when the run of pages began,
    /// plus one, so the cursor names exactly what the window held.
    pub before: Option<u64>,
    /// The last `tail` conversation items of the bounded range (`GET /transcript`,
    /// docs/control-api.md).
    pub tail: Option<u64>,
    frame: Frame,
    /// The last seq the window can hold.
    last: Option<Seq>,
}

/// What a read's header says about its window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Frame {
    /// A window the reader asked for by `since` or `tail`: the render's own header.
    Asked,
    /// Everything after the reader's cursor.
    New { cursor: PageStart },
    /// The tail, for a reader with no cursor.
    First,
}

impl ReadPlan {
    /// Plan a read for a reader whose cursor is `cursor`, of a log whose last seq is
    /// `last`. An explicit `since` or `tail` is read as asked; neither is the default
    /// read, which continues the cursor's run of pages. A `since` equal to the
    /// cursor — the handle the reader's last page ended with — continues that run too,
    /// and any other starts a run of its own over the log as it is now.
    pub fn new(
        cursor: Option<PageStart>,
        since: Option<Handle>,
        tail: Option<u64>,
        last: Option<Seq>,
    ) -> Self {
        let (since, window, tail, frame) = match (since, tail, cursor) {
            (None, None, Some(cursor)) => {
                (Some(cursor.at), cursor.window, None, Frame::New { cursor })
            }
            (None, None, None) => (None, None, Some(FIRST_READ_TAIL), Frame::First),
            (Some(since), None, Some(cursor)) if since == cursor.at => {
                (Some(since), cursor.window, None, Frame::Asked)
            }
            (since, tail, _) => (since, None, tail, Frame::Asked),
        };
        // A run's later pages read the log as its first page did: the entries after
        // it are the next run's.
        let before = match window {
            Some(window) => Some(window.before),
            None => last.map(|last| last + 1),
        };
        let last = match window {
            Some(window) => last.map(|last| last.min(window.before.saturating_sub(1))),
            None => last,
        };
        Self {
            since,
            window_start: window.map(|window| window.start),
            before,
            tail,
            frame,
            last,
        }
    }

    /// The last seq the window holds, or `None` when it is empty. A window always runs
    /// to `before`: the bounded range's last entry is the last the log held.
    fn end(&self) -> Option<Seq> {
        let last = self.last?;
        if self.since.is_some_and(|since| since.seq > last) {
            return None;
        }
        tail_nonzero(self.tail).then_some(last)
    }

    /// The reader's cursor after this read: where its next page starts. A page that cut
    /// the window before its end states the `since` that continues it in its header,
    /// and the cursor names that page, in the same window — through the delivered page,
    /// not the whole selected window. A read through the window's end moves the
    /// cursor past it, and one that returned nothing leaves the cursor where it was.
    ///
    /// Everything before the cursor has been delivered to the reader, so only a read
    /// that starts at or before it moves it: an explicit `tail`, or a `since` past the
    /// cursor, leaves out what lies between and leaves the cursor where it was. A
    /// reader with no cursor gets one from any read.
    pub fn cursor_after(&self, rendered: &str, cursor: Option<PageStart>) -> Option<PageStart> {
        if let Some(cursor) = cursor
            && self.frame == Frame::Asked
            && (self.tail.is_some()
                || self
                    .since
                    .is_some_and(|since| since.position() > cursor.at.position()))
        {
            return Some(cursor);
        }
        let next = continuation(rendered).and_then(|at| {
            let start = self.window_start.or(self.since)?;
            Some(PageStart {
                at,
                window: self.before.map(|before| PageWindow { start, before }),
            })
        });
        let to = next.or_else(|| {
            self.end().map(|last| {
                PageStart::from(Handle {
                    seq: last + 1,
                    call: None,
                })
            })
        });
        match (to, cursor) {
            (Some(to), Some(cursor)) if cursor.at.position() > to.at.position() => Some(cursor),
            (Some(to), _) => Some(to),
            (None, cursor) => cursor,
        }
    }

    /// `rendered` — a window rendered with its own header line first — with the header
    /// replaced by one that says what the window is to this reader. `title` is the
    /// render's own (`transcript of <id>`). A first read keeps the render's header, which
    /// says what was cut, and adds that it is the first; a default read keeps the
    /// render's facts (its seq range, what the page cut, the `since` that continues
    /// it) under the reader's own framing.
    pub fn framed(&self, title: &str, rendered: String) -> String {
        let (header, body) = rendered.split_once('\n').unwrap_or((&rendered, ""));
        let more = continuation(&rendered).is_some() || self.end().is_some();
        match (self.frame, more) {
            // An ask is rendered whole whether or not new entries followed it; a first
            // read with nothing new is the same body under the plain header.
            (Frame::Asked, _) | (Frame::First, false) => rendered,
            (Frame::New { cursor }, false) => format!(
                "{title}: nothing new since your last read (seq {})\n",
                cursor.at.seq.saturating_sub(1)
            ),
            (Frame::New { .. }, true) => {
                let facts = header.strip_prefix(&format!("{title}, ")).unwrap_or(header);
                format!("{title}, new since your last read: {facts}\n{body}")
            }
            (Frame::First, true) => format!("{header} (your first read)\n{body}"),
        }
    }
}

/// The page a rendered transcript continues with: the trailing `since: <seq>` of its
/// header — or `since: <seq.n>`, when the page cut inside an entry's calls — which
/// names what the next page reads from, when the page cut the window before its end
/// (docs/control-api.md). A tail cut's `— since: 0 reads from the start` reads
/// backward — anything after the number, this is not.
pub fn continuation(rendered: &str) -> Option<Handle> {
    let header = rendered.split('\n').next()?;
    let (_, since) = header.split_once("— since: ")?;
    Handle::parse(since.trim_end()).ok()
}

/// Whether a `tail` leaves anything to show: `tail: 0` shows nothing.
fn tail_nonzero(tail: Option<u64>) -> bool {
    tail != Some(0)
}

#[cfg(test)]
mod test;
