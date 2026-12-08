//! The `needs_login` topic every hosted session publishes (docs/transport.md): the
//! connections its roles use whose login was refused, or which have none stored.
//!
//! Host state: one [`HostLogins`] lives on `Host` and is handed to each session the host
//! adopts ([`Session::set_logins`]). The state itself is each connection's credential
//! cell, read when the topic is computed, and the host touches every session when a cell
//! enters or leaves it (`host/logins.rs`).

use super::*;
use crate::inference::api::AuthValue;
use crate::protocol::state::ConnectionNeedsLogin;

/// The host's connections whose credential comes from a login, by name.
#[derive(Default)]
pub(crate) struct HostLogins(Vec<(String, AuthValue)>);

impl HostLogins {
    pub(crate) fn new(logins: Vec<(String, AuthValue)>) -> Self {
        Self(logins)
    }

    /// Each connection and its credential's cell.
    pub(crate) fn iter(&self) -> impl Iterator<Item = (&str, &AuthValue)> {
        self.0.iter().map(|(name, auth)| (name.as_str(), auth))
    }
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
            .filter(|(name, _)| used.contains(name))
            .filter_map(|(_, auth)| auth.needs_login())
            .map(|needs| ConnectionNeedsLogin {
                connection: needs.connection,
                reason: needs.reason,
            })
            .collect()
    }
}
