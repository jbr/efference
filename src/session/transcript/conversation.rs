//! The conversation grain (`GET /transcript`, docs/control-api.md): what a session
//! said and did, each call and its outcome on one line, the mechanism left out.
//!
//! What became of a call is looked up across the whole log (`index.rs`), not the
//! window, so a cut anywhere neither hides an outcome that landed after it nor leaves
//! a result without its call's handle — on a page of the `transcript` tool as in a
//! route's window. A page's whole log ends where its run of pages fixed it
//! (`render_forward`), so an outcome that landed after that is the next read's. A result whose call is behind the read's start, where a reader
//! joined mid-log, states itself on its own line under the call's handle. No line's
//! meaning rides on indentation, since a stream consumer trims leading whitespace.

use super::index::Index;
use super::*;
use crate::protocol::transcript::Handle;
use crate::record::log::{ContentBlock, Exclusion, GateDecision, Seq, Telemetry};
use std::ops::RangeInclusive;

mod page;
use page::{PAGE_BYTES, excerpt, tail_note};
pub(crate) use page::{render_forward, render_tail_page};

/// `window`, a contiguous slice of `log`, as `reading` reads it.
pub(crate) fn render(log: &[LogEntry], window: &[LogEntry], reading: &Reading) -> String {
    let out = Out::run(log, window, reading, false, None);
    let span = window
        .first()
        .and_then(|first| window.last().map(|last| (first.seq, last.seq)));
    finish(out, span, None, None)
}

/// The last `tail` conversation lines of `range`, a contiguous slice of `log`, as
/// `reading` reads them: the range rendered whole and the lines behind the cut left
/// out, exactly N, with the header saying how many came before.
pub(crate) fn render_tail(
    log: &[LogEntry],
    range: &[LogEntry],
    tail: u64,
    reading: &Reading,
) -> String {
    if tail == 0 {
        return render(log, &[], reading);
    }
    let mut out = Out::run(log, range, reading, false, None);
    let start = out
        .lines
        .len()
        .saturating_sub(usize::try_from(tail).unwrap_or(usize::MAX));
    if start == 0 {
        return render(log, range, reading);
    }
    let note = tail_note(out.lines.len() - start, start, None);
    out.lines.drain(..start);
    out.bytes = out.lines.iter().map(|line| line.text.len() + 1).sum();
    let span = out
        .lines
        .first()
        .and_then(|first| out.lines.last().map(|last| (first.seq, last.seq)));
    finish(out, span, Some(&note), None)
}

/// The header and the lines of a window run through [`Out::run`]. `span` is the seq
/// range the header names — a page's kept lines' entries, a route's window's. `note`
/// is what a cut left out, and `next` the `since` that continues a forward page.
fn finish(out: Out, span: Option<(Seq, Seq)>, note: Option<&str>, next: Option<Handle>) -> String {
    let title = out.reading.title();
    let Some((first, last)) = span else {
        return format!("{title} (no entries)\n");
    };
    let mut header = match first == last {
        true => format!("{title}, seq {first}"),
        false => format!("{title}, seq {first}–{last}"),
    };
    if let Some(note) = note {
        let _ = write!(header, ": {note}");
    }
    if let Some(next) = next {
        let _ = write!(header, " — since: {next}");
    }
    let mut lines = vec![header];
    lines.extend(out.lines.into_iter().map(|line| line.text));
    if lines.len() == 1 {
        lines.push("(nothing said or done in this range)".to_string());
    }
    let mut text = lines.join("\n");
    text.push('\n');
    text
}

/// A rendered line: the entry being rendered (`seq`), which call of that entry the
/// line names when it is one of several (`call`, 1-based — the handle a page's
/// continuation names), and the line's text.
struct Line {
    seq: Seq,
    call: Option<usize>,
    text: String,
}

struct Out<'a, 'r> {
    /// The rendered lines, in order.
    lines: Vec<Line>,
    /// The bytes the rendered lines carry, a newline each: what a page's budget
    /// counts (docs/control-api.md).
    bytes: usize,
    index: Index<'a>,
    /// The seqs the window covers — for a page, the range it cuts from: a call's
    /// line carries everything that became of it, and a result whose call is outside
    /// the window states itself.
    window: RangeInclusive<Seq>,
    reading: &'r Reading<'r>,
    /// The entry being rendered.
    at: Seq,
    /// Whether the lines are excerpted to a page's size (`render_forward`,
    /// `render_tail_page`); a route's window is not.
    paged: bool,
    /// Where a page's window starts, when it starts at a handle (`render_forward`):
    /// an entry starting at a call's `seq.n` renders from that call on, its prose and
    /// the calls before it behind the window.
    resume: Option<Handle>,
}

