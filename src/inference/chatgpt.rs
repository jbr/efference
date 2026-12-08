//! The ChatGPT subscription grant: logging in, storing it, and refreshing it
//! (docs/transport.md, docs/secrets.md).
//!
//! `auth = { kind = "codex-cache" }` reads the token Codex CLI keeps, which
//! makes Codex CLI the only thing that can renew it. This is the other half:
//! efference runs the authorization dance itself and holds the result, so a
//! user with no Codex install — or one whose Codex keeps its login in the
//! keyring, where there is no file to read — has a way in, and so does a host
//! that has to renew unattended.
//!
//! The grant is efference's own. A refresh may return a **new** refresh token,
//! so refreshing *Codex's* grant would leave its `auth.json` holding a dead
//! one: efference would work and `codex` would break. Two grants under the same
//! client id are the ordinary "logged in from another computer" case, so
//! establishing a separate one keeps the two independent.
//!
//! Every fixed value here is read from Codex CLI's own login server
//! (`codex-rs/login/`), because OpenAI issues no client id to third parties —
//! the public one below is what Codex, opencode, and pi all present.
//!
//! [`crate::platform::oauth`] holds the protocol; this holds one issuer's choices. A running
//! host logs a connection in with the issuer's device-code flow (`device.rs`); `log_in`
//! is the browser flow `efference setup` runs.

use std::time::{Duration, SystemTime};

use crate::inference::api::Reread;
use crate::platform::oauth::token::Tokens;
use crate::platform::oauth::{authorize, loopback, pkce, token};
use crate::platform::secrets::Secrets;

/// The issuer every request here goes to.
const ISSUER: &str = "https://auth.openai.com";

/// OpenAI issues no client id to third-party harnesses; this is Codex CLI's
/// public one, which is what the redirect URIs below are registered against.
/// A public client, so there is no secret and PKCE carries the whole burden.
const CLIENT_ID: &str = "app_EMoamEEZ73f0CkXaXp7hrann";

/// Both ports are *registered* redirect URIs, not a preference and a
/// workaround: Codex falls back from the first to the second and builds its
/// `redirect_uri` from whichever it bound, so the issuer exact-matches either.
const PORTS: [u16; 2] = [1455, 1457];

/// Dictated by the registration, not chosen here.
const CALLBACK_PATH: &str = "/auth/callback";

/// The registered URIs say `localhost` while the listener binds `127.0.0.1`.
/// The issuer compares the *spelling*, so this is not interchangeable with the
/// address (docs/transport.md).
const REDIRECT_HOST: &str = "localhost";

/// What Codex asks for, and what the granted scopes on a live token were
/// measured to be. Narrower would be a different grant than the one the
/// registered redirect URIs are for.
const SCOPE: &str = "openid profile email offline_access api.connectors.read api.connectors.invoke";

/// Refresh once the access token is within this of expiring, rather than after
/// a rejection: the token carries its own `exp` (ten days, as issued), so the
/// deadline is known without asking anyone.
const REFRESH_WITHIN: Duration = Duration::from_secs(60 * 60);

/// A stored ChatGPT grant (docs/secrets.md): the tokens plus the account the
/// Codex backend requires on every request.
///
/// Held under `oauth:<connection>` rather than `inference:<connection>`,
/// because that name means a bare secret and this is a JSON record — a
/// distinction a person reading the store should not have to guess at.
#[derive(serde::Serialize, serde::Deserialize)]
pub struct Grant {
    /// Checked before the grant is used: a refresh token is only good at the
    /// issuer that minted it.
    pub issuer: String,
    pub tokens: Tokens,
    /// `chatgpt_account_id`, read from the access token's claims at login.
    /// Rides `ChatGPT-Account-ID` on every request and is stable across a
    /// refresh of the same login, so it is stored rather than re-derived.
    pub account_id: String,
    /// `chatgpt_plan_type` at the time of login, for the boot line. Advisory:
    /// a plan can change without a new login.
    pub plan: Option<String>,
}

