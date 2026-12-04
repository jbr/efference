//! The `create` session-control verb (docs/tools.md).

use super::args::{reader_name, turn_source};
use super::executor::status_in;
use super::status::operator_relation;
use super::verb::{ControlVerb, VerbCall};
use super::{ClientExecutor, HostExecutor};
use crate::inference::{RetiredTemperature, TriageChoice};
use crate::protocol::sessions::CreateSession;
use crate::protocol::status::Condition;
use crate::protocol::turns::mint_submission_id;
use crate::session::status::{Moves, Reader, Relation, answers};
use anyhow::{Context, Result, anyhow};
use mcplease::{traits::ToolMeta, types::ToolAnnotations};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Start an agent: a new session on this host, optionally with its first message.
/// Answers with its id, model, working directory, where its gates go, and its
/// status. The model is `<connection>/<model>`; omitted, it takes past picks.
// Each bool is an independent optional switch on the same tool call and CLI
// command, and its name is its flag and its JSON key; a state enum would change
// the pinned argument shapes.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema, clap::Args)]
#[serde(rename = "create")]
pub struct Create {
    /// The working directory, relative to yours; defaults to yours.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub cwd: Option<PathBuf>,
    /// The id, a single path segment. Minted (`adjective-noun`) when omitted.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub name: Option<String>,
    /// Its first message.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub message: Option<String>,
    /// The main model, `<connection>/<model>`. Read the resource
    /// `efference://models` to discover exact slugs and known prices.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub model: Option<String>,
    /// The spotter model, `<connection>/<model>`.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub spotter_model: Option<String>,
    /// Run result triage on the main model's client.
    #[serde(default)]
    #[arg(long)]
    pub triage_shared: bool,
    /// The model that triages tool results, as its own client, `<connection>/<model>`.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub triage_model: Option<String>,
    /// A config file to seed the session's `config.toml` from, instead of the project template.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub config: Option<PathBuf>,
    /// Reasoning effort for the main model, as the provider names its levels.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub effort: Option<String>,
    /// Retired: new sessions use the provider default sampling. Parsed only so any
    /// explicit non-null value is refused before launch rather than read as an
    /// unknown flag; any JSON value and any command-line string is accepted.
    // docs/control-api.md
    // Unconditional, not `cfg(test)`: the MCP and in-session tool lists are built
    // in production too, where a test-gated skip would leave the field advertised.
    #[schemars(skip)]
    #[serde(skip_serializing_if = "Option::is_none")]
    #[arg(long, hide = true)]
    pub temperature: Option<RetiredTemperature>,
    /// Run without anyone at the gate: calls the permission rungs do not clear are declined rather than held.
    #[serde(default)]
    #[arg(long)]
    pub autonomous: bool,
    /// Pin an OpenRouter session to these endpoints, in order (`google-ai-studio`, `google-vertex/global`); the request fails rather than falling back past them. Repeatable.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[arg(long)]
    pub upstream: Vec<String>,
    /// Let it outlive you. By default an agent ends when the session that created it ends.
    #[serde(default)]
    #[arg(long)]
    pub detached: bool,
    /// Give it its own checkout and branch to commit on, so its edits do not land in your tree. Without it, it works where you work (in your worktree, if you have one).
    #[serde(default)]
    #[arg(long)]
    pub worktree: bool,
}

impl ToolMeta for Create {
    fn title() -> Option<&'static str> {
        Some("Create an agent")
    }

    fn annotations() -> Option<ToolAnnotations> {
        Some(ToolAnnotations {
            read_only_hint: Some(false),
            destructive_hint: Some(false),
            // Two identical creates are two sessions.
            idempotent_hint: Some(false),
            open_world_hint: Some(false),
            ..Default::default()
        })
    }
}

