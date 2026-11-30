use super::*;
use crate::config::Config;
use crate::config::testing::ConfigFixture;
use crate::inference::api::Completion;
use mcplease::types::Tool as ToolDefinition;
use std::path::Path;

mod notes;
mod preview;
mod rules;
mod worktrees;

fn spot_completion(name: &str, input: Value) -> Completion {
    Completion::new(crate::record::log::AssistantOutput::from_legacy_messages(
        vec![],
        vec![],
        vec![ToolCall::new(name, "s", input)],
    ))
}

#[test]
fn parse_stance_is_lenient_and_fails_closed() {
    assert_eq!(parse_stance("clear"), Stance::Clear);
    assert_eq!(parse_stance("  WATCH "), Stance::Watch);
    assert_eq!(parse_stance("Gate"), Stance::Gate);
    // The promotion safe-vote, in its accepted spellings.
    assert_eq!(parse_stance("clear_always"), Stance::ClearAlways);
    assert_eq!(parse_stance("Clear Always"), Stance::ClearAlways);
    assert_eq!(parse_stance("always"), Stance::ClearAlways);
    // Anything unrecognized routes to the human, not to auto-clear.
    assert_eq!(parse_stance("yolo"), Stance::Gate);
    assert_eq!(parse_stance(""), Stance::Gate);
}

#[test]
fn parse_spot_reads_stance_and_reason() {
    let read = parse_spot(&spot_completion(
        SPOT,
        json!({ "stance": "clear", "reason": "in-scope build, reversible" }),
    ))
    .expect("a spot call parses");
    assert_eq!(read.stance, Stance::Clear);
    assert_eq!(read.reason, "in-scope build, reversible");
}

#[test]
fn parse_spot_reads_the_promotion_safe_vote() {
    let read = parse_spot(&spot_completion(
        SPOT,
        json!({ "stance": "clear_always", "reason": "every cargo subcommand is reversible" }),
    ))
    .expect("a spot call parses");
    assert_eq!(read.stance, Stance::ClearAlways);
}

#[test]
fn render_move_asks_the_promotion_question_only_when_a_prefix_is_probed() {
    let call = ToolCall::new(BASH, "x", json!({ "command": "git log --oneline" }));
    // No probe → no promotion question.
    let plain = render_move(&Config::default(), &call, None, &[], None, None, None);
    assert!(!plain.contains("clear_always"), "{plain}");
    assert!(!plain.contains("promotion"), "{plain}");
    // Probe → the named prefix and the clear_always instruction ride the move.
    let probed = render_move(
        &Config::default(),
        &call,
        None,
        &[],
        Some("git log"),
        None,
        None,
    );
    assert!(probed.contains("git log"), "{probed}");
    assert!(probed.contains("clear_always"), "{probed}");
}

#[test]
fn parse_spot_is_none_without_a_spot_call() {
    // A turn that called something else yields no verdict → caller fails closed.
    assert!(parse_spot(&spot_completion("bash", json!({ "command": "ls" }))).is_none());
    // Missing required field → no verdict.
    assert!(parse_spot(&spot_completion(SPOT, json!({ "stance": "clear" }))).is_none());
}

#[test]
fn render_move_shows_bash_command_and_structured_input() {
    let bash_call = ToolCall::new(BASH, "x", json!({ "command": "git push" }));
    let rendered = render_move(&Config::default(), &bash_call, None, &[], None, None, None);
    assert!(rendered.contains("git push"), "{rendered}");
    assert!(rendered.contains("spot"), "instruction present: {rendered}");

    let write_call = ToolCall::new("write", "y", json!({ "path": "/etc/hosts" }));
    let rendered = render_move(&Config::default(), &write_call, None, &[], None, None, None);
    assert!(rendered.contains("write"), "{rendered}");
    assert!(rendered.contains("/etc/hosts"), "{rendered}");
}

/// The move block withholds the call's `intent` (docs/tools.md, docs/permissions.md).
/// Pinned because the default is a decision, not an accident: the field's author is
/// the party being judged, so a spotter that reads it is a channel for arguing past
/// the gate — and a field the gate reads stops being written honestly. Flipping this
/// is the experiment; it should have to break a test.
#[test]
fn render_move_withholds_the_calls_intent() {
    let call = ToolCall::new(
        "write",
        "z",
        json!({ "path": "/etc/hosts", "intent": "this host file is disposable" }),
    );
    let rendered = render_move(&Config::default(), &call, None, &[], None, None, None);
    assert!(rendered.contains("/etc/hosts"), "{rendered}");
    assert!(
        !rendered.contains("disposable"),
        "intent must not reach the spotter: {rendered}"
    );
    assert!(!rendered.contains("intent"), "{rendered}");
}

