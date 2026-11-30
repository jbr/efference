//! The local file store's offer: made only where setup found no Secret Service at all,
//! never chosen without a yes, and once chosen, where every kept value goes and what the
//! file records.

use super::*;
use crate::config::user_config::InferenceConfig;
use crate::platform::secrets::FILE_STORE_PATH;
use crate::platform::testing::temp_dir;

/// The offer's question, as the transcript records it.
const OFFER: &str = "confirm: Keep efference's secrets in a local file? [default no]";

/// A first run with the key in the environment, after `before`: the answers that follow
/// the offer, whatever it was.
fn first_run_with_env_key(before: Vec<Answer>) -> Vec<Answer> {
    let mut answers = before;
    answers.extend([
        Answer::Pick("Anthropic"),
        Answer::Type(""),
        Answer::Pick("An environment variable"),
        Answer::Type(""),
        Answer::No,
        Answer::Pick("No web listener"),
        Answer::Yes,
    ]);
    answers
}

fn env_key_table(platform: PlatformStore) -> Table {
    Table {
        env: BTreeMap::from([("ANTHROPIC_API_KEY".to_string(), "sk-real".to_string())]),
        accepted_keys: strings(&["sk-real"]),
        platform,
        ..Default::default()
    }
}

/// A platform store that opened, one `[secrets]` replaces, and one that is there but
/// locked or failing get no offer: only a positively absent Secret Service does.
#[tokio::test]
async fn the_offer_is_made_only_where_there_is_no_secret_service() {
    for platform in [
        PlatformStore::Open,
        PlatformStore::Bypassed,
        PlatformStore::Failed("the login collection is locked".to_string()),
        PlatformStore::Failed("the Secret Service did not answer in time".to_string()),
    ] {
        let probe = env_key_table(platform.clone());
        let (draft, script) = run_script(first_run_with_env_key(vec![]), &probe, "").await;
        assert!(!draft.unwrap().file_store, "{platform:?}");
        assert!(
            !script.said(OFFER),
            "{platform:?} was offered the file store"
        );
        assert!(!script.said("local file"), "{platform:?}");
    }

    let probe = env_key_table(PlatformStore::Absent("no session bus".to_string()));
    let (draft, script) = run_script(first_run_with_env_key(vec![Answer::No]), &probe, "").await;
    assert!(script.said(OFFER));
    assert!(script.said("No Secret Service is running here (no session bus)"));
    assert!(script.said("obfuscated, not encrypted"));
    assert!(script.said("Treat this file as if it contained your credentials in plaintext."));
    assert!(script.said("https://efference.net/credentials"));
    // Declined, nothing is chosen, recorded, or opened.
    let draft = draft.unwrap();
    assert!(!draft.file_store);
    assert!(!probe.adopted.get());
    assert!(!render("", &draft).unwrap().contains("[secrets]"));
}

/// The offer is the first question and its default is no: a bare Enter declines it.
#[tokio::test]
async fn the_offer_comes_first_and_defaults_to_no() {
    let probe = env_key_table(PlatformStore::Absent("no session bus".to_string()));
    let (_, script) = run_script(first_run_with_env_key(vec![Answer::No]), &probe, "").await;
    let first_question = script
        .transcript
        .iter()
        .find(|line| line.starts_with("confirm:") || line.starts_with("select:"))
        .unwrap();
    assert_eq!(first_question, OFFER);
}

/// Chosen, the file store is where a pasted key goes, and the file records the choice,
/// which a later process reads without asking anything: the same key comes back from the
/// store the configuration names.
#[tokio::test]
async fn a_chosen_file_store_keeps_the_pasted_key_and_is_recorded() {
    let home = temp_dir("setup-file-store");
    let probe = Table {
        accepted_keys: strings(&["sk-pasted"]),
        platform: PlatformStore::Absent("no session bus".to_string()),
        file_store: Some(Secrets::file(home.path().join(FILE_STORE_PATH))),
        ..Default::default()
    };
    let (draft, script) = run_script(
        vec![
            Answer::Yes,
            Answer::Pick("Anthropic"),
            Answer::Type(""),
            Answer::Pick("Paste it now, kept in the OS keychain"),
            Answer::Secret("sk-pasted"),
            Answer::No,
            Answer::Pick("No web listener"),
            Answer::Yes,
        ],
        &probe,
        "",
    )
    .await;
    let draft = draft.unwrap();
    assert!(draft.file_store);
    assert!(script.said("Secrets will be kept in the local file store in ~/.efference/secrets"));
    assert!(script.said("Kept as `inference:anthropic`"));

    let text = render("", &draft).unwrap();
    assert!(text.ends_with("\n[secrets]\nstore = \"file\"\n"), "{text}");
    assert!(!text.contains("sk-pasted"));
    let config = InferenceConfig::from_toml(&text).unwrap();
    let later = config.secrets(home.path());
    assert_eq!(
        later.get("inference:anthropic").unwrap().as_deref(),
        Some("sk-pasted")
    );
}

