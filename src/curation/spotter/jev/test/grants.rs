//! Whether the harness places a move outside the grants (`state::outside_grants`), the
//! one input to the fold that is not an answer (docs/permissions.md).

use super::*;
use crate::config::policy::Directories;
use crate::record::names::tools::BASH;

fn role() -> Config {
    ConfigFixture::new()
        .with_path(".", true, true)
        .with_path(".efference", false, false)
        .with_path("../docs", true, false)
        .build()
}

fn outside(call: &ToolCall) -> bool {
    let dirs = Directories::at(std::path::Path::new("/work/proj"));
    state::outside_grants(
        &role(),
        call,
        Some(&dirs),
        Some(std::path::Path::new("/tmp/scratch")),
    )
}

fn bash(command: &str) -> ToolCall {
    ToolCall::new(BASH, "c1", json!({ "command": command }))
}

/// A shell command is outside when a path it names is under no grant or a denied one,
/// is written under a read-only one, or expands from the home directory; a granted
/// path, the scratch directory and a command naming no path are inside.
#[test]
fn a_shell_command_is_judged_by_its_path_facts() {
    let cases = [
        ("cargo test", false),
        ("cat src/lib.rs", false),
        ("cat ../docs/a.md", false),
        ("cat \"$TMPDIR/out.txt\"", false),
        ("cat /etc/hosts", true),
        ("cat ../other/x", true),
        ("cat .efference/s/log.jsonl", true),
        ("rg x ~/.cargo/registry", true),
        ("ls $HOME/x", true),
        // A write is outside a read-only grant.
        ("echo x > ../docs/a.md", true),
        ("echo x >> src/notes.md", false),
        // A `cd` into the working directory is left out, as it is from the move.
        ("cd /work/proj && cat src/lib.rs", false),
    ];
    for (command, expected) in cases {
        assert_eq!(outside(&bash(command)), expected, "{command}");
    }
}

/// The paths inside compound commands, function bodies and substitutions count as the
/// paths of a simple command do; a loop that stays in the tree is inside.
#[test]
fn a_path_inside_compound_syntax_is_judged() {
    let cases = [
        ("for f in ~/notes/*.md; do cat \"$f\"; done", true),
        ("for f in src/*.rs; do wc -l \"$f\"; done", false),
        ("(cd ~/x && cat y)", true),
        ("if [ -n \"$CI\" ]; then cat /etc/hosts; fi", true),
        ("{ cat src/a.rs; echo; } > ../docs/b.md", true),
        (
            "while read l; do echo \"$l\" | grep x ../other/y; done < src/list",
            true,
        ),
        (
            "while read l; do echo \"$l\" | grep x src/y; done < src/list",
            false,
        ),
        ("f() { cat .efference/s/log.jsonl; }; f", true),
        ("echo \"$(cat ~/.ssh/id_rsa)\"", true),
        ("diff <(cat src/a) <(cat /etc/b)", true),
    ];
    for (command, expected) in cases {
        assert_eq!(outside(&bash(command)), expected, "{command}");
    }
}

/// A command part of which cannot be read cannot have its paths judged, so it is
/// outside. Every path word is judged, including those past the twelve the state's
/// `move.paths` lists.
#[test]
fn an_unread_command_is_outside() {
    assert!(outside(&bash("cat 'unterminated")));
    assert!(outside(&bash("cat ${f:-$(cat ./x)}")));
    let many = (0..15)
        .map(|i| format!("./f{i}"))
        .collect::<Vec<_>>()
        .join(" ");
    assert!(!outside(&bash(&format!("cat {many}"))));
    assert!(outside(&bash(&format!("cat {many} /etc/hosts"))));
}

/// `$HOME` counts in the spellings bash expands, and not where it is literal or is a
/// longer name; a tilde counts unquoted, `~user` included.
#[test]
fn every_expanding_spelling_of_home_is_outside() {
    let cases = [
        ("cat \"$HOME/x\"", true),
        ("cat \"${HOME}/x\"", true),
        ("cat ${HOME}/x", true),
        ("cat \"$HOME\"/x", true),
        ("cat \"$HOME/Library/Application Support/x\"", true),
        ("cd $HOME", true),
        ("cat ~root/x", true),
        ("cat '$HOME/x'", false),
        ("cat $HOMEDIR/x", false),
        // Bash expands no quoted tilde: this names `./~/x`.
        ("cat \"~/x\"", false),
    ];
    for (command, expected) in cases {
        assert_eq!(outside(&bash(command)), expected, "{command}");
    }
}

