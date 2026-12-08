//! The host's logins (docs/transport.md): each connection whose credential comes from a
//! login is kept renewed under the host's `Swansong`, every hosted session's
//! `needs_login` topic moves when one enters or leaves the needs-login state, and a
//! login is made through the host with OpenAI's device-code flow.

use super::*;
use crate::inference::chatgpt::{DeviceCode, RequestError};
use crate::inference::{ConnectionInventory, PendingLogin};
use crate::record::log::Timestamp;
use crate::session::needs_login::{HostLogins, LoginSlot};

/// Why a login was not started.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum StartRefused {
    /// No connection has this name.
    NoSuchConnection,
    /// The connection's credential is not a login, with the `kind` of its `auth` line.
    NotALogin(&'static str),
    /// The connection is an `oauth` one that cannot log in now: it is disabled, or its
    /// credential did not load.
    Unavailable(String),
    /// The issuer offers no device login.
    NotOffered,
    /// The issuer could not be asked, or answered something else, with the words to show.
    Failed(String),
}

/// Why a login was not cancelled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CancelRefused {
    NoSuchConnection,
    /// No login is pending on the connection.
    NotPending,
}

/// Why a login's task stopped before it stored the login.
enum Stop {
    /// A cancel or a later attempt took the attempt's place.
    Superseded,
    Failed(String),
}

impl Host {
    /// Keep every connection whose credential comes from a login renewed for this host's
    /// life ([`AuthValue::keep_renewed`]), and touch every hosted session each time one
    /// enters or leaves the needs-login state, as the update check does for its notice
    /// (`update_check.rs`). A connection that needs login as the host starts — none is
    /// stored — is logged once here; later entries are logged by the cell.
    ///
    /// [`AuthValue::keep_renewed`]: crate::inference::api::AuthValue::keep_renewed
    pub fn keep_logins_renewed(self: &Arc<Self>) {
        for LoginSlot { name, auth, .. } in self.logins.iter() {
            match auth.needs_login() {
                Some(needs) => log::warn!("{name}: needs login: {}", needs.reason),
                None => log::info!(
                    "{name}: renewing its credential ahead of expiry while the host runs"
                ),
            }
            // Subscribed before the renewal starts, so a refusal at its first read
            // is passed to the sessions.
            let mut changes = auth.watch_login();
            let host = Arc::downgrade(self);
            tokio::spawn(self.swansong.interrupt(async move {
                while changes.changed().await.is_ok() {
                    let Some(host) = host.upgrade() else {
                        return;
                    };
                    host.touch_sessions();
                }
            }));
            tokio::spawn(self.swansong.interrupt(auth.clone().keep_renewed()));
        }
    }

    /// Wake every hosted session's topic watcher, for host state each one publishes.
    pub(crate) fn touch_sessions(&self) {
        let sessions: Vec<Arc<Session>> = self
            .sessions
            .lock()
            .unwrap()
            .hosted_iter()
            .map(|(_, hosted)| Arc::clone(&hosted.session))
            .collect();
        for session in sessions {
            session.touch_state();
        }
    }

    /// The connection inventory (`GET /inference`): the registry's rows, with each login's
    /// pending code and last failure, which the host holds.
    pub(crate) fn inventory(&self) -> Vec<ConnectionInventory> {
        let mut rows = self.inference.inventory();
        for row in &mut rows {
            if let Some(slot) = self.logins.get(&row.name) {
                row.pending_login = slot.pending();
                row.login_failure = slot.failure();
            }
        }
        rows
    }

    /// Start a login on `connection` with the device-code flow, or answer the one
    /// already pending (docs/transport.md). A connection that does not need login may be
    /// logged in again, which is how someone changes account. The task that waits for the
    /// code lives under the host's `Swansong`.
    pub(crate) async fn start_login(
        self: &Arc<Self>,
        connection: &str,
    ) -> Result<PendingLogin, StartRefused> {
        let kind = self
            .inference
            .auth_kind(connection)
            .ok_or(StartRefused::NoSuchConnection)?;
        if kind != "oauth" {
            return Err(StartRefused::NotALogin(kind));
        }
        let Some(slot) = self.logins.get(connection) else {
            let why = match self.inference.endpoint(connection) {
                Err(error) => error.to_string(),
                Ok(_) => format!("connection {connection:?} has no login to make"),
            };
            return Err(StartRefused::Unavailable(why));
        };
        let _starting = slot.starting.lock().await;
        if let Some(pending) = slot.pending() {
            return Ok(pending);
        }
        let code = slot
            .source
            .request_code()
            .await
            .map_err(|error| match error {
                RequestError::NotOffered => StartRefused::NotOffered,
                RequestError::Failed(why) => StartRefused::Failed(why),
            })?;
        let view = pending_login(&code);
        let (logins, host) = (Arc::clone(&self.logins), Arc::downgrade(self));
        let name = connection.to_string();
        slot.begin(view.clone(), |attempt| {
            tokio::spawn(
                self.swansong
                    .interrupt(wait_for_login(logins, host, name, attempt, code)),
            )
            .abort_handle()
        });
        log::info!("{connection}: a login started; waiting for its code to be entered");
        self.touch_sessions();
        Ok(view)
    }

    /// Cancel the login pending on `connection`.
    pub(crate) fn cancel_login(&self, connection: &str) -> Result<(), CancelRefused> {
        if self.inference.auth_kind(connection).is_none() {
            return Err(CancelRefused::NoSuchConnection);
        }
        let cancelled = self.logins.get(connection).is_some_and(LoginSlot::cancel);
        if !cancelled {
            return Err(CancelRefused::NotPending);
        }
        log::info!("{connection}: the login was cancelled");
        self.touch_sessions();
        Ok(())
    }
}

/// What a client shows of `code`.
fn pending_login(code: &DeviceCode) -> PendingLogin {
    PendingLogin {
        verification_url: code.verification_url.clone(),
        user_code: code.user_code.clone(),
        expires_at: Timestamp(
            code.expires_at
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |since| since.as_millis() as u64),
        ),
    }
}

/// The task behind one login attempt: wait for the code to be entered, store the login,
/// put it in the connection's credential, and say so to the sessions.
async fn wait_for_login(
    logins: Arc<HostLogins>,
    host: std::sync::Weak<Host>,
    connection: String,
    attempt: u64,
    code: DeviceCode,
) {
    let Some(slot) = logins.get(&connection) else {
        return;
    };
    let outcome = match slot.source.complete(&code).await {
        Ok(grant) => slot
            .auth
            .log_in(|| {
                if !slot.claim(attempt) {
                    return Err(Stop::Superseded);
                }
                slot.source
                    .store(&grant)
                    .map_err(|why| Stop::Failed(format!("storing the login: {why}")))?;
                Ok(grant.reread())
            })
            .await
            .map(|()| grant.plan),
        Err(ended) => Err(Stop::Failed(ended.to_string())),
    };
    match outcome {
        Ok(plan) => log::info!(
            "{connection}: logged in through the host{}",
            plan.map_or_else(String::new, |plan| format!(" (plan {plan})"))
        ),
        Err(Stop::Superseded) => return,
        Err(Stop::Failed(why)) => {
            if !slot.failed(attempt, why.clone()) {
                return;
            }
            log::warn!("{connection}: the login did not complete: {why}");
        }
    }
    if let Some(host) = host.upgrade() {
        host.touch_sessions();
    }
}
