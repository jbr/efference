//! `efference connection <name> login`: how it parses, what it prints, and how it reads the
//! host's inventory while it waits.

use super::*;
use efference::record::log::{Provider, Timestamp};

fn row(pending: Option<PendingLogin>, failure: Option<&str>) -> ConnectionInventory {
    ConnectionInventory {
        name: "codex".into(),
        provider: Provider::OpenAICodex,
        available: true,
        needs_login: None,
        pending_login: pending,
        login_failure: failure.map(str::to_string),
    }
}

fn pending(expires_at: u64) -> PendingLogin {
    PendingLogin {
        verification_url: "https://auth.openai.com/codex/device".into(),
        user_code: "ABCD-12345".into(),
        expires_at: Timestamp(expires_at),
    }
}

#[test]
fn login_is_a_verb_of_a_named_connection() {
    let cli = Cli::try_parse_from(["efference", "connection", "codex", "login"])
        .unwrap_or_else(|error| panic!("{error}"));
    let Some(Command::Connection { name, command }) = cli.command else {
        panic!("not a connection command");
    };
    assert_eq!(name, "codex");
    assert!(matches!(command, ConnectionCommand::Login));
    assert!(Cli::try_parse_from(["efference", "connection", "codex"]).is_err());
}

/// The page, the code and the time left are what a person needs, whether or not a
/// browser opened.
#[test]
fn the_prompt_names_the_page_the_code_and_the_time_left() {
    let text = prompt("codex", &pending(15 * 60_000), 0, true);
    assert!(
        text.contains("https://auth.openai.com/codex/device"),
        "{text}"
    );
    assert!(text.contains("ABCD-12345"), "{text}");
    assert!(text.contains("15 minutes"), "{text}");
    assert!(text.contains("(opened in your browser)"), "{text}");

    let text = prompt("codex", &pending(60_000), 1, false);
    assert!(text.contains("1 minute."), "{text}");
    assert!(text.contains("could not open a browser"), "{text}");
}

/// A code in the row means waiting; a row with neither a code nor a failure means the
/// login was stored; a failure is the reason the command exits with.
#[test]
fn the_inventory_says_how_the_login_stands() {
    assert_eq!(
        progress(&[row(Some(pending(1)), None)], "codex").unwrap(),
        Progress::Waiting
    );
    assert_eq!(
        progress(&[row(None, None)], "codex").unwrap(),
        Progress::LoggedIn
    );
    assert_eq!(
        progress(&[row(None, Some("cancelled"))], "codex").unwrap(),
        Progress::Failed("cancelled".into())
    );
    assert!(progress(&[], "codex").is_err());
}
