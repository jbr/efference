//! One resolution flow for a proposed session's inference options
//! (docs/control-api.md). `QUERY /sessions` serializes the result; `POST /sessions`
//! rejects its issues and then attaches credentials to the same selections, so
//! neither route carries its own copy of the precedence rules.
//!
//! Every field resolves independently. A field the registry can *disprove* — a
//! connection that is not configured, an explicitly supplied temperature — records
//! an issue and resolves to nothing; a field it merely cannot check — a model name
//! the host has no catalog for — resolves from the request unquestioned. "Could not
//! validate" and "nothing known wrong with it" are the same answer here, and
//! creation and boot stay authoritative either way.
//!
//! When the caller supplies a launch-observation ranking, an omitted role
//! resolves through the learned outcomes ahead of the legacy, configured, and
//! automatic fallbacks; explicit requests stand outside that ordering, and a
//! creation's preview pins stand between the two.

use std::path::PathBuf;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::{
    Connection, InferenceRegistry, ModelReference, ResolvedRole, ResolvedTriage, SessionInference,
    TriageChoice, TriageModel, role_secret_values,
};
use crate::config::observations::ranking::{LearnedOutcome, Ranking, ScoredOutcome};
use crate::config::user_config::ModelSelection;
use crate::inference::api::Error;

/// A non-null value supplied for the retired `temperature` field. Presence is
/// the whole meaning: resolution refuses it, and no new session stores one. It
/// accepts any JSON value, and any command-line string, so a legacy caller
/// reaches the actionable refusal instead of a type error about a field it can no
/// longer set (docs/control-api.md). The value is kept so a request built from a
/// legacy client still carries the field across the control channel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RetiredTemperature(serde_json::Value);

impl std::str::FromStr for RetiredTemperature {
    type Err = std::convert::Infallible;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Ok(Self(serde_json::Value::String(value.to_owned())))
    }
}

impl Serialize for RetiredTemperature {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for RetiredTemperature {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        serde_json::Value::deserialize(deserializer).map(Self)
    }
}

/// The editable selections a client proposes, shared by preview and creation. A
/// role has its connection and its provider-native model separately, or has
/// the `connection/model` slug alone for [`InferenceRegistry::parse_model`]
/// to split. Naming the connection is what makes a native id containing a slash
/// unambiguous; the slug stays for surfaces where one opaque string is the
/// convenient thing to pass.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct SessionOptions {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connection: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spotter_connection: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spotter_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub triage: Option<TriageChoice>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// Retired: new sessions use the provider's default sampling. Kept readable so
    /// any explicit non-null value is refused by resolution rather than silently
    /// ignored as an unknown key; no new session sets it (docs/control-api.md).
    #[cfg_attr(test, schemars(skip))]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temperature: Option<RetiredTemperature>,
}

/// The effective role choices a `QUERY /sessions` preview reported, sent back
/// with a creation so the launch uses what a form displayed even if the learned
/// rankings changed in between. It is create-only and separate from
/// [`SessionOptions`]: a pin is not an edit, so an explicit selection still
/// wins, role by role, and an absent pin resolves as if none was sent. A
/// pinned identity validates like an explicit choice — a connection that is
/// gone records an issue instead of falling back to a newer default — and its
/// provenance is [`SelectionSource::Preview`], so it is never recorded in the
/// legacy explicit-pick tables.
// (docs/control-api.md) The create-only request field, and the preview that
// supplies its values.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct PreviewPins {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub main: Option<ModelPin>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spotter: Option<ModelPin>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub triage: Option<TriagePin>,
}

/// One role's effective identity from a preview: its connection and the
/// provider-native model sent upstream. The provider is deliberately absent;
/// the registry supplies it from the connection rather than trusting a value
/// from the client.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct ModelPin {
    pub connection: String,
    pub model: String,
}

/// The effective triage mode from a preview. The two modes stay distinct: a
/// `Shared` pin remains shared when main changes, and a separate pin that names
/// the main client remains separate. `auto_choice` is carried from the
/// preview's effective mode because it is behavioral.
// (docs/triage.md) `auto_choice` selects `tool_choice: auto` rather than
// forcing the triage tool.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum TriagePin {
    Shared,
    Separate {
        connection: String,
        model: String,
        #[serde(default)]
        auto_choice: bool,
    },
}

/// The precedence branch that supplied an effective value. Closed, because a
/// client renders each branch differently: an inherited value is editable in
/// place, a requested one is the edit.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum SelectionSource {
    /// The request named it.
    Request,
    /// The creation sent back the effective value a `QUERY /sessions` preview
    /// reported, so the launch uses the choice a form displayed. Not an edit:
    /// an explicit request wins over it, and it is not recorded as a legacy
    /// pick.
    // (docs/control-api.md) The preview-and-create flow that supplies it.
    Preview,
    /// A learned default from past launches (docs/transport.md,
    /// docs/state-store.md): the decayed explicit picks, or the launch
    /// observations, whose project mass is smoothed by the broader
    /// distribution.
    History,
    /// `[defaults]` in the user's inference config.
    UserDefault,
    /// The main connection's provider supplied its own cheap-band spotter.
    MainProvider,
    /// A connection with access to a decision model supplied jev as the spotter.
    DecisionConnection,
    /// The selected project config's `[transport]`.
    ProjectConfig,
    /// Nothing named it, so the wire omits it and the provider decides.
    ProviderDefault,
    /// Nothing named a separate triage client, so the triage shares main's.
    SharedMain,
}

