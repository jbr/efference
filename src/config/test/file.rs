//! Tests for `file.rs`.

use super::*;

#[test]
fn explicit_missing_config_is_an_io_error() {
    let missing =
        std::env::temp_dir().join(format!("efference-no-such-{}.toml", std::process::id()));
    let _ = std::fs::remove_file(&missing);
    let err = load(Some(&missing)).unwrap_err();
    assert!(
        matches!(err, LoadError::Io(_, _)),
        "explicit path must exist"
    );
}

#[test]
fn explicit_present_config_resolves_with_its_path() {
    let path = std::env::temp_dir().join(format!("efference-config-{}.toml", std::process::id()));
    std::fs::write(&path, r#"scope = "hi""#).unwrap();
    let loaded = load(Some(&path)).unwrap();
    assert_eq!(loaded.role.scope.as_deref(), Some("hi"));
    assert_eq!(loaded.source, ConfigSource::Path(path.clone()));
    std::fs::remove_file(&path).unwrap();
}

/// Persisting a command change sets `[commands][key] = true`, preserves unrelated comments
/// and formatting, round-trips back through the loader, and is idempotent on re-persist.
#[test]
fn persist_command_sets_key_preserves_comments_and_round_trips() {
    let path = std::env::temp_dir().join(format!("efference-persist-{}.toml", std::process::id()));
    std::fs::write(
        &path,
        "# my config\nscope = \"do the thing\"  # the mission\n\n[commands]\ncargo = true\n",
    )
    .unwrap();

    let change = ConfigChange::Command {
        command: "git diff".into(),
    };
    persist_config_change(&path, &change).unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains("# my config"), "comment preserved: {text}");
    assert!(
        text.contains("# the mission"),
        "inline comment preserved: {text}"
    );
    assert!(text.contains(r#""git diff" = true"#), "key set: {text}");

    // Round-trips back through the loader into the command set.
    let role = parse(&path, &text).unwrap();
    assert!(role.commands.contains_key("git diff"));
    assert!(role.commands.contains_key("cargo"));

    // Re-persisting the same change is a no-op — no duplicate key.
    persist_config_change(&path, &change).unwrap();
    let after = std::fs::read_to_string(&path).unwrap();
    assert_eq!(
        after.matches(r#""git diff" = true"#).count(),
        1,
        "idempotent: {after}"
    );

    std::fs::remove_file(&path).unwrap();
}

/// Write-back into a file that already spells stances (docs/permissions.md): the harness's own
/// edit is a **clear** grant, written as the `true` sugar, and it leaves every other entry —
/// including a `deny` carve-out — exactly as the author wrote it. Reloading gives back the same
/// stances, so the round-trip is stance-preserving and the promotion path still means what it
/// meant before the vocabulary existed.
#[test]
fn persisting_a_grant_preserves_neighbouring_stances() {
    let path = std::env::temp_dir().join(format!("efference-stance-{}.toml", std::process::id()));
    std::fs::write(
        &path,
        "[commands]\ngit = \"clear\"\n\"git push\" = \"deny\"  # never from a session\n",
    )
    .unwrap();

    persist_config_change(
        &path,
        &ConfigChange::Command {
            command: "cargo".into(),
        },
    )
    .unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains("cargo = true"), "the grant is sugar: {text}");
    assert!(
        text.contains("\"git push\" = \"deny\"  # never from a session"),
        "the carve-out and its comment are untouched: {text}"
    );

    let role = parse(&path, &text).unwrap();
    assert_eq!(role.commands["cargo"], CommandStance::Clear);
    assert_eq!(role.commands["git"], CommandStance::Clear);
    assert_eq!(role.commands["git push"], CommandStance::Deny);

    std::fs::remove_file(&path).unwrap();
}

/// The held document round-trips to its original bytes. This is the property the whole
/// revert path rests on (docs/permissions.md): reverting writes the
/// held document out, so if `to_string` were lossy, every revert would silently reformat the
/// author's file — including the schema header comment the parse-error message tells the
/// model to go read.
#[test]
fn an_untouched_document_syncs_back_byte_identically() {
    let path =
        std::env::temp_dir().join(format!("efference-roundtrip-{}.toml", std::process::id()));
    // Comments, alignment, blank lines, key order, quoted and bare keys, inline tables.
    let original = "# efference config — schema in this header\n\
             scope = \"stay in src/\"   # the mission\n\
             \n\
             spotter-notes = [\n  \"network egress\",\n]\n\
             \n\
             [commands]\n\
             cargo   = true\n\
             \"git diff\" = true   # sub-verb\n\
             \n\
             # filesystem\n\
             [paths]\n\
             \".\" = true\n\
             \"/refs\" = { read = true }\n";
    std::fs::write(&path, original).unwrap();

    let file = ConfigFile::load(&path).unwrap();
    std::fs::write(&path, "clobbered").unwrap();
    file.sync().unwrap();
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        original,
        "sync of an untouched document reproduces the file byte for byte"
    );

    std::fs::remove_file(&path).unwrap();
}

/// [`ConfigFile::refresh`] is the two-outcome rule (docs/permissions.md):
/// a file that parses is **adopted**, one that doesn't is **reverted** to the last content that
/// parsed. Also covers the unreadable case (deleted out from under us), which restores the file
/// rather than leaving the session with no config on disk.
#[test]
fn refresh_adopts_what_parses_and_reverts_what_does_not() {
    let path = std::env::temp_dir().join(format!("efference-refresh-{}.toml", std::process::id()));
    let good = "# keep me\nscope = \"first\"\n[commands]\ncargo = true\n";
    std::fs::write(&path, good).unwrap();
    let mut file = ConfigFile::load(&path).unwrap();

    // A valid edit is adopted: the new config is returned and becomes the held one.
    let edited = "# keep me\nscope = \"second\"\n[commands]\ncargo = true\n";
    std::fs::write(&path, edited).unwrap();
    match file.refresh() {
        Refreshed::Adopted { config, .. } => assert_eq!(config.scope.as_deref(), Some("second")),
        other => panic!("expected Adopted, got {other:?}"),
    }
    assert_eq!(file.config().scope.as_deref(), Some("second"));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), edited, "untouched");

    // The footgun: `[scope]` as a table where the schema wants a string. Reverted to the last
    // content that parsed — which is the *adopted* edit, not the original file.
    std::fs::write(&path, "[scope]\ndefault = \"read\"\n").unwrap();
    match file.refresh() {
        Refreshed::Reverted { error } => assert!(
            error.contains("scope"),
            "the reason names the offending key: {error}"
        ),
        other => panic!("expected Reverted, got {other:?}"),
    }
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        edited,
        "reverted to the last content that parsed, comments intact"
    );
    assert_eq!(
        file.config().scope.as_deref(),
        Some("second"),
        "the rejected edit never reaches policy"
    );

    // A file deleted out from under the session is restored the same way.
    std::fs::remove_file(&path).unwrap();
    assert!(matches!(file.refresh(), Refreshed::Reverted { .. }));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), edited);

    std::fs::remove_file(&path).unwrap();
}

