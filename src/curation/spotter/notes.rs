//! The effective `spotter-notes` list, as the prose rung shows it (docs/permissions.md).
//!
//! The list is the one in the session's effective config, which the config watcher
//! replaces when the file's list changes (docs/permissions.md). It goes in the part of the
//! request that is rewritten each call, so a changed list never alters what an earlier
//! call cached. The decision rung puts the same list in its state (`spotter_notes`).

use crate::config::Config;

/// The notes the spotter is shown: the config's list with each note trimmed and the empty
/// ones dropped, or `None` when nothing is left.
pub(super) fn shown(role: &Config) -> Option<Vec<&str>> {
    let notes: Vec<&str> = role
        .spotter_notes
        .iter()
        .map(|note| note.trim())
        .filter(|note| !note.is_empty())
        .collect();
    (!notes.is_empty()).then_some(notes)
}

/// The prose rung's block: the label the persona's notes section names, then one line
/// per note in the order written.
pub(super) fn render(notes: &[&str]) -> String {
    let mut s = String::from("Notes for this mission:\n");
    for note in notes {
        s.push_str(&format!("- {note}\n"));
    }
    s
}
