//! The `cold` state topic (docs/control-api.md, docs/transport.md): whether the
//! session's prompt cache is believed to have expired.
//!
//! The belief is a function of the clock — the last request on the main prefix plus
//! the provider's cache lifetime ([`believed_cold_since`]) — so nothing mutates when it
//! turns true. [`cold_watch`] re-reads it on a short period and pings the topic differ
//! when it moves; a request moving it back to warm is followed by an append, which
//! wakes the differ anyway.

use super::*;
use crate::protocol::state::Cold;
use crate::record::log::Telemetry;
use crate::record::log::{
    Audience, ColdEvent, ColdReason, LogEntry, ReleasedBy, RequestStageKind, Timestamp, UnparkCause,
};
use std::collections::HashMap;

/// Why the loop is stopped at its cold check mid-turn (the `cold_parked` loop phase,
/// docs/control-api.md): what a status subscriber is told.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ParkReason {
    /// The cache is believed expired: continuing pays `context_tokens` uncached. The
    /// loop waits for a person to act (a turn, a continue, a decision, an answer), or a
    /// compaction.
    Expired {
        since: Timestamp,
        context_tokens: Option<u64>,
    },
    /// A compaction summarized the history while the loop was parked, so the belief is gone and
    /// the next turn or continue resumes the loop.
    Compacted,
}

/// How often [`cold_watch`] re-reads the belief: the topic turns at most this late.
const COLD_CHECK: Duration = Duration::from_secs(15);

impl Session {
    /// Record the provider's cache lifetime (`Provider::cache_ttl`). Set once at boot,
    /// and only for a model with a prompt cache: without one every request is uncached,
    /// so there is nothing to keep and no cold state.
    pub(crate) fn set_cache_ttl(&self, ttl: Duration) {
        let _ = self.cache_ttl.set(ttl);
        self.touch_state();
    }

    /// Record that the main prefix was abandoned at `at`: a resume on another main model
    /// reads the whole history uncached whatever the clock says. Set before the usage
    /// record is attached, whose requests belong to the old model and seed no touch
    /// clock (`session/metrics.rs`), so nothing is pinged and the session is cold until a
    /// request on the new prefix is made.
    pub(crate) fn mark_cache_lost(&self, at: Timestamp) {
        let _ = self.cache_lost.set(at);
    }

    /// From when the cache is believed expired, or `None` while it is believed warm,
    /// before the first request on the main prefix (unless a main-model switch abandoned
    /// one, [`Self::mark_cache_lost`]), and on a model with no cache.
    ///
    /// Only a request on the current prefix counts: after a compaction nothing has sent the
    /// new one, which is the state of a session that has made no request at all.
    ///
    /// A session with nothing to compact is not cold either. Cold is a question put to the
    /// operator — pay the read, or compact — and where everything since the last compaction
    /// fits in the verbatim tail there is only one answer, so nothing is asked.
    pub(crate) fn cold_since(&self) -> Option<Timestamp> {
        let ttl = *self.cache_ttl.get()?;
        let compacted_at = self.last_compaction_at();
        let last_touch = self
            .metrics
            .lock()
            .unwrap()
            .last_request_wall
            .filter(|touch| compacted_at.is_none_or(|compaction| touch.0 > compaction.0));
        // A prefix abandoned by a main-model switch is cold from that moment, until a
        // request on the new one (or a compaction, which replaces the history) follows it.
        let lost = self
            .cache_lost
            .get()
            .copied()
            .filter(|lost| last_touch.is_none_or(|touch| touch.0 <= lost.0))
            .filter(|lost| compacted_at.is_none_or(|compaction| lost.0 > compaction.0));
        let since = match lost {
            Some(lost) => lost,
            None => believed_cold_since(last_touch, Timestamp::now(), ttl)?,
        };
        let log = self.log.lock().unwrap();
        compact::compaction_cut(log.entries(), compact::COMPACTION_TAIL_TOKENS)?;
        Some(since)
    }