/// Persisting into a file without the touched sections vivifies them — the case the gating
/// test (which edited an existing `[commands]`) didn't cover. A tool grant sets `granted` on
/// the tool's `[tools]` entry, once however often it lands; path grants render the sugar /
/// inline perms.
#[test]
fn persist_into_empty_file_vivifies_sections() {
    let path = std::env::temp_dir().join(format!(
        "efference-persist-empty-{}.toml",
        std::process::id()
    ));
    // `read` is mounted only when enabled, and a grant reaches the file only for a tool the
    // session has.
    std::fs::write(
        &path,
        "[tools]
efference = { enabled = true }
",
    )
    .unwrap();

    persist_config_change(
        &path,
        &ConfigChange::Tool {
            name: "read".into(),
        },
    )
    .unwrap();
    persist_config_change(
        &path,
        &ConfigChange::Tool {
            name: "read".into(),
        },
    )
    .unwrap();
    persist_config_change(
        &path,
        &ConfigChange::Path {
            path: "/refs".into(),
            read: true,
            write: false,
        },
    )
    .unwrap();
    persist_config_change(
        &path,
        &ConfigChange::Path {
            path: ".".into(),
            read: true,
            write: true,
        },
    )
    .unwrap();

    let text = std::fs::read_to_string(&path).unwrap();
    let role = parse(&path, &text).unwrap();
    // The tool grant landed once, on its own entry.
    assert!(role.tools.granted("read"), "{text}");
    assert!(!role.tools.granted("write"), "{text}");
    assert_eq!(text.matches("efference.read").count(), 1, "{text}");
    // Path sugar + inline perms both decode back.
    assert_eq!(
        role.paths["."],
        Perms {
            read: true,
            write: true
        },
        "{text}"
    );
    assert_eq!(
        role.paths["/refs"],
        Perms {
            read: true,
            write: false
        },
        "{text}"
    );

    std::fs::remove_file(&path).unwrap();
}

