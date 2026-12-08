//! The needs-login state of a credential from a login (docs/transport.md).
//!
//! When the issuer refuses a login's refresh token, or no login is stored, the
//! connection **needs login**. The state is held in the shared cell, so every
//! session on the connection meets it at once: [`AuthValue::current`] returns
//! [`NeedsLogin`] with no I/O, and the refused refresh token is never sent again.
//! The host's renewal task ([`AuthValue::keep_renewed`]) then reads the source once
//! a minute with nothing sent anywhere for the refused login, and a different login
//! stored there — by `efference setup`, or by another host — is adopted, which
//! clears the state, as is a login made through this host ([`AuthValue::log_in`]).

use super::*;

/// How often a connection that needs login reads its source for a new login.
/// The read is local (the secret store) and sends no request, and a login stored
/// elsewhere repairs a running host within the minute.
const LOGIN_CHECK: Duration = Duration::from_secs(60);

/// The longest the renewal task waits in one step for a deadline. A tokio timer
/// runs on the monotonic clock, which a sleeping laptop does not advance, so one
/// long sleep would wake late by however long the lid was shut.
const RENEW_STEP: Duration = Duration::from_secs(15 * 60);

/// Why a connection needs login: the issuer's words (or that no login is
/// stored), and which login was refused.
#[derive(Clone, PartialEq, Eq)]
pub struct Refusal {
    /// The issuer's words, with the remedy.
    pub reason: String,
    /// What identifies the refused login in its source — the refresh token the
    /// issuer refused — or `None` when no login was stored. A stored login that
    /// differs from it is a new one. Never printed.
    refused: Option<String>,
}

impl Refusal {
    /// The issuer refused the login `refused` identifies, in its own words.
    pub fn new(reason: String, refused: Option<String>) -> Self {
        Self { reason, refused }
    }
}

/// The refused refresh token is a secret.
impl std::fmt::Debug for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Refusal")
            .field("reason", &self.reason)
            .field("refused", &self.refused.as_ref().map(|_| "[redacted]"))
            .finish()
    }
}

/// A request that was not sent because its connection needs login
/// (docs/transport.md).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NeedsLogin {
    /// The connection, as the configuration names it.
    pub connection: String,
    /// The issuer's words, with the remedy.
    pub reason: String,
}

impl std::fmt::Display for NeedsLogin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "connection {:?} needs login: {}",
            self.connection, self.reason
        )
    }
}

impl std::error::Error for NeedsLogin {}

impl AuthValue {
    /// Why the connection needs login, while it does.
    pub fn needs_login(&self) -> Option<NeedsLogin> {
        self.0
            .refusal
            .borrow()
            .as_ref()
            .map(|refusal| self.needs_login_for(refusal))
    }

    /// The needs-login state as a watch: a receiver reads it, and wakes when it
    /// enters or clears.
    pub fn watch_login(&self) -> tokio::sync::watch::Receiver<Option<Refusal>> {
        self.0.refusal.subscribe()
    }

    pub(super) fn check_login(&self) -> Result<(), NeedsLogin> {
        self.needs_login().map_or(Ok(()), Err)
    }

    pub(super) fn needs_login_for(&self, refusal: &Refusal) -> NeedsLogin {
        NeedsLogin {
            connection: self.0.connection.clone(),
            reason: refusal.reason.clone(),
        }
    }

    fn refusal(&self) -> Option<Refusal> {
        self.0.refusal.borrow().clone()
    }

    /// Enter the needs-login state on `refusal`, or stay in it. One WARN when the
    /// state is entered, and one when a different login is refused within it; a
    /// read that finds the refused login still stored changes nothing.
    pub(super) fn refuse(&self, refusal: Refusal) {
        self.0.failing.store(false, Ordering::SeqCst);
        let reason = refusal.reason.clone();
        let moved = self.0.refusal.send_if_modified(|state| match state {
            Some(held) if held.refused == refusal.refused => false,
            _ => {
                *state = Some(refusal);
                true
            }
        });
        if moved {
            log::warn!("{}: needs login: {reason}", self.label());
        }
    }

    /// Put a newly logged-in value in place and clear the needs-login state, in
    /// that order, so whatever the clearing releases reads the new value. One INFO
    /// when the state clears.
    ///
    /// Callers hold the reload lock, so a renewal that began before the login cannot
    /// store its older grant over the new one.
    fn adopt(&self, reread: Reread) {
        self.replace(reread);
        let cleared = self
            .0
            .refusal
            .send_if_modified(|state| state.take().is_some());
        if cleared {
            log::info!("{}: logged in again; requests resume", self.label());
        }
    }

    /// Take a login made through the host (docs/transport.md). `store` runs once no
    /// reload is in flight, keeps the login where the connection's source reads it, and
    /// yields what the credential then holds; the value is masked as it goes in, and the
    /// needs-login state clears, which releases waiting sessions. An error from `store`
    /// leaves the credential as it was.
    pub async fn log_in<E>(&self, store: impl FnOnce() -> Result<Reread, E>) -> Result<(), E> {
        let _guard = self.0.reloading.lock().await;
        self.adopt(store()?);
        Ok(())
    }

    /// Keep this value renewed for the host's life (`Host::keep_logins_renewed`).
    ///
    /// Renews whenever the value comes due, so a credential nobody is using stays
    /// renewed and a refused refresh token is reported at the host rather than at
    /// the next request. A value already due is renewed at once, which is what
    /// tests a stored refresh token at host launch. Deadlines are waited for in
    /// bounded steps ([`RENEW_STEP`]).
    ///
    /// While the connection needs login, the source is read every [`LOGIN_CHECK`]
    /// for a different login, with nothing sent for the refused one
    /// ([`ReloadCause::Refused`]).
    pub async fn keep_renewed(self) {
        let mut changes = self.0.refusal.subscribe();
        loop {
            if self.refusal().is_some() {
                tokio::select! {
                    () = tokio::time::sleep(LOGIN_CHECK) => self.look_for_login().await,
                    changed = changes.changed() => if changed.is_err() { return },
                }
                continue;
            }
            match self
                .renew_at()
                .map(|at| at.duration_since(SystemTime::now()))
            {
                Some(Err(_)) => {
                    // A refusal or a failure is taken by `current` itself.
                    let _ = self.current().await;
                }
                Some(Ok(wait)) => tokio::select! {
                    () = tokio::time::sleep(wait.min(RENEW_STEP)) => {}
                    changed = changes.changed() => if changed.is_err() { return },
                },
                // No deadline: nothing to renew until a refusal enters the state.
                None => {
                    if changes.changed().await.is_err() {
                        return;
                    }
                }
            }
        }
    }

    /// Read the source for a login other than the refused one, and adopt it.
    async fn look_for_login(&self) {
        let _guard = self.0.reloading.lock().await;
        let (Some(held), Some(reload)) = (self.refusal(), &self.0.reload) else {
            return;
        };
        match reload(ReloadCause::Refused(held.refused.clone())).await {
            Ok(reread) => self.adopt(reread),
            Err(ReloadError::Refused(refusal)) => self.refuse(refusal),
            Err(ReloadError::Temporary(why)) => {
                log::debug!(
                    "{}: a stored login could not be adopted yet: {why}",
                    self.label()
                );
            }
        }
    }
}