/// Never the tokens.
impl std::fmt::Debug for Grant {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Grant")
            .field("issuer", &self.issuer)
            .field("tokens", &self.tokens)
            .field("account_id", &self.account_id)
            .field("plan", &self.plan)
            .finish()
    }
}

mod device;
pub use device::{DeviceCode, Ended, RequestError};
mod source;
pub use source::LoginSource;

impl Grant {
    /// Load the grant stored for `connection`, or `None` if there is none.
    pub fn load(secrets: &Secrets, connection: &str) -> Result<Option<Self>, String> {
        let name = crate::platform::secrets::oauth_name(connection);
        let Some(json) = secrets.get(&name).map_err(|e| e.to_string())? else {
            return Ok(None);
        };
        // A record that does not parse is an error, not "no grant": the latter
        // would quietly start a browser dance and overwrite it.
        serde_json::from_str(&json)
            .map(Some)
            .map_err(|e| format!("`{name}` is not readable as a stored grant: {e}"))
    }

    pub fn save(&self, secrets: &Secrets, connection: &str) -> Result<(), String> {
        let json = serde_json::to_string(self).map_err(|e| e.to_string())?;
        secrets
            .set(&crate::platform::secrets::oauth_name(connection), &json)
            .map_err(|e| e.to_string())
    }

    /// Whether the access token is at or past the point where it should be
    /// renewed. A token with no stated expiry is taken as current: no expiry
    /// was supplied, and guessing would refresh on every request.
    pub fn needs_refresh(&self) -> bool {
        self.renew_at().is_some_and(|at| at <= SystemTime::now())
    }

    /// When the access token enters its renewal window, or `None` for a token
    /// with no stated expiry.
    pub fn renew_at(&self) -> Option<SystemTime> {
        self.tokens
            .expires_at()
            .map(|at| at.checked_sub(REFRESH_WITHIN).unwrap_or(at))
    }

    /// What the connection's credential holds for this grant: the header value, the
    /// account it is for, and when it is due for renewal.
    pub fn reread(&self) -> Reread {
        Reread {
            value: crate::record::log::Provider::OpenAICodex
                .auth_header_value(self.tokens.access_token()),
            account: Some(self.account_id.clone()),
            renew_at: self.renew_at(),
        }
    }
}

/// The `https://api.openai.com/auth` claim block, which contains the account and
/// plan. Read from the access token rather than the id token: the id token
/// lives one hour where the access token lives days, so a stored grant's id
/// token is expired long before its access token is.
#[derive(serde::Deserialize)]
struct AuthClaims {
    chatgpt_account_id: String,
    chatgpt_plan_type: Option<String>,
}

/// The claims of a JWT, **without verifying its signature**.
///
/// Verification would be the issuer's job and is not what this is for: the
/// token is not a credential being *accepted* here, it is one this process just
/// received over TLS from the issuer and is about to send back. What is read
/// out of it — the account id, the expiry — is used to address and schedule,
/// and a forged value would only break this client's own requests.
fn claims<T: serde::de::DeserializeOwned>(jwt: &str, at: &str) -> Result<T, String> {
    let payload = jwt.split('.').nth(1).ok_or("not a JWT")?;
    let bytes = base64_url_decode(payload)?;
    let value: serde_json::Value =
        serde_json::from_slice(&bytes).map_err(|e| format!("unreadable JWT claims: {e}"))?;
    let claim = value.get(at).ok_or_else(|| format!("no `{at}` claim"))?;
    serde_json::from_value(claim.clone()).map_err(|e| format!("unreadable `{at}` claim: {e}"))
}

/// Base64url without padding, which is what a JWT segment is.
fn base64_url_decode(segment: &str) -> Result<Vec<u8>, String> {
    use base64::Engine as _;
    base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(segment)
        .map_err(|e| format!("undecodable JWT segment: {e}"))
}

