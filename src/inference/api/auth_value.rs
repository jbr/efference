//! The auth header value, held so it can be replaced under a running host
//! (docs/transport.md).
//!
//! An [`Endpoint`] is built once per host connection and cloned per session and
//! role, so a credential copied into it at construction is fixed for the host's
//! life. That is what strands a host whose token expires mid-run: every session
//! holds its own copy of the dead value, and even a freshly created session is
//! born with it. The value therefore lives behind one shared cell that every
//! clone reads through, and a clone shares the cell rather than the string.
//!
//! [`AuthValue::reload`] re-runs whatever produced the value. Not every kind has
//! something to re-run: an `env` credential comes from the environment captured
//! when the host started, which outside changes cannot alter, so that kind
//! has no reloader and reports as much. `From<&str>` and `From<String>`
//! build a cell with no reloader, as used for a literal in a test.
//!
//! A value whose source states when it expires has a renewal deadline, and
//! [`AuthValue::current`] re-reads ahead of it rather than waiting for a
//! rejection. That covers every request path alike — a turn, a listing probe,
//! a decisions call — where the rejection-driven re-read is only wired into the
//! turn's retry loop.
//!
//! A value from a login (the `oauth` kind) can be refused by its issuer, and the
//! connection then **needs login** (`login.rs`): `current` returns [`NeedsLogin`]
//! without any I/O until a new login is stored, so nothing is sent on the
//! connection meanwhile.
//!
//! The account a value is for (the Codex backend's `ChatGPT-Account-ID`) is held
//! beside it and replaced with it, so a new login as another account sends its
//! own account with its own token.
//!
//! [`Endpoint`]: super::Endpoint

use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock, Weak};
use std::time::{Duration, SystemTime};

use super::Provider;
use crate::config::env_table::Masker;

mod login;
pub use login::{NeedsLogin, Refusal};

/// Re-reads a credential from wherever it came from, yielding the assembled
/// header value and when to renew it, or why it could not be read. The
/// [`ReloadCause`] is what prompted the read.
///
/// Async because re-reading is not always local: `codex-cache` and `keychain`
/// read a file or the OS store, but an OAuth grant's re-read is a *refresh* —
/// an HTTP round-trip to the issuer. A blocking closure doing that inside the
/// runtime would hold a worker thread for the length of a network call.
pub type Reload = Box<
    dyn Fn(ReloadCause) -> Pin<Box<dyn Future<Output = Result<Reread, ReloadError>> + Send>>
        + Send
        + Sync,
>;

/// What prompted a [`Reload`], which determines what the source may do to answer
/// it. A source with nothing to renew reads itself the same way for each.
#[derive(Clone, PartialEq, Eq)]
pub enum ReloadCause {
    /// The value is at or past its renewal deadline.
    Due,
    /// The provider rejected this header value. A source that can renew does so
    /// whatever the value's deadline, since a rejection takes precedence over a stated expiry.
    Rejected(String),
    /// The source's login was refused. The value identifies the refused login — the
    /// refresh token the issuer refused, `None` when none was stored ([`Refusal`]).
    /// A different login may be adopted, and nothing is sent anywhere for the
    /// refused one.
    Refused(Option<String>),
}

/// What a [`Reload`] yields: the header value, the account it is for, and the
/// instant after which it should be re-read before use.
#[derive(Clone, PartialEq, Eq)]
pub struct Reread {
    pub value: String,
    /// The account the value is for, where the provider addresses one (the
    /// Codex backend's `ChatGPT-Account-ID`); `None` for a source with none.
    pub account: Option<String>,
    /// `None` for a source that states no expiry, which is re-read only when a
    /// request is rejected.
    pub renew_at: Option<SystemTime>,
}

/// Why a [`Reload`] produced no value.
#[derive(Clone, PartialEq, Eq)]
pub enum ReloadError {
    /// The source's login was refused, or none is stored: only a new login
    /// repairs it, and the connection needs login until one is stored.
    Refused(Refusal),
    /// The source could not be read now, with its own words; a later attempt
    /// may succeed.
    Temporary(String),
}

