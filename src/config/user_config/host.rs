//! The `[host]` table of the user configuration: the web bind a host started
//! with `efference --host` listens on (docs/web-bind.md).
//!
//! It lives beside the connections because it describes the machine's host, not
//! a shell or a project: a host started by a service manager has no interactive
//! environment to read it from. Flags beside `--host` override each key; a
//! terminal-owned island ignores the table, since it is Unix-socket-only
//! (docs/operating.md).

use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use serde::Deserialize;

/// `[host]`: where a host started with `efference --host` serves the web interface.
/// With no `bind` it serves only its Unix socket. A flag beside `efference --host`
/// overrides each key for that launch.
// `[host]` as written. Every key is optional. The `///` docs are the published user schema's
// hover text (docs/config-schemas.md).
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
#[schemars(rename = "Host")]
pub struct HostConfig {
    /// `ADDR:PORT` for the web interface's TCP listener, as in `"127.0.0.1:7878"`. Plain
    /// HTTP is refused on any address but loopback, so another address needs `tls-cert`
    /// and `tls-key`.
    pub bind: Option<String>,
    /// The address browsers open, `https://name[:port]`: the link the host prints, and
    /// the only Host a request may name. Required with TLS; on a loopback bind it
    /// defaults to `http://localhost:<port>`.
    pub public_url: Option<String>,
    /// The PEM certificate chain the bind serves, such as `tailscale cert` writes. A
    /// leading `~/` is your home directory.
    pub tls_cert: Option<PathBuf>,
    /// The PEM private key matching `tls-cert`. A leading `~/` is your home directory.
    pub tls_key: Option<PathBuf>,
}

/// What a [`HostConfig`] listens as, once checked: the address, the origin browsers
/// open, and whether the host terminates TLS itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckedBind {
    /// The listen address as configured, a bare port already read as loopback: what the
    /// file records and messages show.
    pub addr: String,
    /// The address the listener binds: the first one `addr` resolved to when it was
    /// checked, every one of which passed the checks. A launch binds this and does not
    /// resolve `addr` again, so a resolver whose answer changes after the check cannot
    /// move a cleartext listener off loopback (docs/web-bind.md).
    pub socket: SocketAddr,
    /// `scheme://name[:port]`, lowercased, with no path.
    pub public_url: String,
    pub tls: bool,
}

impl HostConfig {
    /// The listener this table describes, checked the way a launch checks it
    /// (docs/web-bind.md): `None` for an empty `bind`; otherwise the address must
    /// resolve, `tls-cert` and `tls-key` go together, plaintext is accepted on
    /// loopback only, a TLS bind names its public URL, and a public URL is an origin.
    /// The files themselves are not read: a launch reads them, and the setup flow
    /// checks them where it asks for them.
    pub fn listener(&self) -> Result<Option<CheckedBind>, String> {
        let Some(addr) = self.bind.as_deref().filter(|a| !a.trim().is_empty()) else {
            return Ok(None);
        };
        let addr = loopback_addr(addr);
        use std::net::ToSocketAddrs;
        let resolved: Vec<_> = addr
            .to_socket_addrs()
            .map_err(|e| format!("bind {addr:?} did not resolve: {e}"))?
            .collect();
        let Some(&socket) = resolved.first() else {
            return Err(format!("bind {addr:?} did not resolve to an address"));
        };
        let loopback = resolved.iter().all(|a| a.ip().is_loopback());
        let tls = match (&self.tls_cert, &self.tls_key) {
            (Some(_), Some(_)) => true,
            (None, None) => false,
            // Checked after the merge of flags and table, not by clap: the pair
            // may come half from each.
            _ => return Err("tls-cert and tls-key go together: set both, or neither".into()),
        };
        if !tls && !loopback {
            return Err(format!(
                "bind {addr} is not loopback, and a cleartext bind is only accepted on \
                 loopback: anyone who can reach this interface can replay a browser's device \
                 token and drive the agent's tools. Serve it with TLS (tls-cert and tls-key, \
                 or --tls-cert/--tls-key), or bind loopback (a bare port, or 127.0.0.1/::1)"
            ));
        }
        let public_url = match (&self.public_url, tls) {
            (Some(url), tls) => checked_public_url(url, tls)?,
            (None, false) => format!("http://localhost:{}", socket.port()),
            (None, true) => {
                return Err(
                    "a TLS bind needs a public URL (--public-url, or public-url under [host]) \
                     — https://<the certificate's name>:<port>, the address browsers open"
                        .into(),
                );
            }
        };
        Ok(Some(CheckedBind {
            addr,
            socket,
            public_url,
            tls,
        }))
    }

