//! OpenAI's device-code login (docs/transport.md): the flow a running host offers.
//!
//! The issuer hands out a short code; the person enters it on OpenAI's page from any
//! device while the host polls; the issuer then supplies the authorization code and the
//! PKCE pair, and the code is exchanged for tokens as the browser flow's is. No local
//! port is bound and no browser has to be on this machine.
//!
//! This is OpenAI's own flow, not RFC 8628. Its paths, bodies and status meanings are
//! read from Codex CLI's `codex-rs/login/src/device_code_auth.rs` (openai/codex
//! `47a3465a`, read 2026-12-07), and it presents the same client id and issuer as
//! [`log_in`](super::log_in).

use std::time::{Duration, SystemTime};

use anyhow::Context as _;
use serde::Deserialize;

use super::{CLIENT_ID, Grant, Issuer, grant_of};
use crate::platform::oauth::token;

const USERCODE_PATH: &str = "/api/accounts/deviceauth/usercode";
const POLL_PATH: &str = "/api/accounts/deviceauth/token";
/// The page the person opens to enter the code.
const VERIFICATION_PATH: &str = "/codex/device";
/// The `redirect_uri` the exchange names: the issuer expects this one for a device code,
/// though nothing is redirected.
const REDIRECT_PATH: &str = "/deviceauth/callback";

/// How long a code lasts when the issuer states no expiry. Codex CLI applies this to
/// every code and ignores the stated one.
const CODE_WINDOW: Duration = Duration::from_secs(15 * 60);

/// How often to poll when the issuer states no interval, and the shortest interval
/// polled at.
const DEFAULT_INTERVAL: Duration = Duration::from_secs(5);
const MIN_INTERVAL: Duration = Duration::from_secs(1);

/// A device code the issuer handed out, and what polling for it needs.
#[derive(Clone)]
pub struct DeviceCode {
    device_auth_id: String,
    /// What the person enters, like `XXXX-XXXXX`.
    pub user_code: String,
    /// Where the person enters it.
    pub verification_url: String,
    /// How often to poll.
    pub interval: Duration,
    /// When the code stops being accepted.
    pub expires_at: SystemTime,
    /// How long from the request that is.
    window: Duration,
}

/// The issuer's identifier for the login is left out.
impl std::fmt::Debug for DeviceCode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DeviceCode")
            .field("user_code", &self.user_code)
            .field("verification_url", &self.verification_url)
            .field("interval", &self.interval)
            .field("expires_at", &self.expires_at)
            .finish_non_exhaustive()
    }
}

/// Why no code was issued.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RequestError {
    /// The issuer answered `404`: it offers no device login.
    NotOffered,
    /// The request failed, or the answer was not one, with the words to show.
    Failed(String),
}

impl std::fmt::Display for RequestError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotOffered => f.write_str("OpenAI is not offering device login"),
            Self::Failed(why) => f.write_str(why),
        }
    }
}

/// Why a login that had a code ended without a grant. The words are what a client shows
/// as the login's failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ended {
    /// The code lapsed before the person finished.
    Expired,
    /// Polling or the exchange failed, with the words to show.
    Failed(String),
}

impl std::fmt::Display for Ended {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Expired => f.write_str("the code expired before the login finished"),
            Self::Failed(why) => f.write_str(why),
        }
    }
}

/// The issuer's answer to a code request. `usercode` is the spelling Codex CLI also
/// accepts; `interval` arrives as a string.
#[derive(Deserialize)]
struct CodeResponse {
    device_auth_id: String,
    #[serde(alias = "usercode")]
    user_code: String,
    #[serde(default, deserialize_with = "seconds")]
    interval: Option<u64>,
    #[serde(default)]
    expires_at: Option<String>,
}

/// Whole seconds as a string or a number.
fn seconds<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Option<u64>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Seconds {
        Text(String),
        Number(u64),
    }
    Ok(match Option::<Seconds>::deserialize(deserializer)? {
        Some(Seconds::Number(seconds)) => Some(seconds),
        Some(Seconds::Text(text)) => text.trim().parse().ok(),
        None => None,
    })
}

/// A poll that succeeded: the issuer supplies the PKCE verifier its own challenge
/// derives from.
#[derive(Deserialize)]
struct Polled {
    authorization_code: String,
    code_verifier: String,
}

