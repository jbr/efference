//! The resume hold (docs/resumption.md): a session resumed at a pending batch enters the
//! batch at once, and stops before each step that would send a model request or run a
//! call until a person acts. A question or a gate is not behind it: each is a wait on a
//! person already.
//!
//! The hold is one flag, set when the session is built over a log that ends at a pending
//! batch (`construct.rs`). It is cleared for good at the first action of a person that
//! lets the work go on (`person.rs`), or when the trajectory that entered the batch ends,
//! so it never outlives that trajectory. While it is clear, the loop's check is one load.

use super::*;

/// How a wait at the resume hold ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HoldWait {
    /// The hold was clear, or was cleared while the loop waited: the step goes on.
    Released,
    /// The operator's interrupt ended the wait. The latch stays set for the caller to
    /// read or consume.
    Interrupted,
}

impl Session {
    /// Whether the resume hold is set.
    pub(crate) fn resume_held(&self) -> bool {
        self.resume_hold.load(Ordering::SeqCst)
    }

    /// Clear the resume hold for good. A loop parked at it is moved back to the phase it
    /// parked from now, so a `settle` racing its wake does not read the wait that just
    /// ended (`phase.rs`), and woken.
    pub(crate) fn release_resume_hold(&self) {
        if !self.resume_hold.swap(false, Ordering::SeqCst) {
            return;
        }
        let parked_from = *self.resume_parked_from.lock().unwrap();
        self.end_wait(
            |phase| {
                phase
                    == LoopPhase::Blocked {
                        reason: BlockedReason::ResumeHeld,
                    }
            },
            parked_from,
        );
        self.resume_released.notify_waiters();
        self.touch_state();
    }

    /// Wait at the resume hold before a step that needs a person: returns at once while
    /// the hold is clear, and otherwise parks in the phase `blocked` with reason
    /// `resume_held` until a person's action clears it or the operator interrupts. The
    /// phase the loop was in is restored when the park ends.
    ///
    /// The wakes are armed before the flag and the latch are read, as
    /// [`continue_wake`](Self::continue_wake) arms its own, so a release or an interrupt
    /// landing between the read and the await still wakes it.
    pub(crate) async fn await_resume_release(&self) -> HoldWait {
        if !self.resume_held() {
            return HoldWait::Released;
        }
        let interrupt = self.interrupt_signal();
        let mut parked = None;
        let ended = loop {
            let released = self.resume_released.notified();
            let interrupted = interrupt.notified();
            tokio::pin!(released, interrupted);
            released.as_mut().enable();
            interrupted.as_mut().enable();
            if !self.resume_held() {
                break HoldWait::Released;
            }
            if self.interrupt_pending() {
                break HoldWait::Interrupted;
            }
            parked.get_or_insert_with(|| {
                let from = *self.phase.lock().unwrap();
                *self.resume_parked_from.lock().unwrap() = from;
                log::debug!("resumed at a pending batch — waiting for a person to go on");
                self.wait_phase(
                    LoopPhase::Blocked {
                        reason: BlockedReason::ResumeHeld,
                    },
                    from,
                )
            });
            tokio::select! {
                () = &mut released => {}
                () = &mut interrupted => {}
            }
        };
        drop(parked);
        ended
    }
}

#[cfg(test)]
mod test;
