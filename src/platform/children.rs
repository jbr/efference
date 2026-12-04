//! The host's owned child process groups (docs/process-monitor.md,
//! docs/control-channel.md).
//!
//! Every child the host spawns in a process group of its own — a foreground or
//! background `bash`, a stdio MCP server — is owned by an [`OwnedChild`], which
//! registers its process group here before anything can observe the spawn. The
//! forced-shutdown step signals the records held here, so a group is either
//! recorded (and signalled) or its spawn is refused before it runs; there is no
//! window in which a spawning thread is between `spawn` and registration while
//! the registry is empty.
//!
//! The registry does not own the `Child`: [`OwnedChild`] does, and it is the
//! only code that waits it. That is what closes the window the earlier design
//! left open. [`OwnedChild::wait`] polls the wait under the registry lock: a
//! `Pending` poll drops the lock, and a `Ready` poll removes the record in the
//! same critical section. [`OwnedChildren::force`] takes that same lock, so it
//! sees either a record whose child is still unreaped (and therefore whose pid
//! cannot have been reused) or no record at all. Every kill — the tool's abort,
//! the process monitor's `kill_process`, `force` — goes through that lock and
//! acts only on an armed record.
//!
//! Dropping an [`OwnedChild`] without waiting it first kills the group (while
//! the record is still armed), then hands the still-owned `Child` and its
//! record to a reaper task on the runtime that spawned it. The record stays
//! until the reaper's wait actually returns; a reaper that cannot run (or is
//! cancelled) leaves the record, so the forced deadline reports a timeout
//! rather than inventing a reap.
//!
//! Language servers are outside this registry: structural-lsp owns those
//! children in its own groups, with its own admission lock (docs/control-channel.md).
//! The forced step gives both owners the same deadline.

use std::collections::BTreeMap;
use std::future::Future;
use std::future::poll_fn;
use std::io;
use std::process::ExitStatus;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::MutexGuard;
use std::sync::PoisonError;
use std::task::Poll;

use tokio::process::Child;
use tokio::process::ChildStderr;
use tokio::process::ChildStdin;
use tokio::process::ChildStdout;
use tokio::process::Command;
use tokio::runtime::Handle;
use tokio::sync::Notify;

use super::spawn::kill_group;

/// One host's owned child groups. A field of [`Host`](crate::host::Host), shared
/// by every session and toolbox it builds.
pub struct OwnedChildren {
    state: Mutex<State>,
    /// Fires when a record leaves, so [`Self::wait_empty`] rechecks.
    changed: Notify,
}

#[derive(Default)]
struct State {
    /// Set by [`OwnedChildren::force`]: no further spawn is admitted.
    forced: bool,
    next: u64,
    groups: BTreeMap<u64, Group>,
    /// How many `SIGKILL`s the registry has delivered, for tests.
    #[cfg(test)]
    signals: u64,
}

struct Group {
    pgid: u32,
    /// Whether a kill may still signal it. Cleared when the group is signalled;
    /// while set, the owner holds the unreaped `Child`, so the pgid is live and
    /// cannot have been reused.
    armed: bool,
}