/// One effective field: the value that would be used, and where it came from.
/// `source: null` marks a field whose resolution *failed* — the paired issue says
/// why. A `value: null` with a source present is an ordinary omission.
// The generated name of each instance joins `Effective` to its parameter with a hyphen,
// which json-schema-to-typescript reads as a word break before a lowercase and an
// uppercase name alike (`Effective-string`, `Effective-ModelSelection`); an underscore
// is kept before an uppercase one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema), schemars(rename = "Effective-{T}"))]
pub struct Effective<T> {
    pub value: Option<T>,
    pub source: Option<SelectionSource>,
}

impl<T> Effective<T> {
    fn resolved(value: T, source: SelectionSource) -> Self {
        Self {
            value: Some(value),
            source: Some(source),
        }
    }

    /// A field nothing named: the wire omits it and the provider decides.
    fn omitted() -> Self {
        Self {
            value: None,
            source: Some(SelectionSource::ProviderDefault),
        }
    }

    /// A field whose resolution failed. The paired issue contains the reason.
    fn failed() -> Self {
        Self {
            value: None,
            source: None,
        }
    }

    fn fail(&mut self) {
        *self = Self::failed();
    }
}

/// The effective triage client, flattened so it reads like the other role
/// selections rather than echoing the request's tagged spelling.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum EffectiveTriage {
    /// The triage runs on the main client.
    Shared,
    Separate {
        #[serde(flatten)]
        selection: ModelSelection,
        auto_choice: bool,
    },
}

/// Why a field could not be used as given. `field` names the request field, so a
/// client can attach the message to the control the operator is editing.
///
/// `field` is a `Cow` rather than a `&'static str` because the type crosses the
/// wire in both directions: the host builds every issue from a literal, and a
/// control client decodes the same type back (docs/control-api.md).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema), schemars(rename = "PreviewIssue"))]
pub struct Issue {
    pub field: std::borrow::Cow<'static, str>,
    pub code: IssueCode,
    pub message: String,
    /// Why, in terms only a local caller should see — a credential loader's own
    /// words, which may name an environment key or a keychain item. Creation
    /// appends it, because the caller is the operator and it is what they need to
    /// fix the connection; preview does not serialize it, because the `message`
    /// above is the whole user-facing answer.
    #[serde(skip)]
    pub detail: Option<String>,
}

impl Issue {
    pub fn new(field: &'static str, code: IssueCode, message: impl Into<String>) -> Self {
        Self {
            field: field.into(),
            code,
            message: message.into(),
            detail: None,
        }
    }

    fn detailed(mut self, detail: impl Into<String>) -> Self {
        self.detail = Some(detail.into());
        self
    }
}

/// The closed issue vocabulary. A client may render an unknown code by its
/// `message` alone, but every code here is one it can special-case.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum IssueCode {
    /// The field is needed and absent.
    Required,
    /// The JSON value is the wrong type for the field.
    InvalidType,
    /// A numeric field is outside its accepted range.
    OutOfRange,
    /// The field was removed from the launch surface; an explicit value is refused.
    Retired,
    /// The value is well-formed but selects nothing that exists.
    InvalidSelection,
    /// The connection is configured, but its credential is disabled or did not load.
    UnavailableConnection,
    /// The selected project config could not be read or parsed.
    InvalidConfig,
}

/// Every effective field plus the issues that would stop creation. Preview
/// serializes this; creation refuses a non-empty `issues` and then resolves
/// credentials for the same selections.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct ResolvedOptions {
    pub effective: EffectiveOptions,
    pub issues: Vec<Issue>,
    /// Whether the proposed `cwd` can start a worktree: it is inside a git work tree
    /// whose `HEAD` resolves. A form offers the worktree option only when this is true.
    // (docs/worktrees.md) Resolution here has no directory information, so it returns
    // `false`; the preview route, in a group above this one, sets it from git.
    pub worktree: bool,
    /// The proposed directory after home expansion, if it resolved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<PathBuf>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct EffectiveOptions {
    pub main: Effective<ModelSelection>,
    pub spotter: Effective<ModelSelection>,
    pub triage: Effective<EffectiveTriage>,
    pub effort: Effective<String>,
}

