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

/// A public URL is an origin: a host, a valid port if any, and nothing else. Each shape
/// that is more or less than that is refused, saying what it has.
#[test]
fn a_public_url_is_refused_unless_it_is_an_origin() {
    for (url, why) in [
        ("https://:7878", "is not a URL"),
        ("https://", "is not a URL"),
        ("https://example.com:invalid", "is not a URL"),
        ("https://example.com:99999", "is not a URL"),
        ("example.com", "is not a URL"),
        ("ftp://example.com", "must be http or https"),
        ("https://user@example.com", "has a user"),
        ("https://user:secret@example.com", "has a user"),
        ("https://example.com/app", "has a path"),
        ("https://example.com//", "has a path"),
        ("https://example.com?query", "has a query"),
        ("https://example.com/?", "has a query"),
        ("https://example.com#fragment", "has a fragment"),
        ("http://example.com", "terminates TLS itself"),
        // A TLS listener wants https even from a browser on this machine.
        ("http://localhost:7878", "terminates TLS itself"),
    ] {
        let error = checked_public_url(url, true).unwrap_err();
        assert!(error.contains(why), "{url}: {error}");
    }
}

/// An origin is accepted, as a browser serializes it: lowercased, a trailing `/`
/// dropped, and the scheme's default port left out.
#[test]
fn a_public_url_origin_is_accepted_as_a_browser_serializes_it() {
    for (url, tls, origin) in [
        (
            "https://Box.Example.ts.net/",
            true,
            "https://box.example.ts.net",
        ),
        (
            " https://box.example.ts.net:7878 ",
            true,
            "https://box.example.ts.net:7878",
        ),
        (
            "https://box.example.ts.net:443",
            true,
            "https://box.example.ts.net",
        ),
        ("https://[::1]:8443", true, "https://[::1]:8443"),
        ("http://localhost:7878", false, "http://localhost:7878"),
        // Behind a proxy that terminates TLS, a plaintext listener names an https one.
        (
            "https://box.example.ts.net",
            false,
            "https://box.example.ts.net",
        ),
    ] {
        assert_eq!(checked_public_url(url, tls).unwrap(), origin, "{url}");
    }
}

/// A plaintext listener serves browsers that reach it through a proxy, so its own
/// public URL may be `http` only when the browser is on this machine: `localhost`, or a
/// loopback address written literally. A name that happens to resolve to loopback is
/// refused, because the check reads the host and does not resolve it.
#[test]
fn a_plaintext_listener_accepts_http_only_on_localhost_or_loopback() {
    for (url, origin) in [
        ("http://localhost:7878", "http://localhost:7878"),
        ("http://LocalHost", "http://localhost"),
        ("http://127.0.0.1:7878", "http://127.0.0.1:7878"),
        ("http://127.0.0.2:7878", "http://127.0.0.2:7878"),
        ("http://[::1]:7878", "http://[::1]:7878"),
    ] {
        assert_eq!(checked_public_url(url, false).unwrap(), origin, "{url}");
    }

    for url in [
        "http://example.com",
        "http://box.example.ts.net:7878",
        "http://192.0.2.1:7878",
        "http://[2001:db8::1]:7878",
        "http://localhost.example.com",
    ] {
        let error = checked_public_url(url, false).unwrap_err();
        assert!(error.contains("not loopback"), "{url}: {error}");
        assert!(error.contains("https"), "{url}: {error}");
    }
}