/// The account and plan an access token names.
fn account_of(access_token: &str) -> Result<(String, Option<String>), String> {
    let auth: AuthClaims = claims(access_token, "https://api.openai.com/auth")?;
    Ok((auth.chatgpt_account_id, auth.chatgpt_plan_type))
}

/// Run the authorization dance and return the grant, without storing it.
///
/// `open_browser` is handed the authorization URL. It is a parameter rather
/// than a call so that a caller with a terminal can print the URL instead, and
/// so a test never opens anything.
pub async fn log_in(
    open_browser: impl FnOnce(&str) -> Result<(), String>,
) -> Result<Grant, String> {
    // Bound before the URL is built: the redirect URI has to name the port that
    // is actually listening, and both requests must carry it byte-identically.
    //
    // Deliberately not Codex's contention handling, which sends a *cancel* to
    // whatever holds 1455 and takes it over. That is one Codex login server
    // displacing another; aimed at a `codex login` the operator is running, it
    // would cancel their real login.
    let listener = loopback::listen_at(&PORTS, CALLBACK_PATH)
        .map_err(|e| format!("{e}. Close whatever is using port 1455 or 1457 and try again"))?;
    let redirect_uri = listener.redirect_uri_for(REDIRECT_HOST);

    let pkce = pkce::Pkce::generate();
    let state = pkce::random_token();
    let url = authorize_url(&redirect_uri, &pkce, &state);
    open_browser(&url)?;

    let params = listener
        .wait()
        .await
        .map_err(|e| format!("waiting for the browser redirect: {e}"))?;
    let authorized = authorize::Pending::to_known_issuer(
        ISSUER,
        &redirect_uri,
        state,
        pkce,
        Some(SCOPE.to_string()),
    )
    .validate(&params)
    .map_err(|e| format!("the authorization response was rejected: {e}"))?;

    let http = crate::platform::oauth::http_client();
    let tokens = token::exchange_code(
        &http,
        &format!("{ISSUER}/oauth/token"),
        token::CodeExchange {
            code: &authorized.code,
            redirect_uri: &redirect_uri,
            client_id: CLIENT_ID,
            code_verifier: &authorized.code_verifier,
            // This issuer has one audience and takes no resource indicator.
            resource: None,
        },
    )
    .await
    .map_err(|e| format!("exchanging the authorization code: {e}"))?;

    grant_of(tokens)
}

/// The grant for tokens this issuer just returned: the account and plan are read off
/// the access token.
fn grant_of(tokens: Tokens) -> Result<Grant, String> {
    let (account_id, plan) = account_of(tokens.access_token())?;
    Ok(Grant {
        issuer: ISSUER.to_string(),
        tokens,
        account_id,
        plan,
    })
}

/// The authorization URL, with the parameters this issuer requires beyond the
/// standard set. Split out so the query can be asserted without a browser.
fn authorize_url(redirect_uri: &str, pkce: &pkce::Pkce, state: &str) -> String {
    let query = trillium_client::url::form_urlencoded::Serializer::new(String::new())
        .append_pair("response_type", "code")
        .append_pair("client_id", CLIENT_ID)
        .append_pair("redirect_uri", redirect_uri)
        .append_pair("scope", SCOPE)
        .append_pair("code_challenge", pkce.challenge())
        .append_pair("code_challenge_method", "S256")
        .append_pair("id_token_add_organizations", "true")
        .append_pair("codex_cli_simplified_flow", "true")
        .append_pair("state", state)
        .finish();
    format!("{ISSUER}/oauth/authorize?{query}")
}

/// Where requests to the issuer are sent: OpenAI's, or in a test a scripted one
/// (process/testing.md). A stored grant's own `issuer` is checked against
/// [`ISSUER`] either way; this only addresses the request.
#[derive(Clone, Default)]
pub struct Issuer {
    /// The client and origin a test pointed this at, in place of OpenAI's.
    #[cfg(test)]
    scripted: Option<(trillium_client::Client, String)>,
}

