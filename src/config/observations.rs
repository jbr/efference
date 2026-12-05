//! Complete launch observations in the user state database
//! ([`crate::platform::state`], docs/state-store.md).
//!
//! One row per observed session creation: the working root and config scope,
//! the resolved main and spotter identities, and result-triage as either
//! shared with main or its own connection and model. A separately chosen
//! triage client stays separate even when it names main's connection and
//! model, and shared-with-main stands as one triage outcome in its own right.
//!
//! The observations stand apart from the pick tables in [`super::history`]:
//! those keep only explicit human picks for the recent menus and the default,
//! while an observation covers every creation — accepted suggestions,
//! fallbacks, and overrides alike. [`Observations::all`] reads the rows back
//! and [`ranking`] scores them into ranked distributions; the resolver that
//! turns a ranking into a default is a later change, and the pick tables are
//! untouched.
//!
//! Every operation opens its own connection and is best-effort, as in
//! [`super::history`]: a store that cannot be opened or written reads as
//! empty and drops writes, never failing a creation.

use std::path::{Path, PathBuf};

use super::history::Scope;
use crate::config::user_config::ModelSelection;

/// Ranked distributions over the recorded observations.
pub mod ranking;

/// This table's half of the user state database
/// ([`crate::platform::state`], docs/state-store.md).
const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS launch_observations (
        at INTEGER NOT NULL,
        cwd TEXT NOT NULL,
        config_key TEXT NOT NULL,
        main_connection TEXT NOT NULL,
        main_model TEXT NOT NULL,
        spotter_connection TEXT NOT NULL,
        spotter_model TEXT NOT NULL,
        triage TEXT NOT NULL,
        triage_connection TEXT,
        triage_model TEXT
    );
    CREATE INDEX IF NOT EXISTS launch_observations_by_main
        ON launch_observations (main_connection, main_model, at);";

/// How result-triage ran relative to main in one observed creation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ObservationTriage {
    /// Result-triage ran on main's connection and model.
    Shared,
    /// Result-triage named its own connection and model — a separate
    /// selection even when those name main's.
    Separate { connection: String, model: String },
}

impl ObservationTriage {
    /// The row's spelling: a discriminant plus the separate identity's two
    /// columns, `None` for the shared outcome.
    fn columns(&self) -> (&'static str, Option<&str>, Option<&str>) {
        match self {
            Self::Shared => ("shared", None, None),
            Self::Separate { connection, model } => ("separate", Some(connection), Some(model)),
        }
    }
}

/// One observed session creation: when it was created, under which scope, and
/// with which resolved models.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Observation {
    /// Unix seconds when the session was created.
    pub at: i64,
    /// The creating client's working root, canonicalized
    /// ([`super::history::Scope::cwd`], stored as text).
    pub cwd: String,
    /// The origin config's identity
    /// ([`super::history::Scope::config_key`]).
    pub config_key: String,
    pub main_connection: String,
    pub main_model: String,
    pub spotter_connection: String,
    pub spotter_model: String,
    pub triage: ObservationTriage,
}

impl Observation {
    /// One observed creation from its creating scope and the resolved role
    /// selections, encoded the way the pick tables encode theirs
    /// ([`super::history::TriagePick::for_creation`]).
    pub fn new(
        at: i64,
        scope: &Scope,
        main: &ModelSelection,
        spotter: &ModelSelection,
        triage: ObservationTriage,
    ) -> Self {
        Self {
            at,
            cwd: scope.cwd.to_string_lossy().into_owned(),
            config_key: scope.config_key.clone(),
            main_connection: main.connection.clone(),
            main_model: main.model.clone(),
            spotter_connection: spotter.connection.clone(),
            spotter_model: spotter.model.clone(),
            triage,
        }
    }
}

/// The observations store: a path to `state.db`, opened per operation. A
/// store with no path is disabled — what a config with no home directory
/// carries, since a config value alone names no home directory.
#[derive(Clone, Debug, Default)]
pub struct Observations {
    path: Option<PathBuf>,
}

impl Observations {
    /// Open the store at `path`, creating the database and this table on
    /// first use (`CREATE TABLE IF NOT EXISTS` is the migration story,
    /// [`crate::platform::state`]).
    pub fn at(path: PathBuf) -> Self {
        Self { path: Some(path) }
    }

    /// The user state database under `home` (`~/.efference/state.db`).
    pub fn user(home: &Path) -> Self {
        Self::at(crate::platform::state::path_in(home))
    }

    fn connect(&self) -> Option<rusqlite::Connection> {
        crate::platform::state::open(self.path.as_ref()?, SCHEMA).ok()
    }

    /// Record one observation. Best-effort: a store that cannot be written
    /// must never fail the creation it remembers.
    pub fn record(&self, observation: &Observation) {
        let Some(connection) = self.connect() else {
            return;
        };
        let (triage, triage_connection, triage_model) = observation.triage.columns();
        connection
            .execute(
                "INSERT INTO launch_observations (at, cwd, config_key, main_connection,
                        main_model, spotter_connection, spotter_model, triage,
                        triage_connection, triage_model)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                rusqlite::params![
                    observation.at,
                    observation.cwd,
                    observation.config_key,
                    observation.main_connection,
                    observation.main_model,
                    observation.spotter_connection,
                    observation.spotter_model,
                    triage,
                    triage_connection,
                    triage_model,
                ],
            )
            .ok();
    }

    /// The recorded observations, oldest first.
    pub fn all(&self) -> Vec<Observation> {
        let Some(connection) = self.connect() else {
            return Vec::new();
        };
        let Ok(mut statement) = connection.prepare(
            "SELECT at, cwd, config_key, main_connection, main_model,
                    spotter_connection, spotter_model, triage,
                    triage_connection, triage_model
             FROM launch_observations ORDER BY rowid",
        ) else {
            return Vec::new();
        };
        statement
            .query_map([], |row| {
                let triage = match row.get::<_, String>(7)?.as_str() {
                    "shared" => ObservationTriage::Shared,
                    "separate" => ObservationTriage::Separate {
                        connection: row.get(8)?,
                        model: row.get(9)?,
                    },
                    other => {
                        return Err(rusqlite::Error::FromSqlConversionFailure(
                            7,
                            rusqlite::types::Type::Text,
                            format!("unknown triage {other:?}").into(),
                        ));
                    }
                };
                Ok(Observation {
                    at: row.get(0)?,
                    cwd: row.get(1)?,
                    config_key: row.get(2)?,
                    main_connection: row.get(3)?,
                    main_model: row.get(4)?,
                    spotter_connection: row.get(5)?,
                    spotter_model: row.get(6)?,
                    triage,
                })
            })
            .map_or_default(|rows| rows.filter_map(Result::ok).collect())
    }
}

#[cfg(test)]
mod test;
