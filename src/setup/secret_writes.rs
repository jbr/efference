//! What a setup run changed in the secret store (docs/operating.md). A key pasted to be
//! kept, a ChatGPT login and a stored secret's removal each change the store when they
//! happen, while the configuration file is written only at the end, so a run cancelled
//! after one of them has changed the store and not the file. [`SecretWrites`] keeps the
//! list, and its cancellation message says what stays changed.

use std::cell::RefCell;
use std::collections::BTreeMap;

use super::*;

/// A [`Probe`] that passes every call to the probe it wraps and keeps a list of the
/// store items a call wrote or removed.
pub struct SecretWrites<'a, Q> {
    inner: &'a Q,
    /// Each item changed during the run, with the last thing done to it.
    changed: RefCell<BTreeMap<String, Write>>,
}

/// The last change made to an item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Write {
    Saved,
    Removed,
}

impl<'a, Q: Probe> SecretWrites<'a, Q> {
    pub fn new(inner: &'a Q) -> Self {
        Self {
            inner,
            changed: RefCell::new(BTreeMap::new()),
        }
    }

    fn record(&self, name: &str, write: Write) {
        self.changed.borrow_mut().insert(name.to_string(), write);
    }

    /// What to say when the run is cancelled: that nothing was written, or that the
    /// configuration file was not changed but the store was, naming the items.
    pub fn cancelled(&self) -> String {
        let changed = self.changed.borrow();
        let names = |write: Write| -> Vec<String> {
            changed
                .iter()
                .filter(|(_, done)| **done == write)
                .map(|(name, _)| format!("`{name}`"))
                .collect()
        };
        let (saved, removed) = (names(Write::Saved), names(Write::Removed));
        if saved.is_empty() && removed.is_empty() {
            return "setup cancelled; nothing was written".to_string();
        }
        let store = self
            .inner
            .secret_store()
            .unwrap_or_else(|_| "the secret store".to_string());
        let count = |names: &[String]| match names.len() {
            1 => "1 credential was".to_string(),
            n => format!("{n} credentials were"),
        };
        let mut said = format!("{Cancelled}, but ");
        if !saved.is_empty() {
            said.push_str(&format!(
                "{} already saved to {store} ({})",
                count(&saved),
                saved.join(", ")
            ));
        }
        if !removed.is_empty() {
            if !saved.is_empty() {
                said.push_str(", and ");
            }
            said.push_str(&format!(
                "{} already removed from {store} ({})",
                count(&removed),
                removed.join(", ")
            ));
        }
        said
    }
}

impl<Q: Probe> Probe for SecretWrites<'_, Q> {
    fn env_var(&self, name: &str) -> Option<String> {
        self.inner.env_var(name)
    }

    fn secret_store(&self) -> Result<String, String> {
        self.inner.secret_store()
    }

    fn store_secret(&self, name: &str, value: &str) -> Result<(), String> {
        self.inner.store_secret(name, value)?;
        self.record(name, Write::Saved);
        Ok(())
    }

    fn platform_store(&self) -> PlatformStore {
        self.inner.platform_store()
    }

    fn use_file_store(&self) -> Result<String, String> {
        self.inner.use_file_store()
    }

    fn codex_cache(&self) -> Result<String, String> {
        self.inner.codex_cache()
    }

    async fn chatgpt_login(
        &self,
        connection: &str,
        say: &mut dyn FnMut(&str),
    ) -> Result<ChatGptLogin, String> {
        let login = self.inner.chatgpt_login(connection, say).await?;
        self.record(
            &crate::platform::secrets::oauth_name(connection),
            Write::Saved,
        );
        Ok(login)
    }

    fn secret_value(&self, name: &str) -> Result<Option<String>, String> {
        self.inner.secret_value(name)
    }

    fn delete_secret(&self, name: &str) -> Result<(), String> {
        self.inner.delete_secret(name)?;
        self.record(name, Write::Removed);
        Ok(())
    }

    async fn check_key(&self, target: &Target, key: &str) -> Result<Option<KeyReport>, String> {
        self.inner.check_key(target, key).await
    }

    async fn list_models(&self, target: &Target, key: &str) -> Result<Vec<ModelListing>, String> {
        self.inner.list_models(target, key).await
    }

    async fn check_model(
        &self,
        target: &Target,
        key: &str,
        model: &str,
    ) -> Result<ModelReport, String> {
        self.inner.check_model(target, key, model).await
    }
}