impl Issuer {
    /// `auth.openai.com`, through the client for requests with a secret in the body.
    pub fn openai() -> Self {
        Self::default()
    }

    /// A scripted issuer answering at `origin` (no trailing slash) through `http`.
    #[cfg(test)]
    pub(crate) fn scripted(http: trillium_client::Client, origin: String) -> Self {
        Self {
            scripted: Some((http, origin)),
        }
    }

    /// The client and the origin requests to the issuer go to.
    // `self` is read only in a test build, where an issuer can be scripted.
    #[cfg_attr(not(test), allow(clippy::unused_self))]
    fn origin(&self) -> (trillium_client::Client, String) {
        #[cfg(test)]
        if let Some((http, origin)) = &self.scripted {
            return (http.clone(), origin.clone());
        }
        (crate::platform::oauth::http_client(), ISSUER.to_string())
    }

    /// The client and the token endpoint a refresh goes to.
    fn token_endpoint(&self) -> (trillium_client::Client, String) {
        let (http, origin) = self.origin();
        (http, format!("{origin}/oauth/token"))
    }
}

/// Why a refresh produced no grant (docs/transport.md).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RefreshError {
    /// The issuer refused the refresh token itself; only a new login repairs that. The
    /// issuer's words, without the remedy, which the caller names for its connection.
    Refused(String),
    /// Anything else, which may pass on its own: no answer, a 429 or 5xx, any
    /// other 400, a body that does not parse.
    Temporary(String),
}

impl std::fmt::Display for RefreshError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Refused(why) | Self::Temporary(why) => f.write_str(why),
        }
    }
}

/// Whether the token endpoint refused the refresh token itself rather than the
/// moment: a 401; or an error code naming the refresh token as expired, reused or
/// invalidated; or a 400 with `invalid_grant`. Codes compare without regard to
/// case. This is Codex CLI's rule (`codex-rs/login/src/auth/manager.rs`,
/// `classify_refresh_token_failure`, read 2026-12-07). A 429 and every other 4xx
/// fall outside it (docs/transport.md).
fn refuses_the_login(rejected: &token::Rejected) -> bool {
    let code = rejected.code.as_deref().map(str::to_ascii_lowercase);
    rejected.status == 401
        || matches!(
            code.as_deref(),
            Some("refresh_token_expired" | "refresh_token_reused" | "refresh_token_invalidated")
        )
        || (rejected.status == 400 && code.as_deref() == Some("invalid_grant"))
}

/// Trade the stored grant's refresh token for a fresh one and store it.
///
/// This issuer takes **JSON** here, though its authorization-code exchange is
/// form-encoded ([`token::refresh_json`]). A response may carry a new refresh
/// token, which is why this grant is efference's own and never Codex's.
pub async fn refresh(
    issuer: &Issuer,
    secrets: &Secrets,
    connection: &str,
    grant: &Grant,
) -> Result<Grant, RefreshError> {
    if grant.issuer != ISSUER {
        return Err(RefreshError::Refused(format!(
            "the stored grant was issued by {}, not {ISSUER}",
            grant.issuer
        )));
    }
    let (http, endpoint) = issuer.token_endpoint();
    let tokens = token::refresh_json(&http, &endpoint, &grant.tokens, CLIENT_ID)
        .await
        .map_err(|e| match e.downcast_ref::<token::Rejected>() {
            Some(rejected) if refuses_the_login(rejected) => RefreshError::Refused(format!(
                "OpenAI refused the ChatGPT login ({})",
                rejected.detail()
            )),
            _ => RefreshError::Temporary(format!("refreshing the ChatGPT grant: {e}")),
        })?;

    // Re-read from the new token rather than carried over: a refresh is where
    // a plan change would show up, and the account is asserted afresh instead
    // of assumed.
    let (account_id, plan) = account_of(tokens.access_token())
        .map_err(|e| RefreshError::Temporary(format!("the refreshed access token: {e}")))?;
    let refreshed = Grant {
        issuer: grant.issuer.clone(),
        tokens,
        account_id,
        plan,
    };
    refreshed
        .save(secrets, connection)
        .map_err(RefreshError::Temporary)?;
    Ok(refreshed)
}