impl ResolvedOptions {
    /// Mark a field as failed because something upstream of resolution rejected
    /// it — a preview body whose JSON value would not even decode into the
    /// field's type. Resolution treats such a field as absent and would otherwise
    /// report the omission branch, which reads as "nothing was sent" rather than
    /// "what you sent was unusable". One rule holds either way: **a field with an
    /// issue has no source.**
    pub fn invalidate(&mut self, field: &str) {
        let effective = &mut self.effective;
        match field {
            "model" | "connection" => effective.main.fail(),
            "spotter_model" | "spotter_connection" => effective.spotter.fail(),
            "triage" => effective.triage.fail(),
            "effort" => effective.effort.fail(),
            // `cwd` and `config` are the host's own request fields, and a retired
            // field has no effective slot; none has a selection to blank.
            _ => {}
        }
    }
}

/// The request's selection for one role, kept apart from no selection so an
/// invalid override never silently falls back to a default.
enum Requested {
    /// The request named nothing; the default precedence applies.
    Omitted,
    Reference(ModelReference),
    /// The request named something unusable. Its issue is already recorded.
    Failed,
}
/// Which role a learned outcome resolves, for the usability rule that differs
/// by role: main and a separate triage run a turn, so their provider must
/// serve inference; the spotter may sit on a decision-model connection
/// (docs/permissions.md).
#[derive(Clone, Copy)]
enum LearnedRole {
    Main,
    Spotter,
    Triage,
}
/// The ordinary answer for a role, computed once ahead of the learned ranking.
/// Its issues are held back: the learned branch compares against `effective`
/// without reporting problems for a fallback it does not use, and only a
/// fallback that becomes the answer commits them.
struct OrdinaryFallback {
    effective: Effective<ModelSelection>,
    issues: Vec<Issue>,
}

impl OrdinaryFallback {
    /// The fallback's identity for the learned tie rule, when it is usable for
    /// `role` — a fallback that could not run is never preferred over a
    /// learned outcome that can.
    fn identity(&self, registry: &InferenceRegistry, role: LearnedRole) -> Option<LearnedOutcome> {
        let selection = self.effective.value.as_ref()?;
        registry
            .usable_selection(&selection.connection, &selection.model, role)
            .map(|selection| LearnedOutcome::Named {
                connection: selection.connection,
                model: selection.model,
            })
    }
}

/// Main's identity once it resolved, for ranking the secondary roles after it
/// ([`Ranking::spotter`], [`Ranking::triage`]). `None` when main did not
/// resolve: no learned secondary role can condition on it.
fn learned_main(main: &Effective<ModelSelection>) -> Option<LearnedOutcome> {
    main.value.as_ref().map(|selection| LearnedOutcome::Named {
        connection: selection.connection.clone(),
        model: selection.model.clone(),
    })
}

impl InferenceRegistry {
    /// Resolve every option independently, without constructing an endpoint or
    /// touching credential material. `project_effort` is the selected project
    /// config's `[transport].effort`, already loaded by the caller — resolution
    /// reads no files.
    pub fn resolve_options(
        &self,
        options: &SessionOptions,
        project_effort: Option<&str>,
        history: Option<(
            &crate::config::history::History,
            &crate::config::history::Scope,
        )>,
    ) -> ResolvedOptions {
        self.resolve_options_ranked(options, project_effort, history, None)
    }

    /// [`Self::resolve_options`] with a launch-observation ranking supplied by
    /// the caller. An omitted role resolves through the learned outcomes ahead
    /// of the legacy, configured, and automatic fallbacks; an explicit request
    /// stands before both. `None` for the ranking is exactly
    /// [`Self::resolve_options`].
    pub fn resolve_options_ranked(
        &self,
        options: &SessionOptions,
        project_effort: Option<&str>,
        history: Option<(
            &crate::config::history::History,
            &crate::config::history::Scope,
        )>,
        ranking: Option<&Ranking<'_>>,
    ) -> ResolvedOptions {
        self.resolve_options_with_pins(options, project_effort, history, ranking, None)
    }

    /// [`Self::resolve_options_ranked`] with a creation's preview pins
    /// ([`PreviewPins`]). An explicit request wins role by role; an omitted
    /// role with a pin resolves from it, before the learned ranking and the
    /// ordinary fallback, and a pin that no longer validates records an issue
    /// rather than falling back. `None` is exactly
    /// [`Self::resolve_options_ranked`].
    pub fn resolve_options_with_pins(
        &self,
        options: &SessionOptions,
        project_effort: Option<&str>,
        history: Option<(
            &crate::config::history::History,
            &crate::config::history::Scope,
        )>,
        ranking: Option<&Ranking<'_>>,
        pins: Option<&PreviewPins>,
    ) -> ResolvedOptions {
        let mut issues = Vec::new();
        let main = self.resolve_main(options, pins, history, ranking, &mut issues);
        let spotter = self.resolve_spotter(options, &main, pins, ranking, &mut issues);
        let triage = self.resolve_triage(options, &main, pins, ranking, &mut issues);
        let effort = match (&options.effort, project_effort) {
            (Some(effort), _) => Effective::resolved(effort.clone(), SelectionSource::Request),
            (None, Some(effort)) => {
                Effective::resolved(effort.to_string(), SelectionSource::ProjectConfig)
            }
            (None, None) => Effective::omitted(),
        };
        // Retired with the launch control: an old request is refused rather than
        // run at a value the operator can no longer see or edit. `None` (field
        // absent, or JSON null) is not an explicit request and resolves as before.
        if options.temperature.is_some() {
            issues.push(Issue::new(
                "temperature",
                IssueCode::Retired,
                "no longer a session option; remove `--temperature` or `temperature` \
                 — new sessions use the provider default",
            ));
        }
        ResolvedOptions {
            effective: EffectiveOptions {
                main,
                spotter,
                triage,
                effort,
            },
            issues,
            worktree: false,
            cwd: None,
        }
    }

