//! Archiving a session (docs/control-api.md, docs/resumption.md): [`Host::end`] shuts a
//! hosted session down and considers the managed worktree it works in for retirement —
//! removing it when this session was the last occupant (docs/worktrees.md) — and a
//! session that never had a turn is discarded instead of archived. The session leaves
//! the host's map once its end has recorded it, and the end resolves once it has left
//! ([`Departure`]).

use super::*;
use crate::protocol::sessions::RetiredWorktree;
use crate::session::Session;
use tokio::sync::watch;

/// What archive did about the session's own worktree, as the tool reports it
/// (docs/worktrees.md): removed, kept with the reason, a failed cleanup, nothing
/// present, or a tree that was not examined. `InUse` and `NotPresent` both mean no
/// removal; they differ in the response's `worktree` field: a tree another session
/// still works in is `Kept`, while no worktree at all is absent and sets
/// `worktree_absent`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum WorktreeOutcome {
    /// No worktree was to be reported: no managed tree holds the session, or its
    /// checkout was already gone.
    NotPresent,
    /// The worktree was not examined — the session never started, or the host shut
    /// down while archiving nothing — so the outcome makes no claim either way.
    NotConsidered,
    /// Another session still works in the tree, so it was left in place.
    InUse { path: PathBuf },
    /// The tree was considered: removed, kept for a reason, or a failed cleanup.
    Retired {
        path: PathBuf,
        outcome: worktree::Retired,
    },
}

impl WorktreeOutcome {
    /// The `worktree` field of an archive answer (docs/control-api.md); `None` when
    /// there was no worktree to report.
    fn response(&self) -> Option<RetiredWorktree> {
        match self {
            Self::NotPresent | Self::NotConsidered => None,
            Self::InUse { path } => Some(RetiredWorktree::Kept {
                kept: "still in use by another session".to_string(),
                path: path.display().to_string(),
            }),
            Self::Retired { path, outcome } => outcome.response(path),
        }
    }
}

/// What [`Host::end`] did: the outcome for the session's own worktree, and whether
/// the session was discarded instead of archived (docs/resumption.md).
#[derive(Debug)]
pub struct Ended {
    pub(crate) retired: WorktreeOutcome,
    pub discarded: bool,
}

impl Ended {
    /// The answer to an archive (docs/control-api.md): the resulting `state`,
    /// `archived` or `discarded` when the session was removed, and the fate of its
    /// worktree when there was one to report. `worktree_absent` is set only when no
    /// worktree remains to report, so a client can tell that absence from an older
    /// host's silence about the worktree. A route adds what only it knows.
    pub(crate) fn answer(self, id: &str) -> SessionArchived {
        let worktree = self.retired.response();
        let worktree_absent = matches!(self.retired, WorktreeOutcome::NotPresent);
        SessionArchived {
            id: id.to_string(),
            state: if self.discarded {
                ArchiveOutcome::Discarded
            } else {
                ArchiveOutcome::Archived
            },
            resumed: None,
            worktree,
            worktree_absent,
            ended_with: Vec::new(),
        }
    }
}

impl Host {
    /// Archive one session: shut it down, retire the managed worktree it works in
    /// when it is the tree's last occupant (docs/worktrees.md), and record the
    /// archive (docs/control-api.md). Resolves once the session has left the map,
    /// with what became of the worktree (`None` when the session works in no managed
    /// worktree, others still work in it, or its directory was already gone). `None`
    /// when no session has that id.
    ///
    /// The order (docs/control-channel.md): the end appends `Archived` and closes the
    /// log; the watcher [`adopt`](Self::adopt) spawned removes the map entry after that,
    /// and after it has ended the session's children; the end resolves after the
    /// removal. Both waits are the entry's [`Departure`]. So a client that no longer finds
    /// the session listed finds the record in its log, and an archive resolves after the
    /// sessions that end with it have left the map.
    ///
    /// This is the archive path only, which an island's exit also takes for each of
    /// its sessions before it shuts down (`island_exit.rs`). A host shutdown stops
    /// sessions without it and leaves every worktree in place, including through the
    /// cascade that ends a stopped session's children: those are processed with the host
    /// already shutting down, and retire nothing.
    ///
    /// A session still starting has its preparation cancelled instead
    /// (`preparation.rs`), leaving nothing a creation minted and a resumed session as
    /// dormant as it was.
    pub fn end(self: &Arc<Self>, id: &str) -> Option<Pin<Box<dyn Future<Output = Ended> + Send>>> {
        self.end_by(id, None)
    }

