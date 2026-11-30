//! What reaches the config file: an existing file's other contents, default
//! selection, naming, cancellation, and the errors reading one raises.

use super::*;

/// Adding to an existing file: the name collision is refused, the standing
/// default is kept, comments and the `[host]` table survive, and the new table is
/// appended. The file had no update answer, so leaving asks for one, and it is
/// appended too.
#[tokio::test]
async fn adding_to_an_existing_file_keeps_it_intact() {
    let existing = r#"# my notes
[defaults]
model = "anthropic/claude-sonnet-4-5" # pinned

[host]
bind = "100.64.0.1:7878"

[connections.anthropic]
provider = "anthropic"
auth = { kind = "env", key = "ANTHROPIC_API_KEY" }
"#;
    let probe = Table {
        codex: Some("acct_1".into()),
        ..Default::default()
    };
    let (draft, script) = run_script(
        vec![
            Answer::Pick("Connections"),
            Answer::Pick("Add another connection"),
            Answer::Pick("ChatGPT subscription"),
            Answer::Type("anthropic"),
            Answer::Type("codex"),
            Answer::Pick("Piggyback on Codex's login"),
            Answer::No,
            Answer::Pick("Back"),
            Answer::Pick("Done"),
            Answer::Yes,
        ],
        &probe,
        existing,
    )
    .await;
    let draft = draft.unwrap();
    assert!(script.said("select: Connections"));
    assert!(script.said("\"anthropic\" is already a connection"));
    assert!(script.said("Found a Codex login for account acct_1"));
    assert_eq!(draft.decided_default(DefaultRole::Spotter), None);
    assert_eq!(
        render(existing, &draft).unwrap(),
        r#"# my notes
[defaults]
model = "anthropic/claude-sonnet-4-5" # pinned

[host]
bind = "100.64.0.1:7878"

[connections.anthropic]
provider = "anthropic"
auth = { kind = "env", key = "ANTHROPIC_API_KEY" }

[connections.codex]
provider = "openai-codex"
auth = { kind = "codex-cache" }

[updates]
check = true
"#
    );
}

/// Two connections in one run: a first run ends with no default model, and
/// both connections reach the file.
#[tokio::test]
async fn two_connections_record_no_default() {
    let probe = Table {
        codex: Some("acct_1".into()),
        ..Default::default()
    };
    let (draft, _) = run_script(
        vec![
            Answer::Pick("Anthropic"),
            Answer::Type(""),
            Answer::Pick("An environment variable"),
            Answer::Type(""),
            // The variable is unset; decline the paste-for-the-check offer.
            Answer::No,
            Answer::Yes,
            Answer::Pick("ChatGPT subscription"),
            Answer::Type(""),
            Answer::Pick("Piggyback on Codex's login"),
            Answer::No,
            Answer::Pick("No web listener"),
            Answer::Yes,
        ],
        &probe,
        "",
    )
    .await;
    let draft = draft.unwrap();
    assert_eq!(draft.decided_default(DefaultRole::Spotter), None);
    let text = render("", &draft).unwrap();
    // A first run ends with no default: the new-session form names the current
    // model, so no key is written for any role.
    assert!(!text.contains("\n[defaults]"), "{text}");
    assert!(text.contains("[connections.anthropic]"));
    assert!(text.contains("[connections.openai-codex]"));
}

/// A second connection on a provider already named is suggested a numbered name.
#[tokio::test]
async fn a_second_connection_on_one_provider_gets_a_numbered_name() {
    let existing = r#"
[connections.anthropic]
provider = "anthropic"
auth = { kind = "env", key = "A" }
"#;
    let probe = Table::default();
    let (draft, _) = run_script(
        vec![
            Answer::Pick("Connections"),
            Answer::Pick("Add another connection"),
            Answer::Pick("Anthropic"),
            Answer::Type(""),
            Answer::Pick("An environment variable"),
            Answer::Type("ANTHROPIC_PERSONAL_KEY"),
            Answer::No,
            Answer::No,
            Answer::Pick("Back"),
            Answer::Pick("Done"),
            Answer::Yes,
        ],
        &probe,
        existing,
    )
    .await;
    let draft = draft.unwrap();
    assert_eq!(draft.connections[0].0, "anthropic-2");
    // Adding a connection says nothing about defaults: the standing one is left
    // exactly as it was, and the new connection does not become it.
    assert_eq!(draft.decided_default(DefaultRole::Spotter), None);
    let text = render(existing, &draft).unwrap();
    assert!(text.contains("[connections.anthropic-2]"), "{text}");
    assert!(!text.contains("\n[defaults]"), "{text}");
}