    fn resolve_main(
        &self,
        options: &SessionOptions,
        pins: Option<&PreviewPins>,
        history: Option<(
            &crate::config::history::History,
            &crate::config::history::Scope,
        )>,
        ranking: Option<&Ranking<'_>>,
        issues: &mut Vec<Issue>,
    ) -> Effective<ModelSelection> {
        match self.requested(
            options.connection.as_deref(),
            options.model.as_deref(),
            "model",
            issues,
        ) {
            Requested::Failed => Effective::failed(),
            Requested::Reference(reference) => {
                let selected = self.select(&reference, "model", SelectionSource::Request, issues);
                inference_only(selected, "model", issues)
            }
            // Past picks are the default: the project mode past its mass
            // threshold, else the system-wide aggregate. A remembered
            // connection that is no longer usable is not an issue — it falls
            // through to the refusal, since no request named it
            // (docs/transport.md).
            Requested::Omitted => {
                // A pinned choice is what the form displayed. It validates
                // like an explicit selection: a connection that is gone
                // records its issue and fails, rather than falling back to a
                // learned or ordinary default.
                if let Some(pin) = pins.and_then(|pins| pins.main.as_ref()) {
                    return inference_only(self.select_pin(pin, "model", issues), "model", issues);
                }
                // The learned distribution comes first, with the ordinary
                // fallback preferred only on a top-score tie. An unusable
                // candidate is skipped silently; with no usable one, the same
                // fallback — and its issue, if it has none to offer — is the
                // answer.
                let ordinary = self.ordinary_main(history);
                if let Some(ranking) = ranking
                    && let Some(LearnedOutcome::Named { connection, model }) = self.learned_outcome(
                        &ranking.main(),
                        LearnedRole::Main,
                        ordinary.identity(self, LearnedRole::Main).as_ref(),
                    )
                    && let Some(selected) = self.select_if_usable(&connection, &model)
                {
                    return inference_only(
                        Effective::resolved(selected, SelectionSource::History),
                        "model",
                        issues,
                    );
                }
                issues.extend(ordinary.issues);
                inference_only(ordinary.effective, "model", issues)
            }
        }
    }

    /// A named selection, when its connection is configured and available for
    /// `role`. Main and a separate triage need a provider that serves a turn;
    /// the spotter may use a decision-model connection (docs/permissions.md).
    /// Silent (`None`) otherwise, so an unusable candidate is skipped rather
    /// than refused.
    fn usable_selection(
        &self,
        connection: &str,
        model: &str,
        role: LearnedRole,
    ) -> Option<ModelSelection> {
        let configured = self.connections.get(connection)?;
        if configured.disabled || configured.credential.is_err() {
            return None;
        }
        if matches!(role, LearnedRole::Main | LearnedRole::Triage)
            && !configured.provider.serves_inference()
        {
            return None;
        }
        Some(ModelSelection {
            connection: connection.to_string(),
            provider: configured.provider,
            model: model.to_string(),
        })
    }

    /// The main history candidate, when its connection is still configured and
    /// available. Silent (`None`) otherwise, so a stale pick falls through to
    /// the refusal rather than erroring on a request nobody made.
    fn select_if_usable(&self, connection: &str, model: &str) -> Option<ModelSelection> {
        self.usable_selection(connection, model, LearnedRole::Main)
    }

    /// The highest-scoring usable outcome in `outcomes`. Usable outcomes at
    /// the top score are ties: prefer `fallback` when it is one of them, else
    /// take the first in the ranking's identity order. `None` leaves the
    /// caller's ordinary fallback untouched — an empty or wholly unusable
    /// ranking changes nothing.
    fn learned_outcome(
        &self,
        outcomes: &[ScoredOutcome],
        role: LearnedRole,
        fallback: Option<&LearnedOutcome>,
    ) -> Option<LearnedOutcome> {
        let mut top: Option<f64> = None;
        for scored in outcomes {
            if self.usable_learned(role, &scored.outcome) {
                top = Some(top.map_or(scored.score, |best| best.max(scored.score)));
            }
        }
        let top = top?;
        let tied: Vec<&ScoredOutcome> = outcomes
            .iter()
            .filter(|scored| scored.score == top && self.usable_learned(role, &scored.outcome))
            .collect();
        if let Some(fallback) = fallback
            && tied.iter().any(|scored| &scored.outcome == fallback)
        {
            return Some(fallback.clone());
        }
        tied.first().map(|scored| scored.outcome.clone())
    }

