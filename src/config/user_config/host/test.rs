use super::*;

fn home(tag: &str) -> PathBuf {
    let home = std::env::temp_dir().join(format!("eff-host-config-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(home.join(".efference")).unwrap();
    home
}

#[test]
fn the_table_parses_beside_the_connections_and_expands_home() {
    let home = home("parse");
    std::fs::write(
        home.join(".efference/config.toml"),
        r#"
[host]
bind = "100.64.0.1:7878"
public-url = "https://box.example.ts.net:7878"
tls-cert = "~/.tls/box.crt"
tls-key = "/etc/box.key"

[connections.work]
provider = "anthropic"
auth = { kind = "env", key = "K" }
"#,
    )
    .unwrap();
    let host = HostConfig::load(&home).unwrap();
    assert_eq!(host.bind.as_deref(), Some("100.64.0.1:7878"));
    assert_eq!(
        host.public_url.as_deref(),
        Some("https://box.example.ts.net:7878")
    );
    assert_eq!(host.tls_cert, Some(home.join(".tls/box.crt")));
    assert_eq!(host.tls_key, Some(PathBuf::from("/etc/box.key")));
    std::fs::remove_dir_all(&home).unwrap();
}

#[test]
fn a_missing_file_is_an_empty_table_and_an_unknown_key_is_refused() {
    let home = home("edges");
    assert_eq!(
        HostConfig::load(&home.join("nowhere")).unwrap(),
        HostConfig::default()
    );
    std::fs::write(home.join(".efference/config.toml"), "[host]\nport = 1\n").unwrap();
    let err = HostConfig::load(&home).unwrap_err().to_string();
    assert!(err.contains("port"), "{err}");
    std::fs::remove_dir_all(&home).unwrap();
}

/// A name is resolved once, by the check: what the listener binds is the first address
/// it resolved to, numeric, and every one of them passed the loopback rule. The name
/// stays for the file and for messages.
#[test]
fn a_checked_bind_carries_the_address_it_resolved_to() {
    use std::net::ToSocketAddrs;
    let host = HostConfig {
        bind: Some("localhost:7878".into()),
        ..HostConfig::default()
    };
    let checked = host.listener().unwrap().unwrap();
    assert_eq!(checked.addr, "localhost:7878");
    let first = "localhost:7878".to_socket_addrs().unwrap().next().unwrap();
    assert_eq!(checked.socket, first);
    assert!(checked.socket.ip().is_loopback());
    assert_eq!(checked.public_url, "http://localhost:7878");

    let bare = HostConfig {
        bind: Some("9000".into()),
        ..HostConfig::default()
    };
    let checked = bare.listener().unwrap().unwrap();
    assert_eq!(checked.socket, SocketAddr::from(([127, 0, 0, 1], 9000)));
}
