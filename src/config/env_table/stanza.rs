//! Masking the literal env of a stdio MCP stanza (docs/env.md).
//!
//! A `[mcp.servers.<name>]` stanza with a `command` has its own `env` map, which
//! [`crate::tools::mcp`] overlays on the child after the table's answer. Those values
//! never pass through [`EnvPolicy::build_session`], which reads the base environment and the
//! table's own entries, so this folds them into the masker under the same rules: the
//! variable's name is resolved against the table, and a value under
//! [`MASKABILITY_FLOOR`] is not a needle.

use std::collections::BTreeMap;

use super::{EnvEntry, EnvPolicy, MASKABILITY_FLOOR, Table};
use crate::config::{McpServerEntry, McpTransport};

impl EnvPolicy {
    /// Add the maskable values of every stdio stanza's `env` map to the session's masker.
    /// A name is maskable when the table's rule for it has `mask` set (the built-in
    /// `*_TOKEN`, `*_KEY` and similar globs, or the operator's own entries in `user`,
    /// which is the `[env]` table of the config being adopted); a value is
    /// maskable at [`MASKABILITY_FLOOR`] characters or more, as in
    /// [`build_session`](Self::build_session). Returns the names of the variables
    /// the floor excluded, for the caller to report by name only.
    ///
    /// Additive like [`absorb_config`](Self::absorb_config): boot calls it once for the
    /// session's stanzas, and a config edit calls it again for the edited file's, so a
    /// stanza added mid-session is covered from the edit on. A value a stanza no longer
    /// has stays a needle for the session.
    pub fn absorb_mcp_env(
        &self,
        user: &BTreeMap<String, EnvEntry>,
        servers: &BTreeMap<String, McpServerEntry>,
    ) -> Vec<String> {
        let table = Table::merge_with_host(user, &self.host_credentials);
        let mut below_floor = Vec::new();
        let mut to_mask: Vec<(String, String)> = Vec::new();
        for server in servers.values() {
            let McpTransport::Stdio { env, .. } = &server.transport else {
                continue;
            };
            for (name, value) in env {
                if !table.resolve(name).0.mask {
                    continue;
                }
                if value.chars().count() < MASKABILITY_FLOOR {
                    below_floor.push(name.clone());
                } else {
                    to_mask.push((name.clone(), value.clone()));
                }
            }
        }
        self.masker.absorb(&to_mask);
        below_floor.sort();
        below_floor.dedup();
        below_floor
    }
}

#[cfg(test)]
mod test;