    /// Whether a learned outcome can be used for `role` at all: a triage
    /// `Shared` stands only for triage, and a named outcome needs a configured,
    /// available connection — one that serves a turn for main and a separate
    /// triage.
    fn usable_learned(&self, role: LearnedRole, outcome: &LearnedOutcome) -> bool {
        match outcome {
            LearnedOutcome::Shared => matches!(role, LearnedRole::Triage),
            LearnedOutcome::Named { connection, model } => {
                self.usable_selection(connection, model, role).is_some()
            }
        }
    }

    /// Main's ordinary fallback: the legacy past pick, when its connection is
    /// still usable. The clock is read once here; the learned tie rule and the
    /// no-learned answer both consume the returned fallback. A stale pick is
    /// not an issue — it leaves the fallback with the refusal to offer.
    fn ordinary_main(
        &self,
        history: Option<(
            &crate::config::history::History,
            &crate::config::history::Scope,
        )>,
    ) -> OrdinaryFallback {
        let selection = history.and_then(|(store, scope)| {
            let candidate = store.default(scope, crate::config::history::now())?;
            self.select_if_usable(&candidate.connection, &candidate.model)
        });
        match selection {
            Some(selection) => OrdinaryFallback {
                effective: Effective::resolved(selection, SelectionSource::History),
                issues: Vec::new(),
            },
            None => OrdinaryFallback {
                effective: Effective::failed(),
                issues: vec![Issue::new(
                    "model",
                    IssueCode::Required,
                    "no model was given and no past pick applies",
                )],
            },
        }
    }

    /// Spotter's ordinary fallback: `[defaults].spotter` when configured, else
    /// the main connection's `spotter-model`, a decision model, then the main
    /// provider's cheap band. Issues are held until the fallback is used, so a
    /// learned winner suppresses them. An explicit spotter resolves before
    /// this and never reaches it.
    fn ordinary_spotter(&self, main: &Effective<ModelSelection>) -> OrdinaryFallback {
        let mut issues = Vec::new();
        let effective = match self.defaults.spotter.as_ref() {
            Some(default) => self.select(
                default,
                "spotter_model",
                SelectionSource::UserDefault,
                &mut issues,
            ),
            None => match main.value.as_ref() {
                // The main connection's own configuration comes first
                // (`spotter-model`), then the arm's built-in default. Both are
                // answers about a catalog this harness does not compile, so a
                // connection with its own cheap model is the more specific of
                // the two.
                Some(main) => match self
                    .connections
                    .get(&main.connection)
                    .and_then(|connection| connection.spotter_model.clone())
                    .map(|model| (main_selection(main, model), SelectionSource::MainProvider))
                    .or_else(|| {
                        self.decision_spotter()
                            .map(|selection| (selection, SelectionSource::DecisionConnection))
                    })
                    .or_else(|| {
                        self.default_spotter(main).map(|model| {
                            (main_selection(main, model), SelectionSource::MainProvider)
                        })
                    }) {
                    Some((selection, source)) => Effective::resolved(selection, source),
                    // A custom endpoint has no cheap band to borrow and no
                    // catalog to read one from: whatever the operator pointed
                    // at is the whole domain, so the spotter has to be named
                    // rather than guessed.
                    None => {
                        issues.push(Issue::new(
                            "spotter_model",
                            IssueCode::Required,
                            format!(
                                "{} publishes no model catalog to pick a default spotter \
                                 from — name one in [defaults].spotter or on the \
                                 connection as `spotter-model`",
                                main.provider
                            ),
                        ));
                        Effective::failed()
                    }
                },
                // No main to borrow a provider from: the spotter is
                // unresolvable for a reason main's issue already states, so
                // this adds no second issue for one mistake.
                None => Effective::failed(),
            },
        };
        OrdinaryFallback { effective, issues }
    }

    /// Spotter falls back to the main connection's provider default, so it needs
    /// main's selection — but only for that branch. An explicit spotter resolves
    /// whether or not main did, which is what keeps the two independent.
    fn resolve_spotter(
        &self,
        options: &SessionOptions,
        main: &Effective<ModelSelection>,
        pins: Option<&PreviewPins>,
        ranking: Option<&Ranking<'_>>,
        issues: &mut Vec<Issue>,
    ) -> Effective<ModelSelection> {
        match self.requested(
            options.spotter_connection.as_deref(),
            options.spotter_model.as_deref(),
            "spotter_model",
            issues,
        ) {
            Requested::Failed => Effective::failed(),
            Requested::Reference(reference) => self.select(
                &reference,
                "spotter_model",
                SelectionSource::Request,
                issues,
            ),
            Requested::Omitted => {
                // A pinned spotter is what the form displayed. It validates
                // like an explicit selection and fails with its own issue when
                // it no longer does, rather than taking a learned or configured
                // replacement.
                if let Some(pin) = pins.and_then(|pins| pins.spotter.as_ref()) {
                    return self.select_pin(pin, "spotter_model", issues);
                }
                // A learned spotter comes first, with the ordinary fallback —
                // configured or automatic — preferred only on a top-score tie.
                // With nothing learned usable, the same fallback, and its
                // issue, is the answer.
                let ordinary = self.ordinary_spotter(main);
                if let Some(ranking) = ranking
                    && let Some(main_outcome) = learned_main(main)
                    && let Some(LearnedOutcome::Named { connection, model }) = self.learned_outcome(
                        &ranking.spotter(&main_outcome),
                        LearnedRole::Spotter,
                        ordinary.identity(self, LearnedRole::Spotter).as_ref(),
                    )
                    && let Some(selection) =
                        self.usable_selection(&connection, &model, LearnedRole::Spotter)
                {
                    return Effective::resolved(selection, SelectionSource::History);
                }
                issues.extend(ordinary.issues);
                ordinary.effective
            }
        }
    }

