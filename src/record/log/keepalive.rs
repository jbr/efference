//! The durable record of a cache keepalive loop that stopped pinging (docs/transport.md):
//! which lineage's, and why. A ping that goes out leaves its request stages; this says why
//! none follow.
//!
//! It never reaches the wire: [`Telemetry::KeepaliveStopped`] projects to nothing, and the
//! entry's own `at` is when the loop stopped.
//!
//! [`Telemetry::KeepaliveStopped`]: crate::record::log::Telemetry::KeepaliveStopped

use serde::{Deserialize, Serialize};

use super::RequestOrigin;

/// A keepalive loop stopped pinging.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct KeepaliveStop {
    /// The origin the loop's pings are recorded under: `keepalive` for the main prefix,
    /// `triage_keepalive` for the triage lineage.
    pub origin: RequestOrigin,
    #[serde(flatten)]
    pub why: KeepaliveStopReason,
}

/// Why a keepalive loop stopped pinging, stored as its `reason`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(tag = "reason", rename_all = "snake_case")]
pub enum KeepaliveStopReason {
    /// No real turn within the idle cap. The next real turn starts the pings again.
    IdleCap,
    /// The upstream rejected the ping's request itself, so the loop ended and sends none
    /// for as long as this host has the session open. `detail` is the refusal.
    Rejected { detail: String },
}