#[cfg(test)]
mod test;

/// Building a grant without the issuer, for tests elsewhere in the crate that
/// need a connection with one. Kept beside the type it constructs so the stored
/// shape has a single definition.
#[cfg(test)]
pub(crate) mod test_support {
    use super::*;

    /// An access token carrying the claims a grant is built from. Unsigned: the
    /// claims are read, never verified ([`claims`]).
    pub(crate) fn access_token(account: &str, plan: &str) -> String {
        use base64::Engine as _;
        let claims = serde_json::json!({
            "https://api.openai.com/auth": {
                "chatgpt_account_id": account,
                "chatgpt_plan_type": plan,
            }
        });
        let payload = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(claims.to_string());
        format!("header.{payload}.signature")
    }

    /// Store a grant for `connection` whose access token is current.
    pub(crate) fn store_grant(secrets: &Secrets, connection: &str, access_token: &str) {
        store(
            secrets,
            connection,
            Stored {
                access_token,
                refresh_token: "rt",
                account: "acct-7",
                expires_in: Duration::from_secs(60 * 60 * 24),
            },
        );
    }

    /// The parts of a stored grant that a test sets.
    #[derive(Clone, Copy)]
    pub(crate) struct Stored<'a> {
        pub(crate) access_token: &'a str,
        pub(crate) refresh_token: &'a str,
        pub(crate) account: &'a str,
        /// How long from now the access token expires; inside [`REFRESH_WITHIN`] the
        /// grant is due for a refresh.
        pub(crate) expires_in: Duration,
    }

    /// Store a grant for `connection` with the parts `stored` names.
    pub(crate) fn store(secrets: &Secrets, connection: &str, stored: Stored<'_>) {
        let expires_at = (SystemTime::now() + stored.expires_in)
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let grant: Grant = serde_json::from_value(serde_json::json!({
            "issuer": ISSUER,
            "tokens": {
                "access_token": stored.access_token,
                "token_type": "Bearer",
                "refresh_token": stored.refresh_token,
                "scope": SCOPE,
                "expires_at": expires_at,
            },
            "account_id": stored.account,
            "plan": "plus",
        }))
        .expect("the stored shape");
        grant.save(secrets, connection).expect("saved");
    }

    /// The cell a host loads for the ChatGPT login of `connection` from `secrets`,
    /// loaded while none is stored there: it needs login until a grant is stored and
    /// the cell's renewal task ([`AuthValue::keep_renewed`]) reads it. A current grant is
    /// adopted without a refresh; the issuer refuses every connection, so a refresh a
    /// test did not mean to cause fails in process rather than reaching OpenAI.
    ///
    /// [`AuthValue::keep_renewed`]: crate::inference::api::AuthValue::keep_renewed
    pub(crate) fn needing_login(
        secrets: &std::sync::Arc<Secrets>,
        connection: &str,
    ) -> crate::inference::api::AuthValue {
        let issuer = Issuer::scripted(
            crate::inference::testing::refusing_http(),
            crate::inference::testing::refusing_url(""),
        );
        let source = LoginSource::new(secrets.clone(), connection, issuer);
        let (_, auth) =
            crate::inference::credential::chatgpt_login(connection, &source).expect("loads");
        assert!(auth.needs_login().is_some(), "no login is stored yet");
        auth
    }

    /// The issuer's answer to a refresh: a token response naming `access_token` and
    /// `refresh_token`, valid for `expires_in`.
    pub(crate) fn token_response(
        access_token: &str,
        refresh_token: &str,
        expires_in: Duration,
    ) -> String {
        serde_json::json!({
            "access_token": access_token,
            "refresh_token": refresh_token,
            "token_type": "Bearer",
            "expires_in": expires_in.as_secs(),
        })
        .to_string()
    }
}