    /// The spotter default where a decision model is reachable (docs/permissions.md):
    /// the first loaded `typesafe` connection by name, else the first OpenRouter one.
    /// First-party ahead of OpenRouter, whose decisions route is an alpha; by name
    /// within a provider so the choice is the same on every host with this config.
    fn decision_spotter(&self) -> Option<ModelSelection> {
        [
            crate::record::log::Provider::TypeSafe,
            crate::record::log::Provider::OpenRouter,
        ]
        .into_iter()
        .find_map(|provider| {
            let (name, _) = self.connections.iter().find(|(_, connection)| {
                connection.provider == provider && connection.credential.is_ok()
            })?;
            Some(ModelSelection {
                connection: name.clone(),
                provider,
                model: provider.default_decision_model()?.to_string(),
            })
        })
    }

    /// A triage pin as the preview reported it. A shared pin is shared even
    /// when main resolves differently; a separate pin validates like an
    /// explicit separate choice, so an unusable one fails with its own issue
    /// rather than becoming shared, and it keeps the preview's `auto_choice`.
    fn pinned_triage(
        &self,
        pin: &TriagePin,
        issues: &mut Vec<Issue>,
    ) -> Effective<EffectiveTriage> {
        match pin {
            TriagePin::Shared => {
                Effective::resolved(EffectiveTriage::Shared, SelectionSource::Preview)
            }
            TriagePin::Separate {
                connection,
                model,
                auto_choice,
            } => {
                let selected = self.select_pin(
                    &ModelPin {
                        connection: connection.clone(),
                        model: model.clone(),
                    },
                    "triage",
                    issues,
                );
                let Some(selection) = selected.value else {
                    return Effective::failed();
                };
                if !requires_inference(&selection, "triage", issues) {
                    return Effective::failed();
                }
                Effective::resolved(
                    EffectiveTriage::Separate {
                        selection,
                        auto_choice: *auto_choice,
                    },
                    SelectionSource::Preview,
                )
            }
        }
    }

    /// The effective triage client is what a session would actually get: the
    /// request's choice, else main's own client: there is no configured triage
    /// default (docs/transport.md).
    fn resolve_triage(
        &self,
        options: &SessionOptions,
        main: &Effective<ModelSelection>,
        pins: Option<&PreviewPins>,
        ranking: Option<&Ranking<'_>>,
        issues: &mut Vec<Issue>,
    ) -> Effective<EffectiveTriage> {
        let (selection, auto_choice, source) = match &options.triage {
            Some(TriageChoice::Shared) => {
                return Effective::resolved(EffectiveTriage::Shared, SelectionSource::Request);
            }
            Some(TriageChoice::Separate {
                connection,
                model,
                auto_choice,
            }) => {
                let reference = match self.requested(
                    connection.as_deref(),
                    Some(model.as_str()),
                    "triage",
                    issues,
                ) {
                    Requested::Reference(reference) => reference,
                    // `Some(model)` above means `requested` is never Omitted.
                    Requested::Omitted | Requested::Failed => return Effective::failed(),
                };
                (reference, *auto_choice, SelectionSource::Request)
            }
            // No configured triage: a learned triage comes first, with shared
            // main preferred on a top-score tie. With nothing learned usable,
            // an omitted triage shares the main client, whatever main resolved
            // to (docs/transport.md).
            None => {
                // A pinned triage is the effective mode the form displayed,
                // and its two modes stay distinct: a shared pin is shared even
                // when main changed, and a separate pin that names main is
                // still separate.
                if let Some(pin) = pins.and_then(|pins| pins.triage.as_ref()) {
                    return self.pinned_triage(pin, issues);
                }
                if let Some(ranking) = ranking
                    && let Some(main_outcome) = learned_main(main)
                    && let Some(outcome) = self.learned_outcome(
                        &ranking.triage(&main_outcome),
                        LearnedRole::Triage,
                        Some(&LearnedOutcome::Shared),
                    )
                {
                    match outcome {
                        LearnedOutcome::Shared => {
                            return Effective::resolved(
                                EffectiveTriage::Shared,
                                SelectionSource::History,
                            );
                        }
                        LearnedOutcome::Named { connection, model } => {
                            if let Some(selection) =
                                self.usable_selection(&connection, &model, LearnedRole::Triage)
                            {
                                return Effective::resolved(
                                    EffectiveTriage::Separate {
                                        selection,
                                        // The observation records what ran, not
                                        // whether a form auto-picked it; a learned
                                        // separate client is not an automatic choice.
                                        auto_choice: false,
                                    },
                                    SelectionSource::History,
                                );
                            }
                        }
                    }
                }
                return Effective::resolved(EffectiveTriage::Shared, SelectionSource::SharedMain);
            }
        };
        let selected = self.select(&selection, "triage", source, issues);
        let Some(selection) = selected.value else {
            return Effective::failed();
        };
        // A separate triage reads the text view (docs/triage.md), so any wire
        // dialect that serves turns can triage for any other.
        if !requires_inference(&selection, "triage", issues) {
            return Effective::failed();
        }
        Effective::resolved(
            EffectiveTriage::Separate {
                selection,
                auto_choice,
            },
            source,
        )
    }