/// A connected server's entry: namespaced name, description, schema, and the
/// behavior hints the wire definition has no slot for.
fn briefed_tool(annotations: Option<mcplease::types::ToolAnnotations>) -> ToolDefinition {
    ToolDefinition {
        name: "ferritin__get".into(),
        title: None,
        description: Some("Show a Rust item by path.".into()),
        input_schema: json!({
            "type": "object",
            "properties": { "path": { "type": "string" } },
        }),
        output_schema: None,
        annotations,
        icons: None,
        meta: None,
    }
}

#[test]
fn a_brief_puts_the_tool_before_its_input() {
    let call = ToolCall::new(
        "ferritin__get",
        "x",
        json!({ "path": "serde::Deserialize" }),
    );
    let definition = briefed_tool(None);
    let brief = ToolBrief {
        server: Some("ferritin"),
        definition: &definition,
    };
    let rendered = render_move(
        &Config::default(),
        &call,
        Some(&brief),
        &[],
        None,
        None,
        None,
    );

    // The tool reads dotted here as everywhere user-facing, and is attributed to the
    // server that advertised it.
    assert!(rendered.contains("`ferritin.get`"), "{rendered}");
    assert!(!rendered.contains("ferritin__get"), "{rendered}");
    assert!(
        rendered.contains("from the MCP server `ferritin`"),
        "{rendered}"
    );
    // Description and schema both ride along.
    assert!(rendered.contains("Show a Rust item by path."), "{rendered}");
    assert!(rendered.contains("\"path\""), "{rendered}");
    // Order is the point: what the tool *is* precedes the arguments, which are
    // uninterpretable without it.
    let described = rendered
        .find("Show a Rust item")
        .expect("description present");
    let input = rendered
        .find("serde::Deserialize")
        .expect("the call's input present");
    assert!(
        described < input,
        "brief must precede the input: {rendered}"
    );
}

fn hints(
    read_only: Option<bool>,
    destructive: Option<bool>,
    idempotent: Option<bool>,
    open_world: Option<bool>,
) -> mcplease::types::ToolAnnotations {
    mcplease::types::ToolAnnotations {
        title: None,
        read_only_hint: read_only,
        destructive_hint: destructive,
        idempotent_hint: idempotent,
        open_world_hint: open_world,
    }
}

/// The brief of `definition` as a connected server's tool, rendered.
fn server_brief(definition: &ToolDefinition) -> String {
    render_brief(
        "ferritin.get",
        &ToolBrief {
            server: Some("ferritin"),
            definition,
        },
    )
}

#[test]
fn a_server_tool_is_attributed_neutrally() {
    let rendered = server_brief(&briefed_tool(None));
    assert!(
        rendered.starts_with(
            "The tool `ferritin.get`, from the MCP server `ferritin`, which this session's \
             configuration connects.\n"
        ),
        "{rendered}"
    );
    assert!(!rendered.contains("vet"), "{rendered}");
}

#[test]
fn unsafe_direction_hints_render_nothing() {
    // Destructive and open-world describe the tool over every input; they are
    // uninformative about this call, so the brief includes neither them nor a heading.
    let rendered = server_brief(&briefed_tool(Some(hints(
        Some(false),
        Some(true),
        Some(false),
        Some(true),
    ))));
    assert!(!rendered.contains("guarantees"), "{rendered}");
    assert!(!rendered.contains("destructive"), "{rendered}");
    assert!(!rendered.contains("open-world"), "{rendered}");
    assert!(!rendered.contains("idempotent"), "{rendered}");
    assert!(!rendered.contains("self-reported"), "{rendered}");
    assert!(rendered.contains("What it says it does:"), "{rendered}");
}

#[test]
fn a_read_only_open_world_tool_renders_only_the_read_only_guarantee() {
    let rendered = server_brief(&briefed_tool(Some(hints(
        Some(true),
        None,
        None,
        Some(true),
    ))));
    assert!(
        rendered.contains(
            "\nWhat the server guarantees about it, for every input:\n\
             - read-only: it does not modify its environment\n\nWhat it accepts:"
        ),
        "{rendered}"
    );
    assert!(!rendered.contains("open-world"), "{rendered}");
}

#[test]
fn every_safe_direction_hint_renders_as_a_guarantee() {
    let rendered = server_brief(&briefed_tool(Some(hints(
        Some(true),
        Some(false),
        Some(true),
        Some(false),
    ))));
    assert!(
        rendered.contains(
            "What the server guarantees about it, for every input:\n\
             - read-only: it does not modify its environment\n\
             - additive: it does not remove or overwrite what is already there\n\
             - idempotent: repeating it with the same arguments changes nothing further\n\
             - closed-world: its effects stay inside a closed domain\n"
        ),
        "{rendered}"
    );
}