/// What a request authenticates with: the auth header's value and the account
/// header's, read together so a replacement cannot land between the two.
#[derive(Clone, PartialEq, Eq)]
pub struct AuthHeaders {
    /// The auth header's value, its provider's prefix included.
    pub value: String,
    /// The account header's value, where the provider addresses one
    /// ([`Provider::account_header`]).
    pub account: Option<String>,
}

/// Never the value itself.
impl std::fmt::Debug for AuthHeaders {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AuthHeaders")
            .field("value", &"[redacted]")
            .field("account", &self.account)
            .finish()
    }
}

/// How long a failed renewal waits before the next request tries again. The
/// value it kept may still be accepted until its real expiry, so every request
/// in that window would otherwise cause a failing issuer round-trip.
const RENEW_RETRY: Duration = Duration::from_secs(5 * 60);

/// Wrap a synchronous re-read — a file, a store lookup — as a [`Reload`] whose
/// value names no account, and whose failure is temporary.
///
/// The read still happens on the caller's thread. That is right for the local
/// sources: a keychain read can wait on a biometric prompt, but it is bounded
/// by a person, and moving it would not make it cancellable.
pub fn sync_reload(read: impl Fn() -> Result<String, String> + Send + Sync + 'static) -> Reload {
    Box::new(move |_| {
        let result = read()
            .map(|value| Reread {
                value,
                account: None,
                renew_at: None,
            })
            .map_err(ReloadError::Temporary);
        Box::pin(async move { result })
    })
}

/// The auth header value shared by every clone of one connection's endpoint.
#[derive(Clone)]
pub struct AuthValue(Arc<Cell>);

struct Cell {
    current: RwLock<AuthHeaders>,
    /// What precedes the secret in `current` (`Bearer `), so the secret can be
    /// masked bare. The first absorb takes the secret bare; a replacement has to
    /// match it, or a refreshed token appearing alone in a tool result is not
    /// caught (docs/secrets.md).
    prefix: &'static str,
    /// The connection this credential is for, named in the log lines about it.
    /// Empty for a value built outside the registry.
    connection: String,
    reload: Option<Reload>,
    /// Whether the source is a login an issuer can refuse (the `oauth` kind),
    /// which a host keeps renewed while idle ([`AuthValue::keep_renewed`]).
    login: bool,
    /// When `current` should be re-read before it is sent, from the source's
    /// own statement of expiry. Moved by every successful re-read, and pushed
    /// back by [`RENEW_RETRY`] on a failed one.
    renew_at: RwLock<Option<SystemTime>>,
    /// While `Some`, the connection needs login (`login.rs`). A watch, so a task
    /// that has to know when the state enters or clears can wait for it.
    refusal: tokio::sync::watch::Sender<Option<Refusal>>,
    /// Whether the last renewal failed temporarily, so a run of failures is
    /// logged once at its start and once at its end.
    failing: AtomicBool,
    /// The maskers of the sessions using this credential. A replacement has to
    /// join them or the new token is unmasked in every transcript that was
    /// protected from the old one (docs/secrets.md). Weak, because a session's
    /// masker dies with the session while this cell lives as long as the host;
    /// `absorb_secret` never removes, so the old value stays masked too.
    ///
    /// Lock order: this before `current`, in every path that takes both (a
    /// replacement and a masker's registration). Holding it across both is what
    /// keeps a registration from reading the old value while a replacement masks
    /// the new one into a list the registration has not joined yet.
    maskers: RwLock<Vec<(Weak<Masker>, String)>>,
    /// Held across a reload so concurrent callers do not each run one. A
    /// reloader may block for a while — a keychain read can wait on a biometric
    /// prompt — so this is the async mutex, not the value's lock, which is
    /// never held across the read.
    reloading: tokio::sync::Mutex<()>,
}