    /// Split the request's selection for one role into the three cases
    /// resolution distinguishes. An explicit connection makes `model` a native
    /// id, so a slash inside it is never read as a connection prefix.
    fn requested(
        &self,
        connection: Option<&str>,
        model: Option<&str>,
        field: &'static str,
        issues: &mut Vec<Issue>,
    ) -> Requested {
        match (connection, model) {
            (None, None) => Requested::Omitted,
            (Some(connection), Some(model)) if !model.is_empty() => {
                Requested::Reference(ModelReference {
                    connection: connection.to_string(),
                    model: model.to_string(),
                })
            }
            // A connection with no model is a draft mid-edit, not a malformed
            // request: there is no provider-default main model to stand in, so
            // the honest answer is that a model is still needed.
            (Some(_), _) => {
                issues.push(Issue::new(
                    field,
                    IssueCode::Required,
                    "naming a connection also needs a model",
                ));
                Requested::Failed
            }
            (None, Some(model)) => match self.parse_model(model, field) {
                Ok(reference) => Requested::Reference(reference),
                Err(error) => {
                    issues.push(Issue::new(
                        field,
                        IssueCode::InvalidSelection,
                        error.to_string(),
                    ));
                    Requested::Failed
                }
            },
        }
    }

    /// Check a reference against the catalog. An unconfigured or unavailable
    /// connection is disprovable and becomes an issue; the model name is not
    /// checkable here and passes through.
    /// A role that runs a turn cannot sit on a provider that serves no inference
    /// (docs/transport.md) — a decision-model connection answers questions about
    /// a state and produces no assistant output to encode, assemble, or log. The
    /// refusal happens here, at resolution, which is why everything downstream
    /// can read `inference_dialect()` as present.
    fn select(
        &self,
        reference: &ModelReference,
        field: &'static str,
        source: SelectionSource,
        issues: &mut Vec<Issue>,
    ) -> Effective<ModelSelection> {
        let Some(connection) = self.connections.get(&reference.connection) else {
            issues.push(Issue::new(
                field,
                IssueCode::InvalidSelection,
                format!(
                    "connection {:?} is not configured in ~/.efference/config.toml",
                    reference.connection
                ),
            ));
            return Effective::failed();
        };
        if let Err(error) = &connection.credential {
            issues.push(
                Issue::new(
                    field,
                    IssueCode::UnavailableConnection,
                    format!("connection {:?} is unavailable", reference.connection),
                )
                .detailed(error),
            );
            return Effective::failed();
        }
        Effective::resolved(
            ModelSelection {
                connection: reference.connection.clone(),
                provider: connection.provider,
                model: reference.model.clone(),
            },
            source,
        )
    }
    /// A pinned identity, resolved through the same splitter as an explicit
    /// request: an empty model gets that edit's `Required` issue and an unknown
    /// connection gets `select`'s. Only the source differs — a pin is
    /// [`SelectionSource::Preview`], not `Request`.
    fn select_pin(
        &self,
        pin: &ModelPin,
        field: &'static str,
        issues: &mut Vec<Issue>,
    ) -> Effective<ModelSelection> {
        let reference = match self.requested(Some(&pin.connection), Some(&pin.model), field, issues)
        {
            Requested::Reference(reference) => reference,
            Requested::Omitted | Requested::Failed => return Effective::failed(),
        };
        self.select(&reference, field, SelectionSource::Preview, issues)
    }

