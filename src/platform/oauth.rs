//! A generic OAuth 2.1 public client (docs/mcp-auth.md).
//!
//! Nothing in this module knows about MCP. That is the point: the MCP
//! authorization spec is "OAuth 2.1 with a selected subset of features", and
//! the subset is all standards-track — RFC 9728 protected-resource metadata,
//! RFC 8414 / OIDC authorization-server metadata, RFC 7636 PKCE, RFC 7591
//! dynamic registration, RFC 8707 resource indicators, RFC 9207 issuer
//! identification. What is MCP-specific is *when* the dance runs and what the
//! resource indicator points at, and that lives in `crate::tools::mcp::auth`.
//!
//! The interface is drawn so this half knows nothing of MCP. Keep MCP types out of it.
//!
//! ## Public client
//!
//! efference is a *public* OAuth client: it is a distributed binary, so any
//! secret it shipped would be in every copy on every machine and would not be
//! a secret. So `token_endpoint_auth_method` is `none`, there is no client
//! authentication at the token endpoint, and PKCE carries the entire
//! per-authorization security burden — which is why [`pkce`] refuses to
//! proceed against a server that does not advertise `S256` support rather
//! than falling back to anything weaker.

use trillium_client::Client as HttpClient;
use trillium_redirect::client::FollowRedirects;

/// The client for requests that carry a secret in their body: the token
/// exchange, the refresh, and dynamic registration.
///
/// It does not follow redirects. A `307` or `308` makes a following client
/// replay the body at the `Location`, which would send the authorization code
/// and PKCE verifier, or the refresh token, to wherever the endpoint pointed.
/// A `3xx` here is returned as an ordinary response, so the caller's rejection
/// path reports its status (docs/mcp-auth.md).
pub fn http_client() -> HttpClient {
    crate::platform::http::client()
}

/// The client for metadata discovery GETs.
///
/// Discovery endpoints commonly answer `30x`, so this client follows up to ten
/// hops, and never from `https` to `http`. A hop may change origin, so
/// [`metadata::Discovery`] runs the transport rule on the URL a response came
/// from, not only on the one it started at. Requests with a secret in the body
/// use [`http_client`] instead.
pub fn following_client() -> HttpClient {
    http_client().with_handler(FollowRedirects::new())
}

pub mod authorize;
pub mod loopback;
pub mod metadata;
pub mod pkce;
pub mod register;
pub mod token;

#[cfg(test)]
mod testing;
