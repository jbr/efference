use super::*;
use crate::config::history::{BUILTIN_CONFIG_KEY, Scope};
use crate::config::observations::{Observation, ObservationTriage, Observations};
use std::path::PathBuf;

const NOW: i64 = 1_800_000_000;
/// Thirty days in seconds — the decay half-life.
const THIRTY_DAYS: i64 = 30 * 86_400;

const MAIN_A: (&str, &str) = ("primary", "claude-opus-4-6");
const MAIN_B: (&str, &str) = ("primary", "claude-sonnet-4-6");
const MAIN_C: (&str, &str) = ("secondary", "mistral-large");
const SPOTTER: (&str, &str) = ("cheap", "claude-haiku-4-5");
const SPOTTER_OTHER: (&str, &str) = ("backup", "gpt-5.2");
const SPOTTER_ALT: (&str, &str) = ("edge", "mistral-large");
const SPOTTER_LEAK: (&str, &str) = ("standby", "llama-4-maverick");
const SPOTTER_FAR: (&str, &str) = ("spare", "minimax-m2");
const TRIAGE_RELAY: (&str, &str) = ("relay", "mistral-small");

const HERE: &str = "/code/example";
const ELSEWHERE: &str = "/code/other";

fn scope(cwd: &str) -> Scope {
    Scope {
        cwd: PathBuf::from(cwd),
        config_key: BUILTIN_CONFIG_KEY.to_string(),
    }
}

fn row(
    at: i64,
    cwd: &str,
    main: (&str, &str),
    spotter: (&str, &str),
    triage: ObservationTriage,
) -> Observation {
    Observation {
        at,
        cwd: cwd.to_string(),
        config_key: BUILTIN_CONFIG_KEY.to_string(),
        main_connection: main.0.to_string(),
        main_model: main.1.to_string(),
        spotter_connection: spotter.0.to_string(),
        spotter_model: spotter.1.to_string(),
        triage,
    }
}

fn named(identity: (&str, &str)) -> LearnedOutcome {
    LearnedOutcome::named(identity.0, identity.1)
}

fn score_of(scored: &[ScoredOutcome], outcome: &LearnedOutcome) -> Option<f64> {
    scored
        .iter()
        .find(|entry| entry.outcome == *outcome)
        .map(|entry| entry.score)
}

/// One observed launch seeds all three roles: each role's single outcome
/// holds the whole distribution, and a secondary role asked about a main no
/// launch carried falls back to the overall distribution it saw.
#[test]
fn single_launch_seeds_every_role() {
    let rows = vec![row(NOW, HERE, MAIN_A, SPOTTER, ObservationTriage::Shared)];
    let (store, _dir) = store();
    for observation in &rows {
        store.record(observation);
    }
    let snapshot = store.all();
    let here = scope(HERE);
    let ranking = Ranking::new(&snapshot, &here, NOW);

    let main_outcome = named(MAIN_A);
    assert_eq!(
        ranking.main(),
        vec![ScoredOutcome {
            outcome: main_outcome.clone(),
            score: 1.0,
        }],
        "one launch is the whole distribution for main"
    );
    assert_eq!(
        ranking.spotter(&main_outcome),
        vec![ScoredOutcome {
            outcome: named(SPOTTER),
            score: 1.0,
        }]
    );
    assert_eq!(
        ranking.triage(&main_outcome),
        vec![ScoredOutcome {
            outcome: LearnedOutcome::Shared,
            score: 1.0,
        }],
        "shared-with-main stands as the one triage outcome"
    );
    assert_eq!(
        ranking.spotter(&named(MAIN_B)),
        vec![ScoredOutcome {
            outcome: named(SPOTTER),
            score: 1.0,
        }],
        "a main with no recorded launches falls back to the overall distribution"
    );
}

