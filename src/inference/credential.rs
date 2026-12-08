//! Reading a connection's credential from its declared source (docs/transport.md).

use super::*;
use crate::config::user_config::AuthConfig;
use crate::inference::api::{AuthHeaders, Refusal, ReloadCause, ReloadError};

pub(super) fn load_credential(
    name: &str,
    provider: Provider,
    base: Option<String>,
    auth: AuthConfig,
    host_cwd: &Path,
    host_env: &EnvSnapshot,
    secrets: &Arc<Secrets>,
) -> Result<Credential, String> {
    let mut login = None;
    let (token, label, auth_value) = match auth {
        AuthConfig::Keychain { name: item } => {
            let item = crate::platform::secrets::inference_name(item.as_deref().unwrap_or(name));
            let token = secrets
                .get(&item)
                .map_err(|error| error.to_string())?
                .ok_or_else(|| format!("{} has no `{item}`", secrets.describe()))?;
            // The store is outside this process, so an operator who replaces the
            // item repairs a running host (docs/transport.md).
            let (store, key) = (secrets.clone(), item.clone());
            let reload: Reload = api::sync_reload(move || {
                match store.get(&key).map_err(|error| error.to_string())? {
                    Some(token) => Ok(provider.auth_header_value(&token)),
                    None => Err(format!("{} has no `{key}`", store.describe())),
                }
            });
            let value = AuthValue::reloadable(provider, provider.auth_header_value(&token), reload);
            (token, "keychain".to_string(), value)
        }
        // No reloader: the value comes from the environment captured when the
        // host started, which nothing outside the process can change, so a
        // re-read would return the same bytes forever (docs/transport.md).
        AuthConfig::Env { key } => {
            let token = host_env
                .get(&key)
                .ok_or_else(|| format!("host environment has no {key}"))?
                .to_string();
            let value = AuthValue::fixed(provider.auth_header_value(&token), None);
            (token, key, value)
        }
        AuthConfig::Oauth { name: item } => {
            if provider != Provider::OpenAICodex {
                return Err(format!(
                    "auth kind oauth has no issuer for provider {provider}; only openai-codex \
                     has one today"
                ));
            }
            let item = item.unwrap_or_else(|| name.to_string());
            let source =
                chatgpt::LoginSource::new(secrets.clone(), &item, chatgpt::Issuer::openai());
            let (token, value) = chatgpt_login(name, &source)?;
            login = Some(source);
            (token, format!("oauth:{item}"), value)
        }
        AuthConfig::CodexCache => {
            if provider != Provider::OpenAICodex {
                return Err("auth kind codex-cache requires provider openai-codex".to_string());
            }
            let read = |name: &str| host_env.get(name).map(str::to_string);
            let (token, account) = api::codex_cached_credentials(host_cwd, &read)
                .map_err(|error| format!("could not load Codex cache: {error}"))?;
            // Codex CLI rewrites the file on its own refresh, so re-reading it is
            // how a host outlives an expired token: the operator runs `codex
            // login` and the next attempt carries the new token, with the account
            // the file names beside it.
            let (cwd, env) = (host_cwd.to_path_buf(), host_env.clone());
            let reload: Reload = Box::new(move |_| {
                let read = |name: &str| env.get(name).map(str::to_string);
                let reread = api::codex_cached_credentials(&cwd, &read)
                    .map_err(|error| {
                        ReloadError::Temporary(format!(
                            "could not re-read the Codex cache: {error}"
                        ))
                    })
                    .map(|(token, account)| Reread {
                        value: provider.auth_header_value(&token),
                        account: Some(account),
                        renew_at: None,
                    });
                Box::pin(async move { reread })
            });
            let value = AuthValue::reloadable(provider, provider.auth_header_value(&token), reload)
                .with_account(Some(account));
            (token, "Codex cache".to_string(), value)
        }
    };
    let endpoint =
        Endpoint::from_cell(provider, auth_value, base).map_err(|error| error.to_string())?;
    Ok(Credential {
        endpoint,
        secret_values: vec![(format!("{name} ({label})"), token)],
        login,
    })
}