/// What a [`AuthValue::reload`] attempt did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reloaded {
    /// The source yielded a different value, now in place. A request that failed
    /// on the old one is worth sending again.
    Replaced,
    /// The source yielded the same value it had. Nothing has changed upstream,
    /// so retrying would fail identically.
    Unchanged,
    /// There is nothing to re-read: this kind's value cannot change under a
    /// running host.
    NoSource,
    /// The source was there but could not be read, with its own words.
    Failed(String),
    /// The source's login was refused, or had been: the connection needs login,
    /// and nothing more is sent on it until one is stored.
    NeedsLogin(NeedsLogin),
}

/// The words that join the upstream error when a re-read did not produce a
/// working credential, so the stall says what was tried.
impl std::fmt::Display for Reloaded {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Replaced => f.write_str("replaced"),
            Self::Unchanged => f.write_str("the source holds the same credential"),
            Self::NoSource => {
                f.write_str("this credential has no source to re-read under a running host")
            }
            Self::Failed(why) => write!(f, "{why}"),
            Self::NeedsLogin(needs) => write!(f, "{needs}"),
        }
    }
}

impl Cell {
    /// A cell holding `initial`, with no deadline, no refusal and no login.
    fn new(
        provider: Option<Provider>,
        connection: &str,
        initial: AuthHeaders,
        reload: Option<Reload>,
    ) -> Self {
        Self {
            current: RwLock::new(initial),
            prefix: provider.map_or("", |provider| provider.auth_prefix()),
            connection: connection.to_string(),
            reload,
            login: false,
            renew_at: RwLock::new(None),
            refusal: tokio::sync::watch::Sender::new(None),
            failing: AtomicBool::new(false),
            maskers: RwLock::new(Vec::new()),
            reloading: tokio::sync::Mutex::new(()),
        }
    }
}

impl AuthValue {
    /// A value with a source it can be re-read from when a request is rejected.
    ///
    /// `provider` names the auth prefix on `initial` and on every re-read value
    /// ([`Provider::auth_header_value`]).
    pub fn reloadable(provider: Provider, initial: String, reload: Reload) -> Self {
        let initial = AuthHeaders {
            value: initial,
            account: None,
        };
        Self(Arc::new(Cell::new(
            Some(provider),
            "",
            initial,
            Some(reload),
        )))
    }

    /// A value from a login (the `oauth` kind) on `connection`: renewed from its
    /// source once `renew_at` passes, and refused when the issuer ends the login.
    pub fn login(
        provider: Provider,
        connection: &str,
        initial: AuthHeaders,
        renew_at: Option<SystemTime>,
        reload: Reload,
    ) -> Self {
        let cell = Cell {
            login: true,
            renew_at: RwLock::new(renew_at),
            ..Cell::new(Some(provider), connection, initial, Some(reload))
        };
        Self(Arc::new(cell))
    }

    /// A connection whose login is refused from the start, as when none is
    /// stored: it needs login until its source holds one.
    pub fn awaiting_login(
        provider: Provider,
        connection: &str,
        refusal: Refusal,
        reload: Reload,
    ) -> Self {
        let initial = AuthHeaders {
            value: String::new(),
            account: None,
        };
        let cell = Cell {
            login: true,
            refusal: tokio::sync::watch::Sender::new(Some(refusal)),
            ..Cell::new(Some(provider), connection, initial, Some(reload))
        };
        Self(Arc::new(cell))
    }

    /// A value nothing re-reads, for the account `account`.
    pub fn fixed(value: String, account: Option<String>) -> Self {
        Self(Arc::new(Cell::new(
            None,
            "",
            AuthHeaders { value, account },
            None,
        )))
    }

    /// This value, sent for `account` (the Codex backend's `ChatGPT-Account-ID`)
    /// until a re-read names another.
    pub fn with_account(self, account: Option<String>) -> Self {
        self.0.current.write().unwrap().account = account;
        self
    }

