//! The host process's termination signals (docs/control-channel.md). The first SIGINT,
//! SIGTERM, SIGQUIT or SIGHUP begins the host's graceful shutdown; a signal that arrives
//! once a shutdown has begun kills the language servers, waits briefly for them to be
//! reaped, and exits the process.
//!
//! The binary installs this, not a listener. trillium's own handler exits on the second
//! signal without unwinding, and a language server runs in a process group of its own,
//! to which a terminal's interrupt is never delivered: a host that exits that way leaves
//! every one of them running.

use crate::host::Host;
use std::io;
use std::sync::Arc;
use tokio::signal::unix::{SignalKind, signal};

/// Handle the process's termination signals for `host` until its shutdown completes.
/// Registering fails only when the runtime cannot install a handler.
pub fn handle(host: &Arc<Host>) -> io::Result<()> {
    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut terminate = signal(SignalKind::terminate())?;
    let mut quit = signal(SignalKind::quit())?;
    let mut hangup = signal(SignalKind::hangup())?;
    let host = Arc::clone(host);
    tokio::spawn(async move {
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
                    "shutting down: sessions are finishing and language servers stopping; \
                     interrupt again to stop the language servers now and exit"
                );
                drop(host.swansong().shut_down());
            } else {
                log::warn!("stopping the language servers now and exiting");
                crate::tools::lsp::force(Arc::clone(host.language_servers())).await;
                std::process::exit(1);
            }
        }
    });
    Ok(())
}
