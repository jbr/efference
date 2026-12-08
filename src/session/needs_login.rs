//! A session and the connections that need login (docs/transport.md): the
//! `needs_login` topic every hosted session publishes — the connections its roles use
//! whose login was refused, or which have none stored — and the wait a request makes
//! when it meets one ([`Session::await_login`]).
//!
//! Host state: one [`HostLogins`] lives on `Host` and is handed to each session the host
//! adopts ([`Session::set_logins`]). The state itself is each connection's credential
//! cell, read when the topic is computed, and the host touches every session when a cell
//! enters or leaves it (`host/logins.rs`). The wait reads the cell its request was sent
//! with, so it works the same on a session outside a host.

use super::*;
use crate::inference::api::{AuthValue, NeedsLogin};
use crate::inference::chatgpt::LoginSource;
use crate::inference::{ConnectionLogin, PendingLogin};
use crate::protocol::state::ConnectionNeedsLogin;
use std::sync::Mutex;

/// The host's connections whose credential comes from a login, by name.
#[derive(Default)]
pub(crate) struct HostLogins(Vec<LoginSlot>);

impl HostLogins {
    pub(crate) fn new(logins: Vec<ConnectionLogin>) -> Self {
        Self(logins.into_iter().map(LoginSlot::new).collect())
    }

    /// Each connection's slot.
    pub(crate) fn iter(&self) -> impl Iterator<Item = &LoginSlot> {
        self.0.iter()
    }

    /// The slot of the connection named `connection`, when its credential comes from a
    /// login.
    pub(crate) fn get(&self, connection: &str) -> Option<&LoginSlot> {
        self.iter().find(|slot| slot.name == connection)
    }
}

/// One connection whose credential comes from a login: its cell, where a login made
/// through the host is stored, and the state of such a login in progress
/// (`host/logins.rs`).
pub(crate) struct LoginSlot {
    pub(crate) name: String,
    pub(crate) auth: AuthValue,
    pub(crate) source: LoginSource,
    /// Held while a login starts, so two requests to start one do not each ask the
    /// issuer for a code.
    pub(crate) starting: tokio::sync::Mutex<()>,
    progress: Mutex<Progress>,
}

/// A login's progress. Not held across an await.
#[derive(Default)]
struct Progress {
    pending: Option<Pending>,
    /// Why the last attempt ended without a login, until the next attempt or a success.
    failure: Option<String>,
    /// The number of the last attempt started, which names the attempt a finishing task
    /// belongs to.
    attempts: u64,
    /// The attempt whose code was entered and whose login is being stored, which no
    /// cancel can reach any more.
    claimed: Option<u64>,
}

struct Pending {
    attempt: u64,
    view: PendingLogin,
    /// Stops the task polling for the code.
    task: tokio::task::AbortHandle,
}

impl LoginSlot {
    fn new(login: ConnectionLogin) -> Self {
        Self {
            name: login.name,
            auth: login.auth,
            source: login.source,
            starting: tokio::sync::Mutex::new(()),
            progress: Mutex::new(Progress::default()),
        }
    }

    /// The login waiting for its code, while one is.
    pub(crate) fn pending(&self) -> Option<PendingLogin> {
        self.progress
            .lock()
            .unwrap()
            .pending
            .as_ref()
            .map(|pending| pending.view.clone())
    }

    /// Why the last attempt ended without a login, until the next attempt or a success.
    pub(crate) fn failure(&self) -> Option<String> {
        self.progress.lock().unwrap().failure.clone()
    }

    /// Begin an attempt: `spawn` is given the attempt's number and starts the task
    /// polling for `view`'s code, and what it returns stops that task. The task's
    /// outcome waits on the same lock, so it cannot land before the attempt is
    /// recorded. The earlier failure is cleared.
    pub(crate) fn begin(
        &self,
        view: PendingLogin,
        spawn: impl FnOnce(u64) -> tokio::task::AbortHandle,
    ) {
        let mut progress = self.progress.lock().unwrap();
        progress.attempts += 1;
        let attempt = progress.attempts;
        let task = spawn(attempt);
        progress.failure = None;
        progress.claimed = None;
        progress.pending = Some(Pending {
            attempt,
            view,
            task,
        });
    }

    /// Take `attempt` to store its login, when it is still the pending one. Once this
    /// returns `true` a cancel finds nothing pending, and the attempt ends with
    /// [`failed`](Self::failed) or with the login stored.
    pub(crate) fn claim(&self, attempt: u64) -> bool {
        let mut progress = self.progress.lock().unwrap();
        if progress
            .pending
            .as_ref()
            .is_none_or(|pending| pending.attempt != attempt)
        {
            return false;
        }
        progress.pending = None;
        progress.claimed = Some(attempt);
        true
    }

    /// End `attempt` without a login, for `reason`, when it is still the pending one
    /// or the one claimed; `false` when a cancel or a later attempt took its place.
    pub(crate) fn failed(&self, attempt: u64, reason: String) -> bool {
        let mut progress = self.progress.lock().unwrap();
        let ours = progress
            .pending
            .as_ref()
            .is_some_and(|pending| pending.attempt == attempt)
            || progress.claimed == Some(attempt);
        if ours {
            progress.pending = None;
            progress.claimed = None;
            progress.failure = Some(reason);
        }
        ours
    }