    /// Mask this credential in `masker` under `name`, as it stands and as every
    /// re-read replaces it.
    ///
    /// The value as it stands is absorbed here as well as by the caller's boot
    /// values: a session created after a renewal, or after a new login, holds a
    /// value no boot value names.
    pub fn mask_replacements_in(&self, name: &str, masker: &Arc<Masker>) {
        // `maskers` before `current`, as `replace` takes them (`Cell::maskers`).
        let mut registered = self.0.maskers.write().unwrap();
        let value = self.get();
        let secret = value.strip_prefix(self.0.prefix).unwrap_or(&value);
        masker.absorb_secret(&[(name.to_string(), secret.to_string())]);
        registered.retain(|(weak, _)| weak.strong_count() > 0);
        registered.push((Arc::downgrade(masker), name.to_string()));
    }

    /// Register a replacement in every masker of `registered`, the held list. `value`
    /// is a header value; the secret within it is what gets absorbed, matching the
    /// bare secret the first absorb took.
    fn mask(&self, registered: &mut Vec<(Weak<Masker>, String)>, value: &str) {
        let secret = value.strip_prefix(self.0.prefix).unwrap_or(value);
        registered.retain(|(weak, _)| weak.strong_count() > 0);
        for (weak, name) in registered.iter() {
            if let Some(masker) = weak.upgrade() {
                masker.absorb_secret(&[(name.clone(), secret.to_string())]);
            }
        }
    }

    /// The value as it stands, without renewing it. A request should send
    /// [`current`](Self::current) instead; this is for comparison and tests.
    pub fn get(&self) -> String {
        self.0.current.read().unwrap().value.clone()
    }

    /// The account the value is for, as it stands.
    pub fn account(&self) -> Option<String> {
        self.0.current.read().unwrap().account.clone()
    }

    fn headers(&self) -> AuthHeaders {
        self.0.current.read().unwrap().clone()
    }

    /// When this value is next due for renewal, if its source states one.
    pub fn renew_at(&self) -> Option<SystemTime> {
        *self.0.renew_at.read().unwrap()
    }

    /// Whether this value comes from a login an issuer can refuse, which a host
    /// keeps renewed while idle ([`keep_renewed`](Self::keep_renewed)).
    pub fn is_login(&self) -> bool {
        self.0.login
    }

    fn due(&self) -> bool {
        self.renew_at().is_some_and(|at| at <= SystemTime::now())
    }

    /// What the log lines about this credential name it by.
    fn label(&self) -> &str {
        if self.0.connection.is_empty() {
            "a credential"
        } else {
            &self.0.connection
        }
    }

    /// The headers to put on a request, renewed first if they are due.
    ///
    /// While the connection needs login this returns [`NeedsLogin`] at once, with
    /// no I/O, and a renewal the issuer refuses enters that state. A renewal that
    /// fails for a reason that may pass keeps the old value, which may still be
    /// accepted until its real expiry, and tries again after [`RENEW_RETRY`]; if
    /// the provider does reject it, the rejection path's re-read reports the
    /// source's words.
    pub async fn current(&self) -> Result<AuthHeaders, NeedsLogin> {
        self.check_login()?;
        if self.due() {
            let _guard = self.0.reloading.lock().await;
            // Another caller may have renewed, or met a refusal, while this one
            // waited.
            self.check_login()?;
            if self.due()
                && let Some(reload) = &self.0.reload
            {
                let outcome = reload(ReloadCause::Due).await;
                self.renewed(outcome);
                self.check_login()?;
            }
        }
        Ok(self.headers())
    }

    /// Take a renewal's outcome: put a new value in place, back off from a
    /// temporary failure, or enter the needs-login state on a refusal. Logged by
    /// run, not by attempt: a run of temporary failures logs a WARN at its start
    /// and an INFO when a renewal succeeds again, and the repeats between them log
    /// below the default level.
    fn renewed(&self, outcome: Result<Reread, ReloadError>) {
        match outcome {
            Ok(reread) => {
                self.replace(reread);
                if self.0.failing.swap(false, Ordering::SeqCst) {
                    log::info!("{}: renewing its credential succeeded again", self.label());
                }
            }
            Err(ReloadError::Temporary(why)) => {
                *self.0.renew_at.write().unwrap() = Some(SystemTime::now() + RENEW_RETRY);
                if self.0.failing.swap(true, Ordering::SeqCst) {
                    log::debug!(
                        "{}: renewing its credential failed again: {why}",
                        self.label()
                    );
                } else {
                    log::warn!(
                        "{}: renewing its credential failed: {why}; trying again in five \
                         minutes",
                        self.label()
                    );
                }
            }
            Err(ReloadError::Refused(refusal)) => self.refuse(refusal),
        }
    }