impl Create {
    /// The triage selection, when the call makes one: shared main client, or a
    /// separate model. `--triage-model` keeps the one opaque slug the agent-facing
    /// surface takes, so the host splits it exactly as it splits main's (docs/control-api.md).
    fn triage(&self) -> Result<Option<TriageChoice>> {
        match (self.triage_shared, self.triage_model.as_deref()) {
            (true, Some(_)) => anyhow::bail!(
                "conflicting triage selection: share the main client or name a separate \
                 triage model, not both"
            ),
            (true, None) => Ok(Some(TriageChoice::Shared)),
            (false, Some(model)) => Ok(Some(TriageChoice::separate(model.to_string(), false))),
            (false, None) => Ok(None),
        }
    }

    /// The creation request, rooted at `here`, with `env` as the new session's base.
    fn request(
        &self,
        here: PathBuf,
        env: std::collections::BTreeMap<String, String>,
    ) -> Result<CreateSession> {
        let cwd = crate::config::policy::lexical_normalize(&match &self.cwd {
            Some(cwd) => here.join(cwd),
            None => here,
        });
        Ok(CreateSession {
            name: self.name.clone(),
            config: self.config.clone(),
            // The agent-facing surface takes one opaque model slug; `connection`
            // stays absent so it resolves as one (docs/control-api.md).
            options: crate::inference::SessionOptions {
                model: self.model.clone(),
                spotter_model: self.spotter_model.clone(),
                triage: self.triage()?,
                temperature: self.temperature.clone(),
                effort: self.effort.clone(),
                ..Default::default()
            },
            upstream: self.upstream.clone(),
            autonomous: self.autonomous,
            worktree: self.worktree,
            detached: self.detached,
            env: Some(env),
            ..CreateSession::new(cwd)
        })
    }

    /// The first message, when it says anything.
    fn first_message(&self) -> Option<&str> {
        self.message
            .as_deref()
            .filter(|text| !text.trim().is_empty())
    }
}

/// The created session's model, `<connection>/<model>`, from its identity.
fn model_of(identity: &serde_json::Value) -> Option<String> {
    let main = &identity["inference"]["main"];
    match (main["connection"].as_str(), main["model"].as_str()) {
        (Some(connection), Some(model)) => Some(format!("{connection}/{model}")),
        _ => identity["model"].as_str().map(str::to_string),
    }
}

impl ControlVerb for Create {
    type Output = String;

    async fn client(self, state: &ClientExecutor, call: &VerbCall<'_>) -> Result<String> {
        let now = super::now();
        let here = std::env::current_dir().context("reading the working directory")?;
        let env = crate::config::env_table::EnvSnapshot::capture()
            .map_err(anyhow::Error::msg)?
            .into_entries();
        let request = self.request(here, env)?;
        let host = state.host_client()?;
        let id = host.create_session(&request).await?;
        // Wait out the preparation: a starting session's wait settles when it
        // has started and settled, or failed (docs/control-api.md).
        let client = host.clone().with_prefix(&format!("/sessions/{id}"));
        let started = state.settle_within(&client, None, client.settle()).await?;
        let state_now: serde_json::Value = serde_json::from_str(&started.body)?;
        let view = status_in(&state_now)?;
        if let Condition::FailedToStart { reason } = &view.condition {
            return Err(anyhow!("{id} did not start: {reason}"));
        }
        // An MCP mount watches what it creates, from the status this answer
        // shows, so `wait` reports what comes after (docs/operating.md). The
        // command line holds no mount to watch from.
        let watched = !call.cli;
        if watched {
            state.watch(&id, Some(&view))?;
        }
        let me = reader_name(call.context, state.mount_address().as_deref());
        // Its status stream, for a client that holds one open (docs/operating.md).
        // The agent exists either way, so a server that cannot bind is a line in
        // the answer rather than an error.
        let follow = match watched {
            true => Some(match state.stream_url(&id, me.as_deref()).await {
                Ok(url) => answers::follow(&url),
                Err(e) => answers::no_stream(&e),
            }),
            false => None,
        };
        let reader = Reader::read(operator_relation(&view), &Moves::MCP, me.as_deref());
        let then = match self.first_message() {
            Some(text) => {
                let source = turn_source(call.context, state.mount_address().as_deref());
                let turn =
                    crate::session::submitted::SubmittedTurn::new(text, mint_submission_id())
                        .sourced(source);
                match client.submit(&turn, None, None).await? {
                    Ok(landing) => answers::sent(&id, landing, Some(&view), now),
                    Err(refusal) => format!("first message not delivered: {refusal}"),
                }
            }
            None => answers::fresh(&view, &reader, now),
        };
        let row = host.sessions().await?.into_iter().find(|row| row.id == id);
        let identity = &state_now["session_identity"];
        let working = row
            .as_ref()
            .and_then(|row| row.working.clone().or(row.cwd.clone()))
            .or_else(|| identity["cwd"].as_str().map(str::to_string))
            .unwrap_or_default();
        let project = row
            .as_ref()
            .filter(|row| row.working.is_some())
            .and_then(|row| row.cwd.clone());
        Ok(answers::created(&answers::Created {
            id: &id,
            model: model_of(identity),
            working: &working,
            project: project.as_deref(),
            branch: self.worktree.then(|| crate::host::worktree::branch(&id)),
            gates: answers::gates("the operator", self.autonomous),
            watched,
            follow,
            then,
        }))
    }