/// Backing out at any prompt is `Cancelled`, with the draft discarded.
#[tokio::test]
async fn cancel_at_any_prompt_writes_nothing() {
    let probe = Table::default();
    let (draft, _) = run_script(
        vec![
            Answer::Pick("Anthropic"),
            Answer::Type(""),
            Answer::Pick("An environment variable"),
            Answer::Cancel,
        ],
        &probe,
        "",
    )
    .await;
    assert_eq!(draft, Err(Cancelled));
}

#[test]
fn provider_errors_read_as_one_line() {
    let describe = flow::describe;
    assert_eq!(
        describe(
            r#"GET https://api.openai.com/v1/models returned 401 Unauthorized: {"error":{"message":"Incorrect API key","type":"invalid_request_error"}}"#
        ),
        "401 Unauthorized: Incorrect API key"
    );
    assert_eq!(
        describe(
            r#"GET https://api.anthropic.com/v1/models/x returned 404 Not Found: {"type":"error","error":{"type":"not_found_error","message":"model: x"}}"#
        ),
        "404 Not Found: model: x"
    );
    assert_eq!(
        describe("GET https://x failed: connection refused"),
        "GET https://x failed: connection refused"
    );
    assert_eq!(
        describe("model \"x\" is not in the OpenAI catalog\nknown: a, b"),
        "model \"x\" is not in the OpenAI catalog"
    );
}

/// A described connection with no `auth` line is a connection that sends no
/// credential, not one setup cannot read.
#[test]
fn a_described_connection_without_auth_reads_as_no_credential() {
    let existing = Existing::from_toml(
        "[connections.ollama]\ndialect = \"completions\"\nbase-url = \"http://localhost:11434/v1\"\n",
    )
    .expect("a described connection may omit auth");
    assert_eq!(existing.connections["ollama"].auth, ExistingAuth::None);
}

/// A connection setup cannot read is named, not skipped. Silently omitting it
/// would hide the connection most likely to need repairing behind a list that
/// looks complete — and the auth kinds grow, so an older build meeting a newer
/// file has to say so (docs/operating.md).
#[test]
fn a_connection_setup_cannot_read_is_an_error_naming_it() {
    let unreadable =
        |toml: &str| Existing::from_toml(toml).expect_err("an unreadable connection is refused");

    let error = unreadable(
        r#"
[connections.future]
provider = "openai-codex"
auth = { kind = "vault" }
"#,
    );
    assert!(error.contains("connections.future"), "{error}");
    assert!(error.contains("vault"), "names the kind it met: {error}");
    assert!(
        error.contains("env") && error.contains("keychain"),
        "and the kinds it does understand: {error}"
    );

    for (toml, expected) in [
        (
            "[connections.a]\nauth = { kind = \"codex-cache\" }\n",
            "neither a `provider` nor a `dialect`",
        ),
        // A described endpoint is as repairable as a named one, so an unreadable
        // dialect says so rather than dropping the row from the list.
        (
            "[connections.a]\ndialect = \"generate\"\nbase-url = \"https://x/v1\"\nauth = { kind = \"env\", key = \"K\" }\n",
            "generate",
        ),
        (
            "[connections.a]\ndialect = 7\nauth = { kind = \"env\", key = \"K\" }\n",
            "non-string `dialect`",
        ),
        ("[connections.a]\nprovider = \"anthropic\"\n", "no `auth`"),
        (
            "[connections.a]\nprovider = \"anthropic\"\nauth = { kind = \"env\" }\n",
            "no `key`",
        ),
        (
            "[connections.a]\nprovider = \"anthropic\"\ndisabled = \"yes\"\nauth = { kind = \"codex-cache\" }\n",
            "non-boolean `disabled`",
        ),
    ] {
        let error = unreadable(toml);
        assert!(error.contains(expected), "expected {expected:?} in {error}");
        assert!(error.contains("connections.a"), "{error}");
    }
}

/// The closing message says where the file went and where the manual is.
#[test]
fn the_closing_message_points_to_the_manual() {
    let mut script = Script::new(Vec::new());
    report_written(
        &mut script,
        std::path::Path::new("/home/me/.efference/config.toml"),
    );
    assert_eq!(
        script.transcript,
        [
            "Good: Wrote /home/me/.efference/config.toml.",
            "Plain: The manual is at https://efference.net"
        ]
    );
}
