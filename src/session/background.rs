//! The detached drain task for one backgrounded process (docs/process-monitor.md).

use super::*;

/// Feed every output chunk into the registry's capture buffer until the child exits (EOF —
/// reached naturally, or because a kill closed the pipes), then mark it exited and
/// fire its exit notification into the inbox, where the next triage adjudicates
/// it like any notification. The process monitor lock is taken per chunk and never held
/// across an await.
pub(crate) async fn drain_background(
    shared: Arc<Session>,
    id: u64,
    mut child: crate::platform::children::OwnedChild,
    mut stdout: tokio::process::ChildStdout,
    mut stderr: tokio::process::ChildStderr,
) {
    crate::tools::bash::drain_pipes(
        &mut stdout,
        &mut stderr,
        std::future::pending::<()>(),
        |chunk| {
            let hits = shared.process_monitor.lock().unwrap().push_chunk(id, chunk);
            // A watch that matched in this chunk (docs/process-monitor.md) — posted to the
            // inbox like any ambient event, which is what wakes an idle agent. The
            // registry lock is already gone; `notify` takes the inbox's.
            // No slot: a watch fires once, so it has nothing to supersede — and the
            // process's `p#<id>` slot belongs to its exit notification, which a hit
            // must neither replace nor be replaced by (docs/inbox.md).
            for hit in hits {
                let (source, body) = hit.notification();
                shared.notify(Notification::new(source, body, None));
            }
            // The live process tail on the stream's ephemeral `output` class — lossy
            // and best-effort; a client seeds itself from the process resource and
            // layers these on top (docs/control-api.md).
            shared.publish_delta(StreamDelta::ProcessOutput {
                id,
                chunk: String::from_utf8_lossy(chunk).into_owned(),
            });
        },
    )
    .await;
    // The owned wait removes the registry record in the same critical section
    // that observes the reap, so the pid cannot be signalled as stale afterwards
    // (docs/control-channel.md).
    let status = child.wait().await.ok();
    let summary = shared.process_monitor.lock().unwrap().finish(id, status);
    // The child is reaped and out of the running set: teardown waiting on this
    // session's children can re-check (docs/process-monitor.md).
    shared.reaped.notify_waiters();
    shared.touch_state();
    if let Some(finished) = summary {
        // The durable half (docs/process-monitor.md): the exit is a fact about the
        // session, so it lands in the log where a reader with no daemon can still
        // answer what `p#<id>` did. Appended before the notification, so a reader
        // that sees the exit prose can always resolve the handle beside it.
        shared.append_process_event(crate::record::log::ProcessEvent {
            id,
            kind: crate::record::log::ProcessEventKind::Exited(finished.exit),
        });
        let slot = crate::tools::process_monitor::handle(id);
        shared.notify(Notification::new(
            finished.source,
            finished.body,
            Some(slot),
        ));
    }
}