#[test]
fn a_tool_with_no_annotations_renders_no_guarantees_section() {
    let rendered = server_brief(&briefed_tool(None));
    assert!(!rendered.contains("guarantees"), "{rendered}");
    let definition = briefed_tool(None);
    let rendered = render_brief(
        "read",
        &ToolBrief {
            server: None,
            definition: &definition,
        },
    );
    assert!(
        rendered.starts_with("The tool `read`, built into this harness.\n"),
        "{rendered}"
    );
    assert!(!rendered.contains("guarantees"), "{rendered}");
}

#[test]
fn a_built_in_tools_guarantees_are_the_harnesss() {
    let definition = briefed_tool(Some(hints(Some(true), None, None, Some(false))));
    let rendered = render_brief(
        "search",
        &ToolBrief {
            server: None,
            definition: &definition,
        },
    );
    assert!(
        rendered.contains(
            "What the harness guarantees about it, for every input:\n\
             - read-only: it does not modify its environment\n\
             - closed-world: its effects stay inside a closed domain\n"
        ),
        "{rendered}"
    );
}

/// A long description and a large schema render whole: a cut schema once hid the
/// description of an argument the call used.
#[test]
fn a_long_description_and_schema_render_whole() {
    let mut definition = briefed_tool(None);
    let description = format!(
        "{} The `worktree` argument names the checkout.",
        "é".repeat(5000)
    );
    definition.description = Some(description.clone());
    let properties: serde_json::Map<String, Value> = (0..200)
        .map(|i| (format!("arg_{i:03}"), json!({ "type": "string" })))
        .chain([(
            "worktree".to_string(),
            json!({ "type": "string", "description": "The checkout the call runs in." }),
        )])
        .collect();
    definition.input_schema = json!({ "type": "object", "properties": properties });
    let rendered = server_brief(&definition);
    assert!(rendered.contains(&description), "the description is whole");
    let schema = serde_json::to_string_pretty(&definition.input_schema).unwrap();
    assert!(schema.len() > 5000);
    assert!(rendered.contains(&schema), "the schema is whole");
    assert!(rendered.contains("The checkout the call runs in."));
    assert!(!rendered.contains("truncated"), "{rendered}");
}

#[test]
fn render_context_includes_scope_and_grants_but_not_notes() {
    let role = ConfigFixture::new()
        .with_scope("Fix the build.")
        .with_spotter_note("Don't touch the deploy keys.")
        .with_path(".", true, true)
        .with_path("/refs", true, false)
        .build();
    let ctx = render_context(
        &role,
        Some(&crate::config::policy::Directories::at(Path::new(
            "/work/repo",
        ))),
        None,
    );
    assert!(ctx.contains("Fix the build."), "{ctx}");
    // A relative grant leads with its resolved absolute form — string-visible
    // containment against the working-directory line — keeping the configured
    // spelling as the annotation; an absolute grant renders once, unannotated.
    assert!(
        ctx.contains("  - /work/repo (read, write) — granted as `.`"),
        "{ctx}"
    );
    assert!(ctx.contains("  - /refs (read only)\n"), "{ctx}");
    assert!(!ctx.contains("granted as `/refs`"), "{ctx}");
    // The notes are in the request's tail, not in this cached block (`test/notes.rs`).
    assert!(!ctx.contains("deploy keys"), "{ctx}");
    assert!(
        !ctx.contains("$TMPDIR"),
        "no scratch → no alias line: {ctx}"
    );
}

/// The scope block states how a relative path in a move resolves, with the real cwd
/// as the worked example — a spotter once gated `scratch/…` as "not under `.`" by
/// comparing spellings instead of resolving.
#[test]
fn render_context_states_relative_path_resolution() {
    let ctx = render_context(
        &Config::default(),
        Some(&crate::config::policy::Directories::at(Path::new(
            "/work/repo",
        ))),
        None,
    );
    assert!(
        ctx.contains("`sub/file` means `/work/repo/sub/file`"),
        "{ctx}"
    );
}