impl OwnedChildren {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(State::default()),
            changed: Notify::new(),
        })
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Spawn `cmd` and record its process group, with the admission lock held
    /// across both. `Err` means the host is shutting down and nothing was
    /// spawned; the caller turns it into a failure for the tool or mount.
    ///
    /// The lock is held across `Command::spawn` (a handful of system calls,
    /// already serialized by the process-wide spawn lock) so the state is never
    /// missing both the record and the refusal.
    pub(crate) fn spawn(self: &Arc<Self>, cmd: &mut Command) -> io::Result<OwnedChild> {
        let mut state = self.lock();
        if state.forced {
            return Err(io::Error::other("the host is shutting down"));
        }
        let child = crate::platform::spawn::tokio(cmd)?;
        let pgid = child
            .id()
            .ok_or_else(|| io::Error::other("the spawned child reported no pid"))?;
        state.next += 1;
        let token = state.next;
        state.groups.insert(token, Group { pgid, armed: true });
        drop(state);
        Ok(OwnedChild {
            registry: Some(Arc::clone(self)),
            token: Some(token),
            pgid: Some(pgid),
            child: Some(child),
            runtime: Handle::try_current().ok(),
            exited: false,
        })
    }

    /// Close admission and `SIGKILL` every group still recorded, under the
    /// lock that admission, kills, and the reaper's wait take. Idempotent.
    pub(crate) fn force(&self) {
        let mut state = self.lock();
        state.forced = true;
        let armed: Vec<u32> = state
            .groups
            .values()
            .filter(|group| group.armed)
            .map(|group| group.pgid)
            .collect();
        for pgid in &armed {
            kill_group(*pgid);
        }
        for group in state.groups.values_mut() {
            group.armed = false;
        }
        #[cfg(test)]
        {
            state.signals += armed.len() as u64;
        }
    }

    /// Signal one still-armed record. Called by the owning tool's abort, the
    /// process monitor's kill, and any drop that has to kill before handing the
    /// child to the reaper.
    pub(crate) fn kill(&self, token: u64) {
        let mut state = self.lock();
        let Some(group) = state.groups.get_mut(&token) else {
            return;
        };
        if !group.armed {
            return;
        }
        let pgid = group.pgid;
        kill_group(pgid);
        group.armed = false;
        #[cfg(test)]
        {
            state.signals += 1;
        }
    }

    /// Wait until every recorded group has been reaped. The caller bounds this
    /// with the shared forced-shutdown deadline. A record whose owner could not
    /// schedule a reaper stays here, so the deadline reports a timeout.
    pub(crate) async fn wait_empty(&self) {
        loop {
            // Registered before the check: `notify_waiters` stores no permit, so
            // a removal landing between the two would otherwise be missed.
            let changed = self.changed.notified();
            if self.lock().groups.is_empty() {
                return;
            }
            changed.await;
        }
    }

    /// The recorded pgids, for tests.
    #[cfg(test)]
    pub(crate) fn pgids(&self) -> Vec<u32> {
        self.lock().groups.values().map(|g| g.pgid).collect()
    }

    /// The pgids `force` has signalled, for tests: records still held by their
    /// owners but no longer armed.
    #[cfg(test)]
    pub(crate) fn signalled(&self) -> Vec<u32> {
        self.lock()
            .groups
            .values()
            .filter(|group| !group.armed)
            .map(|group| group.pgid)
            .collect()
    }

    /// How many `SIGKILL`s the registry has delivered, for tests.
    #[cfg(test)]
    pub(crate) fn signal_count(&self) -> u64 {
        self.lock().signals
    }
}

/// The single owner of a spawned child, and its record in the host's registry.
///
/// The `Child` never leaves this value except into a reaper task on drop; no
/// caller gets `&mut Child`, so every wait is [`Self::wait`] and takes the
/// registry lock. Tests and hostless sessions use [`Self::unowned`], which has
/// no record and no forced step to race.
pub struct OwnedChild {
    registry: Option<Arc<OwnedChildren>>,
    /// The registry record, while this value owns an unreaped child.
    token: Option<u64>,
    pgid: Option<u32>,
    child: Option<Child>,
    /// The runtime the child was spawned on. Drop schedules the reaper here;
    /// the forced step keeps this runtime alive long enough for it to run.
    runtime: Option<Handle>,
    /// Set once `wait` returned `Ok`, so a later drop does not signal a pid the
    /// child no longer owns.
    exited: bool,
}

/// Spawn with no host registry, for tests and hostless sessions. There is no
/// forced step to race, so the record-free child only needs a kill on drop.
pub(crate) fn unowned_spawn(cmd: &mut Command) -> io::Result<OwnedChild> {
    let child = crate::platform::spawn::tokio(cmd)?;
    Ok(OwnedChild::unowned(child))
}

impl OwnedChild {
    pub(crate) fn unowned(child: Child) -> Self {
        Self {
            registry: None,
            token: None,
            pgid: child.id(),
            child: Some(child),
            runtime: Handle::try_current().ok(),
            exited: false,
        }
    }

    pub(crate) fn pgid(&self) -> Option<u32> {
        self.pgid
    }

