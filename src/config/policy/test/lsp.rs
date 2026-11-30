//! The language-server fast path: a query clears by where it starts, never by where its
//! answers are (docs/tools.md).

use super::*;

const DEFINITION: &str = "lsp__definition";
const REFERENCES: &str = "lsp__references";
const RENAME: &str = "lsp__rename";

/// Both queries granted by name, `.` readable and `/refs` readable.
fn lsp_role() -> Config {
    ConfigFixture::new()
        .with_tool(DEFINITION)
        .with_tool(REFERENCES)
        .with_path(".", true, false)
        .with_path("/refs", true, false)
        .build()
}

fn query(role: &Config, name: &str, input: Value) -> Verdict {
    structured(role, &call(name, input))
}

#[test]
fn a_start_under_a_read_grant_clears() {
    let role = lsp_role();
    for name in [DEFINITION, REFERENCES] {
        for input in [
            serde_json::json!({ "symbol": "Config::new" }),
            serde_json::json!({ "symbol": "x", "path": "src" }),
            serde_json::json!({ "symbol": "x", "path": "src/main.rs", "anchor": "a", "focus": "a" }),
            serde_json::json!({ "symbol": "x", "path": "/work/src" }),
            serde_json::json!({ "symbol": "x", "path": "" }),
        ] {
            assert_eq!(
                query(&role, name, input.clone()),
                Verdict::Clear,
                "{name} {input}"
            );
        }
    }
}

#[test]
fn a_start_under_no_grant_gates() {
    let role = lsp_role();
    for name in [DEFINITION, REFERENCES] {
        for path in ["/etc", "../other", "../../etc/passwd", "/work/../elsewhere"] {
            assert_eq!(
                query(
                    &role,
                    name,
                    serde_json::json!({ "symbol": "x", "path": path })
                ),
                Verdict::Gate,
                "{name} {path}"
            );
        }
    }
}

#[test]
fn the_default_start_is_the_working_directory() {
    // The grant covers the project, but the session works in a directory outside it.
    let role = ConfigFixture::new()
        .with_tool(DEFINITION)
        .with_path("/project", true, false)
        .build();
    let input = serde_json::json!({ "symbol": "x" });
    let inside = Directories::new(PathBuf::from("/project"), PathBuf::from("/project/sub"));
    let outside = Directories::new(PathBuf::from("/project"), PathBuf::from("/elsewhere"));
    assert_eq!(
        classify_in(&role, &call(DEFINITION, input.clone()), &inside),
        Verdict::Clear
    );
    assert_eq!(
        classify_in(&role, &call(DEFINITION, input), &outside),
        Verdict::Gate
    );
}

#[test]
fn a_workspace_override_is_judged_where_it_points() {
    let role = lsp_role();
    let check = |input| query(&role, DEFINITION, input);
    assert_eq!(
        check(serde_json::json!({ "symbol": "x", "workspace": "/refs" })),
        Verdict::Clear
    );
    assert_eq!(
        check(serde_json::json!({ "symbol": "x", "workspace": "crates/a" })),
        Verdict::Clear
    );
    assert_eq!(
        check(serde_json::json!({ "symbol": "x", "workspace": "/etc" })),
        Verdict::Gate
    );
    assert_eq!(
        check(serde_json::json!({ "symbol": "x", "workspace": ".." })),
        Verdict::Gate
    );
    // A blank workspace is none: the working directory is the start.
    assert_eq!(
        check(serde_json::json!({ "symbol": "x", "workspace": "  " })),
        Verdict::Clear
    );
}

#[test]
fn a_path_within_an_overridden_workspace_follows_the_override() {
    let role = lsp_role();
    let check = |input| query(&role, REFERENCES, input);
    // Relative to `/refs`, not to the working directory.
    assert_eq!(
        check(serde_json::json!({ "symbol": "x", "workspace": "/refs", "path": "lib" })),
        Verdict::Clear
    );
    // `..` climbs out of the granted workspace.
    assert_eq!(
        check(serde_json::json!({ "symbol": "x", "workspace": "/refs", "path": "../etc" })),
        Verdict::Gate
    );
    // An absolute path stands alone, as the tool joins it.
    assert_eq!(
        check(serde_json::json!({ "symbol": "x", "workspace": "/refs", "path": "/etc" })),
        Verdict::Gate
    );
    // A granted path under an ungranted workspace still gates: the workspace is a start.
    assert_eq!(
        check(serde_json::json!({ "symbol": "x", "workspace": "/etc", "path": "/work/src" })),
        Verdict::Gate
    );
}

