//! Where a ChatGPT connection's login is stored and which issuer mints it
//! (docs/transport.md).

use std::sync::Arc;

use super::{DeviceCode, Ended, Grant, Issuer, RefreshError, RequestError, device, refresh};
use crate::platform::secrets::Secrets;

/// Where a connection's login is stored, and the issuer that mints it: what a login
/// made under a running host needs beyond the connection's credential
/// (docs/transport.md).
#[derive(Clone)]
pub struct LoginSource {
    secrets: Arc<Secrets>,
    /// The login's name in the secret store (`oauth:<item>`, docs/secrets.md).
    item: String,
    issuer: Issuer,
}

impl LoginSource {
    pub fn new(secrets: Arc<Secrets>, item: &str, issuer: Issuer) -> Self {
        Self {
            secrets,
            item: item.to_string(),
            issuer,
        }
    }

    /// Ask the issuer for a device code (`device.rs`).
    pub async fn request_code(&self) -> Result<DeviceCode, RequestError> {
        device::request_code(&self.issuer).await
    }

    /// Wait for the person to enter `code`, and trade it for a grant. Nothing is stored.
    pub async fn complete(&self, code: &DeviceCode) -> Result<Grant, Ended> {
        device::complete(&self.issuer, code).await
    }

    /// Store `grant` under this login's name.
    pub fn store(&self, grant: &Grant) -> Result<(), String> {
        grant.save(&self.secrets, &self.item)
    }

    /// The stored grant, if there is one.
    pub fn load(&self) -> Result<Option<Grant>, String> {
        Grant::load(&self.secrets, &self.item)
    }

    /// Trade `grant`'s refresh token for a fresh grant, stored under this login's name
    /// ([`refresh`]).
    pub async fn refresh(&self, grant: &Grant) -> Result<Grant, RefreshError> {
        refresh(&self.issuer, &self.secrets, &self.item, grant).await
    }

    /// The same login with its issuer replaced by `issuer`, which a test scripts.
    #[cfg(test)]
    pub(crate) fn with_issuer(mut self, issuer: Issuer) -> Self {
        self.issuer = issuer;
        self
    }
}