impl<'a, 'r> Out<'a, 'r> {
    /// Every entry of `window`, rendered. An empty window renders nothing.
    fn run(
        log: &'a [LogEntry],
        window: &'a [LogEntry],
        reading: &'r Reading<'r>,
        paged: bool,
        resume: Option<Handle>,
    ) -> Self {
        let (first, last) = match (window.first(), window.last()) {
            (Some(first), Some(last)) => (first.seq, last.seq),
            _ => (0, 0),
        };
        let mut out = Self {
            lines: Vec::new(),
            bytes: 0,
            index: Index::new(log),
            window: first..=last,
            reading,
            at: first,
            paged,
            resume,
        };
        for entry in window {
            out.entry(entry);
        }
        out
    }

    fn push(&mut self, label: impl std::fmt::Display, body: impl std::fmt::Display) {
        self.line(None, label, body);
    }

    /// A call's line, named by its place among the entry's calls — the 1-based
    /// handle a page's continuation resumes at.
    fn push_call(
        &mut self,
        call: usize,
        label: impl std::fmt::Display,
        body: impl std::fmt::Display,
    ) {
        self.line(Some(call), label, body);
    }

    fn line(
        &mut self,
        call: Option<usize>,
        label: impl std::fmt::Display,
        body: impl std::fmt::Display,
    ) {
        let mut text = format!("{label}  {body}");
        if self.paged && text.len() + 1 > PAGE_BYTES {
            text = excerpt(&text);
        }
        self.bytes += text.len() + 1;
        self.lines.push(Line {
            seq: self.at,
            call,
            text,
        });
    }

    /// Whether the call `id` is issued inside the window, where its line carries
    /// everything that became of it. A window starting at a call's `seq.n` handle
    /// renders its entry from that call on: the calls before it are behind the window.
    fn shown(&self, id: &str) -> bool {
        self.index.call(id).is_some_and(|call| {
            let behind = self.resume.is_some_and(|resume| {
                resume.seq == call.seq && resume.call.is_some_and(|n| call.n < n)
            });
            self.window.contains(&call.seq) && !behind
        })
    }

    /// Whether the decision that became of `call_id` states itself in this read, with
    /// the turn that forwards it — a steer, an allow's note: on the call's line in the
    /// window, or on the decision's own line in the window. A decision behind the
    /// window may have been read before the turn landed — an allow's note arrives after
    /// its decision, and a page's log ends where its run of pages fixed it
    /// (`render_forward`) — so the turn keeps its own line. A redirect's message can
    /// then read twice, once in its decision's words, and nothing is lost.
    fn decision_stated(&self, call_id: &str) -> bool {
        self.shown(call_id)
            || self
                .index
                .decision(call_id)
                .is_some_and(|(seq, _)| self.window.contains(&seq))
    }