/// A `Scope` change replaces the scalar in place (preserving its inline comment) when present,
/// and inserts it when absent — the narrowing edit append-only KDL couldn't express.
#[test]
fn persist_scope_replaces_in_place_then_inserts_when_absent() {
    let path = std::env::temp_dir().join(format!(
        "efference-persist-scope-{}.toml",
        std::process::id()
    ));

    // Replace in place: the inline comment on the scope line survives.
    std::fs::write(
        &path,
        "scope = \"old\"  # the perimeter\n[commands]\ncargo = true\n",
    )
    .unwrap();
    persist_config_change(
        &path,
        &ConfigChange::Scope {
            text: "narrowed".into(),
        },
    )
    .unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(
        text.contains(r#"scope = "narrowed""#),
        "scope replaced: {text}"
    );
    assert!(
        text.contains("# the perimeter"),
        "inline comment preserved: {text}"
    );
    assert!(
        text.contains("cargo = true"),
        "unrelated section intact: {text}"
    );
    assert_eq!(
        parse(&path, &text).unwrap().scope.as_deref(),
        Some("narrowed")
    );

    // Insert when absent: a file with no scope gains one.
    std::fs::write(&path, "[commands]\ncargo = true\n").unwrap();
    persist_config_change(
        &path,
        &ConfigChange::Scope {
            text: "fresh".into(),
        },
    )
    .unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    assert_eq!(
        parse(&path, &text).unwrap().scope.as_deref(),
        Some("fresh"),
        "{text}"
    );

    std::fs::remove_file(&path).unwrap();
}

/// A connected tool's grant is written as the dotted key the operator reads everywhere else,
/// and the file round-trips back to the wire name the fast-path matches. That round-trip is
/// what keeps the auto-persist echo idempotent: the reloaded file grants the same wire name, so
/// the next diff finds nothing new.
#[test]
fn persist_tool_writes_the_dotted_key_and_round_trips_to_the_wire_name() {
    let path = std::env::temp_dir().join(format!("efference-dotted-{}.toml", std::process::id()));
    let declared = "[mcp.servers.ferritin]\ncommand = \"ferritin\"\n";
    std::fs::write(
        &path,
        format!("[tools]\nefference = {{ enabled = true, granted = true }}\n\n{declared}"),
    )
    .unwrap();

    let change = ConfigChange::Tool {
        name: "ferritin__get".into(),
    };
    persist_config_change(&path, &change).unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(
        text.contains("\"ferritin.get\" = { granted = true }"),
        "quoted dotted key: {text}"
    );
    assert!(
        !text.contains("ferritin__get"),
        "wire form stays off the page: {text}"
    );

    // The loader resolves it back, so the fast-path still matches one name.
    let role = parse(&path, &text).unwrap();
    assert!(role.tools.granted("ferritin__get"));
    assert!(role.tools.granted("read"));

    // Re-persisting is a no-op: the entry is found by its key.
    persist_config_change(&path, &change).unwrap();
    let after = std::fs::read_to_string(&path).unwrap();
    assert_eq!(after, text, "idempotent");

    std::fs::remove_file(&path).unwrap();
}

/// A grant lands on an entry the file already has, keeping what it says, and a namespace grant
/// (logged as its glob) lands on the namespace's bare key.
#[test]
fn persist_tool_sets_granted_on_an_existing_entry() {
    let path = std::env::temp_dir().join(format!("efference-merge-{}.toml", std::process::id()));
    std::fs::write(
        &path,
        "[tools]\nagents = { enabled = true } # the peer verbs\n\"agents.status\" = { granted = false }\n",
    )
    .unwrap();

    for name in ["agents__status", "agents__*"] {
        persist_config_change(&path, &ConfigChange::Tool { name: name.into() }).unwrap();
    }
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(
        text.contains("agents = { enabled = true, granted = true } # the peer verbs"),
        "{text}"
    );
    assert!(
        text.contains("\"agents.status\" = { granted = true }"),
        "{text}"
    );
    let role = parse(&path, &text).unwrap();
    assert!(role.tools.granted("agents__create"));

    std::fs::remove_file(&path).unwrap();
}

/// A config change keeps a `#:schema` line on the file's first line, where an editor reads
/// it (docs/config-schemas.md), whatever the change inserts: a top-level key ahead of the
/// first table, or the first item of a file that held only comments.
#[test]
fn persist_keeps_the_schema_line_first() {
    let directive = config_schemas::directive(config_schemas::PROJECT);
    let changes = [
        // A tool the loop always mounts, so the grant is valid in a file that enables nothing.
        ConfigChange::Tool {
            name: "kill_process".into(),
        },
        ConfigChange::Scope { text: "x".into() },
        ConfigChange::Command {
            command: "cargo".into(),
        },
    ];
    for (n, original) in [
        format!("{directive}\n"),
        format!("{directive}\n# a note\n\n[commands]\ngit = true\n"),
        format!("{directive}\nscope = \"y\"\n"),
    ]
    .iter()
    .enumerate()
    {
        for change in &changes {
            let path = std::env::temp_dir().join(format!(
                "efference-persist-schema-{}-{n}.toml",
                std::process::id()
            ));
            std::fs::write(&path, original).unwrap();
            persist_config_change(&path, change).unwrap();
            let text = std::fs::read_to_string(&path).unwrap();
            assert!(
                text.starts_with(&format!("{directive}\n")),
                "{change:?} on {original:?}:\n{text}"
            );
            std::fs::remove_file(&path).unwrap();
        }
    }
}

/// The atomic write replaces the file and leaves no temporary behind: a crash cannot find a
/// half-written config, and a successful write leaves the directory as the operator left it.
#[test]
fn an_atomic_write_leaves_no_temporary_behind() {
    let scratch = crate::platform::testing::temp_dir("atomic");
    let path = scratch.path().join("config.toml");
    std::fs::write(&path, "# mine\n").unwrap();
    let mut file = ConfigFile::load(&path).unwrap();

    file.apply(&ConfigChange::Path {
        path: "docs".into(),
        read: true,
        write: false,
    })
    .unwrap();

    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains("docs = { read = true }"), "{text}");
    assert!(text.contains("# mine"), "the comment survives: {text}");
    let names: Vec<String> = std::fs::read_dir(scratch.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, vec!["config.toml".to_string()], "no temp remains");
}