    /// Stop the pending attempt and record that it was cancelled; `false` when none
    /// is pending.
    pub(crate) fn cancel(&self) -> bool {
        let mut progress = self.progress.lock().unwrap();
        let Some(pending) = progress.pending.take() else {
            return false;
        };
        pending.task.abort();
        progress.failure = Some("cancelled".to_string());
        true
    }
}

/// How a wait for a login ended ([`Session::await_login`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LoginWait {
    /// The connection no longer needs login: the request is sent again.
    LoggedIn,
    /// The operator's interrupt ended the wait. The latch stays set for the caller's
    /// next juncture.
    Interrupted,
}

impl Session {
    /// Hand the session the host's [`HostLogins`]. Called once, by the host's adopt,
    /// after the session's topic watcher has started: the touch is what publishes a
    /// connection that already needs login.
    pub(crate) fn set_logins(&self, logins: Arc<HostLogins>) {
        let _ = self.logins.set(logins);
        self.touch_state();
    }

    /// The `needs_login` topic: of the connections this session's roles use, those
    /// that need login, by name. Empty when none does, and for a session with no
    /// recorded roles.
    pub(super) fn needs_login(&self) -> Vec<ConnectionNeedsLogin> {
        let (Some(logins), Some(inference)) = (
            self.logins.get(),
            self.identity().and_then(|identity| identity.inference),
        ) else {
            return Vec::new();
        };
        let used: std::collections::BTreeSet<&str> = [
            inference.main.connection.as_str(),
            inference.spotter.connection.as_str(),
            inference.triage.selection.connection.as_str(),
        ]
        .into();
        logins
            .iter()
            .filter(|slot| used.contains(slot.name.as_str()))
            .filter_map(|slot| {
                let needs = slot.auth.needs_login()?;
                Some(ConnectionNeedsLogin {
                    connection: needs.connection,
                    reason: needs.reason,
                    pending_login: slot.pending(),
                    login_failure: slot.failure(),
                })
            })
            .collect()
    }
}

impl Session {
    /// Wait while the connection whose credential is `auth` needs login
    /// (docs/transport.md), in the phase `blocked` with reason `needs_login`, and move to
    /// `then` when the wait ends. A request that met the state calls this — the turn's,
    /// a result triage's, a spotter's — and sends again on [`LoginWait::LoggedIn`];
    /// nothing is sent meanwhile.
    ///
    /// The wait ends when the state clears, or at the operator's interrupt. A continue
    /// wakes it to read the state again, and it stays blocked while the connection still
    /// needs login. Each wake is armed before the state is read, as
    /// [`await_config_repair`](Self::await_config_repair) arms its own, so a change
    /// landing between the read and the await still wakes it.
    pub(crate) async fn await_login(&self, auth: &AuthValue, then: LoopPhase) -> LoginWait {
        let mut changes = auth.watch_login();
        let interrupt = self.interrupt_signal();
        let mut blocked = None;
        let ended = loop {
            let interrupted = interrupt.notified();
            let rechecked = self.login_recheck.notified();
            tokio::pin!(interrupted, rechecked);
            interrupted.as_mut().enable();
            rechecked.as_mut().enable();
            changes.borrow_and_update();
            let Some(needs) = auth.needs_login() else {
                break LoginWait::LoggedIn;
            };
            if self.interrupt_pending() {
                break LoginWait::Interrupted;
            }
            if blocked.is_none() {
                log::debug!("waiting for a login: {needs}");
            }
            self.set_login_wait(Some(needs));
            blocked.get_or_insert_with(|| {
                self.wait_phase(
                    LoopPhase::Blocked {
                        reason: BlockedReason::NeedsLogin,
                    },
                    then,
                )
            });
            tokio::select! {
                changed = changes.changed() => {
                    // The sender lives in the cell `auth` holds, so it cannot close
                    // while this waits; were it to, the next request meets the same
                    // error and comes back here.
                    if changed.is_err() {
                        break LoginWait::LoggedIn;
                    }
                }
                () = &mut interrupted => break LoginWait::Interrupted,
                () = &mut rechecked => {}
            }
        };
        drop(blocked);
        self.set_login_wait(None);
        ended
    }

    /// The connection a request waits on for a login, while one does.
    pub(crate) fn login_wait(&self) -> Option<NeedsLogin> {
        self.login_wait.lock().unwrap().clone()
    }

    /// Record which connection the loop waits on, or that it no longer waits; the status
    /// topic moves when it changes.
    fn set_login_wait(&self, waiting: Option<NeedsLogin>) {
        let moved = {
            let mut held = self.login_wait.lock().unwrap();
            let moved = *held != waiting;
            *held = waiting;
            moved
        };
        if moved {
            self.touch_state();
        }
    }

    /// A continue was accepted while the loop waits for a login: wake the wait to read
    /// the connection's state again (`continuation.rs`).
    pub(crate) fn recheck_login(&self) {
        self.login_recheck.notify_waiters();
    }
}
