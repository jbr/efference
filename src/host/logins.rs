//! The host's logins (docs/transport.md): each connection whose credential comes from a
//! login is kept renewed under the host's `Swansong`, and every hosted session's
//! `needs_login` topic moves when one enters or leaves the needs-login state.

use super::*;

impl Host {
    /// Keep every connection whose credential comes from a login renewed for this host's
    /// life ([`AuthValue::keep_renewed`]), and touch every hosted session each time one
    /// enters or leaves the needs-login state, as the update check does for its notice
    /// (`update_check.rs`). A connection that needs login as the host starts — none is
    /// stored — is logged once here; later entries are logged by the cell.
    ///
    /// [`AuthValue::keep_renewed`]: crate::inference::api::AuthValue::keep_renewed
    pub fn keep_logins_renewed(self: &Arc<Self>) {
        for (name, auth) in self.logins.iter() {
            match auth.needs_login() {
                Some(needs) => log::warn!("{name}: needs login: {}", needs.reason),
                None => log::info!(
                    "{name}: renewing its credential ahead of expiry while the host runs"
                ),
            }
            // Subscribed before the renewal starts, so a refusal at its first read
            // is passed to the sessions.
            let mut changes = auth.watch_login();
            let host = Arc::downgrade(self);
            tokio::spawn(self.swansong.interrupt(async move {
                while changes.changed().await.is_ok() {
                    let Some(host) = host.upgrade() else {
                        return;
                    };
                    host.touch_sessions();
                }
            }));
            tokio::spawn(self.swansong.interrupt(auth.clone().keep_renewed()));
        }
    }

    /// Wake every hosted session's topic watcher, for host state each one publishes.
    pub(crate) fn touch_sessions(&self) {
        let sessions: Vec<Arc<Session>> = self
            .sessions
            .lock()
            .unwrap()
            .hosted_iter()
            .map(|(_, hosted)| Arc::clone(&hosted.session))
            .collect();
        for session in sessions {
            session.touch_state();
        }
    }
}