/// A file store that cannot be opened is said so, not recorded, and the choices that
/// would keep a value stay unavailable.
#[tokio::test]
async fn a_file_store_that_cannot_be_opened_is_not_recorded() {
    let probe = env_key_table(PlatformStore::Absent("no session bus".to_string()));
    let (draft, script) = run_script(first_run_with_env_key(vec![Answer::Yes]), &probe, "").await;
    assert!(script.said("The local file store could not be opened"));
    assert!(!draft.unwrap().file_store);
    assert!(probe.secret_store().is_err());
}

/// A file that already has `[secrets]` is never given a second store.
#[test]
fn render_refuses_to_replace_a_secrets_table() {
    let draft = Draft {
        file_store: true,
        ..Default::default()
    };
    let existing = "[secrets]\nget = [\"pass\", \"show\", \"{name}\"]\nset = [\"pass\", \"insert\", \"{name}\"]\n";
    assert!(
        render(existing, &draft)
            .unwrap_err()
            .contains("[secrets] is already")
    );
}

/// Run the flow against `probe` through [`SecretWrites`], as the verb does, and return
/// the result and what the verb says on a cancellation.
async fn run_counting(
    answers: Vec<Answer>,
    probe: &Table,
    existing: &str,
) -> (Result<Draft, Cancelled>, String) {
    let mut script = Script::new(answers);
    let existing = Existing::from_toml(existing).unwrap();
    let writes = SecretWrites::new(probe);
    let draft = run(&mut script, &writes, &existing).await;
    assert!(
        script.answers.is_empty(),
        "unused answers: {:?}",
        script.answers
    );
    (draft, writes.cancelled())
}

/// The store is written when a key is kept, the file only at the end: a run cancelled
/// after the key was kept in the file store says the file was not changed and names the
/// item that stays in the store, which is there. For one cancelled before any write, the
/// message is that nothing was written.
#[tokio::test]
async fn a_run_cancelled_after_a_key_was_kept_says_what_stays_in_the_store() {
    let home = temp_dir("setup-file-store-cancel");
    let probe = Table {
        accepted_keys: strings(&["sk-pasted"]),
        platform: PlatformStore::Absent("no session bus".to_string()),
        file_store: Some(Secrets::file(home.path().join(FILE_STORE_PATH))),
        ..Default::default()
    };
    let (draft, said) = run_counting(
        vec![
            Answer::Yes,
            Answer::Pick("Anthropic"),
            Answer::Type(""),
            Answer::Pick("Paste it now, kept in the OS keychain"),
            Answer::Secret("sk-pasted"),
            Answer::No,
            Answer::Cancel,
        ],
        &probe,
        "",
    )
    .await;
    assert_eq!(draft, Err(Cancelled));
    assert_eq!(
        said,
        "setup cancelled; the config file was not changed, but 1 credential was already \
         saved to the local file store in ~/.efference/secrets (`inference:anthropic`)"
    );
    assert!(!said.contains("sk-pasted"));
    assert_eq!(
        Secrets::file(home.path().join(FILE_STORE_PATH))
            .get("inference:anthropic")
            .unwrap()
            .as_deref(),
        Some("sk-pasted")
    );

    let (draft, said) = run_counting(vec![Answer::Cancel], &probe, "").await;
    assert_eq!(draft, Err(Cancelled));
    assert_eq!(said, "setup cancelled; nothing was written");
}

/// A stored secret deleted before the cancellation is named as removed.
#[tokio::test]
async fn a_run_cancelled_after_a_secret_was_deleted_names_it() {
    let secrets = Secrets::in_memory();
    secrets.set("inference:work", "sk-1").unwrap();
    let probe = Table {
        secrets: Some(secrets),
        ..Default::default()
    };
    let existing = "[connections.work]\nprovider = \"anthropic\"\nauth = { kind = \"keychain\" }\n";
    let (draft, said) = run_counting(
        vec![
            Answer::Pick("Connections"),
            Answer::Pick("work (anthropic)"),
            Answer::Pick("Delete"),
            Answer::Yes,
            Answer::Yes,
            Answer::Cancel,
        ],
        &probe,
        existing,
    )
    .await;
    assert_eq!(draft, Err(Cancelled));
    assert!(
        said.starts_with(
            "setup cancelled; the config file was not changed, but 1 credential was already \
             removed from "
        ),
        "{said}"
    );
    assert!(said.ends_with("(`inference:work`)"), "{said}");
}
