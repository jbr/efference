//! The new-session form (docs/tui.md): the client half of the session-options
//! surface `QUERY /sessions` and `POST /sessions` serve (docs/control-api.md).
//!
//! Four host-owned inputs meet here and nowhere else — the connection inventory
//! from `GET /inference`, the model catalog from `GET /inference/catalog`
//! (docs/model-catalog.md; each connection's entry is replaced as its own read
//! lands), the effective draft `QUERY /sessions` recomputes after each edit, and
//! the creation the form finally posts. The form owns none of
//! them: it holds the operator's raw overrides ([`Draft`]) and the host's latest
//! answer about them ([`ResolvedOptions`]) side by side, and renders the
//! difference.
//!
//! Preview is recomputed on *committed* edits — leaving a picker or accepting an
//! editor — never per keystroke. Typing in the model picker's query and in the
//! text editors is local, so the request rate follows selections rather than
//! characters and no debounce timer is needed.

mod draft;
mod inline;
mod matcher;
mod pages;
mod picker;
mod picker_render;
mod picker_rows;
pub(super) mod render;
#[cfg(test)]
mod test;

pub use inline::{run, run_hosted};

pub(crate) use draft::Role;
pub(in crate::clients::tui) use draft::{Draft, RoleDraft, TriageDraft};

use crate::clients::client::ConnectionCatalog;
use crate::clients::tui::inline_list::Line;
use crate::inference::{ConnectionInventory, PreviewPins, ResolvedOptions, SessionOptions};
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use matcher::Chip;
use std::path::PathBuf;

/// The form page's most rows: start, main, effort, spotter, triage, worktree. The
/// viewport is sized for this many (`render.rs`); the cursor bound is [`Form::rows`],
/// which is one fewer where the host says a worktree cannot start.
const FORM_ROWS: usize = 6;

/// Rows the model picker gets before it scrolls. Sized so the root view — the
/// top recents and every connection of a typical host — fits without scrolling
/// (`picker.rs`).
const MENU_ROWS: usize = 12;

/// The most rows the picker's viewport reserves, however many connections a
/// host lists.
const MAX_PICKER_ROWS: usize = 20;

/// How stale a copy may be before a no-match query reads the connection again
/// (`picker.rs`). The host raises anything under a minute to a minute.
const CATALOG_MISS_MAX_AGE: u64 = 60;

const EFFORTS: &[&str] = &["Use default", "low", "medium", "high", "xhigh", "max"];

