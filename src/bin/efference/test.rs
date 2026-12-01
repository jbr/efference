use super::*;
use efference::host::boot::CONFIG_SCAFFOLD;
use efference::platform::secrets::Secrets;

/// Target resolution (docs/control-channel.md): a `--name` the host does not list here is an
/// error, not a blank UI. (Live discovery is exercised live.)
#[tokio::test]
async fn a_name_nothing_serves_is_an_error() {
    let err = resolve_client_target(Some("definitely-not-live"))
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("no live session"), "{err}");
    assert!(err.contains("definitely-not-live"), "{err}");
}

/// A name resolves against the host path it is given, not only the default one.
#[tokio::test]
async fn a_name_resolves_against_the_given_host() {
    let err = resolve_client_target_at(
        PathBuf::from("/nonexistent/efference/host.sock"),
        Some("definitely-not-live"),
    )
    .await
    .unwrap_err()
    .to_string();
    assert!(
        err.contains("/nonexistent/efference/host.sock is not running"),
        "{err}"
    );
}

/// Bare `efference` is the TUI and `--host` the host (docs/operating.md): `--name`
/// attaches without asking, the web-bind flags ride on `--host` alone, and neither
/// `--host` nor `--name` is accepted beside a subcommand. The `tui` and `host`
/// verbs are gone, and so is creating from the command line's session flags.
#[test]
fn bare_efference_is_the_tui_and_host_is_a_flag() {
    use clap::Parser;
    let parse = |argv: &[&str]| Cli::try_parse_from(argv).and_then(Cli::checked);

    let bare = parse(&["efference"]).unwrap();
    assert!(bare.command.is_none() && bare.name.is_none());
    assert_eq!(bare.host, HostFlags::default());
    let named = parse(&["efference", "--name", "amber-heron"]).unwrap();
    assert_eq!(named.name.as_deref(), Some("amber-heron"));
    assert!(!named.host.run && named.command.is_none());

    let host = parse(&[
        "efference",
        "--host",
        "--socket",
        "./tmp/h.sock",
        "--bind",
        "127.0.0.1:0",
        "--public-url",
        "https://box.example.ts.net",
        "--tls-cert",
        "c.pem",
        "--tls-key",
        "k.pem",
        "--open",
    ])
    .unwrap();
    assert_eq!(
        host.host,
        HostFlags {
            run: true,
            socket: Some(PathBuf::from("./tmp/h.sock")),
            public_url: Some("https://box.example.ts.net".into()),
            tls_cert: Some(PathBuf::from("c.pem")),
            tls_key: Some(PathBuf::from("k.pem")),
            open: true,
            island: false,
        }
    );
    assert_eq!(host.bind.as_deref(), Some("127.0.0.1:0"));
    assert!(
        parse(&[
            "efference",
            "--host",
            "--island",
            "--socket",
            "./tmp/h.sock"
        ])
        .is_ok()
    );
    // `--bind` is global: it still reaches `setup` from either side of the verb.
    assert!(parse(&["efference", "--bind", "8080", "setup"]).is_ok());
    assert!(parse(&["efference", "setup", "--bind", "8080"]).is_ok());
    assert!(parse(&["efference", "mcp", "--host-socket", "./tmp/h.sock"]).is_ok());

    for refused in [
        &["efference", "tui"][..],
        &["efference", "host"],
        &["efference", "--socket", "./tmp/h.sock"],
        &["efference", "--public-url", "https://box.example.ts.net"],
        &["efference", "--open"],
        &["efference", "--island"],
        &["efference", "--host", "--name", "x"],
        &["efference", "--host", "setup"],
        &["efference", "--name", "x", "setup"],
        &["efference", "--model", "x"],
        &["efference", "--new"],
        &["efference", "mcp", "--name", "x"],
        &["efference", "mcp", "--socket", "./tmp/h.sock"],
        &["efference", "setup", "--name", "x"],
    ] {
        assert!(parse(refused).is_err(), "{refused:?}");
    }
}

/// A host's listing is scoped to this directory: sessions with another cwd are
/// not candidates, and a listing with no cwd (an older host) is kept.
#[test]
fn a_hosts_listing_is_scoped_to_this_directory() {
    use efference::protocol::sessions::{ListedSession, ListedStatus};
    let scratch = tempfile::TempDir::with_prefix("efference-hosted-here-").unwrap();
    let dir = scratch.path();
    std::fs::create_dir_all(dir.join("sub")).unwrap();
    let listing = |id: &str, cwd: Option<&str>| ListedSession {
        cwd: cwd.map(str::to_string),
        ..ListedSession::new(id, ListedStatus::Idle)
    };
    let listings = [
        listing("here", Some(dir.to_str().unwrap())),
        listing("dotted", Some(dir.join("sub/..").to_str().unwrap())),
        listing("elsewhere", Some(dir.join("sub").to_str().unwrap())),
        listing("unplaced", None),
    ];
    let got = hosted_here(&listings, dir);
    assert_eq!(got, ["here", "dotted", "unplaced"]);
}

