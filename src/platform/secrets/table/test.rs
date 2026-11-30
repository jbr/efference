use crate::config::user_config::InferenceConfig;

use super::*;

/// The table as a host reads it from the file.
fn parsed(table: &str) -> Result<Option<SecretsTable>, String> {
    InferenceConfig::from_toml(&format!("[secrets]\n{table}"))
        .map(|config| config.secrets)
        .map_err(|error| error.to_string())
}

/// `store = "file"` names the local file store, and the commands still name the command
/// backend, with every key as written.
#[test]
fn the_table_names_the_file_store_or_the_commands() {
    assert_eq!(parsed("store = \"file\""), Ok(Some(SecretsTable::File)));
    let Ok(Some(SecretsTable::Commands(commands))) = parsed(
        "get = [\"pass\", \"show\", \"{name}\"]\nset = [\"pass\", \"insert\", \"{name}\"]\n\
         delete = [\"pass\", \"rm\", \"{name}\"]\nabsent_status = 1",
    ) else {
        panic!("not the commands");
    };
    assert_eq!(commands.get, ["pass", "show", "{name}"]);
    assert_eq!(commands.set, ["pass", "insert", "{name}"]);
    assert_eq!(
        commands.delete.as_deref(),
        Some(&["pass".to_string(), "rm".into(), "{name}".into()][..])
    );
    assert_eq!(commands.absent_status.map(NonZeroU8::get), Some(1));
    assert_eq!(
        InferenceConfig::from_toml("")
            .map(|config| config.secrets.is_none())
            .ok(),
        Some(true)
    );
}

/// A table names one store: `store` beside any command key is refused, naming the key, and
/// so is a store this build has no backend for, and a table with neither form.
#[test]
fn a_table_that_names_two_stores_or_none_is_refused() {
    for key in [
        "get = [\"x\", \"{name}\"]",
        "delete = [\"x\", \"{name}\"]",
        "absent_status = 1",
    ] {
        let error = parsed(&format!("store = \"file\"\n{key}")).unwrap_err();
        let name = key.split(' ').next().unwrap();
        assert!(
            error.contains(&format!("both `store` and `{name}`")),
            "{key}: {error}"
        );
    }
    let error = parsed("store = \"vault\"").unwrap_err();
    assert!(error.contains("vault") && error.contains("file"), "{error}");
    let error = parsed("").unwrap_err();
    assert!(error.contains("needs `get` and `set`"), "{error}");
}
