//! The observations store's contract: what a recorded creation looks like on
//! disk and back — against a real database in a temporary directory, so the
//! SQL and the row shape are tested together.

use super::*;

fn store() -> (Observations, tempfile::TempDir) {
    let dir = crate::platform::testing::temp_dir("observations");
    let store = Observations::at(dir.path().join("state.db"));
    (store, dir)
}

fn observation(at: i64, triage: ObservationTriage) -> Observation {
    Observation {
        at,
        cwd: "/code/example".to_string(),
        config_key: "builtin-default".to_string(),
        main_connection: "primary".to_string(),
        main_model: "claude-opus-4-6".to_string(),
        spotter_connection: "cheap".to_string(),
        spotter_model: "claude-haiku-4-5".to_string(),
        triage,
    }
}

/// Every field round-trips, including the triage outcome in both forms: shared
/// stands as its own outcome, and a separate selection that happens to name
/// main's connection and model stays separate — the two must not collapse into
/// one another.
#[test]
fn records_round_trip_in_both_triage_forms() {
    let (store, _dir) = store();
    let shared = observation(1_800_000_000, ObservationTriage::Shared);
    let separate_naming_main = observation(
        1_800_003_600,
        ObservationTriage::Separate {
            connection: "primary".to_string(),
            model: "claude-opus-4-6".to_string(),
        },
    );

    store.record(&shared);
    store.record(&separate_naming_main);

    assert_eq!(
        store.all(),
        vec![shared.clone(), separate_naming_main],
        "every recorded field must come back unchanged"
    );
}
/// The constructor encodes a creation the way the pick tables do: the scope's
/// canonical text columns, plus each selection's connection and model names.
#[test]
fn constructor_encodes_scope_and_selections() {
    use crate::config::history::{BUILTIN_CONFIG_KEY, Scope};
    use crate::config::user_config::ModelSelection;
    use crate::record::log::Provider;

    let scope = Scope {
        cwd: PathBuf::from("/code/example"),
        config_key: BUILTIN_CONFIG_KEY.to_string(),
    };
    let main = ModelSelection {
        connection: "primary".to_string(),
        provider: Provider::Anthropic,
        model: "claude-opus-4-6".to_string(),
    };
    let spotter = ModelSelection {
        connection: "cheap".to_string(),
        provider: Provider::Anthropic,
        model: "claude-haiku-4-5".to_string(),
    };

    let observation = Observation::new(
        1_800_000_000,
        &scope,
        &main,
        &spotter,
        ObservationTriage::Shared,
    );

    assert_eq!(observation.at, 1_800_000_000);
    assert_eq!(observation.cwd, "/code/example");
    assert_eq!(observation.config_key, BUILTIN_CONFIG_KEY);
    assert_eq!(observation.main_connection, "primary");
    assert_eq!(observation.main_model, "claude-opus-4-6");
    assert_eq!(observation.spotter_connection, "cheap");
    assert_eq!(observation.spotter_model, "claude-haiku-4-5");
    assert_eq!(observation.triage, ObservationTriage::Shared);
}