    /// A non-owning kill handle for the process monitor. Killing through it
    /// takes the registry lock and acts only on an armed record; it never
    /// removes the record, so the owner's wait still reports the reap.
    pub(crate) fn kill_handle(&self) -> Option<OwnedGroup> {
        Some(OwnedGroup {
            registry: Arc::clone(self.registry.as_ref()?),
            token: self.token?,
        })
    }

    pub(crate) fn take_stdin(&mut self) -> Option<ChildStdin> {
        self.child.as_mut()?.stdin.take()
    }

    pub(crate) fn take_stdout(&mut self) -> Option<ChildStdout> {
        self.child.as_mut()?.stdout.take()
    }

    pub(crate) fn take_stderr(&mut self) -> Option<ChildStderr> {
        self.child.as_mut()?.stderr.take()
    }

    /// Signal the group if it is still armed.
    pub(crate) fn kill(&self) {
        if let (Some(registry), Some(token)) = (self.registry.as_ref(), self.token) {
            registry.kill(token);
        } else if !self.exited
            && let Some(pgid) = self.pgid
        {
            kill_group(pgid);
        }
    }

    /// Wait for the child, removing its record in the same critical section
    /// that observes the reap. A `Pending` poll releases the registry lock; a
    /// `Ready(Err)` poll leaves the record armed, because an error is not proof
    /// that the child was reaped.
    pub(crate) async fn wait(&mut self) -> io::Result<ExitStatus> {
        let Some(child) = self.child.as_mut() else {
            return Err(io::Error::other("the owned child has no handle"));
        };
        let registry = self.registry.clone();
        let token = self.token;
        let result = wait_under_registry(child, registry.as_deref(), token).await;
        if result.is_ok() {
            self.token = None;
            self.exited = true;
        }
        result
    }
}

impl Drop for OwnedChild {
    fn drop(&mut self) {
        // Kill while the record is still armed, before the handle leaves this
        // value. A record force already disarmed needs no second signal.
        self.kill();

        let Some(child) = self.child.take() else {
            return;
        };
        let (Some(registry), Some(token)) = (self.registry.clone(), self.token) else {
            // Hostless: the group was killed above; the `Child` is dropped and
            // tokio's default (no `kill_on_drop`) leaves nothing to schedule.
            drop(child);
            return;
        };
        let Some(runtime) = self.runtime.clone() else {
            // No runtime to reap on. Keep the record: `force` has already
            // disarmed it, and `wait_empty` should time out rather than treat
            // an unreaped child as gone.
            drop(child);
            return;
        };
        self.token = None;
        runtime.spawn(async move {
            // A cancelled or never-run reaper drops `child` without removing the
            // record, which is why the record is not removed here.
            let mut child = child;
            let _ = wait_under_registry(&mut child, Some(&registry), Some(token)).await;
        });
    }
}

/// Poll `child.wait()` while holding `registry`'s lock, so the reap and the
/// record's removal cannot be observed apart from `force` or a kill.
async fn wait_under_registry(
    child: &mut Child,
    registry: Option<&OwnedChildren>,
    token: Option<u64>,
) -> io::Result<ExitStatus> {
    let wait = child.wait();
    tokio::pin!(wait);
    poll_fn(|cx| {
        let mut state = registry.map(OwnedChildren::lock);
        match wait.as_mut().poll(cx) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(Ok(status)) => {
                if let (Some(state), Some(token)) = (state.as_mut(), token) {
                    state.groups.remove(&token);
                }
                drop(state);
                if let Some(registry) = registry {
                    registry.changed.notify_waiters();
                }
                Poll::Ready(Ok(status))
            }
            // Not proof of a reap: leave the record armed and let the caller
            // decide (a later wait or the drop's reaper tries again).
            Poll::Ready(Err(error)) => {
                drop(state);
                Poll::Ready(Err(error))
            }
        }
    })
    .await
}

/// A non-owning handle to one registry record, held by the process monitor so
/// `kill_process` can signal a group without owning its child. Dropping it does
/// nothing; the record leaves when the owner's wait returns.
#[derive(Clone)]
pub struct OwnedGroup {
    registry: Arc<OwnedChildren>,
    token: u64,
}

impl OwnedGroup {
    pub(crate) fn kill(&self) {
        self.registry.kill(self.token);
    }
}

#[cfg(test)]
mod test;