    /// The table from the user configuration under `home`. A missing file is an
    /// empty table — the host's own launch reports the missing file — and a
    /// leading `~/` in a path is expanded against `home`, since these are
    /// written by hand.
    pub fn load(home: &Path) -> Result<Self, Box<dyn std::error::Error + Send + Sync>> {
        let config = super::InferenceConfig::read_user(home)?.unwrap_or_default();
        Ok(config.host.expand_home(home))
    }

    fn expand_home(mut self, home: &Path) -> Self {
        let expand = |path: PathBuf| crate::platform::home::expand(&path, Some(home));
        self.tls_cert = self.tls_cert.map(expand);
        self.tls_key = self.tls_key.map(expand);
        self
    }
}

/// A bare port is the loopback address with that port: `--bind 8080` and
/// `--bind 127.0.0.1:8080` are the same listener, so the short spelling never
/// widens exposure past the loopback-only rule. Anything with a colon, or a name,
/// is left for `to_socket_addrs` to resolve as written.
pub fn loopback_addr(addr: &str) -> String {
    match addr.trim().parse::<u16>() {
        Ok(port) => format!("127.0.0.1:{port}"),
        Err(_) => addr.trim().to_string(),
    }
}

/// A public URL is an origin — `http(s)://name[:port]`: a host, a port only if valid,
/// and no user, path, query or fragment — and one the host serves over TLS itself is
/// `https`. A plaintext listener may sit behind an `https` one (a proxy terminating
/// TLS), so the reverse is allowed. Its own `http` origin is accepted only when the
/// host is `localhost` or a literal loopback address, since any other browser would
/// send the device token over the network in the clear; the check reads the literal
/// host and never resolves it. The result is the origin as a browser serializes it:
/// lowercased, and without a port that is the scheme's default.
pub fn checked_public_url(url: &str, terminates_tls: bool) -> Result<String, String> {
    let url = url.trim();
    let parsed = trillium_client::Url::parse(url).map_err(|error| {
        format!("public-url {url:?} is not a URL ({error}): expected https://name[:port]")
    })?;
    if parsed.scheme() != "https" && parsed.scheme() != "http" {
        return Err(format!("public-url {url:?} must be http or https"));
    }
    let extra = if !parsed.username().is_empty() || parsed.password().is_some() {
        Some("a user")
    } else if parsed.path() != "/" {
        Some("a path")
    } else if parsed.query().is_some() {
        Some("a query")
    } else if parsed.fragment().is_some() {
        Some("a fragment")
    } else {
        None
    };
    if let Some(extra) = extra {
        return Err(format!(
            "public-url {url:?} has {extra}; it is an origin, scheme://name[:port], with \
             nothing else"
        ));
    }
    if parsed.host_str().is_none_or(str::is_empty) {
        return Err(format!("public-url {url:?} names no host"));
    }
    if terminates_tls && parsed.scheme() != "https" {
        return Err(format!(
            "public-url {url:?} is http, but this host terminates TLS itself: browsers reach \
             it at https"
        ));
    }
    // A plaintext listener is reached over the network only through a proxy, and a
    // public URL that names `http` would have browsers send the device token there in
    // the clear. Only a browser on this machine — `localhost`, or a loopback address
    // written literally — may be given a plaintext origin. The host is not resolved, so
    // a name that happens to point at loopback gets no exception.
    if parsed.scheme() == "http" {
        let loopback = match parsed.host() {
            Some(trillium_client::url::Host::Domain(name)) => {
                name.eq_ignore_ascii_case("localhost")
            }
            Some(trillium_client::url::Host::Ipv4(ip)) => ip.is_loopback(),
            Some(trillium_client::url::Host::Ipv6(ip)) => ip.is_loopback(),
            None => false,
        };
        if !loopback {
            return Err(format!(
                "public-url {url:?} is http for {host:?}, which is not loopback: browsers \
                 would reach this host over plain HTTP, where anyone on the network can read \
                 the device token. Use an https public URL, terminating TLS at the proxy in \
                 front of this listener",
                host = parsed.host_str().unwrap_or_default()
            ));
        }
    }
    Ok(parsed.origin().ascii_serialization())
}

#[cfg(test)]
mod test;