    /// Creation's half: refuse anything preview would have flagged, then attach
    /// each selected role's endpoint and masking needles. It re-checks nothing —
    /// the selections are the ones preview reported.
    pub fn prepare(&self, resolved: ResolvedOptions) -> Result<SessionInference, Error> {
        if let Some(issue) = resolved.issues.first() {
            return Err(match &issue.detail {
                Some(detail) => format!("{}: {}: {detail}", issue.field, issue.message),
                None => format!("{}: {}", issue.field, issue.message),
            }
            .into());
        }
        let EffectiveOptions {
            main,
            spotter,
            triage,
            ..
        } = resolved.effective;
        let main = self.attach(required(main, "model")?, "main")?;
        let spotter = self.attach(required(spotter, "spotter_model")?, "spotter")?;
        let triage = match required(triage, "triage")? {
            EffectiveTriage::Shared => None,
            EffectiveTriage::Separate {
                selection,
                auto_choice,
            } => {
                // A live triage takes no reasoning setting from the request: the
                // triager chooses its result triage's reasoning (docs/triage.md). The
                // reasoning fields stay at their defaults, which is also what the session
                // header records for them.
                let options = TriageModel {
                    model: selection.model.clone(),
                    thinking: false,
                    auto_choice,
                    effort: None,
                };
                Some(ResolvedTriage {
                    role: self.attach(selection, "triage")?,
                    options,
                })
            }
        };
        let mut secret_values = Vec::new();
        for role in [&main, &spotter] {
            secret_values.extend(role_secret_values(role));
        }
        if let Some(triage) = &triage {
            secret_values.extend(role_secret_values(&triage.role));
        }
        secret_values.sort();
        secret_values.dedup();
        Ok(SessionInference {
            main,
            spotter,
            triage,
            secret_values,
            credential_variables: self.credential_variables.iter().cloned().collect(),
            secrets: std::sync::Arc::clone(&self.secrets),
        })
    }

    /// The spotter role alone, for a verb that runs only the spotter (`efference
    /// dev spotter`, `dev spotter-eval`): `spotter` names it, else the same
    /// default chain a session takes. Main is resolved only as that chain's last
    /// link needs it, so a config with no main default refuses only when the
    /// spotter would have fallen through to main's cheap band.
    pub fn resolve_spotter_role(
        &self,
        spotter: Option<&str>,
    ) -> Result<(ModelSelection, crate::inference::api::Endpoint), Error> {
        let resolved = self.resolve_options(
            &SessionOptions {
                spotter_model: spotter.map(str::to_string),
                ..Default::default()
            },
            None,
            None,
        );
        if let Some(issue) = resolved
            .issues
            .iter()
            .find(|issue| issue.field == "spotter_model")
        {
            return Err(match &issue.detail {
                Some(detail) => format!("spotter: {}: {detail}", issue.message),
                None => format!("spotter: {}", issue.message),
            }
            .into());
        }
        let selection = resolved.effective.spotter.value.ok_or(
            "no spotter resolved: name one (`connection/model`), or set [defaults].spotter \
             in ~/.efference/config.toml",
        )?;
        let role = self.attach(selection, "spotter")?;
        Ok((role.selection, role.endpoint))
    }

    /// Clone the credential material for an already-selected role.
    fn attach(&self, selection: ModelSelection, role: &str) -> Result<ResolvedRole, Error> {
        let credential = self
            .connections
            .get(&selection.connection)
            .map(|connection: &Connection| &connection.credential)
            .ok_or_else(|| {
                format!(
                    "{role} model selects connection {:?}, but it is not configured in ~/.efference/config.toml",
                    selection.connection
                )
            })?
            .as_ref()
            .map_err(|error| {
                format!(
                    "{role} model selects connection {:?}, but it is unavailable: {error}",
                    selection.connection
                )
            })?;
        // Typed rather than worded, so the creation route can answer `needs_login`
        // (docs/control-api.md).
        if let Some(needs) = credential.endpoint.auth_value.needs_login() {
            return Err(Box::new(needs));
        }
        Ok(ResolvedRole {
            endpoint: credential.endpoint.clone(),
            secret_values: credential.secret_values.clone(),
            selection,
        })
    }
}

/// A field creation cannot proceed without. Unreachable with an empty issue list —
/// every failed field records one — but stated rather than unwrapped.
fn required<T>(effective: Effective<T>, field: &str) -> Result<T, Error> {
    effective
        .value
        .ok_or_else(|| format!("{field} did not resolve").into())
}

#[cfg(test)]
mod test;

/// A spotter on the main connection, under `model`.
fn main_selection(main: &ModelSelection, model: String) -> ModelSelection {
    ModelSelection {
        connection: main.connection.clone(),
        provider: main.provider,
        model,
    }
}

/// Reject a selection whose provider serves no inference, for a role that needs
/// it. Separate from `select` because the spotter role is exactly the one that
/// may use such a provider (docs/permissions.md).
fn requires_inference(
    selection: &ModelSelection,
    field: &'static str,
    issues: &mut Vec<Issue>,
) -> bool {
    if selection.provider.serves_inference() {
        return true;
    }
    issues.push(Issue::new(
        field,
        IssueCode::InvalidSelection,
        format!(
            "connection {:?} is a {} connection, which serves decision models only — it can \
             back the spotter, but not {field}",
            selection.connection,
            selection.provider.name(),
        ),
    ));
    false
}

/// [`requires_inference`] applied to an already-resolved selection, failing it
/// when the provider cannot serve a turn.
fn inference_only(
    selected: Effective<ModelSelection>,
    field: &'static str,
    issues: &mut Vec<Issue>,
) -> Effective<ModelSelection> {
    match selected.value.as_ref() {
        Some(selection) if !requires_inference(selection, field, issues) => Effective::failed(),
        _ => selected,
    }
}