/// Where a created session would run, and what the host has to offer for it.
/// The client that opened the form supplies both: the working root is that
/// client's own, and so is the environment used for creation — which is why
/// the form displays this rather than asking, and why it cannot be edited until
/// there is a way to capture an environment at an arbitrary directory
/// (backlog/new-session-form.md).
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct NewSessionContext {
    pub(crate) cwd: PathBuf,
    /// `GET /inference`, sorted by name. Empty until the first read lands, which
    /// the form states rather than rendering as an empty menu.
    pub(crate) connections: Vec<ConnectionInventory>,
    /// `GET /inference/catalog` for the same root: each connection's listing
    /// with its status and the recent ranks. Empty when the read failed or no
    /// host is behind the form — the picker then offers the connections and
    /// the typed-id path only.
    pub(crate) catalog: Vec<ConnectionCatalog>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Page {
    Form,
    /// The one model picker (`picker.rs`): a typeahead over the catalog tree. The
    /// chips are the path taken so far; `query` filters what is under them.
    Picker {
        role: Role,
        path: Vec<Chip>,
        query: Line,
        selected: usize,
        /// Connections whose no-match refresh was already requested during this
        /// visit, so the client requests at most one refresh per connection.
        refreshed: Vec<String>,
    },
    Effort {
        selected: usize,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Form {
    context: NewSessionContext,
    draft: Draft,
    /// The host's last accepted answer about [`draft`](Self::draft). `None`
    /// before the first preview lands; stale between an edit and its reply,
    /// which the rendering marks rather than blanking — a blank form on every
    /// keystroke reads worse than a value one edit behind.
    resolved: Option<ResolvedOptions>,
    /// The request [`resolved`](Self::resolved) answered, so a launch can tell
    /// whether the values on screen describe the current draft.
    resolved_for: Option<SessionOptions>,
    /// Preview requests whose replies have not been folded in, oldest first.
    /// Replies arrive in request order, so the front is the request the next
    /// reply answers. A reply for a draft the operator has since moved on from
    /// is dropped and the current draft re-sent.
    pending: Vec<SessionOptions>,
    selected: usize,
    page: Page,
    /// True from the moment creation is posted until the host answers. Creation
    /// is not idempotent, so the accept key is refused while one is in flight.
    creating: bool,
    note: Option<String>,
}

/// The container action for a keypress. The form issues no requests
/// itself: it names them, and the container's host dispatcher addresses the
/// socket (`tui/run.rs`).
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Action {
    Continue,
    Cancel,
    /// Recompute the effective draft — a committed edit, not a keystroke.
    Preview(SessionOptions),
    /// Post the creation. The container attaches the working root and the
    /// environment, which never enter the UI thread (docs/env.md). `worktree` is
    /// creation-only — the options in `options` are exactly what a preview
    /// resolves, and the host resolves no worktree value (docs/worktrees.md).
    /// `pins` are the effective identities the current preview showed for the
    /// roles the draft left untouched, so the launch uses what was on screen
    /// even if the learned rankings moved in between. They are create-only and
    /// never become draft overrides (docs/control-api.md).
    Create {
        options: SessionOptions,
        pins: Option<PreviewPins>,
        worktree: bool,
    },
    /// Read one connection's catalog entry again, awaiting the provider when
    /// the stored copy is older than `max_age` seconds. Answered with
    /// [`Form::catalog_returned`].
    RefreshCatalog {
        connection: String,
        max_age: Option<u64>,
    },
}

impl Form {
    pub(crate) fn new(context: NewSessionContext) -> Self {
        Self {
            context,
            draft: Draft::default(),
            resolved: None,
            resolved_for: None,
            pending: Vec::new(),
            selected: 0,
            page: Page::Form,
            creating: false,
            note: None,
        }
    }

    /// Where a session created from this form would run — the root the client
    /// supplied, and the one creation sends.
    pub(crate) fn cwd(&self) -> &std::path::Path {
        &self.context.cwd
    }

    /// Resolve the untouched draft, so the form opens showing the defaults a
    /// session would actually get rather than blanks. Same request as any later
    /// edit; it is named separately only because nothing was edited to trigger it.
    pub(crate) fn initial_preview(&mut self) -> Action {
        self.preview()
    }

    /// The inventory landed (or was replaced by a re-read). Selections already
    /// made are kept even if their connection has gone: the host is the
    /// authority on whether a draft is usable, and it reports that as an issue
    /// rather than the client silently discarding an edit.
    pub(crate) fn connections_loaded(&mut self, connections: Vec<ConnectionInventory>) {
        self.context.connections = connections;
    }

    /// Fold in a preview reply. A reply for a draft that has since moved on is
    /// dropped, and the current draft is re-sent if it has no request of its
    /// own outstanding. A successful reply records the request it answered, so
    /// a launch pins exactly what is on screen; a failed one keeps the last
    /// answer for display but marks it not current, so a stale snapshot cannot
    /// be launched.
    pub(crate) fn preview_returned(&mut self, resolved: Result<ResolvedOptions, String>) -> Action {
        let current = self.draft.to_options();
        // Replies arrive in request order, so the front names the draft this
        // reply describes.
        let answered = (!self.pending.is_empty()).then(|| self.pending.remove(0));
        if answered.as_ref() != Some(&current) {
            if self.pending.last() != Some(&current) {
                return self.preview();
            }
            return Action::Continue;
        }
        match resolved {
            Ok(resolved) => {
                self.resolved = Some(resolved);
                self.resolved_for = Some(current);
                self.note = None;
                // A directory that cannot start a worktree takes the row away, and
                // the draft's knob with it, so creation never sends what the host
                // would refuse (docs/worktrees.md).
                if !self.worktree_offered() {
                    self.draft.worktree = false;
                    self.selected = self.selected.min(self.rows() - 1);
                }
            }
            Err(error) => {
                self.resolved_for = None;
                self.note = Some(error);
            }
        }
        Action::Continue
    }

    /// Whether the form offers the worktree row: until the host has answered, it is
    /// shown; once it has, only if the preview permits a worktree there.
    fn worktree_offered(&self) -> bool {
        self.resolved
            .as_ref()
            .is_none_or(|resolved| resolved.worktree)
    }

    /// The rows shown on the form page and available for cursor selection.
    fn rows(&self) -> usize {
        FORM_ROWS - usize::from(!self.worktree_offered())
    }

    /// Creation failed. The draft is kept exactly as it was: the operator's edits
    /// are the expensive part, and a refused creation minted nothing to reconcile
    /// with (docs/control-api.md).
    pub(crate) fn creation_failed(&mut self, message: String) {
        self.creating = false;
        self.page = Page::Form;
        self.note = Some(message);
    }

    /// Ask for a fresh preview of the current draft, recording what was sent so
    /// a reply that arrives after the next edit can be recognized as stale.
    fn preview(&mut self) -> Action {
        let options = self.draft.to_options();
        self.pending.push(options.clone());
        Action::Preview(options)
    }

    pub(super) fn paste(&mut self, text: &str) -> Action {
        let Page::Picker {
            query, selected, ..
        } = &mut self.page
        else {
            return Action::Continue;
        };
        query.paste(text);
        *selected = 0;
        self.refresh_on_miss()
    }

    /// The connections available for a role. Every configured connection is
    /// listed, including an unavailable one: omitting it would present a
    /// credential problem as a connection that was never configured, and the
    /// host says which it is (docs/control-api.md).
    fn connections(&self) -> &[ConnectionInventory] {
        &self.context.connections
    }

    pub(super) fn handle(&mut self, key: KeyEvent) -> Action {
        if key.kind == KeyEventKind::Release {
            return Action::Continue;
        }
        if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
            return Action::Cancel;
        }
        if key.code == KeyCode::Esc {
            self.note = None;
            match &mut self.page {
                Page::Form => return Action::Cancel,
                Page::Picker {
                    query, selected, ..
                } if !query.text().is_empty() => {
                    *query = Line::new("");
                    *selected = 0;
                }
                _ => self.page = Page::Form,
            }
            return Action::Continue;
        }
        match self.page {
            Page::Form => self.handle_form_key(key),
            Page::Picker { .. } => self.handle_picker_key(key),
            Page::Effort { .. } => {
                if let Page::Effort { selected } = &mut self.page {
                    move_selection(selected, EFFORTS.len(), key);
                }
                match (key.code, &self.page) {
                    (KeyCode::Enter, Page::Effort { selected }) => {
                        let selected = *selected;
                        self.draft.effort = (selected > 0).then(|| EFFORTS[selected].to_string());
                        self.page = Page::Form;
                        self.preview()
                    }
                    _ => Action::Continue,
                }
            }
        }
    }

    fn handle_form_key(&mut self, key: KeyEvent) -> Action {
        match step(key) {
            Some(Step::Back) => self.selected = self.selected.saturating_sub(1),
            Some(Step::Forward) => self.selected = (self.selected + 1).min(self.rows() - 1),
            None => {}
        }
        match key.code {
            KeyCode::Enter => {
                self.note = None;
                self.page = match self.selected {
                    0 => return self.start(),
                    1 => Self::picker(Role::Main),
                    2 => Page::Effort {
                        selected: self
                            .draft
                            .effort
                            .as_ref()
                            .and_then(|s| EFFORTS.iter().position(|e| e == s))
                            .unwrap_or(0),
                    },
                    3 => Self::picker(Role::Spotter),
                    // A boolean: no page, and no preview — the host resolves no
                    // worktree value to re-answer (docs/worktrees.md).
                    5 => {
                        self.draft.worktree = !self.draft.worktree;
                        return Action::Continue;
                    }
                    // The triage row, and the fallback for an index past the list.
                    _ => Self::picker(Role::Triage),
                };
            }
            KeyCode::Char('r') if key.modifiers.is_empty() => {
                match self.selected {
                    1 => self.draft.main = None,
                    2 => self.draft.effort = None,
                    3 => self.draft.spotter = None,
                    4 => self.draft.triage = TriageDraft::Inherit,
                    // The worktree knob is client-only, so its reset needs no
                    // preview to reconcile.
                    5 => {
                        self.draft.worktree = false;
                        return Action::Continue;
                    }
                    _ => return Action::Continue,
                }
                return self.preview();
            }
            _ => {}
        }
        Action::Continue
    }

    /// Enter on `Start session`. Refused while a preview is in flight, or while
    /// the last answer does not describe the current draft (there is no
    /// snapshot to pin), or when the host flagged a field it would refuse
    /// anyway: posting a creation the host is known to reject spends a round
    /// trip to learn what is already on screen.
    fn start(&mut self) -> Action {
        if self.creating {
            return Action::Continue;
        }
        let current = self.draft.to_options();
        let answer = self
            .resolved
            .as_ref()
            .filter(|_| self.resolved_for.as_ref() == Some(&current));
        // Read the facts that need the answer before mutating the form.
        let issues = answer.map(|resolved| !resolved.issues.is_empty());
        let pins = answer.and_then(|resolved| self.draft.preview_pins(resolved));
        if issues.is_none() || !self.pending.is_empty() {
            self.note = Some("waiting for the host to resolve this draft…".into());
            return Action::Continue;
        }
        if issues == Some(true) {
            self.note =
                Some("this draft has unresolved fields — the marked ones need a value.".into());
            return Action::Continue;
        }
        self.creating = true;
        self.note = Some("creating the session…".into());
        Action::Create {
            options: current,
            pins,
            worktree: self.draft.worktree,
        }
    }
}

/// A list move: the arrows and Tab, plus the emacs pair C-p / C-n.
enum Step {
    Back,
    Forward,
}

fn step(key: KeyEvent) -> Option<Step> {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    match key.code {
        KeyCode::Up | KeyCode::BackTab => Some(Step::Back),
        KeyCode::Down | KeyCode::Tab => Some(Step::Forward),
        KeyCode::Char('p') if ctrl => Some(Step::Back),
        KeyCode::Char('n') if ctrl => Some(Step::Forward),
        _ => None,
    }
}

fn move_selection(selected: &mut usize, len: usize, key: KeyEvent) {
    match step(key) {
        Some(Step::Back) => *selected = selected.saturating_sub(1),
        Some(Step::Forward) => *selected = (*selected + 1).min(len.saturating_sub(1)),
        None => {}
    }
}
