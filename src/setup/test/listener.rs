//! The web listener question (docs/web-bind.md): off by default, two opt-in paths whose
//! output the host's own loader accepts, plaintext refused off loopback, and an existing
//! listener left alone unless the person says otherwise.

use super::*;
use crate::config::user_config::{CheckedBind, HostConfig};
use crate::setup::listener as menu;

const EXISTING: &str = r#"# my notes
[connections.anthropic]
provider = "anthropic"
auth = { kind = "env", key = "ANTHROPIC_API_KEY" }

[host]
# the old address
bind = "127.0.0.1:9999"

[updates]
check = true
"#;

/// Parse `text` as the host does, through a home holding it as the user configuration.
fn loaded(text: &str) -> (HostConfig, Option<CheckedBind>) {
    let home = crate::platform::testing::temp_dir("setup-listener");
    std::fs::create_dir_all(home.path().join(".efference")).unwrap();
    std::fs::write(home.path().join(".efference/config.toml"), text).unwrap();
    let host = HostConfig::load(home.path()).unwrap();
    let checked = host.listener().unwrap();
    (host, checked)
}

fn first_run(listener: Vec<Answer>) -> Vec<Answer> {
    let mut answers = vec![
        Answer::Pick("Anthropic"),
        Answer::Type(""),
        Answer::Pick("An environment variable"),
        Answer::Type(""),
        Answer::No,
    ];
    answers.extend(listener);
    answers.push(Answer::No);
    answers
}

fn anthropic() -> Table {
    Table {
        env: BTreeMap::from([("ANTHROPIC_API_KEY".to_string(), "sk-real".to_string())]),
        accepted_keys: strings(&["sk-real"]),
        ..Default::default()
    }
}

/// Picks the first entry of every menu, which is the default the terminal starts on.
struct First;

impl Prompter for First {
    fn say(&mut self, _: Tone, _: &str) {}
    fn select(&mut self, _: &str, _: &[Choice]) -> Result<usize, Cancelled> {
        Ok(0)
    }
    fn text(&mut self, _: &str, _: Option<&str>) -> Result<String, Cancelled> {
        panic!("a default pick asks nothing more")
    }
    fn secret(&mut self, _: &str) -> Result<String, Cancelled> {
        panic!("no secret")
    }
    fn confirm(&mut self, _: &str, _: bool) -> Result<bool, Cancelled> {
        panic!("a default pick confirms nothing")
    }
}

/// With no listener in the file the menu opens on "No web listener", and taking it
/// writes no `[host]`.
#[tokio::test]
async fn a_fresh_setup_defaults_to_no_listener() {
    assert_eq!(menu::ask(&mut First, &HostConfig::default()).unwrap(), None);
    let (draft, script) = run_script(
        first_run(vec![Answer::Pick("No web listener")]),
        &anthropic(),
        "",
    )
    .await;
    let draft = draft.unwrap();
    assert!(
        script.said("select: Web listener"),
        "{:?}",
        script.transcript
    );
    assert_eq!(draft.listener, None);
    let text = render("", &draft).unwrap();
    assert!(!text.contains("[host]"), "{text}");
    assert_eq!(loaded(&text).1, None);
}

/// A first run offers the menu before the update check, which stays last.
#[tokio::test]
async fn the_menu_comes_before_the_update_check() {
    let (_, script) = run_script(
        first_run(vec![Answer::Pick("No web listener")]),
        &anthropic(),
        "",
    )
    .await;
    let at = |needle: &str| {
        script
            .transcript
            .iter()
            .position(|line| line.contains(needle))
            .unwrap()
    };
    assert!(at("select: Web listener") < at("Check for new versions"));
}

/// The local path suggests loopback with a port, takes an override, and the file it
/// writes loads through the host's own table reader and validation.
#[tokio::test]
async fn the_local_path_writes_a_table_the_host_accepts() {
    for (typed, addr) in [("", "127.0.0.1:7878"), ("9000", "127.0.0.1:9000")] {
        let (draft, script) = run_script(
            first_run(vec![Answer::Pick("Local browser"), Answer::Type(typed)]),
            &anthropic(),
            "",
        )
        .await;
        let draft = draft.unwrap();
        let text = render("", &draft).unwrap();
        assert!(
            text.contains(&format!("[host]\nbind = \"{addr}\"\n")),
            "{text}"
        );
        let (host, checked) = loaded(&text);
        assert_eq!(
            host,
            HostConfig {
                bind: Some(addr.into()),
                ..HostConfig::default()
            }
        );
        let port = addr.rsplit(':').next().unwrap();
        assert_eq!(
            checked,
            Some(CheckedBind {
                addr: addr.into(),
                socket: addr.parse().unwrap(),
                public_url: format!("http://localhost:{port}"),
                tls: false,
            })
        );
        assert!(
            script.said("efference --host --open"),
            "{:?}",
            script.transcript
        );
        assert!(script.said(&format!("http://localhost:{port}")));
        assert!(script.said("efference devices approve"));
        assert!(script.said("https://efference.net/remote-access"));
    }
}