/// Clients address `~/.efference/host.sock` and nothing under the working
/// directory (docs/control-channel.md); `--host-socket` is the only other address.
#[test]
fn clients_address_the_user_host_socket() {
    let home = std::env::var_os("HOME").expect("tests run with a HOME");
    let user = Path::new(&home).join(".efference/host.sock");
    assert_eq!(user_host_socket().unwrap(), user);
    assert_eq!(mount_host(None).unwrap(), user);
    let elsewhere = PathBuf::from("/nonexistent/efference/host.sock");
    assert_eq!(mount_host(Some(elsewhere.clone())).unwrap(), elsewhere);
}

/// The scaffold written for a session with no project config has to be a valid config, and
/// it has to list the guide overlay — that listing is the whole recovery path for a session
/// that knows nothing else (docs/context.md). Both halves, because a scaffold that stopped
/// parsing would fail every config-less boot and a scaffold that lost the entry would fail
/// silently.
#[test]
fn the_scaffold_parses_and_lists_the_guide() {
    let path = std::env::temp_dir().join(format!("efference-scaffold-{}.toml", std::process::id()));
    std::fs::write(&path, CONFIG_SCAFFOLD).unwrap();
    let loaded = efference::config::load(Some(&path));
    let _ = std::fs::remove_file(&path);
    let config = match loaded {
        Ok(loaded) => loaded.role,
        Err(e) => {
            e.eprint();
            panic!("the config scaffold must parse");
        }
    };
    assert!(
        config.context.iter().any(|entry| matches!(
            &entry.source,
            efference::config::ContextSource::Builtin(name) if name == efference::config::guide::BUILTIN
        )),
        "the scaffold must list the guide overlay"
    );
}

fn bind_flags(bind: Option<&str>) -> serve::BindFlags {
    serve::BindFlags {
        bind: bind.map(str::to_string),
        public_url: None,
        tls_cert: None,
        tls_key: None,
        open: false,
    }
}

/// Each flag wins over its `[host]` key alone (docs/web-bind.md): a flag bind keeps
/// the table's name and certificate, and `--bind ""` switches the table's bind off.
#[test]
fn bind_flags_override_the_host_table_key_by_key() {
    let table = efference::config::user_config::HostConfig {
        bind: Some("100.64.0.1:7878".into()),
        public_url: Some("https://box.example.ts.net:7878".into()),
        tls_cert: Some("/c.crt".into()),
        tls_key: Some("/c.key".into()),
    };
    let merged = bind_flags(Some("127.0.0.1:0")).over(table.clone());
    assert_eq!(merged.bind.as_deref(), Some("127.0.0.1:0"));
    assert_eq!(
        merged.public_url.as_deref(),
        Some("https://box.example.ts.net:7878")
    );
    assert_eq!(merged.tls_key, Some(PathBuf::from("/c.key")));

    let off = bind_flags(Some("")).over(table.clone());
    assert!(
        serve::resolve_bind(off, &Secrets::in_memory())
            .unwrap()
            .is_none()
    );

    let from_table = bind_flags(None).over(table);
    assert_eq!(from_table.bind.as_deref(), Some("100.64.0.1:7878"));
}

/// Checks that clap made structural before the table existed now run after the
/// merge, since a pair can come half from each source.
#[test]
fn a_half_tls_pair_and_an_open_without_a_bind_are_refused() {
    let mut half = bind_flags(Some("127.0.0.1:0"));
    half.tls_cert = Some("/c.crt".into());
    let Err(err) = serve::resolve_bind(half, &Secrets::in_memory()) else {
        panic!("a half pair resolved");
    };
    let err = err.to_string();
    assert!(err.contains("go together"), "{err}");

    let mut open = bind_flags(None);
    open.open = true;
    let Err(err) = serve::resolve_bind(open, &Secrets::in_memory()) else {
        panic!("--open without a bind resolved");
    };
    let err = err.to_string();
    assert!(err.contains("--open needs a bind"), "{err}");
}

/// A bare port is the loopback address with that port, so the short spelling
/// cannot widen exposure past the rule that cleartext binds are loopback-only.
#[test]
fn a_bare_port_binds_loopback() {
    assert_eq!(
        efference::config::user_config::loopback_addr("8080"),
        "127.0.0.1:8080"
    );
    assert_eq!(
        efference::config::user_config::loopback_addr("0"),
        "127.0.0.1:0"
    );
    // Anything already addressed is left for the resolver to read as written.
    assert_eq!(
        efference::config::user_config::loopback_addr("127.0.0.1:8000"),
        "127.0.0.1:8000"
    );
    assert_eq!(
        efference::config::user_config::loopback_addr("[::1]:8000"),
        "[::1]:8000"
    );
    assert_eq!(
        efference::config::user_config::loopback_addr("localhost:8000"),
        "localhost:8000"
    );
    assert_eq!(
        efference::config::user_config::loopback_addr("0.0.0.0:0"),
        "0.0.0.0:0"
    );
}