/// Decay weights numerically: two launches exactly one half-life apart split
/// the merged distribution one third to two thirds in favor of the newer, so
/// the newer outcome ranks first — an assertion that fails if the weight
/// never decays (undecayed, both scores would be one half).
///
/// Derivation: masses 0.5 and 1.0; the broader normalization splits them one
/// third/two thirds, so the three-session pseudo-counts add 1.0 and 2.0;
/// combined 1.5 and 3.0 of 4.5 renormalize to 1/3 and 2/3.
#[test]
fn weight_halves_every_thirty_days() {
    let older = row(
        NOW - THIRTY_DAYS,
        HERE,
        MAIN_A,
        SPOTTER,
        ObservationTriage::Shared,
    );
    let newer = row(NOW, HERE, MAIN_B, SPOTTER, ObservationTriage::Shared);
    let (store, _dir) = store();
    store.record(&older);
    store.record(&newer);
    let snapshot = store.all();
    let scored = Ranking::new(&snapshot, &scope(HERE), NOW).main();
    let older_score = score_of(&scored, &named(MAIN_A)).expect("MAIN_A ranks");
    let newer_score = score_of(&scored, &named(MAIN_B)).expect("MAIN_B ranks");
    assert!(
        (older_score - 1.0 / 3.0).abs() < 1e-9,
        "the older launch keeps one third after one half-life, got {older_score}"
    );
    assert!(
        (newer_score - 2.0 / 3.0).abs() < 1e-9,
        "the newer launch keeps two thirds, got {newer_score}"
    );
    assert!(
        newer_score > older_score,
        "the newer launch outranks the older one"
    );
}

/// Another project's launches pool into the broader distribution: with the
/// current scope carrying one launch and the other project one, the local
/// outcome takes 5/8 of the merged distribution and the pooled foreign one
/// 3/8 — the foreign launch still informs the local ranking.
#[test]
fn projects_pool_into_the_broader_distribution() {
    let rows = vec![
        row(NOW, HERE, MAIN_A, SPOTTER, ObservationTriage::Shared),
        row(NOW, ELSEWHERE, MAIN_B, SPOTTER, ObservationTriage::Shared),
    ];
    let (store, _dir) = store();
    for observation in &rows {
        store.record(observation);
    }
    let snapshot = store.all();
    let scored = Ranking::new(&snapshot, &scope(HERE), NOW).main();

    // Broad {A: 1, B: 1}: pseudo-counts 1.5 each; narrow adds 1 to A; totals
    // 4, giving 2.5/4 and 1.5/4 — exact in binary floating point.
    assert_eq!(
        scored
            .iter()
            .map(|entry| &entry.outcome)
            .collect::<Vec<_>>(),
        vec![&named(MAIN_A), &named(MAIN_B)],
        "the locally launched outcome ranks first"
    );
    assert_eq!(score_of(&scored, &named(MAIN_A)), Some(0.625));
    assert_eq!(score_of(&scored, &named(MAIN_B)), Some(0.375));
}