/// The `oauth` kind's cell for `connection`, from the grant stored under `item`,
/// with the bare access token for the masker (empty when none is stored).
///
/// The grant is refreshed by the reloader rather than here: loading a registry is
/// synchronous and happens in offline verbs too, and a launch is not the place to
/// discover the issuer is unreachable. The first request past `renew_at` refreshes
/// it (`AuthValue::current`), and a host renews it idle (docs/transport.md).
///
/// With no grant stored, the connection needs login from the start rather than
/// failing to load: a host starts, and a login stored later is adopted. A stored
/// record that does not parse still fails here, since a corrupt record is not a
/// login problem.
pub(super) fn chatgpt_login(
    connection: &str,
    source: &chatgpt::LoginSource,
) -> Result<(String, AuthValue), String> {
    let provider = Provider::OpenAICodex;
    let reload = chatgpt_reload(connection, source);
    let Some(grant) = source.load()? else {
        let value =
            AuthValue::awaiting_login(provider, connection, nothing_stored(connection), reload);
        return Ok((String::new(), value));
    };
    let token = grant.tokens.access_token().to_string();
    let initial = AuthHeaders {
        value: provider.auth_header_value(&token),
        account: Some(grant.account_id.clone()),
    };
    let value = AuthValue::login(provider, connection, initial, grant.renew_at(), reload);
    Ok((token, value))
}

/// The refusal of a connection with no grant stored.
fn nothing_stored(connection: &str) -> Refusal {
    Refusal::new(
        format!(
            "no ChatGPT login stored for {connection:?}; run `efference connection {connection} \
             login` to log in"
        ),
        None,
    )
}

/// What follows the issuer's words in the reason a refused login gives.
fn log_in_again(connection: &str) -> String {
    format!("run `efference connection {connection} login` to log in again")
}

/// The `oauth` re-read (docs/transport.md). It reads the stored grant first:
/// another host process, or `efference setup`, may have stored a fresh grant
/// already, and refreshing would rotate a token that did not need it. Then it
/// refreshes when the cause calls for it — a deadline reached, or a rejection of
/// the very token stored — and, after a refusal, adopts only a grant whose refresh
/// token is not the refused one, sending nothing for that one.
fn chatgpt_reload(connection: &str, source: &chatgpt::LoginSource) -> Reload {
    let provider = Provider::OpenAICodex;
    let (connection, source) = (connection.to_string(), source.clone());
    Box::new(move |cause| {
        let (connection, source) = (connection.clone(), source.clone());
        Box::pin(async move {
            let Some(stored) = source.load().map_err(ReloadError::Temporary)? else {
                return Err(ReloadError::Refused(nothing_stored(&connection)));
            };
            let refresh = match &cause {
                ReloadCause::Due => stored.needs_refresh(),
                ReloadCause::Rejected(sent) => {
                    *sent == provider.auth_header_value(stored.tokens.access_token())
                        || stored.needs_refresh()
                }
                ReloadCause::Refused(refused) => {
                    if refused.is_some() && refused.as_deref() == stored.tokens.refresh_token() {
                        return Err(ReloadError::Refused(Refusal::new(
                            "the refused ChatGPT login is still the one stored".to_string(),
                            refused.clone(),
                        )));
                    }
                    stored.needs_refresh()
                }
            };
            let grant = if refresh {
                source.refresh(&stored).await.map_err(|error| match error {
                    chatgpt::RefreshError::Refused(reason) => ReloadError::Refused(Refusal::new(
                        format!("{reason}; {}", log_in_again(&connection)),
                        stored.tokens.refresh_token().map(str::to_string),
                    )),
                    chatgpt::RefreshError::Temporary(why) => ReloadError::Temporary(why),
                })?
            } else {
                stored
            };
            Ok(grant.reread())
        })
    })
}

#[cfg(test)]
mod test;