/// Plaintext is refused on any address that is not loopback, and the question is
/// asked again.
#[tokio::test]
async fn plaintext_off_loopback_is_refused() {
    let (draft, script) = run_script(
        first_run(vec![
            Answer::Pick("Local browser"),
            Answer::Type("0.0.0.0:7878"),
            Answer::Type("100.64.0.1:7878"),
            Answer::Type("127.0.0.1:7878"),
        ]),
        &anthropic(),
        "",
    )
    .await;
    assert_eq!(
        script
            .transcript
            .iter()
            .filter(|line| line.starts_with("Bad:") && line.contains("is not loopback"))
            .count(),
        2,
        "{:?}",
        script.transcript
    );
    let text = render("", &draft.unwrap()).unwrap();
    assert!(text.contains("bind = \"127.0.0.1:7878\""), "{text}");
}

/// The HTTPS path has separate questions for the files, the browser URL and the
/// listen address, refuses what a launch would refuse, and writes the four keys. The
/// files are checked with the parse the host loads them with: a body that is not PEM, a
/// file with no certificate, and a key that does not match the certificate are refused
/// and asked again.
#[tokio::test]
async fn the_https_path_writes_a_table_the_host_accepts() {
    let pems = crate::listeners::tcp::tls::testing::pems();
    let dir = crate::platform::testing::temp_dir("setup-listener-pem");
    let cert = dir.path().join("box.crt");
    let key = dir.path().join("box.key");
    let other = dir.path().join("other.key");
    let garbage = dir.path().join("garbage.crt");
    let junk = dir.path().join("junk.txt");
    std::fs::write(&cert, &pems.cert).unwrap();
    std::fs::write(&key, &pems.key).unwrap();
    std::fs::write(&other, &pems.other_key).unwrap();
    std::fs::write(
        &garbage,
        "-----BEGIN CERTIFICATE-----\nx\n-----END CERTIFICATE-----\n",
    )
    .unwrap();
    std::fs::write(&junk, "not a pem").unwrap();
    let path = |path: &std::path::Path| path.to_str().unwrap().to_string();
    let (cert, key, other, garbage, junk) = (
        path(&cert),
        path(&key),
        path(&other),
        path(&garbage),
        path(&junk),
    );
    // The scripted answers are `&'static str`, so the paths are leaked for the run.
    let leak = |text: &String| -> &'static str { Box::leak(text.clone().into_boxed_str()) };
    let (draft, script) = run_script(
        first_run(vec![
            Answer::Pick("HTTPS with a certificate"),
            Answer::Type("/nowhere/box.crt"),
            Answer::Type(leak(&junk)),
            Answer::Type(leak(&garbage)),
            Answer::Type(leak(&cert)),
            // A certificate is not a key.
            Answer::Type(leak(&cert)),
            Answer::Type(leak(&other)),
            // After a mismatched pair, setup asks for both files again.
            Answer::Type(leak(&cert)),
            Answer::Type(leak(&key)),
            Answer::Type("http://box.example.ts.net:7878"),
            Answer::Type("https://Box.example.ts.net:7878/"),
            // A name that cannot resolve is refused where a launch would refuse it.
            Answer::Type("no-such-host.invalid:7878"),
            Answer::Type("100.64.0.1:7878"),
        ]),
        &anthropic(),
        "",
    )
    .await;
    let bad = |needle: &str| {
        script
            .transcript
            .iter()
            .any(|line| line.starts_with("Bad:") && line.contains(needle))
    };
    assert!(
        bad("/nowhere/box.crt: cannot be read"),
        "{:?}",
        script.transcript
    );
    assert!(bad(&format!("{junk}: has no certificate")));
    assert!(bad(&format!(
        "{garbage}: is not a readable PEM certificate file"
    )));
    assert!(bad(&format!("{cert}: has no private key")));
    assert!(bad(&format!(
        "{cert} and {other}: the private key does not match the certificate"
    )));
    let transcript = script.transcript.join("\n");
    assert!(transcript.contains("terminates TLS itself"), "{transcript}");
    assert!(transcript.contains("did not resolve"), "{transcript}");
    let text = render("", &draft.unwrap()).unwrap();
    let (host, checked) = loaded(&text);
    assert_eq!(
        host,
        HostConfig {
            bind: Some("100.64.0.1:7878".into()),
            public_url: Some("https://box.example.ts.net:7878".into()),
            tls_cert: Some(cert.clone().into()),
            tls_key: Some(key.clone().into()),
        }
    );
    assert_eq!(
        checked,
        Some(CheckedBind {
            addr: "100.64.0.1:7878".into(),
            socket: "100.64.0.1:7878".parse().unwrap(),
            public_url: "https://box.example.ts.net:7878".into(),
            tls: true,
        })
    );
    assert!(script.said("efference --host`"));
    assert!(script.said("https://box.example.ts.net:7878"));
    assert!(script.said("efference devices approve"));
    assert!(script.said("https://efference.net/remote-access"));
}