impl Session {
    /// Spawn a backgrounded bash command into the process monitor (docs/process-monitor.md). Returns
    /// its `p#<n>` handle immediately; a detached task drains the child's output
    /// into the registry (re-surfaced live at each triage) and fires an exit
    /// notification when it ends. The child leads a fresh process group, so one
    /// `killpg` reaps it and any grandchildren on teardown.
    /// `call_id` is the `tool_use` this spawn answers — the call↔process mapping
    /// (docs/process-monitor.md), stamped at the mint so a client holding either half
    /// can find the other.
    pub fn spawn_background(
        self: &Arc<Self>,
        command: String,
        call_id: Option<String>,
    ) -> io::Result<String> {
        let mut cmd = Command::new("bash");
        cmd.current_dir(self.cwd())
            .arg("-c")
            .arg(&command)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0);
        self.env_policy.child_env().apply_tokio(&mut cmd);
        // The session scratch dir rides `$TMPDIR` into background children too,
        // mirroring the foreground `Bash` spawn (docs/tools.md).
        if let Some(scratch) = &self.scratch {
            cmd.env("TMPDIR", scratch);
        }
        let mut child = self.spawn_admitted(&mut cmd)?;
        let pgid = child.pgid();
        let stdout = child.take_stdout().expect("stdout is piped");
        let stderr = child.take_stderr().expect("stderr is piped");
        let id = {
            let mut monitor = self.process_monitor.lock().unwrap();
            let id = monitor.register_background(command, pgid, call_id);
            if let Some(handle) = child.kill_handle() {
                monitor.attach_group(id, handle);
            }
            id
        };
        self.record_mint(id);
        self.touch_state();
        tokio::spawn(drain_background(
            Arc::clone(self),
            id,
            child,
            stdout,
            stderr,
        ));
        Ok(crate::tools::process_monitor::handle(id))
    }

    /// Spawn a bash child through the host's owned-child registry when the session
    /// has one, so admission and the pgid record happen under one lock across the
    /// spawn (docs/control-channel.md). A host that is already forcing refuses the
    /// spawn instead of letting it run unowned.
    fn spawn_admitted(
        &self,
        cmd: &mut Command,
    ) -> io::Result<crate::platform::children::OwnedChild> {
        match &self.owned_children {
            Some(owned) => crate::platform::children::OwnedChildren::spawn(owned, cmd),
            None => crate::platform::children::unowned_spawn(cmd),
        }
    }

    /// Spawn the loop's *foreground* command and mint its process-monitor entry
    /// under the same admission (docs/process-monitor.md). The caller receives
    /// the sole owner of the `Child`; the entry holds a non-owning kill handle so
    /// the session's teardown can signal the group under the registry lock.
    pub(crate) fn begin_foreground(
        &self,
        cmd: &mut Command,
        command: String,
        call_id: Option<String>,
    ) -> io::Result<(crate::platform::children::OwnedChild, u64)> {
        let child = self.spawn_admitted(cmd)?;
        let id = {
            let mut monitor = self.process_monitor.lock().unwrap();
            let id = monitor.register_foreground(command, child.pgid(), call_id);
            if let Some(handle) = child.kill_handle() {
                monitor.attach_group(id, handle);
            }
            id
        };
        self.touch_state();
        Ok((child, id))
    }

    /// Register the loop's freshly-spawned *foreground* command in the process
    /// namespace (docs/process-monitor.md): addressable — and listed on the `processes`
    /// topic — from spawn, so the handoff is a property change on a resource that
    /// already exists. Returns the spawn-minted id.
    pub fn register_foreground(
        &self,
        command: String,
        pgid: Option<u32>,
        call_id: Option<String>,
    ) -> u64 {
        let id = self
            .process_monitor
            .lock()
            .unwrap()
            .register_foreground(command, pgid, call_id);
        self.touch_state();
        id
    }

    /// Feed one raw foreground output chunk into the process's capture, so
    /// `GET /processes/:id/output` can seed a cold-opened client mid-run
    /// (docs/control-api.md). No state touch: buffer content is not topic state.
    /// Watches are scanned here as they are on the background drain — one path, so
    /// a watch registered before a detach keeps matching across the handoff.
    pub fn push_process_chunk(&self, id: u64, chunk: &[u8]) {
        let hits = self.process_monitor.lock().unwrap().push_chunk(id, chunk);
        for hit in hits {
            let (source, body) = hit.notification();
            self.notify(Notification::new(source, body, None));
        }
    }

    /// Register a one-shot output watch by the model's `p#<n>` vocabulary
    /// (`watch_process`, docs/process-monitor.md). `false` if the handle is unparseable,
    /// unknown, or already exited; the count is what the process is now waiting on.
    pub fn watch_bg(&self, handle: &str, pattern: String) -> Option<usize> {
        let id = crate::tools::process_monitor::parse_handle(handle)?;
        let mut process_monitor = self.process_monitor.lock().unwrap();
        process_monitor
            .watch(id, pattern)
            .then(|| process_monitor.watch_count(id))
    }

    /// Drop a completed foreground command from the registry: its canonical output
    /// is the paired `tool_result` (docs/process-monitor.md).
    pub fn conclude_foreground(&self, id: u64) -> bool {
        let removed = self.process_monitor.lock().unwrap().remove(id);
        self.touch_state();
        removed
    }

    /// Adopt a *detached foreground* command into the background (the
    /// foreground→background handoff, docs/process-monitor.md). `id` is the entry the
    /// loop registered at spawn: the flip keeps the id and the capture — every
    /// pre-detach byte was already fed live by the foreground chunk sink, so the
    /// surrendered `seed` is not re-pushed — and from here the same
    /// drain task and exit notification as a spawned background process take over.
    pub fn adopt_background(
        self: &Arc<Self>,
        detached: crate::tools::bash::DetachedBash,
        id: u64,
    ) -> String {
        let crate::tools::bash::DetachedBash {
            child,
            stdout,
            stderr,
            ..
        } = detached;
        {
            let mut monitor = self.process_monitor.lock().unwrap();
            // The same registration carries over: the handoff is a property change,
            // not a second spawn (docs/process-monitor.md). The monitor's
            // non-owning kill handle stays in place; the child itself moves into
            // the drain task below.
            monitor.make_background(id);
        }
        // The handle becomes a durable fact here, not at the foreground spawn:
        // this is where it enters prose the model and the operator read
        // (docs/process-monitor.md). The record's spawn stamp is the original spawn's,
        // so the adoption doesn't backdate the process.
        self.record_mint(id);
        self.touch_state();
        tokio::spawn(drain_background(
            Arc::clone(self),
            id,
            child,
            stdout,
            stderr,
        ));
        crate::tools::process_monitor::handle(id)
    }

    /// `PATCH /processes/:id {background: true}` (docs/process-monitor.md): ask the loop to detach the
    /// running foreground tool into the process monitor, optionally attaching an
    /// operator note the handoff delivers as the next user message. A no-op if
    /// nothing is mid-tool (no waiter → the wake is lost; the note is cleared
    /// when the next foreground bash starts).
    pub fn request_detach(&self, note: Option<String>) {
        *self.detach_note.lock().unwrap() = note.filter(|n| !n.trim().is_empty());
        self.detach.notify_waiters();
    }

    /// Consume the pending detach note — called by the loop when a detach lands.
    pub fn take_detach_note(&self) -> Option<String> {
        self.detach_note.lock().unwrap().take()
    }

    /// What `GET /processes` and the `processes` state topic carry — structure only,
    /// no tail (docs/control-api.md). Distinct from
    /// [`bg_snapshot`](Self::bg_snapshot), the model-facing triage view; see
    /// [`ProcessState`](crate::protocol::state::ProcessState) for why they diverge.
    pub(crate) fn process_states(&self) -> Vec<crate::protocol::state::ProcessState> {
        self.process_monitor.lock().unwrap().process_states()
    }

    /// The triage's ambient `background` section (docs/process-monitor.md) — a snapshot of
    /// running, un-muted processes, taken under the lock so the loop can hand it to
    /// the fork, which then awaits.
    ///
    /// The command and tail are captured process output, which is placed in the triage
    /// request without passing through the log, so the session's masker is applied
    /// here (docs/env.md). They render after the cache breakpoint, in the
    /// throwaway tail of the triage request (docs/triage.md), so masking them moves
    /// no cached prefix byte.
    pub fn bg_snapshot(&self) -> Vec<BgView> {
        let mut views = self.process_monitor.lock().unwrap().views();
        for view in &mut views {
            view.command = self.env_policy.mask(&view.command);
            view.tail = self.env_policy.mask(&view.tail);
        }
        views
    }

    /// Snapshot a process's current tail for a pin — `(source, body)` ready to wrap
    /// in a [`Notification`] (docs/process-monitor.md). The
    /// handle string is the model's vocabulary; an unparseable one answers like an
    /// unknown process.
    pub fn bg_pin_snapshot(&self, handle: &str) -> Option<(String, String)> {
        let id = crate::tools::process_monitor::parse_handle(handle)?;
        self.process_monitor.lock().unwrap().pin_snapshot(id)
    }

    /// Mute a process's running tail (`dismiss` for a live process, docs/process-monitor.md — it keeps
    /// running and still notifies on exit).
    pub fn mute_bg(&self, handle: &str) {
        if let Some(id) = crate::tools::process_monitor::parse_handle(handle) {
            self.process_monitor.lock().unwrap().set_muted(id, true);
            self.touch_state();
        }
    }

    /// Whether a running background process can produce the next notification that
    /// wakes the loop-owned `wait` tool (docs/process-monitor.md).
    pub fn has_running_background(&self) -> bool {
        self.process_monitor
            .lock()
            .unwrap()
            .has_running_background()
    }

    /// The directed `list_processes` view (docs/process-monitor.md).
    pub fn bg_list_text(&self) -> String {
        self.process_monitor.lock().unwrap().list_text()
    }

    /// One paged read of a process's output as `read_process` prose
    /// (`read_since`, docs/process-monitor.md): the newest page of the retained
    /// output by default — at most 40 lines or 4 KiB — or the page after
    /// `cursor` with one; `max_bytes` raises the read to a byte-only limit of at
    /// least 4 — one UTF-8 character — and up to 32 KiB.
    /// `None` if the handle is unknown.
    pub fn bg_read_since(
        &self,
        handle: &str,
        cursor: Option<u64>,
        max_bytes: Option<u64>,
    ) -> Option<String> {
        let id = crate::tools::process_monitor::parse_handle(handle)?;
        self.process_monitor
            .lock()
            .unwrap()
            .read_since(id, cursor, max_bytes)
    }

    /// One *running* process's representation — the `PATCH`/`DELETE` target check
    /// for `/processes/:id` (docs/control-api.md).
    pub fn running_process(&self, id: u64) -> Option<crate::protocol::state::ProcessState> {
        self.process_monitor.lock().unwrap().running_state(id)
    }

    /// One process's record for `GET /processes/:id` — **any handle this session
    /// ever minted into the background**, running or exited (docs/process-monitor.md).
    /// The live registry answers first (it is the richer source and holds the
    /// capture the sibling output route reads); a log fold answers for a recorded
    /// session, or for a handle this daemon minted before a restart dropped the
    /// registry. `None` only when nothing anywhere names the id.
    pub fn process_record(&self, id: u64) -> Option<crate::tools::process_monitor::ProcessRecord> {
        let live = self.process_monitor.lock().unwrap().record(id);
        if live.is_some() {
            return live;
        }
        crate::tools::process_monitor::from_log(self.log.lock().unwrap().entries(), id)
    }

    /// Append the **mint** half of a process's durable record, read from the live
    /// registry (docs/process-monitor.md). Called where a handle enters the background
    /// namespace — a background spawn, or the handoff's adoption.
    fn record_mint(&self, id: u64) {
        // The registry lock is dropped before the append, which writes to disk:
        // every drain task takes this lock per output chunk.
        let event = self.process_monitor.lock().unwrap().spawn_event(id);
        if let Some(event) = event {
            self.append_process_event(event);
        }
    }

    /// Append one [`ProcessEvent`](crate::record::log::ProcessEvent) (docs/process-monitor.md).
    /// It projects to nothing, so its turn is audit grouping only and the
    /// in-flight turn is the honest placement — the same reasoning a `ConfigEdit`
    /// appended out of band uses. A failed write is reported and dropped: the
    /// record is worth having, and losing it must not fail the spawn or the exit
    /// path that was writing it.
    pub(crate) fn append_process_event(&self, event: crate::record::log::ProcessEvent) {
        let turn = self.latest_turn();
        if let Err(e) = self.append(turn, Payload::ProcessEvent(event)) {
            log::warn!("process record: append failed: {e}");
        }
    }

    /// One cursor read of a process's retained output, structured — the body of
    /// `GET /processes/:id/output` (docs/control-api.md). With no cursor it returns
    /// everything retained: the seed a cold-opened client renders before its first
    /// `process_output` delta.
    pub fn process_output_read(
        &self,
        id: u64,
        cursor: Option<u64>,
    ) -> Option<crate::tools::process_monitor::OutputRead> {
        self.process_monitor.lock().unwrap().read_output(id, cursor)
    }

    /// Set a running process's muted flag (`PATCH /processes/:id {muted}`,
    /// docs/control-api.md). `false` if no such running process.
    pub fn set_process_muted(&self, id: u64, muted: bool) -> bool {
        let set = self.process_monitor.lock().unwrap().set_muted(id, muted);
        if set {
            self.touch_state();
        }
        set
    }

    /// Kill a running process by id (`DELETE /processes/:id`, and the model's
    /// `kill_process`): signal its group through the host's registry handle, under
    /// the registry lock that `force` and the owner's reap take; the drain task
    /// then sees EOF and fires the exit notification. `false` if no such running
    /// process. The monitor lock is dropped before the kill (never held across it).
    pub fn kill_process(&self, id: u64) -> bool {
        let (group, pgid) = {
            let monitor = self.process_monitor.lock().unwrap();
            (monitor.group_of(id), monitor.pgid_of(id))
        };
        match (group, pgid) {
            // The registry lock serializes this against `force` and the owner's
            // reap, so a concluded process's pid is never signalled here.
            (Some(group), _) => {
                group.kill();
                true
            }
            // Only entries minted without a spawned child (tests) reach this.
            (None, Some(pgid)) => {
                crate::platform::spawn::kill_group(pgid);
                true
            }
            (None, None) => false,
        }
    }

    /// [`kill_process`](Self::kill_process) addressed by the model's `p#<n>`
    /// vocabulary; an unparseable handle answers like an unknown process.
    pub fn kill_bg(&self, handle: &str) -> bool {
        crate::tools::process_monitor::parse_handle(handle).is_some_and(|id| self.kill_process(id))
    }

    /// Signal every still-running background child's group — daemon teardown
    /// (docs/process-monitor.md ownership). Each kill goes through the host
    /// registry's handle when the entry has one, so it is serialized against a
    /// reap; a bare pgid remains only for entries minted without a child.
    /// Best-effort: a child that already exited is a benign `ESRCH`.
    ///
    /// Signalling only. `killpg` returns once the signal is queued, and a killed
    /// process stays in the table — answering `killpg(pgid, 0)` — until its
    /// parent waits it, so this returning does not mean the children are gone.
    /// Teardown wants [`reap_all_bg`](Self::reap_all_bg).
    pub fn kill_all_bg(&self) {
        let kills = self.process_monitor.lock().unwrap().running_kills();
        for (group, pgid) in kills {
            match group {
                Some(group) => group.kill(),
                None => {
                    if let Some(pgid) = pgid {
                        crate::platform::spawn::kill_group(pgid);
                    }
                }
            }
        }
    }

    /// Kill every background child **and wait for it to be reaped**, which is
    /// what session teardown means by "the session's processes are gone"
    /// (docs/process-monitor.md).
    ///
    /// The wait is on the reap itself, not a clock: `drain_background` is
    /// already awaiting `child.wait()` on every background child, and clears it
    /// from the running set when that returns. So there is no interval to tune
    /// and no window where scratch cleanup runs against a process still holding
    /// a file open under it.
    ///
    /// SIGKILL has already been sent, so there is no further signal to
    /// offer: a group that never leaves the table is blocked in the kernel, and
    /// no second signal from anywhere can move it. The operator's own recourse
    /// is the host's — a second shutdown signal ends the process outright.
    ///
    /// No drain task owns a *foreground* entry, so this would wait on one
    /// forever. At teardown none is left: the loop's future has been dropped,
    /// and the call's drop guard killed and removed its entry
    /// (docs/process-monitor.md).
    pub async fn reap_all_bg(&self) {
        loop {
            // Registered before the check: `notify_waiters` stores no permit, so
            // a reap landing between the two would otherwise be missed and this
            // would wait for a child that is already gone.
            let reaped = self.reaped.notified();
            self.kill_all_bg();
            if self
                .process_monitor
                .lock()
                .unwrap()
                .running_pgids()
                .is_empty()
            {
                return;
            }
            reaped.await;
        }
    }
}
