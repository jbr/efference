//! Where a picker sends the draft when it is committed (docs/tui.md).
//!
//! The method here ends the page: it folds the selection into the [`Draft`],
//! returns to the form, and asks for a fresh preview. That is the whole reason
//! the request rate follows selections rather than keystrokes — the typing that
//! happens *inside* a page never reaches it. The model picker's commit is in
//! `picker.rs`, which calls [`Form::set_role_model`].

use super::*;

impl Form {
    /// Fold a picked model into the draft for `role`. The connection is named,
    /// not indexed: the picker's rows carry the name the host gave them.
    pub(super) fn set_role_model(&mut self, role: Role, connection: &str, model: String) {
        self.draft.set_role(
            role,
            Some(RoleDraft {
                connection: connection.to_string(),
                model,
            }),
        );
    }
}
