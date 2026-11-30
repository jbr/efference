//! A tool call's raw result and what it carries besides text (docs/log-and-projection.md).

use super::*;

/// The full, immutable result of a tool run. Survives in the log forever; never
/// overwritten by triage — that is what makes every triage reversible.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct RawResult {
    pub content: String,
    pub is_error: bool,
    /// Set **only by the control-channel entry view**, and only on the window and
    /// frame copies of an oversized result: it says the `content` beside it is a
    /// prefix, and how much of the whole string that prefix is
    /// (`routes/entry_view.rs`, docs/control-api.md). The mirror of
    /// [`ResultImage::data`], which the same views omit — a Rust client parsing a
    /// view with this shared type reads the elision as a value rather than
    /// inferring it from a length. The log itself always writes `content` whole
    /// and never writes this field, so it is `None` in every in-process result and
    /// absent from every logged line.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_elided: Option<ContentElision>,
    /// Images the tool returned alongside `content` (docs/log-and-projection.md).
    /// The realized bytes live here, in the log entry itself, so projection is a
    /// copy of stored data — never a re-read or re-encode of anything on disk.
    /// Encoding happens once, at tool-run time. Defaulted and skipped when empty,
    /// so text-only results are unaffected.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<ResultImage>,
    /// The structured body of an `ask` reply, when the answer carried
    /// references (docs/process-monitor.md, docs/control-api.md). The
    /// authoritative form for projection — under `WireState::Raw` the wire
    /// renders this, not `content` — while `content` stays the readable form
    /// the transcript and every triaged view show. `None` for every plain
    /// answer, so logged bytes are unchanged. Truncated control views
    /// (`routes/entry_view.rs`) omit it beside elided content.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub document: Option<Box<UserContent>>,
    /// Set at capture, only on a result whose text crossed the retention
    /// trigger (docs/triage.md): `content` beside it is then a preview, and
    /// this says how large the whole output was, where the rest is, and what
    /// the saved file could not hold. Every reader that states a retained
    /// result — the wire notice, the triage view's header, the transcript —
    /// renders [`Retained::remainder`], so the fact is stated one way. `None`
    /// on every ordinary result, so logged bytes are unchanged.
    /// Boxed like `document` above: a rare, bulky record that would otherwise
    /// swell every in-flight `RawResult` past the size lints.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retained: Option<Box<Retained>>,
}

impl RawResult {
    /// A text result with no images and no elision, flagged as the caller says.
    /// [`text`](Self::text) and [`error`](Self::error) name the two common cases.
    pub fn new(content: impl Into<String>, is_error: bool) -> Self {
        Self {
            content: content.into(),
            is_error,
            content_elided: None,
            images: Vec::new(),
            document: None,
            retained: None,
        }
    }

    /// A successful text result.
    pub fn text(content: impl Into<String>) -> Self {
        Self::new(content, false)
    }

    /// An error result.
    pub fn error(content: impl Into<String>) -> Self {
        Self::new(content, true)
    }

    /// Attach the images the tool returned beside `content`. Builds; a recorded
    /// result is never amended.
    pub fn with_images(mut self, images: Vec<ResultImage>) -> Self {
        self.images = images;
        self
    }

    /// Attach the structured body of an `ask` reply — `None` for a plain
    /// answer, which keeps the logged bytes unchanged. Builds; a recorded
    /// result is never amended.
    pub fn with_document(mut self, document: Option<UserContent>) -> Self {
        self.document = document.map(Box::new);
        self
    }

    /// Attach the retention record of a preview capture, and with it the
    /// meaning of `content` as a preview (docs/triage.md). Builds; a recorded
    /// result is never amended.
    pub fn with_retained(mut self, retained: Option<Retained>) -> Self {
        self.retained = retained.map(Box::new);
        self
    }
}