#[test]
fn a_denied_subtree_gates_a_start_inside_it() {
    let role = ConfigFixture::new()
        .with_tool(DEFINITION)
        .with_path(".", true, false)
        .with_path("secret", false, false)
        .build();
    assert_eq!(
        query(
            &role,
            DEFINITION,
            serde_json::json!({ "symbol": "x", "path": "secret/keys" })
        ),
        Verdict::Gate
    );
    assert_eq!(
        query(
            &role,
            DEFINITION,
            serde_json::json!({ "symbol": "x", "path": "src" })
        ),
        Verdict::Clear
    );
}

#[test]
fn a_context_listing_counts_as_read_but_the_name_grant_is_still_required() {
    let listed = role(
        "[tools]\n\"lsp.definition\" = { enabled = true, granted = true }\n[context]\n\"/ctx\" = true\n",
    );
    let check = |role: &Config| {
        query(
            role,
            DEFINITION,
            serde_json::json!({ "symbol": "x", "workspace": "/ctx" }),
        )
    };
    assert_eq!(check(&listed), Verdict::Clear);
    let unnamed = role("[context]\n\"/ctx\" = true\n");
    assert_eq!(check(&unnamed), Verdict::Gate);
}

#[test]
fn the_name_grant_is_required_and_malformed_starts_gate() {
    let unnamed = ConfigFixture::new().with_path(".", true, false).build();
    assert_eq!(
        query(&unnamed, DEFINITION, serde_json::json!({ "symbol": "x" })),
        Verdict::Gate
    );
    let role = lsp_role();
    for input in [
        serde_json::json!({ "symbol": "x", "path": 3 }),
        serde_json::json!({ "symbol": "x", "path": ["src"] }),
        serde_json::json!({ "symbol": "x", "workspace": true }),
    ] {
        assert_eq!(
            query(&role, DEFINITION, input.clone()),
            Verdict::Gate,
            "{input}"
        );
    }
}

/// An input that is not a JSON object names no arguments, which is not the same as naming
/// none: it is malformed, so it gates rather than reading as a query from the working
/// directory.
#[test]
fn a_non_object_input_gates() {
    let role = lsp_role();
    let dirs = Directories::at(Path::new(CWD));
    for input in [
        Value::Null,
        serde_json::json!([]),
        serde_json::json!(["x"]),
        serde_json::json!("x"),
        serde_json::json!(3),
    ] {
        assert_eq!(lsp_starts(&input, &dirs), None, "{input}");
        assert_eq!(
            query(&role, DEFINITION, input.clone()),
            Verdict::Gate,
            "{input}"
        );
    }
}

#[test]
fn results_are_not_filtered_so_within_is_not_a_start() {
    let role = lsp_role();
    assert_eq!(
        query(
            &role,
            REFERENCES,
            serde_json::json!({ "symbol": "x", "within": "/etc" })
        ),
        Verdict::Clear
    );
}

#[test]
fn missing_grants_names_the_ungranted_starts() {
    let dirs = Directories::at(Path::new(CWD));
    let role = ConfigFixture::new().with_path(".", true, false).build();
    let c = call(
        DEFINITION,
        serde_json::json!({ "symbol": "x", "workspace": "/etc", "path": "sub" }),
    );
    let missing = missing_grants_in(&role, &c, &dirs).expect("something is missing");
    assert_eq!(missing.tool.as_deref(), Some(DEFINITION));
    assert_eq!(missing.paths, ["/etc", "/etc/sub"]);
    assert!(!missing.needs_write);
    assert!(
        missing_grants_in(&lsp_role(), &call(DEFINITION, serde_json::json!({})), &dirs).is_none()
    );
}

/// `rename` writes every file it touches and is not judged by a start: its routing is the
/// name grant alone, as before.
#[test]
fn rename_clears_on_its_name_grant_whatever_it_names() {
    let granted = ConfigFixture::new().with_tool(RENAME).build();
    for input in [
        serde_json::json!({ "symbol": "x", "new_name": "y" }),
        serde_json::json!({ "symbol": "x", "new_name": "y", "path": "/etc", "workspace": "/etc" }),
    ] {
        assert_eq!(query(&granted, RENAME, input), Verdict::Clear);
    }
    let ungranted = ConfigFixture::new().with_path(".", true, true).build();
    assert_eq!(
        query(
            &ungranted,
            RENAME,
            serde_json::json!({ "symbol": "x", "new_name": "y" })
        ),
        Verdict::Gate
    );
}
