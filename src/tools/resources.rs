//! Harness resources, served to the file tools as an fs-mcp backend (docs/context.md).
use super::Toolbox;
use crate::config::guide;
use fs_mcp::backend::{Entry, Error, Fetched, ListOptions, Stat};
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

/// The two levels of the scheme above the documents.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Level {
    /// `efference://`: the guide mount and the model catalog.
    Scheme,
    /// `efference://guide/`: the documents.
    Guide,
}

/// The level `path` names, with or without a trailing `/`.
fn level(path: &str) -> Option<Level> {
    let path = path.trim_end_matches('/');
    if path == guide::SCHEME.trim_end_matches('/') {
        Some(Level::Scheme)
    } else if path == guide::MOUNT.trim_end_matches('/') {
        Some(Level::Guide)
    } else {
        None
    }
}

/// The guide mount's name under the scheme.
fn mount_name() -> &'static str {
    guide::MOUNT[guide::SCHEME.len()..].trim_end_matches('/')
}

/// One entry per document, each path prefixed with `prefix`. The summary is the
/// document's own description, the line its preamble stub has.
fn documents(prefix: &str, options: &ListOptions) -> impl Iterator<Item = Entry> {
    let metadata = options.metadata;
    let prefix = prefix.to_string();
    guide::DOCUMENTS.iter().map(move |document| {
        let entry =
            Entry::file(format!("{prefix}{}", document.slug)).with_summary(document.description);
        if metadata {
            entry.with_size(document.body.len() as u64)
        } else {
            entry
        }
    })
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
        } else if level(path).is_some() {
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

    /// The scheme lists the guide mount and the model catalog; the mount lists the
    /// documents. The catalog is listed and is not read by a search that walks the
    /// scheme: reading it runs a catalog query, and its text is not a document.
    async fn list(&self, dir: &str, options: &ListOptions) -> Result<Vec<Entry>, Error> {
        match level(dir) {
            Some(Level::Guide) => Ok(documents("", options).collect()),
            Some(Level::Scheme) => {
                let catalog = crate::inference::catalog::resource::URI;
                let catalog = catalog.strip_prefix(guide::SCHEME).unwrap_or(catalog);
                let mut entries = vec![
                    Entry::directory(mount_name()),
                    Entry::file(catalog)
                        .with_summary("model slugs, prices, and capabilities")
                        .unsearchable(),
                ];
                if options.recursive {
                    entries.extend(documents(&format!("{}/", mount_name()), options));
                }
                Ok(entries)
            }
            None => Err(Error::not_found_with(guide::unknown(dir))),
        }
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
