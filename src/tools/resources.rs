//! Harness resources, served to the file tools as an fs-mcp backend (docs/context.md).
use super::Toolbox;
use crate::config::guide;
use fs_mcp::backend::{Error, Fetched, Stat};
use std::{
    future::Future,
    pin::Pin,
    sync::{Arc, OnceLock},
};

/// A host-backed content reader, owned by a session's toolbox, not part of tools[].
pub trait ResourceReader: Send + Sync {
    fn read<'a>(
        &'a self,
        uri: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<String, String>> + Send + 'a>>;
}

/// The `efference://` backend layered over the session's local filesystem
/// ([`Toolbox::bash_and_mcps`]). It answers for the whole reserved scheme, by the same
/// test the permission classifier applies ([`guide::is_virtual`]), so a path the
/// classifier read-grants as a resource is never looked up on disk.
///
/// Guide documents are served from the binary. The model catalog is served by the
/// host's [`ResourceReader`], which a hosted boot installs after the toolbox is built;
/// the slot is shared between the toolbox and the copy fs-mcp holds.
#[derive(Clone, Default)]
pub(super) struct Resources {
    host: Arc<OnceLock<Box<dyn ResourceReader>>>,
}

/// Whether `path` names the model catalog, with or without a query.
fn is_catalog(path: &str) -> bool {
    path.split_once('?').map_or(path, |(base, _)| base) == crate::inference::catalog::resource::URI
}

/// Whether `path` names a level of the scheme above the documents: the scheme itself
/// or the guide mount.
fn is_directory(path: &str) -> bool {
    let path = path.trim_end_matches('/');
    path == guide::SCHEME.trim_end_matches('/') || path == guide::MOUNT.trim_end_matches('/')
}

impl fs_mcp::Backend for Resources {
    fn claims(&self, spec: &str) -> bool {
        guide::is_virtual(spec)
    }

    fn display(&self, path: &str) -> String {
        path.to_string()
    }

    async fn stat(&self, path: &str) -> Result<Stat, Error> {
        if guide::lookup(path).is_some() || is_catalog(path) {
            Ok(Stat::file())
        } else if is_directory(path) {
            Ok(Stat::directory())
        } else {
            Err(Error::not_found_with(guide::unknown(path)))
        }
    }

    /// An unknown resource is `NotFound` with the list of resources that exist, which
    /// is what a reader of a mistyped slug needs. `read` shows that text for the path
    /// as written and again for the path without a `:range` suffix.
    async fn read(&self, path: &str) -> Result<Fetched, Error> {
        if let Some(document) = guide::lookup(path) {
            return Ok(Fetched::new(document.body));
        }
        if !is_catalog(path) {
            return Err(Error::not_found_with(guide::unknown(path)));
        }
        let Some(host) = self.host.get() else {
            return Err(Error::message(
                "the model catalog requires a hosted session; no host resource reader is mounted",
            ));
        };
        host.read(path)
            .await
            .map(Fetched::new)
            .map_err(Error::message)
    }
}

impl Toolbox {
    /// Install the host's reader for dynamic resources, independently of enabled
    /// session-control verbs. The first reader installed is kept.
    pub fn mount_resources(&mut self, reader: Box<dyn ResourceReader>) {
        let _ = self.resources.host.set(reader);
    }
}

#[cfg(test)]
mod test;