/// The bind handed to the listener is the address the check resolved, numeric and
/// loopback, so the listener has no name left to resolve; the name is kept for
/// messages (docs/web-bind.md).
#[test]
fn a_resolved_bind_carries_the_checked_address() {
    use std::net::ToSocketAddrs;
    let bind = serve::resolve_bind(bind_flags(Some("localhost:0")), &Secrets::in_memory())
        .unwrap()
        .expect("a bind");
    assert_eq!(
        bind.addr,
        "localhost:0".to_socket_addrs().unwrap().next().unwrap()
    );
    assert!(bind.addr.ip().is_loopback());
    assert_eq!(bind.configured, "localhost:0");
    assert!(bind.tls.is_none());
}

/// A certificate and key the listener cannot use are refused when the bind is resolved,
/// naming the file, rather than panicking the host when the listener binds; a matching
/// pair resolves (docs/web-bind.md).
#[test]
fn a_tls_pair_the_listener_cannot_use_is_refused_at_resolution() {
    let dir = tempfile::TempDir::new().unwrap();
    let cert = dir.path().join("box.crt");
    let key = dir.path().join("box.key");
    let other = dir.path().join("other.key");
    let pair = rcgen::generate_simple_self_signed(["box.example.ts.net".to_string()]).unwrap();
    std::fs::write(&cert, pair.cert.pem()).unwrap();
    std::fs::write(&key, pair.signing_key.serialize_pem()).unwrap();
    std::fs::write(&other, rcgen::KeyPair::generate().unwrap().serialize_pem()).unwrap();
    let flags = |cert: &Path, key: &Path| serve::BindFlags {
        bind: Some("127.0.0.1:0".into()),
        public_url: Some("https://box.example.ts.net".into()),
        tls_cert: Some(cert.to_path_buf()),
        tls_key: Some(key.to_path_buf()),
        open: false,
    };
    let Err(err) = serve::resolve_bind(flags(&cert, &other), &Secrets::in_memory()) else {
        panic!("a mismatched pair resolved");
    };
    let err = err.to_string();
    assert!(err.contains("does not match the certificate"), "{err}");
    assert!(err.contains(&other.display().to_string()), "{err}");

    std::fs::write(
        &other,
        "-----BEGIN PRIVATE KEY-----\nx\n-----END PRIVATE KEY-----\n",
    )
    .unwrap();
    let Err(err) = serve::resolve_bind(flags(&cert, &other), &Secrets::in_memory()) else {
        panic!("a garbage key resolved");
    };
    assert!(
        err.to_string().contains("not a readable PEM private key"),
        "{err}"
    );

    let bind = serve::resolve_bind(flags(&cert, &key), &Secrets::in_memory())
        .unwrap()
        .expect("a bind");
    assert!(bind.tls.is_some());
}

/// A cleartext bind on a routable interface is refused, and the message says why
/// in terms of what an attacker gets: a replayed device token drives the agent's
/// tools. It also names both ways out.
#[test]
fn a_routable_cleartext_bind_is_refused_with_the_reason() {
    let Err(err) = serve::resolve_bind(bind_flags(Some("0.0.0.0:8080")), &Secrets::in_memory())
    else {
        panic!("a routable cleartext bind resolved");
    };
    let err = err.to_string();
    assert!(err.contains("not loopback"), "{err}");
    assert!(err.contains("replay a browser's device token"), "{err}");
    assert!(err.contains("tls-cert and tls-key"), "{err}");
}

/// A public URL is an origin, and one a TLS-terminating host prints is https; a
/// plaintext loopback listener behind a proxy may name an https one.
#[test]
fn a_public_url_is_an_https_origin_when_the_host_terminates_tls() {
    assert_eq!(
        efference::config::user_config::checked_public_url("https://Box.example.ts.net/", true)
            .unwrap(),
        "https://box.example.ts.net"
    );
    assert!(
        efference::config::user_config::checked_public_url("https://box.example.ts.net", false)
            .is_ok()
    );
    assert!(
        efference::config::user_config::checked_public_url("http://box.example.ts.net:7878", true)
            .is_err()
    );
    assert!(
        efference::config::user_config::checked_public_url("https://box.example.ts.net/app", false)
            .is_err()
    );
    assert!(
        efference::config::user_config::checked_public_url("box.example.ts.net", false).is_err()
    );
}