/// The spotter chain stacks all three levels and each contributes its own
/// share: scope+main leads, the same-main field from the other project sets
/// the middle level, and the overall distribution keeps a visible share for
/// spotters seen only under other mains — including one launched in this
/// very scope, which a scope-only filter would have wrongly counted into the
/// narrower level.
///
/// Derivation (every mass 1.0 at one timestamp): scoped {SPOTTER: 1};
/// same-main {SPOTTER: 1, SPOTTER_OTHER: 2, SPOTTER_ALT: 2}; overall adds
/// SPOTTER_LEAK: 2 and SPOTTER_FAR: 1, total 8. Middle level: each count
/// plus three sessions' worth of the overall shares — SPOTTER 1.375,
/// SPOTTER_OTHER 2.75, SPOTTER_ALT 2.75, SPOTTER_LEAK 0.75, SPOTTER_FAR
/// 0.375, total 8. Final: SPOTTER 1 + 3·1.375/8 = 1.515625, others 3× their
/// middle mass over 8, total 4; the quarters below are exact in binary
/// floating point.
#[test]
fn spotter_chain_stacks_overall_same_main_and_scope() {
    let rows = vec![
        // Scope + main: the creating scope's launch with MAIN_A.
        row(NOW, HERE, MAIN_A, SPOTTER, ObservationTriage::Shared),
        // Same main, other project.
        row(
            NOW,
            ELSEWHERE,
            MAIN_A,
            SPOTTER_OTHER,
            ObservationTriage::Shared,
        ),
        row(
            NOW,
            ELSEWHERE,
            MAIN_A,
            SPOTTER_OTHER,
            ObservationTriage::Shared,
        ),
        row(
            NOW,
            ELSEWHERE,
            MAIN_A,
            SPOTTER_ALT,
            ObservationTriage::Shared,
        ),
        row(
            NOW,
            ELSEWHERE,
            MAIN_A,
            SPOTTER_ALT,
            ObservationTriage::Shared,
        ),
        // This scope, but another main: enters the overall level only — a
        // scope-only filter would leak it into the narrower counts.
        row(NOW, HERE, MAIN_B, SPOTTER_LEAK, ObservationTriage::Shared),
        row(
            NOW,
            ELSEWHERE,
            MAIN_B,
            SPOTTER_LEAK,
            ObservationTriage::Shared,
        ),
        // Another main, other project.
        row(
            NOW,
            ELSEWHERE,
            MAIN_C,
            SPOTTER_FAR,
            ObservationTriage::Shared,
        ),
    ];
    let (store, _dir) = store();
    for observation in &rows {
        store.record(observation);
    }
    let snapshot = store.all();
    let scored = Ranking::new(&snapshot, &scope(HERE), NOW).spotter(&named(MAIN_A));

    assert_eq!(
        scored
            .iter()
            .map(|entry| (&entry.outcome, entry.score))
            .collect::<Vec<_>>(),
        vec![
            (&named(SPOTTER), 0.37890625),
            (&named(SPOTTER_OTHER), 0.2578125),
            (&named(SPOTTER_ALT), 0.2578125),
            (&named(SPOTTER_LEAK), 0.0703125),
            (&named(SPOTTER_FAR), 0.03515625),
        ],
        "each level contributes its own share, nothing truncated"
    );
}

/// Local launches can overrule a split broader field: two foreign launches,
/// one per model, cannot out-rank two unanimous local launches once the
/// three-session prior joins in — the local outcome takes well over half,
/// each foreign model a small share.
#[test]
fn local_unanimity_overrules_a_split_broader_field() {
    let rows = vec![
        row(NOW, ELSEWHERE, MAIN_A, SPOTTER, ObservationTriage::Shared),
        row(NOW, ELSEWHERE, MAIN_C, SPOTTER, ObservationTriage::Shared),
        row(NOW, HERE, MAIN_B, SPOTTER, ObservationTriage::Shared),
        row(NOW, HERE, MAIN_B, SPOTTER, ObservationTriage::Shared),
    ];
    let (store, _dir) = store();
    for observation in &rows {
        store.record(observation);
    }
    let snapshot = store.all();
    let scored = Ranking::new(&snapshot, &scope(HERE), NOW).main();

    // Broad {A: 1, C: 1, B: 2} of 4: three sessions' worth of the normalized
    // broad gives pseudo-counts 0.75, 0.75, 1.5; narrow adds its B=2, so the
    // combined counts are 0.75, 0.75, 3.5 of 5 — the local outcome takes 0.7,
    // each foreign model 0.15.
    assert_eq!(
        scored.first().map(|entry| &entry.outcome),
        Some(&named(MAIN_B)),
        "the unanimous local outcome leads"
    );
    assert_eq!(score_of(&scored, &named(MAIN_B)), Some(0.7));
    assert_eq!(score_of(&scored, &named(MAIN_A)), Some(0.15));
    assert_eq!(score_of(&scored, &named(MAIN_C)), Some(0.15));
}