    /// What became of the call `id`, as the window's lines state it: the whole log's
    /// index, so a call's line states its outcome wherever the outcome landed in the
    /// log — a page's line the same as a route's (docs/control-api.md).
    fn result_in(&self, id: &str) -> Option<&'a LogEntry> {
        self.index.result(id)
    }

    fn decision_in(&self, id: &str) -> Option<(Seq, &'a GateDecision)> {
        self.index.decision(id)
    }

    /// Whether a decision the window holds refused the call.
    fn refused_in(&self, id: &str) -> bool {
        self.decision_in(id)
            .is_some_and(|(_, decision)| refused(decision))
    }

    fn note_in(&self, id: &str) -> Option<String> {
        self.index.note(id)
    }

    fn escalations_in(&self, id: &str) -> Vec<(Seq, &'a crate::record::log::Escalation)> {
        self.index.escalations(id).to_vec()
    }

    /// The result's final wire as the window's lines state it: a verdict that decided
    /// it, wherever it landed, or the wire the result's own entry carries.
    fn wire_in(&self, result: &'a LogEntry) -> Option<&'a WireState> {
        if let Some((_, wire)) = self.index.verdict_of(result) {
            return Some(wire);
        }
        self.index.wire(result)
    }

    /// `ok, it saw 1 line: note` — what became of the call and what the session saw
    /// of the result. A call line states no size of its own: the result's length is
    /// the zoom's and the audit grain's to state (docs/control-api.md).
    fn words_of(&self, result: &'a LogEntry) -> String {
        let Payload::ToolResult { raw, .. } = &result.payload else {
            return String::new();
        };
        let mut words = match raw.is_error {
            true => "error".to_string(),
            false => "ok".to_string(),
        };
        if raw.content.is_empty() && raw.images.is_empty() {
            let _ = write!(words, ", no output");
            return words;
        }
        if !raw.images.is_empty() {
            let _ = write!(words, ", {}", count(raw.images.len(), "image"));
        }
        let _ = write!(words, ", {}", saw(raw, self.wire_in(result), false));
        words
    }

    fn name(&self, source: Option<&str>) -> String {
        sender(source, self.reading.me)
    }

    fn entry(&mut self, entry: &'a LogEntry) {
        self.at = entry.seq;
        match &entry.payload {
            Payload::User(blocks) => self.user(entry, blocks),
            Payload::Assistant { output, excluded } => match excluded {
                // Record-only: the session never read it, and its calls never ran.
                Some(Exclusion::Upstream(failure)) => self.push(
                    entry.seq,
                    format!("a reply did not complete: {}", failure.why()),
                ),
                Some(Exclusion::Empty) => self.push(
                    entry.seq,
                    "a reply came back with neither prose nor a call, and was asked again"
                        .to_string(),
                ),
                None => self.assistant(entry.seq, output),
            },
            Payload::ToolResult { call_id, .. } if !self.shown(&call_id.0) => {
                self.orphan_result(entry, &call_id.0);
            }
            Payload::ResultVerdict { for_result, wire } => self.orphan_verdict(*for_result, wire),
            Payload::Telemetry(Telemetry::GateDecision(decision))
                if !self.shown(&decision.call_id.0) =>
            {
                let label = self.label(&decision.call_id.0, entry.seq);
                let body = self.decision_words(decision);
                self.push(label, body);
            }
            Payload::Telemetry(Telemetry::Escalation(escalation))
                if !self.shown(&escalation.call_id.0) =>
            {
                let label = self.label(&escalation.call_id.0, entry.seq);
                let body = escalated(escalation, self.reading.me);
                self.push(label, body);
            }
            Payload::Ambient(note) => {
                let from = self.name(Some(&note.source));
                self.push(
                    entry.seq,
                    format!("note from {from}: {}", note.body.trim_end()),
                );
            }
            Payload::Summary(summary) => self.push(
                entry.seq,
                format!("summarized seq {}–{}", summary.from, summary.upto),
            ),
            Payload::Telemetry(Telemetry::Continue(origin)) => {
                let from = self.name(origin.source.as_deref());
                self.push(entry.seq, format!("{from} continued it"));
            }
            Payload::Archived { .. } => self.push(entry.seq, "archived"),
            Payload::Resumed(_) => self.push(entry.seq, "resumed after its host restarted"),
            // On its call's line (a result, a decision, an escalation whose call is in
            // the window), or the mechanism.
            _ => {}
        }
    }

    /// The recorded decision in words, with the note an allow was sent with.
    fn decision_words(&self, decision: &GateDecision) -> String {
        let note = self.note_in(&decision.call_id.0);
        decided(decision, self.reading.me, note.as_deref())
    }

    /// A call's handle, or `seq` when no assistant entry issued the call.
    fn label(&self, call_id: &str, seq: Seq) -> String {
        self.index
            .call(call_id)
            .map_or_else(|| seq.to_string(), |call| call.handle.clone())
    }

    fn user(&mut self, entry: &LogEntry, blocks: &[ContentBlock]) {
        // The kickoff belongs to the session's opening, as the preamble does
        // (docs/context.md).
        if entry.source.as_deref() == Some(crate::record::names::sources::KICKOFF_SOURCE) {
            return;
        }
        // An allow's note is on its call's line, or on the decision's.
        if let Some(call_id) = self.index.note_for(entry.seq)
            && self.decision_stated(call_id)
        {
            return;
        }
        // A redirect's message is on its call's line, or on the decision's.
        if let Some(call_id) = self.index.steer(entry.seq).map(str::to_string) {
            if self.decision_stated(&call_id) {
                return;
            }
            let decision = self.index.decision(&call_id);
            let by = decision.and_then(|(_, d)| d.source.as_deref());
            let by = self.name(by);
            let text = text_of(blocks);
            self.push(entry.seq, format!("{by}: {text}"));
            return;
        }
        let from = self.name(entry.source.as_deref());
        let text = text_of(blocks);
        if !text.is_empty() {
            self.push(entry.seq, format!("{from}: {text}"));
        }
        for block in blocks {
            if let ContentBlock::Attachment(arrival) = block {
                self.push(entry.seq, format!("{from} attached {}", arrival.path));
            }
        }
    }

    fn assistant(&mut self, seq: Seq, output: &AssistantOutput) {
        let (prose, calls) = assistant(output);
        let speaker = self.reading.speaker().to_string();
        // A page resuming inside this entry renders from the call its handle names:
        // the prose and the calls before it are on the page before.
        let resume_at = self
            .resume
            .filter(|resume| resume.seq == seq)
            .and_then(|resume| resume.call);
        if resume_at.is_none() {
            for text in prose {
                self.push(seq, format!("{speaker}: {text}"));
            }
        }
        for (i, call) in calls
            .iter()
            .enumerate()
            .skip(resume_at.map_or(0, |n| n - 1))
        {
            let handle = call_label(seq, i, calls.len());
            match crate::tools::process_monitor::ask_of_call(&calls, i) {
                Some((question, n, of)) => self.ask(i + 1, &handle, &call.id.0, &question, n, of),
                None => {
                    let line = self.call_line(call);
                    self.push_call(i + 1, handle, line);
                }
            }
        }
    }

    /// ``bash `cmd` — intent → allowed by you → ok, it saw 1 line``, with each
    /// escalation before the decision: `→ escalated by p to you: "<note>" →`.
    fn call_line(&self, call: &ToolCall) -> String {
        let id = call.id.0.as_str();
        let mut head = crate::record::names::tools::display_name(&call.name);
        if let Some(summary) = call_summary(call) {
            let _ = write!(head, " {}", code_span(&summary));
        }
        if let Some(intent) = call.intent() {
            let _ = write!(head, " — {}", flat(intent));
        }
        let mut parts = vec![head];
        for (_, escalation) in self.escalations_in(id) {
            parts.push(escalated(escalation, self.reading.me));
        }
        if self.reading.held == Some(id) {
            parts.push("waiting for a decision".to_string());
            return parts.join(" → ");
        }
        if let Some((_, decision)) = self.decision_in(id) {
            parts.push(self.decision_words(decision));
        }
        // A refused call's result is the harness's stand-in, not a run.
        if !self.refused_in(id) {
            parts.push(match self.result_in(id) {
                Some(result) => self.words_of(result),
                None => "running".to_string(),
            });
        }
        parts.join(" → ")
    }

    /// The question, then its reply wherever in the log the reply landed.
    fn ask(
        &mut self,
        call: usize,
        handle: &str,
        call_id: &str,
        question: &str,
        n: usize,
        of: usize,
    ) {
        let place = match of {
            1 => String::new(),
            of => format!(" ({n} of {of})"),
        };
        let asked = format!("asked{place}: {question}");
        match self.result_in(call_id) {
            // An answer arrives as a submission; an interrupt or a malformed call
            // carries none (`audit.rs`).
            Some(reply) if reply.submission_id.is_some() => {
                self.push_call(call, handle, asked);
                let from = self.name(reply.source.as_deref());
                let text = result_text(reply);
                self.push(reply.seq, format!("{from}: {text}"));
            }
            Some(_) => self.push_call(call, handle, format!("{asked} → not answered")),
            None => self.push_call(call, handle, asked),
        }
    }

    /// A result whose call is before the window: its own line, under the call's handle.
    fn orphan_result(&mut self, entry: &'a LogEntry, call_id: &str) {
        let label = self.label(call_id, entry.seq);
        if self
            .index
            .call(call_id)
            .is_some_and(|call| call.ask.is_some())
        {
            let body = match entry.submission_id {
                Some(_) => format!(
                    "answered by {}: {}",
                    self.name(entry.source.as_deref()),
                    result_text(entry)
                ),
                None => "not answered".to_string(),
            };
            self.push(label, body);
            return;
        }
        if self.index.refused(call_id) {
            return;
        }
        let words = self.words_of(entry);
        self.push(label, format!("result: {words}"));
    }

    /// A verdict that landed in a later window than its result: a short line naming
    /// the call. Covered by the call's line or the result's when either is in view.
    fn orphan_verdict(&mut self, for_result: Seq, wire: &WireState) {
        let Some(result) = self.index.entry(for_result) else {
            return;
        };
        let Payload::ToolResult { call_id, raw, .. } = &result.payload else {
            return;
        };
        if self.window.contains(&for_result) || self.shown(&call_id.0) {
            return;
        }
        let label = self.label(&call_id.0, for_result);
        let body = saw(raw, Some(wire), true);
        self.push(label, format!("verdict: {body}"));
    }
}

/// A result entry's text: what an `ask`'s reply carries.
fn result_text(entry: &LogEntry) -> &str {
    match &entry.payload {
        Payload::ToolResult { raw, .. } => raw.content.trim_end(),
        _ => "",
    }
}

#[cfg(test)]
mod test;
