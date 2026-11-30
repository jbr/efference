//! Retention of oversized tool results (docs/triage.md): the trigger, the preview
//! capture stores as the entry's content, and the store the rest of the output
//! is saved to beside the log.

use super::*;
use crate::curation::triage::verbatim_handle;
use crate::record::log::{Retained, SaveOutcome};
use std::path::Path;

/// The store's directory name inside a session dir (`.efference/<id>/results/`).
pub const DIR_NAME: &str = "results";

/// The results directory of one session, given its session storage directory.
pub fn dir_for_session(session_dir: &Path) -> PathBuf {
    session_dir.join(DIR_NAME)
}

/// The retention trigger (docs/triage.md): at or below this many bytes of masked
/// text, a result is captured as it always was; above it, capture stores a
/// preview and saves the whole output as a file beside the log, so a noisy call
/// is still triaged in full and its output is still reachable. One constant
/// beside the limits below, so the trigger is tuned in one edit.
pub(crate) const RETAINED_TRIGGER_BYTES: usize = 8 * 1024;
/// Preview bounds: the lines kept from each end of the output, and the most
/// text the preview may hold.
pub(crate) const PREVIEW_LINES: usize = 10;
pub(crate) const PREVIEW_BYTES: usize = 4 * 1024;
/// The retention ceiling: the most one result's saved file holds. Past it the
/// head of the output is kept, the tail is counted in the entry's
/// `omitted_bytes`, and the preview's tail is taken from the portion the file
/// holds.
pub(crate) const RETAINED_FILE_LIMIT: usize = 2 * 1024 * 1024;

/// The save outcome recorded when there is no store at all — a test or offline
/// session, which has nowhere to put a file. The preview still triages.
const NO_STORE_REASON: &str = "no results directory for this session";

/// The results directory, and how the model addresses it.
#[derive(Debug, Clone)]
pub(crate) struct Store {
    /// Where the files are.
    dir: PathBuf,
    /// The same directory as a notice names it — relative to the session's
    /// working root when the store is inside it (docs/control-channel.md).
    display: PathBuf,
}

impl Store {
    pub fn new(dir: impl Into<PathBuf>, display: impl Into<PathBuf>) -> Self {
        Self {
            dir: dir.into(),
            display: display.into(),
        }
    }

    /// Write one result's retained body, named by the seq its entry has,
    /// and return the path as the model addresses it. Overwrites what is
    /// already there: the only collision is a file a failed append left
    /// behind — no entry references it, and the next capture at that seq is
    /// the file's owner.
    fn save(&self, seq: Seq, body: &str) -> io::Result<String> {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        std::fs::create_dir_all(&self.dir)?;
        let name = format!("{seq}.txt");
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(crate::record::session_dir::FILE_MODE)
            .open(self.dir.join(&name))?;
        file.write_all(body.as_bytes())?;
        Ok(self.display.join(name).to_string_lossy().into_owned())
    }
}

/// What capture does with one result's text: `None` when the entry keeps the
/// text as it is; above the trigger, the preview that replaces the entry's
/// content and the body the file holds.
struct Plan {
    preview: String,
    /// The masked text the file holds, already cut at the ceiling.
    file_body: String,
    original_bytes: usize,
    /// Bytes past the ceiling, held by no file.
    omitted_bytes: usize,
}

/// The retention plan for a result, or `None` when the text is within the
/// trigger. A result carrying an `ask` reply's structured document is never
/// retained: its `content` is a readable rendering of an answer, not output
/// to page through, and the cap `run_ask` applies is its bound instead
/// (docs/triage.md). The plan is built from the masked text, so the file, the
/// preview, and the entry all hold the same bytes.
fn plan_for(raw: &RawResult) -> Option<Plan> {
    if raw.document.is_some() {
        return None;
    }
    // A verbatim handle (docs/triage.md) has to be on the wire byte for
    // byte, and a preview could drop it into the omitted middle — the one
    // place the triage's bypass check would no longer find it. Whatever the
    // size, such a result is never retained.
    if verbatim_handle(&raw.content).is_some() {
        return None;
    }
    let original_bytes = raw.content.len();
    if original_bytes <= RETAINED_TRIGGER_BYTES {
        return None;
    }
    // The file holds the head of the output, cut at the ceiling on a character
    // boundary; the preview's tail is taken from what the file holds, so every
    // line the model sees is a line the file has.
    let file_body = char_prefix(&raw.content, RETAINED_FILE_LIMIT).to_string();
    let omitted_bytes = original_bytes - file_body.len();
    let preview = preview_of(&file_body);
    Some(Plan {
        preview,
        file_body,
        original_bytes,
        omitted_bytes,
    })
}