/// When a code issued at `now` lapses, and how long that is: the issuer's stated expiry
/// when it is a time still ahead, else [`CODE_WINDOW`] from now.
fn window(expires_at: Option<&str>, now: SystemTime) -> (SystemTime, Duration) {
    expires_at
        .and_then(crate::inference::api::unix_from_rfc3339)
        .and_then(|seconds| u64::try_from(seconds).ok())
        .map(|seconds| SystemTime::UNIX_EPOCH + Duration::from_secs(seconds))
        .and_then(|at| {
            Some((
                at,
                at.duration_since(now)
                    .ok()
                    .filter(|ahead| !ahead.is_zero())?,
            ))
        })
        .unwrap_or((now + CODE_WINDOW, CODE_WINDOW))
}

/// `POST` a JSON body and read the status and body of the answer, whatever the status.
async fn post_json(
    http: &trillium_client::Client,
    url: &str,
    body: serde_json::Value,
) -> anyhow::Result<(u16, String)> {
    let mut conn = http
        .post(url)
        .with_request_header("content-type", "application/json")
        .with_request_header("accept", "application/json")
        .with_body(body.to_string())
        .await
        .with_context(|| format!("POST {url}"))?;
    let status = conn.status().map_or(0, u16::from);
    let body = conn.response_body().read_string().await.unwrap_or_default();
    Ok((status, body))
}

/// Ask the issuer for a device code.
pub(super) async fn request_code(issuer: &Issuer) -> Result<DeviceCode, RequestError> {
    let (http, origin) = issuer.origin();
    let (status, body) = post_json(
        &http,
        &format!("{origin}{USERCODE_PATH}"),
        serde_json::json!({ "client_id": CLIENT_ID }),
    )
    .await
    .map_err(|e| RequestError::Failed(format!("asking OpenAI for a login code: {e}")))?;
    match status {
        404 => return Err(RequestError::NotOffered),
        200..=299 => {}
        status => {
            return Err(RequestError::Failed(format!(
                "OpenAI answered the request for a login code with status {status}"
            )));
        }
    }
    let response: CodeResponse = serde_json::from_str(&body).map_err(|e| {
        RequestError::Failed(format!("OpenAI's answer to the login code request: {e}"))
    })?;
    let (expires_at, window) = window(response.expires_at.as_deref(), SystemTime::now());
    Ok(DeviceCode {
        device_auth_id: response.device_auth_id,
        user_code: response.user_code,
        verification_url: format!("{origin}{VERIFICATION_PATH}"),
        interval: response
            .interval
            .map_or(DEFAULT_INTERVAL, Duration::from_secs)
            .max(MIN_INTERVAL),
        expires_at,
        window,
    })
}

/// Poll until the person has entered `code`, then trade what the issuer returns for a
/// grant. Polling waits on tokio's clock, so a test advances it. Nothing is stored.
pub(super) async fn complete(issuer: &Issuer, code: &DeviceCode) -> Result<Grant, Ended> {
    let (http, origin) = issuer.origin();
    let deadline = tokio::time::Instant::now() + code.window;
    let polled = loop {
        let (status, body) = post_json(
            &http,
            &format!("{origin}{POLL_PATH}"),
            serde_json::json!({
                "device_auth_id": code.device_auth_id,
                "user_code": code.user_code,
            }),
        )
        .await
        .map_err(|e| Ended::Failed(format!("waiting for the login: {e}")))?;
        match status {
            200..=299 => {
                break serde_json::from_str::<Polled>(&body).map_err(|e| {
                    Ended::Failed(format!("OpenAI's answer to the login poll: {e}"))
                })?;
            }
            // Not entered yet.
            403 | 404 => {}
            status => {
                return Err(Ended::Failed(format!(
                    "OpenAI ended the login with status {status}"
                )));
            }
        }
        let now = tokio::time::Instant::now();
        if now >= deadline {
            return Err(Ended::Expired);
        }
        tokio::time::sleep(code.interval.min(deadline - now)).await;
    };

    let tokens = token::exchange_code(
        &http,
        &format!("{origin}/oauth/token"),
        token::CodeExchange {
            code: &polled.authorization_code,
            redirect_uri: &format!("{origin}{REDIRECT_PATH}"),
            client_id: CLIENT_ID,
            code_verifier: &polled.code_verifier,
            resource: None,
        },
    )
    .await
    .map_err(|e| Ended::Failed(format!("exchanging the authorization code: {e}")))?;
    grant_of(tokens).map_err(|e| Ended::Failed(format!("the new access token: {e}")))
}

#[cfg(test)]
mod test;