    async fn host(self, state: &HostExecutor, _call: &VerbCall<'_>) -> Result<String> {
        let now = super::now();
        // A session-driven creation runs in the caller's cwd and with the
        // caller's child environment as the new session's base — the same
        // environment its own bash children get (docs/tools.md).
        let caller = state.caller_session()?;
        let request = self.request(caller.cwd().to_path_buf(), caller.child_env().resolved())?;
        // A child runs under its own project's config (docs/tools.md): minted
        // in another project, it would work under that project's rules rather
        // than the caller's, so a session could reach past its own config by
        // commissioning there. Refused here, before anything is minted. The
        // child's project is resolved as the host will resolve it: a `cwd`
        // inside a worktree belongs to that worktree's project
        // (docs/worktrees.md).
        let cwd = request.cwd.clone();
        let child_project =
            crate::record::session_dir::worktree::project_of(&cwd).unwrap_or_else(|| cwd.clone());
        let base = child_project.join(crate::record::session_dir::SESSION_BASE);
        let project = caller
            .storage_base()
            .map(crate::config::policy::lexical_normalize)
            .ok_or_else(|| anyhow!("the calling session has no project base"))?;
        if base != project {
            anyhow::bail!(
                "refused: {} is outside this project ({}) — a child runs under its own \
                 project's efference.toml, so a session creates only in its own \
                 project; create under this project's directory instead",
                cwd.display(),
                project.display()
            );
        }
        // The child records the caller as its creator, which is what makes
        // it a descendant for later driving verbs — and subscribes the caller
        // to the child's status (docs/tools.md).
        let (child, id) = state.create(request).await?;
        let view = child.status_view(&id, &child.status());
        let reader = Reader::read(Relation::Driver, &Moves::IN_SESSION, Some(state.caller()));
        let then = match self.first_message() {
            Some(text) => {
                let turn =
                    crate::session::submitted::SubmittedTurn::new(text, mint_submission_id())
                        .sourced(Some(state.source_for(&child)));
                match child.submit_named_turn(turn, None, None) {
                    Ok(landing) => answers::sent(&id, landing, Some(&view), now),
                    Err(refusal) => format!(
                        "first message not delivered: {}",
                        refusal.message(&id, Some(state.caller()))
                    ),
                }
            }
            None => answers::fresh(&view, &reader, now),
        };
        let directories = child.directories();
        let working = directories.working().display().to_string();
        let project = (directories.working() != directories.project())
            .then(|| directories.project().display().to_string());
        let identity = child
            .identity()
            .and_then(|identity| serde_json::to_value(identity).ok())
            .unwrap_or_default();
        Ok(answers::created(&answers::Created {
            id: &id,
            model: model_of(&identity),
            working: &working,
            project: project.as_deref(),
            branch: self.worktree.then(|| crate::host::worktree::branch(&id)),
            gates: answers::gates("you", self.autonomous),
            watched: false,
            follow: None,
            then,
        }))
    }
}

#[cfg(test)]
mod test;