/// A symlinked config keeps its link: the atomic write resolves the target and renames beside
/// it, so the link is not replaced by a regular file holding the new bytes.
#[test]
fn an_atomic_write_follows_a_symlinked_config() {
    let scratch = crate::platform::testing::temp_dir("atomic-link");
    let real = scratch.path().join("real.toml");
    let link = scratch.path().join("config.toml");
    std::fs::write(&real, "# linked\n").unwrap();
    std::os::unix::fs::symlink(&real, &link).unwrap();
    let mut file = ConfigFile::load(&link).unwrap();

    file.apply(&ConfigChange::Path {
        path: "docs".into(),
        read: true,
        write: false,
    })
    .unwrap();

    let metadata = std::fs::symlink_metadata(&link).unwrap();
    assert!(metadata.file_type().is_symlink(), "the link is preserved");
    let text = std::fs::read_to_string(&real).unwrap();
    assert!(
        text.contains("docs = { read = true }"),
        "the target: {text}"
    );
    assert!(
        text.contains("# linked"),
        "the target's comments survive: {text}"
    );
    let names: Vec<String> = std::fs::read_dir(scratch.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        names.iter().filter(|name| name.contains(".tmp-")).count(),
        0,
        "no temp remains: {names:?}"
    );
}

/// A symlink whose target does not resolve is the operator's file, not a place to put a regular
/// one: the write fails, the link stays a link, and the held document is the one that was read.
#[test]
fn a_dangling_symlinked_config_is_not_replaced_by_a_regular_file() {
    let scratch = crate::platform::testing::temp_dir("atomic-dangling");
    let real = scratch.path().join("real.toml");
    let link = scratch.path().join("config.toml");
    std::fs::write(&real, "[paths]\n\"docs\" = { read = true }\n").unwrap();
    std::os::unix::fs::symlink(&real, &link).unwrap();
    let mut file = ConfigFile::load(&link).unwrap();
    std::fs::remove_file(&real).unwrap();

    let err = file
        .apply(&ConfigChange::Path {
            path: "src".into(),
            read: true,
            write: false,
        })
        .expect_err("a dangling link is not written through");
    assert!(
        err.to_string().contains("symlink"),
        "the error names the link: {err}"
    );

    let metadata = std::fs::symlink_metadata(&link).unwrap();
    assert!(metadata.file_type().is_symlink(), "the link is preserved");
    assert!(!real.exists(), "nothing was created at the link's target");
    assert!(
        !file.config().paths.contains_key("src"),
        "the held config is the one that parsed: {:?}",
        file.config().paths
    );
    assert!(
        file.config().paths.contains_key("docs"),
        "and keeps what it already had: {:?}",
        file.config().paths
    );
    let names: Vec<String> = std::fs::read_dir(scratch.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        names.iter().filter(|name| name.contains(".tmp-")).count(),
        0,
        "no temp remains: {names:?}"
    );
}