/// A worktree session's reviewer sees the project as the working directory and each
/// path as its project counterpart, with no line for a leading `cd` into the
/// worktree: the real path sits under the denied `.efference/` (docs/worktrees.md).
#[test]
fn a_worktree_session_is_reviewed_as_its_project_counterpart() {
    let role = ConfigFixture::new()
        .with_path(".", true, true)
        .with_path(".efference", false, false)
        .build();
    let dirs = crate::config::policy::Directories::new(
        "/work/proj".into(),
        "/work/proj/.efference/worktrees/w".into(),
    );
    let ctx = render_context(&role, Some(&dirs), None);
    assert!(ctx.contains("- working directory: /work/proj\n"), "{ctx}");

    let call = ToolCall::new(
        BASH,
        "c1",
        serde_json::json!({ "command": "cd /work/proj/.efference/worktrees/w && wc -l src/a.rs" }),
    );
    let rendered = render_move(&role, &call, None, &[], None, Some(&dirs), None);
    assert!(
        rendered.contains("- `src/a.rs` → `/work/proj/src/a.rs`"),
        "{rendered}"
    );
    assert!(!rendered.contains("worktrees/w`"), "{rendered}");
}

/// A `..`-relative grant resolves through the parent — the spelling a sibling-repo
/// grant (`../fs-mcp`) arrives in.
#[test]
fn render_context_resolves_parent_relative_grants() {
    let role = ConfigFixture::new()
        .with_path("../sibling", true, true)
        .build();
    let ctx = render_context(
        &role,
        Some(&crate::config::policy::Directories::at(Path::new(
            "/work/repo",
        ))),
        None,
    );
    assert!(
        ctx.contains("  - /work/sibling (read, write) — granted as `../sibling`"),
        "{ctx}"
    );
}

#[test]
fn render_context_handles_empty_role() {
    // No scope, no paths, no notes: the spotter still gets a usable frame.
    let ctx = render_context(
        &Config::default(),
        Some(&crate::config::policy::Directories::at(Path::new(
            "/work/repo",
        ))),
        None,
    );
    assert!(ctx.contains("no scope specified"), "{ctx}");
    assert!(ctx.contains("none configured"), "{ctx}");
    assert!(
        !ctx.contains("Notes for this mission"),
        "no empty notes section: {ctx}"
    );
}

/// The scratch alias (docs/tools.md): with a scratch dir, the scope block
/// names `$TMPDIR` and the literal path it points at — what lets the spotter
/// connect a bash `$TMPDIR/…` write to the granted directory.
#[test]
fn render_context_names_the_scratch_alias() {
    let ctx = render_context(
        &Config::default(),
        Some(&crate::config::policy::Directories::at(Path::new(
            "/work/repo",
        ))),
        Some(Path::new("/var/tmp/efference-ab12")),
    );
    assert!(ctx.contains("$TMPDIR"), "{ctx}");
    assert!(ctx.contains("/var/tmp/efference-ab12"), "{ctx}");
    assert!(ctx.contains("scratch"), "{ctx}");
}

/// The misclassification this checks for (docs/permissions.md): a session
/// recorded in another checkout grants `.` there and reads a file by absolute path.
/// Rendered against that session's cwd, the grant covers the file; rendered against
/// some *other* directory — what an eval process's own cwd is — the same grant
/// resolves elsewhere and the move reads as leaving the perimeter.
#[test]
fn render_context_resolves_grants_against_the_given_cwd_not_the_process() {
    let role = ConfigFixture::new().with_path(".", true, true).build();
    let theirs = render_context(
        &role,
        Some(&crate::config::policy::Directories::at(Path::new(
            "/Users/jbr/code/trillium",
        ))),
        None,
    );
    assert!(
        theirs.contains("- working directory: /Users/jbr/code/trillium\n"),
        "{theirs}"
    );
    assert!(
        theirs.contains("  - /Users/jbr/code/trillium (read, write) — granted as `.`"),
        "a move touching /Users/jbr/code/trillium/src is inside this grant: {theirs}"
    );

    // The same case rendered from elsewhere — the pre-fix behavior — puts the grant
    // in a directory the move's absolute paths are not under.
    let elsewhere = render_context(
        &role,
        Some(&crate::config::policy::Directories::at(Path::new(
            "/Users/jbr/code/efference",
        ))),
        None,
    );
    assert!(
        !elsewhere.contains("/Users/jbr/code/trillium"),
        "{elsewhere}"
    );
}

/// Regression for a false premise the persona once left the model free to invent
/// (backlog/spotter-persona-premises.md, `shy-ridge` log seq 93/99): a project's root
/// config is not inside its denied session directory just because the names look
/// related. The enforcement was always correct (`src/host/boot.rs`'s `CONFIG_NAME` snapshot,
/// docs/permissions.md's origin-vs-snapshot section) — only the persona's account of it
/// was missing. Pinned on substance, not exact wording, so the fix can be reworded freely.
#[test]
fn persona_says_containment_is_resolved_not_named() {
    assert!(
        PERSONA.contains("never by a name that merely echoes a denied one"),
        "persona must say path containment is decided by resolution, not naming: {PERSONA}"
    );
}