    /// [`end`](Self::end) for a caller that names itself: `source` is recorded on the
    /// session's `Archived` entry, spelled as a turn's `source` is (docs/log-and-projection.md).
    /// A session cancelled while it is still starting records none.
    pub fn end_by(
        self: &Arc<Self>,
        id: &str,
        source: Option<String>,
    ) -> Option<Pin<Box<dyn Future<Output = Ended> + Send>>> {
        // One critical section of the map lock reads the entry and counts a hosted
        // session's end on it (`Departure`).
        let sessions = self.sessions.lock().unwrap();
        Some(match sessions.entry(id)? {
            Entry::Hosted(hosted) => Box::pin(self.end_hosted(hosted, id.to_string(), source)),
            Entry::Starting(starting) => {
                Box::pin(Arc::clone(self).archive_starting(Arc::clone(starting), source))
            }
        })
    }

    /// [`end`](Self::end) for a hosted session. `hosted` is borrowed from the map while
    /// its lock is held, and the end is counted on it before the lock is released: the
    /// entry's watcher then either sees this end under way, or had already removed the
    /// entry and nothing found it to end ([`Departure`]).
    pub(super) fn end_hosted(
        self: &Arc<Self>,
        hosted: &Hosted,
        id: String,
        archived_by: Option<String>,
    ) -> impl Future<Output = Ended> + use<> {
        let under_way = hosted.departure.begin_end();
        let departure = hosted.departure.clone();
        let archiving = self.swansong.state().is_running();
        let record = record_end(Arc::clone(self), hosted.clone(), id, archived_by, archiving);
        async move {
            let ended = record.await;
            // An archive has taken the session out of every worktree's occupancy
            // before the entry leaves the map (`occupancy.rs`); a host shutdown has
            // not, and its session counts as dormant once it has left.
            if archiving {
                departure.mark_archived();
            }
            // Recorded: the watcher may remove the entry now.
            drop(under_way);
            departure.has_left().await;
            ended
        }
    }

    /// The last step of the watcher [`adopt`](Self::adopt) spawned: remove `id`'s hosted
    /// entry once no end under way on it holds the removal back, in the critical section
    /// of the map lock that finds none, then tell the ends waiting on it that it has left
    /// ([`Departure`]).
    pub(super) async fn remove_when_recorded(&self, id: &str, departure: &Departure) {
        loop {
            let removed = self.sessions.lock().unwrap().remove_hosted(id);
            if removed {
                break;
            }
            departure.released().await;
        }
        self.touch_listing();
        departure.mark_left();
    }
}

/// How a hosted session leaves the map (docs/control-channel.md). Each end under way on
/// the session holds the entry's removal back until it has recorded the session — appended
/// `Archived`, or discarded it, and closed its log — and then waits for the removal before
/// it resolves. The watcher [`Host::adopt`] spawned removes the entry; nothing else does.
///
/// An end is counted in the critical section of the map lock that finds the entry, and the
/// watcher removes the entry only in one that finds no end counted, so an end is either
/// waited for or finds no entry to end. Every clone of the entry shares one.
#[derive(Clone, Default)]
pub(super) struct Departure(watch::Sender<DepartureState>);

/// Where a [`Departure`] stands.
#[derive(Default)]
struct DepartureState {
    /// Ends under way on the session that have not yet recorded it.
    ends: usize,
    /// Whether an end archived or discarded the session: from then on it occupies no
    /// managed worktree, though its entry stays on the map until the watcher removes
    /// it (docs/worktrees.md).
    archived: bool,
    /// Whether the entry has left the map.
    left: bool,
}

impl Departure {
    /// Count an end under way until the guard it returns drops. Called under the map
    /// lock that found the entry.
    fn begin_end(&self) -> EndUnderWay {
        self.0.send_modify(|state| state.ends += 1);
        EndUnderWay(self.clone())
    }

    /// Whether an end under way holds the removal back. Read under the map lock.
    pub(super) fn held(&self) -> bool {
        self.0.borrow().ends > 0
    }

    /// Whether the session is leaving: an end is under way on it, or one has archived
    /// it and the entry waits only for its removal. What the occupancy recount reads
    /// (`occupancy.rs`), under the map lock.
    pub(super) fn leaving(&self) -> bool {
        let state = self.0.borrow();
        state.ends > 0 || state.archived
    }

    /// An end has archived or discarded the session.
    pub(super) fn mark_archived(&self) {
        self.0.send_modify(|state| state.archived = true);
    }

    /// Resolve once no end under way holds the removal back.
    async fn released(&self) {
        let _ = self.0.subscribe().wait_for(|state| state.ends == 0).await;
    }