/// The rotate guard's probe: a live listener answers, an absent path and a
/// stale non-socket file do not — the same liveness the client verbs resolve a
/// host by (docs/control-channel.md), so a dead process's socket file cannot
/// refuse a rotation.
#[test]
fn a_listening_socket_answers_and_a_stale_or_absent_one_does_not() {
    // Short absolute paths: Darwin refuses to bind or address a socket past
    // its 104-byte `SUN_LEN`, and a session temp dir alone can spend most of
    // that budget.
    let n = {
        use std::hash::{BuildHasher, Hasher, RandomState};
        RandomState::new().build_hasher().finish()
    };
    let socket = PathBuf::from(format!("/tmp/eprb-{n:08x}.sock"));
    let stale = PathBuf::from(format!("/tmp/eprb-{n:08x}.stale"));

    assert!(
        !local_daemon_is_listening(&socket),
        "an absent path answers nothing"
    );

    let _listener = std::os::unix::net::UnixListener::bind(&socket).expect("bind");
    assert!(
        local_daemon_is_listening(&socket),
        "a live listener answers"
    );
    let _ = std::fs::remove_file(&socket);

    std::fs::write(&stale, b"not a socket").expect("write");
    assert!(
        !local_daemon_is_listening(&stale),
        "a regular file answers nothing"
    );
    let _ = std::fs::remove_file(&stale);
}

/// A host does not start over a live one (docs/control-channel.md): with a listener
/// answering the socket, `--host` refuses before it touches the socket file, and the
/// listener is still reachable at that path afterwards.
#[tokio::test]
async fn a_host_refuses_a_socket_another_host_answers() {
    use clap::Parser;
    // A short absolute path, as in the liveness test above: Darwin's `SUN_LEN`.
    let n = {
        use std::hash::{BuildHasher, Hasher, RandomState};
        RandomState::new().build_hasher().finish()
    };
    let socket = PathBuf::from(format!("/tmp/ehst-{n:016x}.sock"));
    let _live = std::os::unix::net::UnixListener::bind(&socket).expect("bind");
    let cli = Cli::try_parse_from([
        "efference",
        "--host",
        "--socket",
        socket.to_str().expect("a UTF-8 path"),
    ])
    .expect("the flags parse");

    let refused = serve::host(cli.host, None)
        .await
        .expect_err("a live socket refuses the start");
    assert!(
        refused.to_string().contains("already listening"),
        "the refusal says why: {refused}"
    );
    assert!(
        local_daemon_is_listening(&socket),
        "the live listener still answers at its path"
    );
    let _ = std::fs::remove_file(&socket);
}

/// Every piece of help text a person can read from `--help` is free of repository
/// paths: `docs/` is internal and ships nowhere. Implementer cross-references sit in
/// `//` comments beside the `///` text, which clap never sees. Each command's rendered
/// long help is checked, along with the help and about strings of hidden arguments and
/// commands, which render nowhere until someone unhides them.
#[test]
fn help_text_names_no_repository_path() {
    use clap::CommandFactory;

    fn walk(command: &clap::Command, trail: &str, paths: &regex::Regex, found: &mut Vec<String>) {
        let mut texts = vec![command.clone().render_long_help().to_string()];
        let styled = [
            command.get_about(),
            command.get_long_about(),
            command.get_before_help(),
            command.get_after_help(),
            command.get_before_long_help(),
            command.get_after_long_help(),
        ];
        texts.extend(styled.into_iter().flatten().map(ToString::to_string));
        for arg in command.get_arguments() {
            texts.extend(
                [arg.get_help(), arg.get_long_help()]
                    .into_iter()
                    .flatten()
                    .map(ToString::to_string),
            );
            texts.extend(
                arg.get_possible_values()
                    .iter()
                    .filter_map(|value| value.get_help())
                    .map(ToString::to_string),
            );
        }
        for text in texts {
            if let Some(path) = paths.find(&text) {
                found.push(format!("`{trail}`: {:?}", path.as_str()));
            }
        }
        for sub in command.get_subcommands() {
            walk(sub, &format!("{trail} {}", sub.get_name()), paths, found);
        }
    }

    let paths = regex::Regex::new(r"\b(docs|backlog|journal|process|src)/[\w./-]+").unwrap();
    let mut found = Vec::new();
    walk(&Cli::command(), "efference", &paths, &mut found);
    assert!(
        found.is_empty(),
        "help text names repository paths: {found:#?}"
    );
}

/// Top-level help points to the manual; a subcommand's help does not repeat it.
#[test]
fn top_level_help_links_the_manual() {
    use clap::CommandFactory;

    let mut command = Cli::command();
    assert!(
        command
            .render_long_help()
            .to_string()
            .contains("Manual: https://efference.net")
    );
    let setup = command.find_subcommand_mut("setup").expect("setup verb");
    assert!(
        !setup
            .render_long_help()
            .to_string()
            .contains("efference.net")
    );
}