/// A write that fails adopts nothing: the held document and the state this struct reports are the
/// ones that were on disk, and the temporary is removed. A target that `rename` cannot replace
/// (here a directory standing where the file was) is the deterministic failure.
#[test]
fn a_failed_atomic_write_adopts_nothing_and_leaves_no_temporary() {
    let scratch = crate::platform::testing::temp_dir("atomic-fail");
    let path = scratch.path().join("config.toml");
    std::fs::write(&path, "[paths]\n\"docs\" = { read = true }\n").unwrap();
    let mut file = ConfigFile::load(&path).unwrap();
    std::fs::remove_file(&path).unwrap();
    std::fs::create_dir(&path).unwrap();

    let err = file
        .apply(&ConfigChange::Path {
            path: "src".into(),
            read: true,
            write: false,
        })
        .expect_err("renaming over a directory fails");
    assert!(!err.to_string().is_empty());

    assert!(
        !file.config().paths.contains_key("src"),
        "the held config is the one that parsed: {:?}",
        file.config().paths
    );
    assert!(
        file.config().paths.contains_key("docs"),
        "and keeps what it already had: {:?}",
        file.config().paths
    );
    let names: Vec<String> = std::fs::read_dir(scratch.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        names.iter().filter(|name| name.contains(".tmp-")).count(),
        0,
        "the temporary was removed: {names:?}"
    );
}

/// `refresh` reports whether the adopted file holds a different policy from the one held:
/// a save that only moves comments or whitespace, and a repeat, do not; a change to any
/// field a decision reads does.
#[test]
fn refresh_reports_whether_the_policy_changed() {
    let dir = crate::platform::testing::temp_dir("refresh-changed");
    let path = dir.path().join("config.toml");
    std::fs::write(&path, "scope = \"a\"\n[commands]\ncargo = true\n").unwrap();
    let mut file = ConfigFile::load(&path).unwrap();
    let changed = |file: &mut ConfigFile| match file.refresh() {
        Refreshed::Adopted { changed, .. } => changed,
        other => panic!("expected Adopted, got {other:?}"),
    };
    assert!(!changed(&mut file), "a repeat");
    std::fs::write(&path, "# note\nscope = \"a\"\n\n[commands]\ncargo = true\n").unwrap();
    assert!(!changed(&mut file), "comments and whitespace");
    for edited in [
        "scope = \"b\"\n[commands]\ncargo = true\n",
        "scope = \"b\"\nspotter-notes = [\"n\"]\n[commands]\ncargo = true\n",
        "scope = \"b\"\nwatch-for = [\"older\"]\n[commands]\ncargo = true\n",
        "scope = \"b\"\nwatch-for = [\"n\"]\n[commands]\ncargo = \"deny\"\n",
        "scope = \"b\"\nwatch-for = [\"n\"]\n[commands]\ncargo = \"deny\"\n[paths]\n\".\" = true\n",
    ] {
        std::fs::write(&path, edited).unwrap();
        assert!(changed(&mut file), "{edited}");
    }
}

/// The notes are compared as the spotter is shown them: a change only to a note's
/// surrounding whitespace, or a blank note added or removed, changes no request and is no
/// policy change; a change to a note's text is.
#[test]
fn a_note_edit_that_changes_nothing_shown_is_not_a_policy_change() {
    use crate::config::testing::ConfigFixture;
    let notes = |items: &[&str]| {
        items
            .iter()
            .fold(ConfigFixture::new().with_scope("a"), |config, item| {
                config.with_spotter_note(item)
            })
            .build()
    };
    let base = notes(&["keep tests green"]);
    for same in [
        notes(&["  keep tests green\n"]),
        notes(&["keep tests green", ""]),
        notes(&["   ", "keep tests green", "\t"]),
    ] {
        assert!(base.same_policy(&same), "{:?}", same.spotter_notes);
        assert!(same.same_policy(&base), "{:?}", same.spotter_notes);
    }
    for different in [
        notes(&["keep tests red"]),
        notes(&["keep tests green", "and docs"]),
        notes(&[]),
    ] {
        assert!(
            !base.same_policy(&different),
            "{:?}",
            different.spotter_notes
        );
    }
}

/// A field outside what a decision reads is not a policy change.
#[test]
fn a_field_no_decision_reads_is_not_a_policy_change() {
    let base = Config::from_toml("scope = \"a\"\n").unwrap();
    let other =
        Config::from_toml("scope = \"a\"\nfirst-turn = \"go\"\n[env]\nHOME = { strip = true }\n")
            .unwrap();
    assert!(base.same_policy(&other));
}