/// The first `limit` bytes of `text`, cut before a character boundary so the
/// result is valid UTF-8.
fn char_prefix(text: &str, limit: usize) -> &str {
    let mut end = limit.min(text.len());
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// The preview capture stores as a retained result's `content`: the first and
/// last [`PREVIEW_LINES`] lines of `body`, within [`PREVIEW_BYTES`] of text,
/// with the omitted span marked by a line that counts what it leaves out. The
/// preview's own numbering — whatever view numbers its lines — is the only
/// coordinate system a verdict addresses, so the marker counts lines and never
/// states the original numbering.
///
/// Both ends survive every shrink: whatever else the byte budget sheds, the
/// preview keeps a non-empty share of the body's first and last lines, so a
/// reader always sees where the output began and where it ended.
fn preview_of(body: &str) -> String {
    let lines: Vec<&str> = body.lines().collect();
    let total = lines.len();
    let mut head_len = total.min(PREVIEW_LINES);
    let mut tail_len = total.saturating_sub(head_len).min(PREVIEW_LINES);
    if tail_len == 0 && total >= 2 {
        // The head would hold every line, including the last: hold that line
        // back for the tail, so a later shed keeps the output's end on the
        // page.
        head_len -= 1;
        tail_len = 1;
    }
    let mut head: Vec<&str> = lines[..head_len].to_vec();
    let mut tail: Vec<&str> = if tail_len > 0 {
        lines[total - tail_len..].to_vec()
    } else {
        Vec::new()
    };
    let mut omitted = total - head_len - tail_len;
    // Shrink to the byte budget by dropping whole lines from the inner edge of
    // the larger portion — ties from the tail — so both ends keep their place.
    // A portion down to one line gets that line cut at a character boundary
    // instead of dropped — but only once the rest fits beside it, and when
    // both portions are down to one line, the room that's left is split
    // between them, so neither end goes empty.
    loop {
        let len = assembled_len(&head, &tail, omitted);
        if len <= PREVIEW_BYTES {
            break;
        }
        let head_text: usize = head.iter().map(|l| l.len()).sum();
        let tail_text: usize = tail.iter().map(|l| l.len()).sum();
        let (portion, from_tail) =
            if tail_text > head_text || (tail_text == head_text && !tail.is_empty()) {
                (&mut tail, true)
            } else {
                (&mut head, false)
            };
        if portion.len() > 1 {
            if from_tail {
                portion.remove(0);
            } else {
                portion.pop();
            }
            omitted += 1;
            continue;
        }
        let line = portion[0];
        let rest = len - line.len();
        let cut = char_prefix(line, PREVIEW_BYTES.saturating_sub(rest));
        // The rest fits beside a non-empty cut of this line, so the assembled
        // preview is bounded and this end keeps its place. A cut that backs
        // off past a multibyte character to nothing takes the paths below
        // instead, which leave the line whole or split the room.
        if rest < PREVIEW_BYTES && !cut.is_empty() {
            portion[0] = cut;
            break;
        }
        // A cut here would be empty or leave the rest over budget, so the
        // room has to come from the other end: it still has whole lines to
        // shed, or the two of them split what's left.
        if from_tail {
            if head.len() > 1 {
                head.pop();
                omitted += 1;
                continue;
            }
        } else if tail.len() > 1 {
            tail.remove(0);
            omitted += 1;
            continue;
        }
        // Both ends are down to one line and either alone busts the budget:
        // split the room between them, the tail keeping the extra byte.
        let joins = 1 + usize::from(omitted > 0);
        let overhead = marker_of(omitted).map_or(0, |m| m.len()) + joins;
        let room = PREVIEW_BYTES.saturating_sub(overhead);
        head[0] = char_prefix(head[0], room / 2);
        tail[0] = char_prefix(tail[0], room - room / 2);
        break;
    }
    let marker = marker_of(omitted);
    let mut parts = head;
    if let Some(marker) = &marker {
        parts.push(marker.as_str());
    }
    parts.extend(tail);
    parts.join("\n")
}

/// The preview's in-content marker for the lines it leaves out: a count, never
/// the original numbering, so no second coordinate system competes with the
/// numbering a verdict addresses.
fn marker_of(omitted: usize) -> Option<String> {
    let noun = match omitted {
        1 => "line",
        _ => "lines",
    };
    (omitted > 0).then(|| format!("… [{omitted} {noun} omitted] …"))
}

/// How many bytes the assembled preview holds: its lines, its marker if any,
/// and the joins between them.
fn assembled_len(head: &[&str], tail: &[&str], omitted: usize) -> usize {
    let text: usize = head.iter().map(|l| l.len()).sum::<usize>()
        + tail.iter().map(|l| l.len()).sum::<usize>()
        + marker_of(omitted).map_or(0, |m| m.len());
    let parts = head.len() + tail.len() + usize::from(omitted > 0);
    text + parts.saturating_sub(1)
}

impl Session {
    /// Install the retention store. Called once by the runtime, on the path
    /// create and resume share; unset in tests and offline sessions, where an
    /// oversized result still triages as a preview and the entry records the
    /// save as not-saved.
    pub(crate) fn set_retention_store(&self, store: Store) {
        let _ = self.retention_store.set(store);
    }

    /// Append a tool result, retaining an oversized one (docs/triage.md): the
    /// one path every captured result takes, where masked text meets the
    /// retention trigger. The whole decision — mask, plan, save, rewrite,
    /// append — happens under the log lock, so the seq a retained file is
    /// named by is exactly the seq its entry lands at: the file exists before
    /// the entry that names it, and no other writer can move the seq between
    /// the two. Below the trigger this is [`append`](Session::append) for a
    /// `ToolResult` payload.
    pub fn append_tool_result(
        &self,
        turn: Turn,
        payload: Payload,
        submission_id: Option<String>,
        source: Option<String>,
    ) -> io::Result<Seq> {
        let mut payload = payload;
        let mut log = self.log.lock().unwrap();
        // The mask choke point (docs/env.md): the one pass, made here so the
        // file below is written from the same filtered text the entry holds.
        // The append is `append_masked_submission`, which does not filter
        // again — a second pass could run with an `[env]` edit adopted in
        // between (the masker holds its own lock, not the log's) and leave
        // the file and the entry from different passes.
        log.mask_payload(&mut payload);
        if let Payload::ToolResult { raw, .. } = &mut payload
            && let Some(plan) = plan_for(raw)
        {
            let seq = log.entries().len() as Seq;
            let save = match self.retention_store.get() {
                Some(store) => match store.save(seq, &plan.file_body) {
                    Ok(path) => SaveOutcome::Saved { path },
                    Err(error) => SaveOutcome::NotSaved {
                        reason: error.to_string(),
                    },
                },
                None => SaveOutcome::NotSaved {
                    reason: NO_STORE_REASON.to_string(),
                },
            };
            raw.content = plan.preview;
            raw.retained = Some(Box::new(Retained {
                original_bytes: plan.original_bytes,
                omitted_bytes: plan.omitted_bytes,
                save,
            }));
        }
        #[cfg(test)]
        self.fail_if_marked()?;
        let seq = log.append_masked_submission(turn, payload, submission_id, source)?;
        self.observe_operations(&log);
        drop(log);
        self.appended.notify_waiters();
        Ok(seq)
    }
}

#[cfg(test)]
mod test;