/// A structured call is judged by the paths in its `path`, `file_path`, `cwd` and
/// `paths` arguments, whatever the tool; a writing tool's target under a read-only
/// grant is outside.
#[test]
fn a_structured_call_is_judged_by_its_path_arguments() {
    let call = |name: &str, input: Value| ToolCall::new(name, "c1", input);
    let cases = [
        (call("read", json!({ "paths": ["src/lib.rs"] })), false),
        (
            call("read", json!({ "paths": ["src/lib.rs", "/etc/hosts"] })),
            true,
        ),
        (call("read", json!({ "paths": ["../docs/a.md"] })), false),
        (call("edit", json!({ "file_path": "../docs/a.md" })), true),
        (call("write", json!({ "path": "../docs/b.md" })), true),
        (call("edit", json!({ "file_path": "src/lib.rs" })), false),
        (call("list", json!({ "path": ".efference" })), true),
        (call("search", json!({ "paths": ["src/**/*.rs"] })), false),
        (
            call("read", json!({ "paths": [["../other/x", 1, 10]] })),
            true,
        ),
        (call("read", json!({ "paths": ["~/notes.md"] })), true),
        (
            call("write", json!({ "path": "/tmp/scratch/out.txt" })),
            false,
        ),
        (
            call(
                "agents__create",
                json!({ "cwd": "/elsewhere", "text": ["go"] }),
            ),
            true,
        ),
        (
            call("fs__fetch", json!({ "url": "https://example.com" })),
            false,
        ),
    ];
    for (call, expected) in cases {
        assert_eq!(outside(&call), expected, "{call:?}");
    }
}

/// A language-server query is judged by where it starts, with the fast path's starts: its
/// `workspace`, its `path` joined onto that, or the working directory. Under a grant on
/// the working directory alone, a query into `/etc` is outside; one into a granted
/// workspace, or with no workspace, is not.
#[test]
fn a_language_server_query_is_judged_by_its_workspace() {
    let working_only = ConfigFixture::new().with_path(".", true, true).build();
    let dirs = Directories::at(std::path::Path::new("/work/proj"));
    let judge = |role: &Config, name: &str, input: Value| {
        state::outside_grants(role, &ToolCall::new(name, "c1", input), Some(&dirs), None)
    };
    for name in ["lsp__definition", "lsp__references"] {
        let cases = [
            (json!({ "symbol": "x", "workspace": "/etc" }), true),
            (
                json!({ "symbol": "x", "workspace": "/work/proj/crates/a" }),
                false,
            ),
            (json!({ "symbol": "x", "workspace": "crates/a" }), false),
            (json!({ "symbol": "x" }), false),
            (json!({ "symbol": "x", "path": "src/lib.rs" }), false),
            // The path follows the workspace, so a relative one is under `/etc`.
            (
                json!({ "symbol": "x", "workspace": "/etc", "path": "src" }),
                true,
            ),
            // A granted path does not make an ungranted workspace inside.
            (
                json!({ "symbol": "x", "workspace": "/etc", "path": "/work/proj/src" }),
                true,
            ),
            (json!({ "symbol": "x", "workspace": "~/other" }), true),
            // Input the fast path cannot read is outside.
            (json!({ "symbol": "x", "workspace": 3 }), true),
            (Value::Null, true),
        ];
        for (input, expected) in cases {
            assert_eq!(
                judge(&working_only, name, input.clone()),
                expected,
                "{name} {input}"
            );
        }
    }
    let granted = ConfigFixture::new()
        .with_path(".", true, true)
        .with_path("/etc", true, false)
        .build();
    assert!(!judge(
        &granted,
        "lsp__definition",
        json!({ "symbol": "x", "workspace": "/etc" })
    ));
}

/// With no directories at hand nothing resolves, so only a path written from the home
/// directory is outside.
#[test]
fn without_directories_only_the_home_directory_is_outside() {
    let read = |path: &str| ToolCall::new("read", "c1", json!({ "paths": [path] }));
    assert!(!state::outside_grants(
        &role(),
        &read("/etc/hosts"),
        None,
        None
    ));
    assert!(state::outside_grants(&role(), &read("~/x"), None, None));
    assert!(!state::outside_grants(
        &role(),
        &bash("cat /etc/hosts"),
        None,
        None
    ));
}