    /// The `cold` topic, or `None` while the cache is believed warm. `context_tokens` is
    /// the last turn's prompt — what reading the context unfolded would cost, in tokens.
    pub(super) fn cold(&self) -> Option<Cold> {
        let since = self.cold_since()?;
        Some(Cold {
            since,
            context_tokens: self.cold_context_tokens(),
        })
    }

    /// Why the loop is parked at its cold check, or `None` when it is not.
    pub(super) fn park_reason(&self) -> Option<ParkReason> {
        if self.loop_phase() != LoopPhase::ColdParked {
            return None;
        }
        Some(match self.cold_since() {
            Some(since) => ParkReason::Expired {
                since,
                context_tokens: self.cold_context_tokens(),
            },
            None => ParkReason::Compacted,
        })
    }

    /// The last turn's prompt in tokens: what reading the context unfolded would cost.
    pub(super) fn cold_context_tokens(&self) -> Option<u64> {
        self.metrics
            .lock()
            .unwrap()
            .last_turn_usage
            .as_ref()
            .map(Usage::prompt_tokens)
    }
}

impl Session {
    /// A person acted (docs/control-api.md): recorded while the session is believed cold, and
    /// releases a loop parked at the cold check, or the next check the loop reaches, and
    /// lets a held inbox wake through; `by` is the action, kept in the log beside the
    /// park it releases. Nothing is left behind when the session is warm, so an action
    /// taken before a cold moment does not release a later one. A loop parked since
    /// before a compaction, with the belief gone, is woken the same way.
    pub(crate) fn release_cold(&self, by: ReleasedBy) {
        if self.cold_since().is_some() {
            self.record_cold(ColdEvent::Released { by });
            self.person_acted.store(true, Ordering::SeqCst);
            self.end_cold_park();
            self.cold_signal.notify_waiters();
        } else {
            self.wake_cold_check();
        }
    }

    /// Which action a turn is: an answer when an `ask` is pending (the turn resolves it
    /// instead of opening a user turn, `submit_turn`), otherwise a turn.
    pub(crate) fn turn_released_by(&self) -> ReleasedBy {
        if self.asking().is_some() {
            ReleasedBy::Ask
        } else {
            ReleasedBy::Turn
        }
    }

    /// Append one step of the cold check to the log (docs/control-api.md). A failed
    /// write is reported and dropped: the record must not fail what it describes.
    fn record_cold(&self, event: ColdEvent) {
        let turn = self.latest_turn();
        if let Err(e) = self.append(turn, Payload::Telemetry(Telemetry::Cold(event))) {
            log::warn!("cold record: append failed: {e}");
        }
    }

    /// Let a parked cold check look again: after a compaction the session is not cold,
    /// and the operator's next turn or continue resumes it.
    pub(crate) fn wake_cold_check(&self) {
        if self.cold_parked.load(Ordering::SeqCst) {
            self.end_cold_park();
            self.cold_signal.notify_waiters();
        }
    }

    /// A person's action ends the park now, before the loop wakes to it, so a `settle`
    /// racing the wake does not read the park that just ended (`phase.rs`). The loop
    /// goes on to the request the check stood before.
    fn end_cold_park(&self) {
        self.end_wait(
            |phase| phase == LoopPhase::ColdParked,
            LoopPhase::Requesting,
        );
    }

    /// Hold until the cache has the main prefix as it stands (docs/session-title.md): for a
    /// detached side task that would otherwise write that prefix a second time — the title
    /// ask. A task may be left waiting for good, when no later request is answered, so its
    /// owner ends it with the session.
    pub(crate) async fn wait_until_prefix_cached(&self) {
        loop {
            let appended = self.appended.notified();
            tokio::pin!(appended);
            appended.as_mut().enable();
            if self.prefix_cached() {
                return;
            }
            appended.await;
        }
    }