/// No local launches means the broader distribution passes through unchanged:
/// the scope's ranking equals the broader normalization on its own — three
/// quarters to the majority outcome, a quarter to the minority.
#[test]
fn no_local_launches_pass_the_broader_through() {
    let rows = vec![
        row(NOW, ELSEWHERE, MAIN_A, SPOTTER, ObservationTriage::Shared),
        row(NOW, ELSEWHERE, MAIN_A, SPOTTER, ObservationTriage::Shared),
        row(NOW, ELSEWHERE, MAIN_A, SPOTTER, ObservationTriage::Shared),
        row(NOW, ELSEWHERE, MAIN_B, SPOTTER, ObservationTriage::Shared),
    ];
    let (store, _dir) = store();
    for observation in &rows {
        store.record(observation);
    }
    let snapshot = store.all();
    let scored = Ranking::new(&snapshot, &scope(HERE), NOW).main();

    // Broad {A: 3, B: 1} of 4: pseudo-counts 2.25 and 0.75 of 3 — 3/4 and
    // 1/4, the broader shares untouched by the missing narrow level.
    assert_eq!(score_of(&scored, &named(MAIN_A)), Some(0.75));
    assert_eq!(score_of(&scored, &named(MAIN_B)), Some(0.25));
}

/// Tied scores stay exposed: two identical-strength outcomes come out with
/// equal scores in ascending identity order, neither truncated away — which
/// candidate a tie selects is the resolver's call, made on top of this
/// ranking.
#[test]
fn tied_scores_stay_exposed_in_identity_order() {
    let rows = vec![
        row(NOW, HERE, MAIN_A, SPOTTER, ObservationTriage::Shared),
        row(NOW, HERE, MAIN_B, SPOTTER, ObservationTriage::Shared),
    ];
    let (store, _dir) = store();
    for observation in &rows {
        store.record(observation);
    }
    let snapshot = store.all();
    let scored = Ranking::new(&snapshot, &scope(HERE), NOW).main();

    // Broad equals narrow here: pseudo-counts 1.5 each plus 1 each — a dead
    // tie at one half.
    assert_eq!(score_of(&scored, &named(MAIN_A)), Some(0.5));
    assert_eq!(score_of(&scored, &named(MAIN_B)), Some(0.5));
    assert_eq!(
        scored
            .iter()
            .map(|entry| &entry.outcome)
            .collect::<Vec<_>>(),
        vec![&named(MAIN_A), &named(MAIN_B)],
        "equal scores order by outcome identity: same connection, then model"
    );
}

/// Shared stays one triage outcome, and a separate selection naming main's
/// connection and model stays its own: the two forms never collapse into
/// each other in the distribution, even though they name the same pair.
#[test]
fn shared_and_separate_naming_main_stay_distinct_triage_outcomes() {
    let rows = vec![
        row(NOW, HERE, MAIN_A, SPOTTER, ObservationTriage::Shared),
        row(
            NOW,
            HERE,
            MAIN_A,
            SPOTTER,
            ObservationTriage::Separate {
                connection: MAIN_A.0.to_string(),
                model: MAIN_A.1.to_string(),
            },
        ),
    ];
    let (store, _dir) = store();
    for observation in &rows {
        store.record(observation);
    }
    let snapshot = store.all();
    let scored = Ranking::new(&snapshot, &scope(HERE), NOW).triage(&named(MAIN_A));

    assert_eq!(
        scored.len(),
        2,
        "shared and separate-naming-main are two outcomes, not one"
    );
    assert_eq!(score_of(&scored, &LearnedOutcome::Shared), Some(0.5));
    assert_eq!(score_of(&scored, &named(MAIN_A)), Some(0.5));
    assert_eq!(
        Ranking::new(&snapshot, &scope(HERE), NOW).triage(&named(MAIN_B)),
        vec![
            ScoredOutcome {
                outcome: LearnedOutcome::Shared,
                score: 0.5,
            },
            ScoredOutcome {
                outcome: named(MAIN_A),
                score: 0.5,
            },
        ],
        "an unseen main inherits the overall triage distribution"
    );
}

