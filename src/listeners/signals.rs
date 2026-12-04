//! The host process's termination signals (docs/control-channel.md). The first SIGINT,
//! SIGTERM, SIGQUIT or SIGHUP begins the host's graceful shutdown; a signal that arrives
//! once a shutdown has begun closes all child admission, kills the process groups the
//! host still owns — foreground and background bash, stdio MCP servers, and language
//! servers — gives their owners one shared window to reap them, and exits the process
//! with status 1.
//!
//! The binary installs this, not a listener. trillium's own handler exits on the second
//! signal without unwinding, and a child runs in a process group of its own, to which a
//! terminal's interrupt is never delivered: a host that exits that way leaves every one
//! of them running.

use crate::host::Host;
use std::io;
use std::sync::Arc;
use tokio::signal::unix::{SignalKind, signal};
use tokio::task::JoinHandle;

/// Handle the process's termination signals for `host` until its shutdown completes.
/// Registering fails only when the runtime cannot install a handler; the returned task
/// is the handler, which the binary joins after serving so a forced exit that outlives
/// graceful teardown still runs (docs/control-channel.md).
pub fn handle(host: &Arc<Host>) -> io::Result<JoinHandle<()>> {
    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut terminate = signal(SignalKind::terminate())?;
    let mut quit = signal(SignalKind::quit())?;
    let mut hangup = signal(SignalKind::hangup())?;
    let host = Arc::clone(host);
    let handler = tokio::spawn(async move {
        let completed = host.swansong().clone().into_future();
        tokio::pin!(completed);
        loop {
            tokio::select! {
                () = &mut completed => return,
                _ = interrupt.recv() => {}
                _ = terminate.recv() => {}
                _ = quit.recv() => {}
                _ = hangup.recv() => {}
            }
            if host.swansong().state().is_running() {
                log::info!(
                    "shutting down: sessions are finishing and children stopping; \
                     interrupt again to kill every child now and exit"
                );
                drop(host.swansong().shut_down());
            } else {
                log::warn!(
                    "forcing shutdown: killing every child process group and language \
                     server, then exiting"
                );
                force_exit_phase(&host).await;
                std::process::exit(1);
            }
        }
    });
    Ok(handler)
}

/// The forced half of the second signal: close admission, kill every owned group, and
/// wait for the owners under one deadline. It does not exit; the signal handler does,
/// so the whole phase can be driven directly by a test (docs/control-channel.md).
pub(crate) async fn force_exit_phase(host: &Host) {
    // Admission first: a language server that launches concurrently is either
    // admitted before this and killed here, or refused. The session registry makes
    // the same transition under its own lock.
    crate::tools::lsp::begin_forced_exit(host.language_servers());
    host.owned_children().force();

    let language_servers = crate::tools::lsp::wait_reaped(Arc::clone(host.language_servers()));
    let children = host.owned_children().wait_empty();
    let both = async {
        tokio::join!(language_servers, children);
    };
    let bound = crate::tools::lsp::REAP_BOUND;
    if tokio::time::timeout(bound, both).await.is_err() {
        log::warn!("child process groups still reaping after {bound:?}; exiting anyway");
    }
}

#[cfg(test)]
mod test;