    /// Put a re-read value in place. Masked before it is reachable: nothing may
    /// read the new value off the cell until it is redactable. Every renewal that
    /// succeeds — a deadline's, a rejection's, a new login's — takes its deadline
    /// from here ([`Self::deadline`]).
    fn replace(&self, reread: Reread) {
        let renew_at = self.deadline(reread.renew_at);
        // `maskers` before `current` (`Cell::maskers`).
        let mut registered = self.0.maskers.write().unwrap();
        let mut current = self.0.current.write().unwrap();
        if reread.value != current.value {
            self.mask(&mut registered, &reread.value);
            current.value = reread.value;
        }
        current.account = reread.account;
        drop(current);
        drop(registered);
        *self.0.renew_at.write().unwrap() = renew_at;
    }

    /// The deadline a re-read states, moved out by [`RENEW_RETRY`] when it is already
    /// past. A source that hands back a value inside its own renewal window — a
    /// refresh that returned a short-lived token — would otherwise be read again at
    /// once by the next request and by the renewal task, for as long as it keeps
    /// doing so.
    fn deadline(&self, renew_at: Option<SystemTime>) -> Option<SystemTime> {
        let now = SystemTime::now();
        match renew_at {
            Some(at) if at <= now => {
                log::debug!(
                    "{}: the renewed credential is already due; renewing it again in five \
                     minutes",
                    self.label()
                );
                Some(now + RENEW_RETRY)
            }
            stated => stated,
        }
    }

    /// Re-read the credential, replacing the value when it differs from
    /// `rejected` — the value whose rejection prompted this.
    ///
    /// Taking what the caller sent, rather than re-reading the current value, is
    /// what makes concurrent failures cost one read: when several sessions fail
    /// on the same token, the first replaces it and the rest find the value
    /// already moved past what they sent and retry on it without re-reading. It
    /// also removes the window where a caller re-reads a value that was already
    /// repaired between its request and its reload.
    ///
    /// A source that renews renews on this read whatever its deadline
    /// ([`ReloadCause::Rejected`]), and a refusal enters the needs-login state.
    pub async fn reload(&self, rejected: &str) -> Reloaded {
        let _guard = self.0.reloading.lock().await;
        if let Err(needs) = self.check_login() {
            return Reloaded::NeedsLogin(needs);
        }
        if self.get() != rejected {
            return Reloaded::Replaced;
        }
        let Some(reload) = &self.0.reload else {
            return Reloaded::NoSource;
        };
        match reload(ReloadCause::Rejected(rejected.to_string())).await {
            Err(ReloadError::Temporary(why)) => Reloaded::Failed(why),
            Err(ReloadError::Refused(refusal)) => {
                let needs = self.needs_login_for(&refusal);
                self.refuse(refusal);
                Reloaded::NeedsLogin(needs)
            }
            Ok(reread) if reread.value == rejected => Reloaded::Unchanged,
            Ok(reread) => {
                self.replace(reread);
                Reloaded::Replaced
            }
        }
    }
}

impl From<String> for AuthValue {
    fn from(value: String) -> Self {
        Self::fixed(value, None)
    }
}

impl From<&str> for AuthValue {
    fn from(value: &str) -> Self {
        Self::from(value.to_string())
    }
}

/// Compares the value, so an endpoint's auth can be asserted against a literal.
impl PartialEq<&str> for AuthValue {
    fn eq(&self, other: &&str) -> bool {
        self.get() == *other
    }
}

/// Never the value itself: an endpoint is debug-printed in logs and errors.
impl std::fmt::Debug for AuthValue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("[redacted]")
    }
}

#[cfg(test)]
mod test;