/// The suggested listen address is the browser URL's name and port, 443 without one.
#[test]
fn the_suggested_bind_follows_the_browser_url() {
    use menu::suggested_bind;
    assert_eq!(
        suggested_bind("https://box.example.ts.net"),
        "box.example.ts.net:443"
    );
    assert_eq!(
        suggested_bind("https://box.example.ts.net:7878"),
        "box.example.ts.net:7878"
    );
}

/// Backing out of the menu, declining the replacement, or keeping the current
/// listener leaves the file byte for byte as it was.
#[tokio::test]
async fn backing_out_preserves_an_existing_listener() {
    let cases: Vec<Vec<Answer>> = vec![
        vec![Answer::Pick("Web listener"), Answer::Pick("Keep current")],
        vec![
            Answer::Pick("Web listener"),
            Answer::Pick("Local browser"),
            Answer::No,
        ],
        vec![
            Answer::Pick("Web listener"),
            Answer::Pick("HTTPS with a certificate"),
            Answer::No,
        ],
        vec![
            Answer::Pick("Web listener"),
            Answer::Pick("No web listener"),
            Answer::No,
        ],
    ];
    for mut answers in cases {
        answers.push(Answer::Pick("Done"));
        let (draft, script) = run_script(answers, &Table::default(), EXISTING).await;
        let draft = draft.unwrap();
        assert!(
            script.said("select: Web listener"),
            "{:?}",
            script.transcript
        );
        assert_eq!(draft.listener, None);
        assert_eq!(render(EXISTING, &draft).unwrap(), EXISTING);
    }
    // Esc inside the question ends the run, which writes nothing.
    let (draft, _) = run_script(
        vec![
            Answer::Pick("Web listener"),
            Answer::Pick("Local browser"),
            Answer::Yes,
            Answer::Cancel,
        ],
        &Table::default(),
        EXISTING,
    )
    .await;
    assert_eq!(draft, Err(Cancelled));
}

/// Replacing and removing are explicit, and touch only the listener keys: the
/// comments and the other tables stay as written.
#[tokio::test]
async fn replacing_and_removing_edit_only_the_host_keys() {
    let (draft, _) = run_script(
        vec![
            Answer::Pick("Web listener"),
            Answer::Pick("Local browser"),
            Answer::Yes,
            Answer::Type("9000"),
            Answer::Pick("Done"),
        ],
        &Table::default(),
        EXISTING,
    )
    .await;
    let text = render(EXISTING, &draft.unwrap()).unwrap();
    assert_eq!(text, EXISTING.replace("127.0.0.1:9999", "127.0.0.1:9000"));
    assert_eq!(loaded(&text).1.unwrap().addr, "127.0.0.1:9000");

    let (draft, _) = run_script(
        vec![
            Answer::Pick("Web listener"),
            Answer::Pick("No web listener"),
            Answer::Yes,
            Answer::Pick("Done"),
        ],
        &Table::default(),
        EXISTING,
    )
    .await;
    let text = render(EXISTING, &draft.unwrap()).unwrap();
    assert!(!text.contains("[host]"), "{text}");
    assert!(text.contains("# my notes") && text.contains("[updates]\ncheck = true"));
    assert_eq!(loaded(&text).1, None);
}

/// The settings list states the listener, and the table is read back as written.
#[test]
fn the_summary_and_the_reader_describe_the_table() {
    let existing = Existing::from_toml(EXISTING).unwrap();
    assert_eq!(existing.host.bind.as_deref(), Some("127.0.0.1:9999"));
    assert_eq!(
        menu::summary(&existing.host),
        "HTTP, listening on 127.0.0.1:9999"
    );
    assert_eq!(menu::summary(&HostConfig::default()), "off");
    let error = Existing::from_toml("[host]\nbind = 7878\n").unwrap_err();
    assert!(error.contains("[host]"), "{error}");
}