    /// The entry has left the map: the ends waiting on it resolve.
    fn mark_left(&self) {
        self.0.send_modify(|state| state.left = true);
    }

    /// Resolve once the entry has left the map.
    async fn has_left(&self) {
        let _ = self.0.subscribe().wait_for(|state| state.left).await;
    }
}

/// One end under way ([`Departure::begin_end`]), holding the entry's removal back until
/// it drops: once the end has recorded the session, or when the end is dropped unfinished.
struct EndUnderWay(Departure);

impl Drop for EndUnderWay {
    fn drop(&mut self) {
        self.0.0.send_modify(|state| state.ends -= 1);
    }
}

/// What an end does before the session may leave the map: shut it down, retire its own
/// worktree when `archiving`, then discard it or record the archive, and close its log.
/// `archiving` is false while the host shuts down, which records nothing.
async fn record_end(
    host: Arc<Host>,
    hosted: Hosted,
    id: String,
    archived_by: Option<String>,
    archiving: bool,
) -> Ended {
    hosted.swansong.shut_down().await;
    let retired = if archiving {
        retire_worktree(&host, &hosted.session, &id).await
    } else {
        WorktreeOutcome::NotConsidered
    };
    // A session that never had a turn is discarded rather than archived
    // (docs/resumption.md), unless its worktree was kept: that session has
    // work outside the log.
    let worktree_gone = !matches!(
        retired,
        WorktreeOutcome::Retired {
            outcome: worktree::Retired::Kept { .. } | worktree::Retired::Failed(_),
            ..
        }
    );
    if archiving && worktree_gone && hosted.session.log_is_empty() {
        let directories = hosted.session.directories();
        match discard::remove(directories.project(), &id, &host.session_ids) {
            Ok(()) => {
                hosted.session.close_log();
                log::info!("session {id}: discarded, it never had a turn");
                return Ended {
                    retired,
                    discarded: true,
                };
            }
            Err(e) => log::warn!("session {id}: could not discard: {e}"),
        }
    }
    // A deliberate archive is recorded last, so a restarted host leaves the
    // session dormant (docs/resumption.md); a host shutdown records nothing.
    if archiving {
        // Where a test lands the watcher's removal before the record (`before_archived`).
        #[cfg(test)]
        {
            let interleaved = hosted.session.before_archived.lock().unwrap().take();
            if let Some(interleaved) = interleaved {
                interleaved(&hosted.session);
            }
        }
        if let Err(e) = hosted.session.append_archived(archived_by) {
            log::warn!("session {id}: could not log the archive: {e}");
        }
    }
    // The archive record is the last append. Closing here rather than at
    // the `Session`'s drop is what lets a resume follow the archive at once:
    // an open SSE stream or a handler can still be holding the session.
    hosted.session.close_log();
    // Announced only for a deliberate archive: a host shutdown cascades
    // sessions through here with `archiving` false, and a dying host has
    // nothing to announce to.
    if archiving {
        log::info!("session {id}: archived");
    }
    Ended {
        retired,
        discarded: false,
    }
}

/// Retire the managed worktree `session` works at or inside (docs/worktrees.md),
/// when this session is the tree's last occupant leaving it. Any occupant's archive
/// considers the tree — creator and inheritor alike — and the tree's own identity,
/// its `efference/<id>` branch, names what is retired, not the session's.
/// [`WorktreeOutcome::NotPresent`] when the session works in no managed worktree or
/// its checkout is already gone (which the answer marks with `worktree_absent`), and
/// [`WorktreeOutcome::InUse`] when other sessions
/// still work in the tree: it stays, with no outcome to record. The outcome is
/// appended to the session's log, which outlives the runtime's shutdown because the
/// `Session` owns it.
async fn retire_worktree(host: &Arc<Host>, session: &Arc<Session>, id: &str) -> WorktreeOutcome {
    let directories = session.directories();
    let project = directories.project().to_path_buf();
    let Some((root, tree_id)) =
        crate::record::session_dir::worktree::root_of(directories.working())
    else {
        return WorktreeOutcome::NotPresent;
    };
    let Some(retired) = host
        .retire_unoccupied(&project, &root, &tree_id, session.child_env())
        .await
    else {
        return WorktreeOutcome::InUse { path: root };
    };
    if let Some(event) = retired.clone().into_event(&project, &tree_id)
        && let Err(e) = session.append(0, Payload::Worktree(event))
    {
        log::warn!("session {id}: could not log the worktree outcome: {e}");
    }
    match retired {
        worktree::Retired::Absent => WorktreeOutcome::NotPresent,
        outcome => WorktreeOutcome::Retired {
            path: root,
            outcome,
        },
    }
}
