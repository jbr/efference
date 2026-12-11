//! The process-wide HTTP client and this harness's `User-Agent` (docs/transport.md).
//!
//! Every outbound request over TCP — upstream inference, provider
//! metadata, MCP over HTTP, the OAuth dance, web push, the dev-proxy — is sent
//! through the one [`client`] here. The two Unix-socket callers (the control
//! client in `client.rs`, the host's per-session proxy in `host/proxy.rs`) build
//! their own, because a connector is bound at construction and a UDS connector
//! dials one socket path.
//!
//! Sharing is the point. `trillium_client::Client::new` allocates a fresh
//! connection pool *and* spawns a background reaper task; only **clones** share a
//! pool, which is `Arc`-backed. A per-subsystem client therefore meant a separate
//! TCP+TLS+ALPN handshake to an origin another subsystem already had open — most
//! visibly the turn stream and the generation-cost lookups, which are the same
//! OpenRouter host and could be multiplexed onto one HTTP/2 connection instead.
//!
//! Two properties make one client enough:
//!
//! - **TLS is per-destination, not per-client.** `RustlsConfig` performs the
//!   handshake only for a secure destination and otherwise delegates to the plain
//!   TCP connector, so an `http://` caller (the dev-proxy) shares this client
//!   rather than needing a plaintext one.
//! - **Handlers are per-clone.** `with_handler` *replaces* rather than stacks, so
//!   the shared client installs none and each caller adds its own — the retry and
//!   status handlers in `api/client.rs`, redirect-following in `oauth.rs`. The
//!   clone keeps the pool; only the handler and the (copy-on-write) default
//!   headers differ.
//!
//! Default headers are for what every recipient should see, which is the
//! `User-Agent` and nothing else. Request-scoped identity — credentials, the
//! sticky-routing key, OpenRouter's attribution headers — is set per request by
//! the caller that knows which provider it is talking to, so it is never sent to a
//! host it was not meant for.
//!
//! **Test caveat.** A pooled connection belongs to the reactor it was opened on,
//! so a process-wide client is only safe across `#[tokio::test]` runtimes because
//! the pool is keyed by origin and each test binds a fresh ephemeral port. A test
//! that reused a fixed port across runtimes could be handed a connection whose
//! reactor is gone. A test's in-process upstream (`testing/upstream.rs`) has a pool
//! of its own instead, from a client `client_over` builds.

use std::sync::{Arc, LazyLock, OnceLock};
use std::time::Duration;

use trillium_client::{Client, KnownHeaderName, Proxy, TcpKeepalive};
use trillium_quinn::ClientQuicConfig;
use trillium_quinn::quinn::TransportConfig;
use trillium_rustls::RustlsConfig;
use trillium_tokio::ClientConfig;

/// How long an HTTP/3 connection stays silent before the client sends a QUIC PING
/// (docs/transport.md). quinn's default transport closes a connection after 30 s with
/// no packet received, and a healthy server sends none while its handler works: a
/// model that takes longer than that to its first token lost the request. A PING
/// needs an ACK, so a dead peer still times out at the idle timeout.
pub(crate) const QUIC_KEEP_ALIVE: Duration = Duration::from_secs(10);

/// This harness's `User-Agent`: its own product token followed by the transport's,
/// e.g. `efference/0.1.0 trillium-client/0.9.18`. Sent to every host, which is what
/// the header is for — it names the software making the request and nothing about
/// who is making it.
///
/// Returned as `&'static str` rather than a `HeaderValue` so it reads as the
/// string it is at a call site that wants to print or log it, and because
/// `HeaderValue`'s `&'static str` conversion borrows where its `String` one
/// allocates.
pub fn user_agent() -> &'static str {
    static USER_AGENT: LazyLock<String> = LazyLock::new(|| {
        format!(
            "efference/{} {}",
            env!("CARGO_PKG_VERSION"),
            trillium_client::USER_AGENT
        )
    });
    &USER_AGENT
}

/// The shared client, built on first use and cloned out. See the module docs for
/// why one is enough and what a caller may change on its clone.
pub fn client() -> Client {
    static CLIENT: OnceLock<Client> = OnceLock::new();
    CLIENT
        .get_or_init(|| {
            configured(Client::new_with_quic(
                RustlsConfig::<ClientConfig>::default(),
                quic_config(),
            ))
        })
        .clone()
}

/// A client over `connector`, configured as [`client`] is: a test's in-process
/// upstream (`testing/upstream.rs`), which takes the place of the network, receives
/// the requests production would send it.
#[cfg(test)]
pub(crate) fn client_over(connector: impl trillium_client::Connector) -> Client {
    configured(Client::new(connector))
}

/// trillium-quinn's default QUIC client with [`QUIC_KEEP_ALIVE`] set; the rest of
/// the transport is quinn's default, as `ClientQuicConfig::default` leaves it.
fn quic_config() -> ClientQuicConfig {
    ClientQuicConfig::default().with_transport_config(Arc::new(quic_transport()))
}

fn quic_transport() -> TransportConfig {
    let mut transport = TransportConfig::default();
    transport.keep_alive_interval(Some(QUIC_KEEP_ALIVE));
    transport
}

/// What every request this process sends carries, whatever it is sent over, and TCP
/// keepalive probing on the connections it opens (docs/transport.md): a TCP connection
/// to a peer that vanished without closing is closed by the operating system instead
/// of holding a request open indefinitely. A connector whose transport is not a TCP socket,
/// such as a test's in-process upstream, is unaffected.
fn configured(client: Client) -> Client {
    let client = client
        .with_default_header(KnownHeaderName::UserAgent, user_agent())
        .with_tcp_keepalive(TcpKeepalive::default());
    match Proxy::from_env() {
        Ok(proxy) if proxy.is_empty() => client,
        Ok(proxy) => {
            log::debug!("Using proxy: {proxy:?}");
            client.with_proxy(proxy)
        }
        Err(e) => {
            log::error!("Unable to configure client proxy: {e}");
            client
        }
    }
}

#[cfg(test)]
mod test;