/// What capture recorded about a result it kept as a preview (docs/triage.md):
/// how large the whole output was, and where the rest of it is. The entry is
/// the audit trail — a result whose full output sits in no entry still states
/// what became of it, and replay never reads the file back.
///
/// Above the retention trigger, `content` is the preview the capture built and
/// the rest of the output is an ordinary file beside the log; the entry does
/// not hold the full text, and nothing projects it back from the file. The
/// preview's omitted span is marked inside `content` itself, so the sizes here
/// describe the *file*: `omitted_bytes` is what the output held past the
/// retention ceiling, in no file — a size fact about the output, stated
/// whatever the save's outcome.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct Retained {
    /// The masked byte length of the whole output — what the log would have
    /// held under an unlimited cap.
    pub original_bytes: usize,
    /// How many bytes of the output lay past the retention ceiling, held by
    /// no file. Zero whenever the whole output was small enough to save.
    pub omitted_bytes: usize,
    /// How the save came out.
    pub save: SaveOutcome,
}

/// How a retained result's save came out. The reason a failed save holds is
/// the write error's text — the log records why there rather than leaving the
/// failure to be reconstructed from stderr.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub enum SaveOutcome {
    /// The rest of the output is at this path, as the model addresses it —
    /// relative to the session's working directory when the store sits inside
    /// it, absolute otherwise (a worktree session's storage sits under the
    /// project, outside its working directory).
    Saved { path: String },
    /// Nothing was written. The preview still triages; the failure's reason
    /// is the error's text.
    NotSaved { reason: String },
}

impl Retained {
    /// Where the rest of the output is, as one line every grain states the
    /// same way — the wire notice, the triage view's header, the transcript's
    /// outcome phrase, the zoom's retained line. One wording for one fact, so
    /// no reader has to reconcile two phrasings of where the output went.
    pub fn remainder(&self) -> String {
        match &self.save {
            SaveOutcome::Saved { path } => {
                if self.omitted_bytes > 0 {
                    let stored = self.original_bytes - self.omitted_bytes;
                    format!(
                        "the first {stored} bytes are saved at {path}; {} \
                         past the retention ceiling are not",
                        count_bytes(self.omitted_bytes)
                    )
                } else {
                    format!(
                        "the full output ({}) is saved at {path}",
                        count_bytes(self.original_bytes)
                    )
                }
            }
            SaveOutcome::NotSaved { reason } => format!(
                "the full output ({}) was not saved: {reason}",
                count_bytes(self.original_bytes)
            ),
        }
    }
}

/// `{n} bytes`, with the singular spelled out — the form every byte count in
/// a retained line takes.
fn count_bytes(bytes: usize) -> String {
    match bytes {
        1 => "1 byte".to_string(),
        n => format!("{n} bytes"),
    }
}

/// The tag on a `content` a control-channel view truncated: how many bytes the view
/// carries, and how many the whole result holds. `GET /log/:seq` serves the rest
/// (docs/control-api.md).
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct ContentElision {
    pub kept_bytes: usize,
    pub total_bytes: usize,
}

/// One image in a [`RawResult`]: the exact bytes projected onto the wire, plus
/// the dimensions of the image as encoded. `width`/`height` are log metadata
/// (audit, TUI, token math) — the wire image block carries only `media_type` +
/// `data`; the dimensions the *model* needs ride in the result's text content,
/// written by the tool.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct ResultImage {
    /// An API-accepted media type: `image/jpeg`, `image/png`, `image/gif`, or
    /// `image/webp`.
    pub media_type: String,
    /// Standard base64 of the encoded image, stored exactly as it will appear
    /// in the wire block's `source.data`. `#[serde(default)]` because the
    /// control-channel views omit this field (the bytes are fetched from
    /// `GET /log/:seq/images/:idx` instead — `routes/entry_view.rs`,
    /// docs/control-api.md), and a client parsing a view with this shared type
    /// reads it back empty. The log itself always writes it.
    #[serde(default)]
    pub data: String,
    pub width: u32,
    pub height: u32,
}
