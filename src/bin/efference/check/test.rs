//! Tests for the per-server perimeter report: the mark beside each advertised
//! tool is the file's `[tools]` decision — left out, granted by its own entry or
//! its namespace's, or not granted — and nothing else (docs/tools.md).

use super::*;

#[test]
fn the_mark_follows_the_table_tool_namespace_absent_or_off() {
    let role = efference::config::Config::from_toml(
        r#"
        [tools]
        "ferritin.get" = { granted = true }
        "ferritin.hidden" = { enabled = false }
        other = { granted = true }

        [mcp.servers.ferritin]
        command = "ferritin"

        [mcp.servers.other]
        command = "other"
        "#,
    )
    .expect("valid config");
    assert_eq!(grant_mark(&role, "ferritin__get"), "+");
    assert_eq!(grant_mark(&role, "other__anything"), "+");
    assert_eq!(grant_mark(&role, "ferritin__unlisted"), "-");
    assert_eq!(grant_mark(&role, "ferritin__hidden"), "x");
}

/// A scratch config file, named by `label` so two tests that each write one do not overwrite
/// each other's file from another thread.
fn write_config(label: &str, text: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "efference-check-{label}-{}.toml",
        std::process::id()
    ));
    std::fs::write(&path, text).unwrap();
    path
}

/// Failure policy mirrors boot (docs/tools.md): a required server that does not
/// mount fails the check; an `optional = true` one is reported and tolerated.
/// A nonexistent command exercises both branches with no network and no fixture
/// binary — the spawn itself fails.
#[tokio::test]
async fn an_unmountable_server_fails_unless_optional() {
    let required = write_config(
        "required",
        "[mcp.servers.broken]\ncommand = \"efference-definitely-not-a-server\"\n",
    );
    let err = check(Some(required.clone()))
        .await
        .expect_err("a required server that cannot spawn must fail the check");
    assert!(
        err.to_string().contains("broken"),
        "the error names the server: {err}"
    );
    let _ = std::fs::remove_file(&required);

    let optional = write_config(
        "optional",
        "[mcp.servers.broken]\ncommand = \"efference-definitely-not-a-server\"\noptional = true\n",
    );
    check(Some(optional.clone()))
        .await
        .expect("an optional server that cannot spawn is tolerated");
    let _ = std::fs::remove_file(&optional);
}

/// The reported hand-written config: `[commands]` and `[paths]` with no `[tools]` table, so
/// efference's own tools — which are off until enabled — leave both rule tables with nothing to
/// evaluate them. `check` notes each mismatch, names the absent capability, and points at
/// `[tools]`; the note is text, not a failure.
#[test]
fn rules_without_their_tools_are_both_noted() {
    let role = efference::config::Config::from_toml(
        r#"
        scope = "a demo project"

        [commands]
        cargo = true
        "git push" = "deny"

        [paths]
        "." = true
        "#,
    )
    .expect("valid config");
    let notes = rule_notes(&role);
    assert_eq!(notes.len(), 2, "one note per rule table: {notes:?}");
    assert!(
        notes[0].contains("`bash` is not enabled") && notes[0].contains("`[tools]`"),
        "the command note names the shell and where to enable it: {}",
        notes[0]
    );
    assert!(
        notes[1].contains("file tools") && notes[1].contains("`[tools]`"),
        "the path note names the file tools and where to enable them: {}",
        notes[1]
    );
}

/// A config that enables efference's own tools has both capabilities, so neither table is a
/// mismatch. This is the shape the scaffold writes, which is why the note only ever fires on a
/// hand-written file.
#[test]
fn the_namespace_entry_leaves_no_note() {
    let role = efference::config::Config::from_toml(
        r#"
        [tools]
        efference = { enabled = true }

        [commands]
        cargo = true

        [paths]
        "." = true
        "#,
    )
    .expect("valid config");
    assert!(rule_notes(&role).is_empty(), "got {:?}", rule_notes(&role));
}

/// Each note keys on its own capability: a session with a shell but no file tool still has a
/// file-tools gap, and the reverse. A per-tool entry counts as enablement, not only the
/// namespace's.
#[test]
fn per_tool_enablement_clears_only_its_own_note() {
    let shell_only = efference::config::Config::from_toml(
        r#"
        [tools]
        "efference.bash" = { enabled = true }

        [commands]
        cargo = true

        [paths]
        "." = true
        "#,
    )
    .expect("valid config");
    let notes = rule_notes(&shell_only);
    assert_eq!(notes.len(), 1, "only the file tools are missing: {notes:?}");
    assert!(notes[0].contains("file tools"), "got {}", notes[0]);

    let files_only = efference::config::Config::from_toml(
        r#"
        [tools]
        "efference.read" = { enabled = true }

        [commands]
        cargo = true

        [paths]
        "." = true
        "#,
    )
    .expect("valid config");
    let notes = rule_notes(&files_only);
    assert_eq!(notes.len(), 1, "only the shell is missing: {notes:?}");
    assert!(
        notes[0].contains("`bash` is not enabled"),
        "got {}",
        notes[0]
    );
}

/// The test is effective enablement, not the literal presence of a `[tools]` table: a tool the
/// file turns off inside an enabled namespace is still absent from the session, and the note
/// says so.
#[test]
fn a_tool_switched_off_inside_an_enabled_namespace_is_noted() {
    let role = efference::config::Config::from_toml(
        r#"
        [tools]
        efference = { enabled = true }
        "efference.bash" = { enabled = false }

        [commands]
        cargo = true
        "#,
    )
    .expect("valid config");
    let notes = rule_notes(&role);
    assert_eq!(
        notes.len(),
        1,
        "the command table loses its tool: {notes:?}"
    );
    assert!(
        notes[0].contains("`bash` is not enabled"),
        "got {}",
        notes[0]
    );
}

/// A file with no rules of either kind needs no warning, whatever it does or does not enable —
/// the deliberately minimal config is not the mismatch this reports.
#[test]
fn a_config_with_no_rule_tables_is_silent() {
    let bare =
        efference::config::Config::from_toml("scope = \"a demo project\"\n").expect("valid config");
    assert!(rule_notes(&bare).is_empty(), "got {:?}", rule_notes(&bare));

    let files_enabled = efference::config::Config::from_toml(
        r#"
        [tools]
        "efference.read" = { enabled = true }
        "#,
    )
    .expect("valid config");
    assert!(
        rule_notes(&files_enabled).is_empty(),
        "got {:?}",
        rule_notes(&files_enabled)
    );
}

/// The diagnostic does not move the exit status: the file that produced the report still passes
/// the check, notes and all.
#[tokio::test]
async fn the_notes_do_not_fail_the_check() {
    let path = write_config(
        "rule-gaps",
        "[commands]\ncargo = true\n\n[paths]\n\".\" = true\n",
    );
    check(Some(path.clone()))
        .await
        .expect("a rule table with its tool disabled is a note, not a failure");
    let _ = std::fs::remove_file(&path);
}