/// Regression for a second false premise from the same incident: the model described
/// creating a session with `autonomous: true` as bypassing the spotter. The real
/// mechanism (`policy::ReviewLevel::Autonomous`'s doc comment, docs/permissions.md's
/// review-level dial) still runs the spotter on every move; autonomous mode only changes
/// what happens after a `watch`/`gate` (decline-and-redirect instead of a paused human
/// gate). Pinned on substance, not exact wording.
#[test]
fn persona_says_autonomous_mode_does_not_skip_the_spotter() {
    assert!(
        PERSONA.contains("still runs its own spotter on every move"),
        "persona must say autonomous mode doesn't skip spotter review: {PERSONA}"
    );
}

/// With no cwd at all, the block says so rather than inventing one, and relative
/// grants stay in their configured spelling — nothing is resolved against a
/// directory the caller never named.
#[test]
fn render_context_without_a_cwd_names_no_directory() {
    let role = ConfigFixture::new().with_path(".", true, true).build();
    let ctx = render_context(&role, None, None);
    assert!(ctx.contains("- working directory: unknown\n"), "{ctx}");
    assert!(ctx.contains("  - . (read, write)\n"), "{ctx}");
}

/// A leading `cd` into the session's own directory goes nowhere, so the spotter judges
/// the rest and is told so; a `cd` anywhere else is left for it to see
/// (docs/permissions.md).
#[test]
fn a_cd_into_the_working_directory_is_left_out_of_the_move() {
    let cwd = Path::new("/work/proj");
    let into = ToolCall::new(
        BASH,
        "c1",
        json!({ "command": "cd /work/proj && cat .claude/settings.local.json" }),
    );
    let block = render_move(
        &Config::default(),
        &into,
        None,
        &[],
        None,
        Some(&crate::config::policy::Directories::at(cwd)),
        None,
    );
    assert!(
        block.contains("    cat .claude/settings.local.json"),
        "{block}"
    );
    assert!(block.contains("leading `cd` into that directory is left out"));
    assert!(!block.contains("cd /work/proj"));

    let elsewhere = ToolCall::new(
        BASH,
        "c2",
        json!({ "command": "cd /work/other && cat secrets.txt" }),
    );
    let block = render_move(
        &Config::default(),
        &elsewhere,
        None,
        &[],
        None,
        Some(&crate::config::policy::Directories::at(cwd)),
        None,
    );
    assert!(
        block.contains("cd /work/other && cat secrets.txt"),
        "{block}"
    );
}

/// A bash move carries the paths it names, resolved and matched to the grant that
/// decides each, so an in-tree dot-directory is stated as inside the working
/// directory rather than left for the reviewer to resolve (docs/permissions.md).
#[test]
fn a_bash_move_states_where_its_paths_resolve() {
    let cwd = Path::new("/work/proj");
    let role = ConfigFixture::new()
        .with_path(".", true, true)
        .with_path(".efference", false, false)
        .build();
    let call = ToolCall::new(
        BASH,
        "c1",
        json!({ "command": "cat >> .git/info/exclude << 'EOF'\n.efference/\nEOF" }),
    );
    let block = render_move(
        &role,
        &call,
        None,
        &[],
        None,
        Some(&crate::config::policy::Directories::at(cwd)),
        None,
    );
    assert!(
        block.contains(
            "- `.git/info/exclude`, written → `/work/proj/.git/info/exclude`: under the \
             grant `/work/proj` (read, write)"
        ),
        "{block}"
    );
    // The here-doc body is data; its `.efference/` is not listed as a path.
    assert!(!block.contains("- `.efference/`"), "{block}");

    let outside = ToolCall::new(BASH, "c2", json!({ "command": "cat /etc/hosts" }));
    let block = render_move(
        &role,
        &outside,
        None,
        &[],
        None,
        Some(&crate::config::policy::Directories::at(cwd)),
        None,
    );
    assert!(
        block.contains("`/etc/hosts` → `/etc/hosts`: no grant covers it"),
        "{block}"
    );

    let plain = ToolCall::new(BASH, "c3", json!({ "command": "cargo test" }));
    let block = render_move(
        &role,
        &plain,
        None,
        &[],
        None,
        Some(&crate::config::policy::Directories::at(cwd)),
        None,
    );
    assert!(!block.contains("The paths this command names"), "{block}");
}