    /// Whether a request on the main prefix as it stands has begun streaming, which is when
    /// the entry it wrote becomes readable (docs/log-and-projection.md, *Concurrent
    /// timing*), and the entry is not believed expired since. A request sent before a
    /// compaction, or before a main-model switch, was on another prefix.
    fn prefix_cached(&self) -> bool {
        let Some(begun) = prefix_begun_at(self.log.lock().unwrap().entries()) else {
            return false;
        };
        if self.cache_lost.get().is_some_and(|lost| begun.0 <= lost.0) {
            return false;
        }
        let Some(ttl) = self.cache_ttl.get() else {
            return true;
        };
        let touched = self.metrics.lock().unwrap().last_request_wall;
        let last = touched.map_or(begun, |touch| Timestamp(touch.0.max(begun.0)));
        believed_cold_since(Some(last), Timestamp::now(), *ttl).is_none()
    }

    /// The loop's cold check, before any request on the main prefix: returns at once
    /// while the cache is believed warm, consumes a person's action when it is not,
    /// and otherwise parks — a decision point, so `?wait` answers — until a person
    /// acts. An action left over from a cold moment that has since passed is dropped.
    pub(crate) async fn await_warm_or_person(&self) {
        loop {
            let notified = self.cold_signal.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            let believed_cold = self.cold_since();
            let Some(since) = believed_cold else {
                self.person_acted.store(false, Ordering::SeqCst);
                return self.unpark_cold(UnparkCause::Warm);
            };
            if self.person_acted.swap(false, Ordering::SeqCst) {
                return self.unpark_cold(UnparkCause::Person);
            }
            if !self.cold_parked.swap(true, Ordering::SeqCst) {
                log::debug!(
                    "cold — waiting for a person before reading the expired cache, or a compaction"
                );
                self.record_cold(ColdEvent::Parked {
                    reason: ColdReason::Expired,
                    since,
                    context_tokens: self.cold_context_tokens(),
                });
                self.set_phase(LoopPhase::ColdParked);
            }
            notified.await;
        }
    }

    fn unpark_cold(&self, cause: UnparkCause) {
        if self.cold_parked.swap(false, Ordering::SeqCst) {
            self.record_cold(ColdEvent::Unparked { cause });
            self.end_cold_park();
        }
    }

    /// [`Self::new_notification_wake`], held while the cache is believed cold: an idle triage is a
    /// request on the main prefix, so a notification waits in the inbox until a person
    /// acts (or a compaction makes the session warm again).
    pub(crate) async fn inbox_wake_while_warm(&self) {
        loop {
            self.new_notification_wake().await;
            if self.cold_since().is_none() {
                return;
            }
            self.cold_signal.notified().await;
        }
    }
}

/// When the latest request on the main prefix that `entries` ends with began streaming, or
/// `None` when none has: the first streamed event of a request sent after the last summary
/// on the transcript the agent reads. A send that failed after it began, or that the same
/// request replaced with another, does not count, since what it wrote is unknown.
fn prefix_begun_at(entries: &[LogEntry]) -> Option<Timestamp> {
    // Reading backwards: the latest stage read of each request that settles whether its
    // send before that counts, with when it began streaming, or `None` where it does not.
    let mut later: HashMap<u64, Option<Timestamp>> = HashMap::new();
    for entry in entries.iter().rev() {
        match &entry.payload {
            Payload::Summary(summary) if summary.audience == Audience::All => return None,
            Payload::Telemetry(Telemetry::RequestStage(stage))
                if stage.origin.touches_main_prefix() =>
            {
                match stage.stage {
                    RequestStageKind::FirstByte => {
                        later.entry(stage.request).or_insert(Some(entry.at));
                    }
                    RequestStageKind::Failed { .. } => {
                        later.insert(stage.request, None);
                    }
                    RequestStageKind::Sent => {
                        if let Some(begun) = later.insert(stage.request, None).flatten() {
                            return Some(begun);
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
    None
}

/// Publish the `cold` topic's transitions: re-read the belief every [`COLD_CHECK`] and
/// signal the topic differ when it changes. Spawned beside the keepalive for a model
/// with a cache.
pub(crate) async fn cold_watch(session: Arc<Session>) {
    let mut last = session.cold_since();
    loop {
        tokio::time::sleep(COLD_CHECK).await;
        let now = session.cold_since();
        if now != last {
            session.touch_state();
            last = now;
        }
    }
}
