//! Ranked distributions over recorded launch observations
//! (docs/state-store.md).
//!
//! [`Ranking`](crate::config::observations::ranking::Ranking) computes
//! results for one role from a consistent snapshot of
//! rows and one caller-supplied timestamp: every outcome the observations
//! contain for that role, best-scoring first, untruncated. An observation's
//! weight decays exponentially — half its weight every thirty days
//! ([`crate::config::history::HALF_LIFE_DAYS`]) — and each merge step adds
//! three sessions' worth of the normalized broader distribution to the
//! narrower weighted counts before the sum renormalizes.
//!
//! Each role resolves through a chain of distributions, narrowing one step
//! at a time. Main steps from the overall distribution — every observation,
//! any main — down to the current scope's launches. The secondary roles
//! resolve after main: their first step conditions on the resolved main (the
//! launches that ran with it, any scope), and their second narrows to the
//! creating scope's launches with that main. A level with no rows falls back
//! to the level above it: a main with no recorded launches resolves through
//! the overall distribution, and a scope with no launches for that main
//! resolves through the smoothed same-main distribution.
//!
//! Ties survive the ranking: equal scores keep equal values, ordered by
//! outcome identity, because which candidate a tie selects — today's
//! fallback first, then the usable candidates — is the resolver's call,
//! applied on top of this ranking. Shared stands as one triage outcome in
//! its own right, and a separate triage selection keeps its own connection
//! and model even when those name main's.

use std::collections::BTreeMap;

use super::{Observation, ObservationTriage};
use crate::config::history::{Scope, weight};

/// How many sessions' worth of the normalized broader distribution join the
/// narrower weighted counts at a merge step, before the sum renormalizes.
const BROADER_SESSIONS: f64 = 3.0;

/// One outcome a role's launches can land on, spelled the way the stored
/// triage encodes it: shared-with-main, or a concrete connection and model.
/// Main and spotter outcomes are always [`LearnedOutcome::Named`]. The
/// derived ordering runs variant first, then connection, then model, so a
/// tie between equal scores keeps a deterministic identity order.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum LearnedOutcome {
    /// Result-triage shared main's connection and model — one outcome in its
    /// own right, not a vote for any particular model.
    Shared,
    /// A concrete connection and model: main's, spotter's, or a separately
    /// chosen triage client's.
    Named { connection: String, model: String },
}

impl LearnedOutcome {
    fn named(connection: &str, model: &str) -> Self {
        Self::Named {
            connection: connection.to_string(),
            model: model.to_string(),
        }
    }
}

/// One outcome with its share of the ranked distribution. Scores across a
/// non-empty result sum to 1; equal scores are ties, left exposed for the
/// resolver rather than collapsed here.
#[derive(Clone, Debug, PartialEq)]
pub struct ScoredOutcome {
    pub outcome: LearnedOutcome,
    /// The outcome's normalized share of the merged distribution.
    pub score: f64,
}

/// One role's ranking over a fixed snapshot: the rows observed so far, the
/// scope resolving runs for, and the timestamp ages measure against. Every
/// method reads the same snapshot at the same `now`, so the roles resolved
/// for one creation draw on one consistent view of the table.
pub struct Ranking<'a> {
    snapshot: &'a [Observation],
    scope: &'a Scope,
    now: i64,
}

impl<'a> Ranking<'a> {
    /// Build a ranking over one snapshot of rows, one scope, and one
    /// timestamp.
    pub fn new(snapshot: &'a [Observation], scope: &'a Scope, now: i64) -> Self {
        Self {
            snapshot,
            scope,
            now,
        }
    }

    /// Main-model outcomes: the overall distribution — every observation,
    /// any main — smoothed by the current scope's launches.
    pub fn main(&self) -> Vec<ScoredOutcome> {
        let mut overall = Masses::default();
        let mut scoped = Masses::default();
        for row in self.snapshot.iter() {
            let outcome = main_identity(row);
            let mass = weight(row.at, self.now);
            overall.add(&outcome, mass);
            if self.scope.matches(&row.cwd, &row.config_key) {
                scoped.add(&outcome, mass);
            }
        }
        scores(smooth(scoped, overall))
    }

