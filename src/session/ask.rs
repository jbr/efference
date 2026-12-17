//! The pending `ask` (docs/process-monitor.md): a question the loop has put to the operator
//! and is blocked on. The next submitted turn resolves it instead of opening a user turn.

use super::*;
use crate::protocol::state::AskView;
use crate::protocol::status::Returned;
use crate::protocol::turns::QueuedTurn;

/// The `ask` awaiting a reply. The sender is consumed by the turn that resolves it.
pub(super) struct AskState {
    pub(super) call_id: String,
    pub(super) question: String,
    /// This question's place among the asks of one completion, 1-based, and how many
    /// there are: they are put one at a time.
    n: usize,
    of: usize,
    /// Turns that were queued when the ask started, withdrawn the way
    /// `DELETE /turns/:submission_id` withdraws them.
    recalled: Vec<SubmittedTurn>,
    /// The question was put before a restart and is open again (docs/resumption.md): it
    /// was announced then, so it is not announced again.
    reopened: bool,
    reply: oneshot::Sender<SubmittedTurn>,
}

/// The loop's claim on a pending ask. Dropping it ends the ask — on a reply, an
/// interrupt, or an aborted batch — so nothing stays pending afterwards.
pub(crate) struct AskWait<'a> {
    session: &'a Session,
    call_id: String,
    rx: oneshot::Receiver<SubmittedTurn>,
}

impl AskWait<'_> {
    /// The reply, or `None` if the ask was ended from elsewhere.
    pub(crate) async fn reply(&mut self) -> Option<SubmittedTurn> {
        (&mut self.rx).await.ok()
    }
}

impl Drop for AskWait<'_> {
    fn drop(&mut self) {
        {
            let mut ask = self.session.ask.lock().unwrap();
            if ask.as_ref().is_some_and(|a| a.call_id == self.call_id) {
                *ask = None;
            }
        }
        self.session
            .end_wait(|phase| phase == LoopPhase::Asking, LoopPhase::Executing);
        // However the ask ended, its push has nothing left to announce
        // (docs/web-push.md).
        self.session
            .cancel_delayed_push(crate::record::log::PushCancel::AskEnded);
        // A reply that landed as the ask ended (an interrupt won the race) is not lost:
        // it opens the next turn, as a submission with nothing pending would.
        if let Ok(turn) = self.rx.try_recv() {
            self.session.submit_turn(turn);
        }
        self.session.settle_changed.notify_waiters();
        self.session.touch_state();
    }
}

impl Session {
    /// Start an ask and recall the turns queued before it (docs/process-monitor.md): they
    /// were written before the question existed, so they are neither its answer nor
    /// left behind it. Nothing is logged; the recalled turns are published on the ask
    /// ([`Session::asking`]).
    pub(crate) fn begin_ask(
        &self,
        call_id: &str,
        question: String,
        n: usize,
        of: usize,
    ) -> AskWait<'_> {
        self.open_ask(call_id, question, n, of, false)
    }

    /// [`begin_ask`](Self::begin_ask) for a question a resumed session puts again: it
    /// was open when the host stopped, and was announced then (docs/resumption.md), so
    /// it makes no moment — no push, and no record for a supervisor — and the status
    /// watcher does not post it (`subscriptions.rs`).
    pub(crate) fn reopen_ask(
        &self,
        call_id: &str,
        question: String,
        n: usize,
        of: usize,
    ) -> AskWait<'_> {
        self.open_ask(call_id, question, n, of, true)
    }

    fn open_ask(
        &self,
        call_id: &str,
        question: String,
        n: usize,
        of: usize,
        reopened: bool,
    ) -> AskWait<'_> {
        let (tx, rx) = oneshot::channel();
        let question_for_push = question.clone();
        {
            let mut ask = self.ask.lock().unwrap();
            let recalled: Vec<SubmittedTurn> = self.queue.lock().unwrap().drain(..).collect();
            *ask = Some(AskState {
                call_id: call_id.to_string(),
                question,
                n,
                of,
                recalled,
                reopened,
                reply: tx,
            });
        }
        // After the ask is stored, so a `settle` the phase wakes reads it.
        self.set_phase(LoopPhase::Asking);
        // The session is waiting on someone, as it is when a turn ends: its supervisor
        // when it has one, else the operator, who is pushed (docs/web-push.md); the
        // message is the question.
        if !reopened {
            self.moment(
                crate::record::log::MomentKind::Ask,
                self.supervisor(),
                push::ask_body(&question_for_push),
            );
        }
        AskWait {
            session: self,
            call_id: call_id.to_string(),
            rx,
        }
    }

    /// The queued turns the pending ask returned undelivered, each with its sender
    /// (docs/process-monitor.md).
    pub(crate) fn returned_by_ask(&self) -> Vec<Returned> {
        self.ask.lock().unwrap().as_ref().map_or_default(|ask| {
            ask.recalled
                .iter()
                .map(|turn| Returned {
                    source: turn.source.clone(),
                    // Descriptive status text: the readable flat form, which
                    // re-typing as text grants nothing by (docs/control-api.md).
                    text: turn.readable(),
                })
                .collect()
        })
    }

    /// Whether the pending ask is one a resumed session put again (docs/resumption.md).
    pub(super) fn ask_reopened(&self) -> bool {
        self.ask
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|ask| ask.reopened)
    }

    /// The pending ask, if any.
    pub(crate) fn asking(&self) -> Option<AskView> {
        self.ask.lock().unwrap().as_ref().map(|a| AskView {
            call_id: a.call_id.clone(),
            question: a.question.clone(),
            n: a.n,
            of: a.of,
            recalled: a.recalled.iter().map(QueuedTurn::from).collect(),
        })
    }

    /// Hand a submitted turn to the ask it resolves.
    pub(super) fn deliver_reply(&self, state: AskState, turn: SubmittedTurn) {
        // The receiver is gone only if the loop dropped its claim, which clears the ask
        // first; a failed send returns the turn to the queue path rather than losing it.
        if let Err(turn) = state.reply.send(turn) {
            self.submit_turn(turn);
            return;
        }
        // The answer ends the wait now (`phase.rs`).
        self.end_wait(|phase| phase == LoopPhase::Asking, LoopPhase::Executing);
    }
}