/// A main with no recorded launches falls back to the overall distribution
/// for both secondary roles: with one launch under each of two mains, the
/// unseen main's rankings split evenly between the two outcomes seen under
/// other mains.
#[test]
fn unseen_main_falls_back_to_the_overall_distribution() {
    let rows = vec![
        row(NOW, HERE, MAIN_A, SPOTTER, ObservationTriage::Shared),
        row(
            NOW,
            ELSEWHERE,
            MAIN_B,
            SPOTTER_OTHER,
            ObservationTriage::Separate {
                connection: TRIAGE_RELAY.0.to_string(),
                model: TRIAGE_RELAY.1.to_string(),
            },
        ),
    ];
    let (store, _dir) = store();
    for observation in &rows {
        store.record(observation);
    }
    let snapshot = store.all();
    let here = scope(HERE);
    let ranking = Ranking::new(&snapshot, &here, NOW);
    let unseen = named(("dormant", "some-unlaunched-model"));

    // Overall halves; the empty same-main and scope levels each take the
    // level above as it stands, so the fallback ends at the even split.
    let spotter = ranking.spotter(&unseen);
    assert_eq!(score_of(&spotter, &named(SPOTTER)), Some(0.5));
    assert_eq!(score_of(&spotter, &named(SPOTTER_OTHER)), Some(0.5));
    let triage = ranking.triage(&unseen);
    assert_eq!(score_of(&triage, &LearnedOutcome::Shared), Some(0.5));
    assert_eq!(score_of(&triage, &named(TRIAGE_RELAY)), Some(0.5));
}

/// A scope with no launches for that main falls back to the smoothed
/// same-main distribution, not the overall one: four same-main launches hold
/// 5.5 of the middle level's 8, and the empty scope level hands that shape
/// down unaltered — clearly apart from the overall shares (a half, an eighth,
/// a quarter, an eighth).
///
/// Derivation (every mass 1.0): same-main {SPOTTER: 4, SPOTTER_OTHER: 1};
/// overall adds SPOTTER_LEAK: 2 and SPOTTER_FAR: 1, total 8. Middle level:
/// SPOTTER 4 + 1.5 = 5.5, SPOTTER_OTHER 1 + 0.375 = 1.375, SPOTTER_LEAK
/// 0.75, SPOTTER_FAR 0.375, total 8. The empty scope level multiplies each
/// middle mass by 3/8 and renormalizes over 3 — exact in binary floating
/// point.
#[test]
fn empty_scope_falls_back_to_the_smoothed_same_main_distribution() {
    let rows = vec![
        // Same main, other project — four of one spotter, one of the other.
        row(NOW, ELSEWHERE, MAIN_A, SPOTTER, ObservationTriage::Shared),
        row(NOW, ELSEWHERE, MAIN_A, SPOTTER, ObservationTriage::Shared),
        row(NOW, ELSEWHERE, MAIN_A, SPOTTER, ObservationTriage::Shared),
        row(NOW, ELSEWHERE, MAIN_A, SPOTTER, ObservationTriage::Shared),
        row(
            NOW,
            ELSEWHERE,
            MAIN_A,
            SPOTTER_OTHER,
            ObservationTriage::Shared,
        ),
        // Other mains, to give the overall level its extra mass — including
        // one launch in the creating scope, so the scope level exists but
        // admits nothing for MAIN_A.
        row(
            NOW,
            ELSEWHERE,
            MAIN_B,
            SPOTTER_LEAK,
            ObservationTriage::Shared,
        ),
        row(
            NOW,
            ELSEWHERE,
            MAIN_C,
            SPOTTER_FAR,
            ObservationTriage::Shared,
        ),
        row(NOW, HERE, MAIN_B, SPOTTER_LEAK, ObservationTriage::Shared),
    ];
    let (store, _dir) = store();
    for observation in &rows {
        store.record(observation);
    }
    let snapshot = store.all();
    let scored = Ranking::new(&snapshot, &scope(HERE), NOW).spotter(&named(MAIN_A));

    assert_eq!(
        scored
            .iter()
            .map(|entry| (&entry.outcome, entry.score))
            .collect::<Vec<_>>(),
        vec![
            (&named(SPOTTER), 0.6875),
            (&named(SPOTTER_OTHER), 0.171875),
            (&named(SPOTTER_LEAK), 0.09375),
            (&named(SPOTTER_FAR), 0.046875),
        ],
        "the smoothed same-main shares pass through the empty scope level"
    );
}

fn store() -> (Observations, tempfile::TempDir) {
    let dir = crate::platform::testing::temp_dir("observations-ranking");
    let store = Observations::at(dir.path().join("state.db"));
    (store, dir)
}