    /// Spotter outcomes among launches whose resolved main matches `main`:
    /// the same-main distribution — those launches across every scope —
    /// smoothed by the overall one, then the creating scope's same-main
    /// launches smoothed by that. A main with no recorded launches falls
    /// back to the overall distribution, and a scope with no launches for
    /// that main falls back to the smoothed same-main distribution.
    pub fn spotter(&self, main: &LearnedOutcome) -> Vec<ScoredOutcome> {
        self.secondary(spotter_identity, main)
    }

    /// Triage outcomes among launches whose resolved main matches `main`;
    /// shared-with-main counts as one outcome beside the separate selections.
    /// Steps down the distributions [`Ranking::spotter`] does.
    pub fn triage(&self, main: &LearnedOutcome) -> Vec<ScoredOutcome> {
        self.secondary(triage_identity, main)
    }

    /// Fold the snapshot into the three levels a secondary role's chain
    /// reads — every row, the rows the resolved main admits, and the rows
    /// the creating scope admits among those — then smooth the levels
    /// bottom-up, broadest first.
    fn secondary(
        &self,
        outcome_of: fn(&Observation) -> LearnedOutcome,
        main: &LearnedOutcome,
    ) -> Vec<ScoredOutcome> {
        let mut overall = Masses::default();
        let mut same_main = Masses::default();
        let mut scoped = Masses::default();
        for row in self.snapshot.iter() {
            let mass = weight(row.at, self.now);
            let outcome = outcome_of(row);
            overall.add(&outcome, mass);
            if main_identity(row) != *main {
                continue;
            }
            same_main.add(&outcome, mass);
            if self.scope.matches(&row.cwd, &row.config_key) {
                scoped.add(&outcome, mass);
            }
        }
        let same_main = smooth(same_main, overall);
        scores(smooth(scoped, same_main))
    }
}

fn main_identity(row: &Observation) -> LearnedOutcome {
    LearnedOutcome::named(&row.main_connection, &row.main_model)
}

fn spotter_identity(row: &Observation) -> LearnedOutcome {
    LearnedOutcome::named(&row.spotter_connection, &row.spotter_model)
}

fn triage_identity(row: &Observation) -> LearnedOutcome {
    match &row.triage {
        ObservationTriage::Shared => LearnedOutcome::Shared,
        ObservationTriage::Separate { connection, model } => {
            LearnedOutcome::named(connection, model)
        }
    }
}

/// One level's weighted outcome masses and their total: what a merge step
/// consumes and produces.
#[derive(Default)]
struct Masses {
    counts: BTreeMap<LearnedOutcome, f64>,
    total: f64,
}

impl Masses {
    /// Add one row's mass. A zero-weight row adds nothing rather than taking
    /// its place as an outcome carrying a permanent zero score.
    fn add(&mut self, outcome: &LearnedOutcome, mass: f64) {
        if mass > 0.0 {
            *self.counts.entry(outcome.clone()).or_default() += mass;
            self.total += mass;
        }
    }
}

/// One merge step: the broader level's normalized masses contribute
/// `BROADER_SESSIONS` sessions' worth beside the narrower counts, and the
/// sum stands as the next level. An empty narrow takes the broader level as
/// it stands — an unseen main resolves through the overall distribution, a
/// scope with no matching launches through the level above it — and a broad
/// with no surviving mass contributes nothing, leaving the narrow alone.
fn smooth(narrow: Masses, broad: Masses) -> Masses {
    let mut counts = narrow.counts;
    if broad.total > 0.0 {
        for (outcome, mass) in broad.counts {
            *counts.entry(outcome).or_default() += BROADER_SESSIONS * mass / broad.total;
        }
    }
    let total: f64 = counts.values().sum();
    Masses { counts, total }
}

/// The merged level as a ranked list: normalized shares, best-scoring first,
/// and empty when no mass survived — nothing divides by zero, and no
/// zero-mass outcome surfaces with a permanent zero share. The stable sort
/// keeps equal scores in ascending outcome order, so the ranking is
/// deterministic and a tie stays adjacent and exposed for the resolver.
fn scores(level: Masses) -> Vec<ScoredOutcome> {
    if level.total <= 0.0 {
        return Vec::new();
    }
    let mut scored: Vec<ScoredOutcome> = level
        .counts
        .into_iter()
        .map(|(outcome, mass)| ScoredOutcome {
            outcome,
            score: mass / level.total,
        })
        .collect();
    // The stable sort keeps equal scores in ascending outcome order, so a
    // tie stays adjacent instead of hidden.
    scored.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    scored
}

#[cfg(test)]
mod test;
