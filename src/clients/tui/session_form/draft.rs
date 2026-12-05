//! What the operator has actually overridden (docs/tui.md).
//!
//! The draft is the form's own state and the source of what creation sends. The
//! host's `effective` view is a separate answer *about* this draft — it says
//! what a session would get and which precedence branch supplied it — and never
//! replaces it: folding resolved values back into the draft would turn every
//! inherited default into an explicit override on the first preview
//! (docs/control-api.md). Creation sends the draft's overrides plus, for the
//! roles it leaves untouched, the create-only pins of that answer.

use crate::inference::{
    EffectiveTriage, ModelPin, PreviewPins, ResolvedOptions, SessionOptions, TriageChoice,
    TriagePin,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Role {
    Main,
    Spotter,
    Triage,
}

impl Role {
    /// How the role reads in both the form row and the picker question.
    /// Lower-case, because the whole surface speaks in the picker's voice
    /// (`session_form/render.rs`) and one spelling keeps the two in step.
    /// The role as the catalog's model rule knows it.
    pub(in crate::clients::tui) fn model_role(self) -> crate::clients::client::ModelRole {
        match self {
            Self::Main => crate::clients::client::ModelRole::Main,
            Self::Spotter => crate::clients::client::ModelRole::Spotter,
            Self::Triage => crate::clients::client::ModelRole::Triage,
        }
    }

    pub(in crate::clients::tui) fn label(self) -> &'static str {
        match self {
            Self::Main => "main model",
            Self::Spotter => "spotter model",
            Self::Triage => "triage model",
        }
    }
}

/// One role's override: the connection by name, and the provider-native model id
/// under it. Two fields rather than a `connection/model` slug, because that is
/// what the request shape names and what keeps a native id containing a slash
/// unambiguous (docs/control-api.md).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::clients::tui) struct RoleDraft {
    pub(in crate::clients::tui) connection: String,
    pub(in crate::clients::tui) model: String,
}

/// The triage control has three states: inheriting the configured default,
/// explicitly sharing the main client, or naming a separate one. `Inherit` and
/// `Shared` both *resolve* shared with no configured triage default, but they
/// are different requests: an explicit shared bypasses a configured separate
/// default, and the effective value reads as the operator's own choice rather
/// than the host's.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(in crate::clients::tui) enum TriageDraft {
    #[default]
    Inherit,
    Shared,
    Separate(RoleDraft),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(in crate::clients::tui) struct Draft {
    pub(in crate::clients::tui) main: Option<RoleDraft>,
    pub(in crate::clients::tui) spotter: Option<RoleDraft>,
    pub(in crate::clients::tui) triage: TriageDraft,
    pub(in crate::clients::tui) effort: Option<String>,
    /// Start in its own git worktree: its own checkout and branch at
    /// `.efference/worktrees/<id>` (docs/worktrees.md). A creation-only knob the
    /// host resolves no value for, so it is absent from [`Self::to_options`] and
    /// rides in the creation alone.
    pub(in crate::clients::tui) worktree: bool,
}

impl Draft {
    pub(in crate::clients::tui) fn role(&self, role: Role) -> Option<&RoleDraft> {
        match role {
            Role::Main => self.main.as_ref(),
            Role::Spotter => self.spotter.as_ref(),
            Role::Triage => match &self.triage {
                TriageDraft::Separate(draft) => Some(draft),
                TriageDraft::Inherit | TriageDraft::Shared => None,
            },
        }
    }

    /// Record a role's selection, or clear it back to inheriting — which for
    /// triage is sharing the main client.
    pub(in crate::clients::tui) fn set_role(&mut self, role: Role, selection: Option<RoleDraft>) {
        match role {
            Role::Main => self.main = selection,
            Role::Spotter => self.spotter = selection,
            Role::Triage => {
                self.triage = match selection {
                    Some(draft) => TriageDraft::Separate(draft),
                    None => TriageDraft::Inherit,
                }
            }
        }
    }

    /// The draft as the control routes accept it. Preview and creation take the
    /// same selections, so this one conversion feeds both and they cannot drift
    /// (docs/control-api.md).
    pub(in crate::clients::tui) fn to_options(&self) -> SessionOptions {
        let (connection, model) = split(self.main.as_ref());
        let (spotter_connection, spotter_model) = split(self.spotter.as_ref());
        SessionOptions {
            connection,
            model,
            spotter_connection,
            spotter_model,
            triage: match &self.triage {
                // Inheriting sends nothing, leaving the configured default in
                // charge; an explicit shared sends the mode so it bypasses one.
                TriageDraft::Inherit => None,
                TriageDraft::Shared => Some(TriageChoice::Shared),
                TriageDraft::Separate(draft) => Some(TriageChoice::Separate {
                    connection: Some(draft.connection.clone()),
                    model: draft.model.clone(),
                    auto_choice: false,
                }),
            },
            effort: self.effort.clone(),
            ..SessionOptions::default()
        }
    }
}

impl Draft {
    /// The create-only pins for the roles the operator left untouched: the
    /// effective identities the preview displayed, so a launch uses what was on
    /// screen even if the learned rankings moved in between. A touched role is
    /// an explicit selection and sends no pin; a role with no effective value
    /// has nothing to pin, and its absence resolves as omission. Shared and a
    /// separate triage stay distinct, and the provider is dropped because the
    /// host reads it from the connection rather than trusting a client value.
    pub(in crate::clients::tui) fn preview_pins(
        &self,
        resolved: &ResolvedOptions,
    ) -> Option<PreviewPins> {
        let pin = |value: &crate::config::user_config::ModelSelection| ModelPin {
            connection: value.connection.clone(),
            model: value.model.clone(),
        };
        let mut pins = PreviewPins::default();
        if self.main.is_none() {
            pins.main = resolved.effective.main.value.as_ref().map(pin);
        }
        if self.spotter.is_none() {
            pins.spotter = resolved.effective.spotter.value.as_ref().map(pin);
        }
        if matches!(self.triage, TriageDraft::Inherit) {
            pins.triage = match &resolved.effective.triage.value {
                Some(EffectiveTriage::Shared) => Some(TriagePin::Shared),
                Some(EffectiveTriage::Separate {
                    selection,
                    auto_choice,
                }) => Some(TriagePin::Separate {
                    connection: selection.connection.clone(),
                    model: selection.model.clone(),
                    auto_choice: *auto_choice,
                }),
                None => None,
            };
        }
        (pins.main.is_some() || pins.spotter.is_some() || pins.triage.is_some()).then_some(pins)
    }
}

fn split(draft: Option<&RoleDraft>) -> (Option<String>, Option<String>) {
    match draft {
        Some(draft) => (Some(draft.connection.clone()), Some(draft.model.clone())),
        None => (None, None),
    }
}
