//! The local file store (docs/secrets.md): every item in one obfuscated file under
//! `~/.efference/secrets`, for a machine with no Secret Service whose operator chose it
//! in setup (`[secrets] store = "file"`).
//!
//! The directory is the owner's alone (`0700`), and so is each file in it (`0600`), the
//! staged copy of an update included. A path that is a symbolic link, is not the kind
//! expected, belongs to another user or is open to other users is refused and left as
//! it is: the store neither reads nor writes through it.
//!
//! An update takes the exclusive lock on `lock`, reads `store`, writes the result to
//! `store.tmp`, flushes it, and renames it over `store`. A reader in any process sees
//! the old items or the new ones, and updates from separate processes apply one after
//! another. A process that dies inside an update leaves `store` as it was, and the next
//! update removes its staged copy. Reads take no lock.
//!
//! A missing directory or `store` is an empty store. A `store` that cannot be read back
//! fails every operation and is never replaced: an update over it would discard every
//! item it holds.

use std::fs::{File, OpenOptions};
use std::io::{ErrorKind, Read as _, Write as _};
use std::os::unix::fs::{DirBuilderExt as _, MetadataExt as _, OpenOptionsExt as _};
use std::path::{Path, PathBuf};

use crate::platform::home::tilde;

mod format;
use format::Items;
#[cfg(test)]
mod test;

/// The store's directory under `HOME`.
pub const RELATIVE_PATH: &str = ".efference/secrets";

/// How the store is described to a person (`Secrets::describe`).
pub const DESCRIPTION: &str = "the local file store in ~/.efference/secrets";

/// The items, as [`mod@format`] writes them.
const STORE: &str = "store";
/// The file whose exclusive lock an update holds.
const LOCK: &str = "lock";
/// The next `store`, before it is renamed into place.
const STAGED: &str = "store.tmp";

const DIR_MODE: u32 = 0o700;
const FILE_MODE: u32 = 0o600;

/// A point inside an update, where a test stops the writer ([`FileStore::update`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Step {
    /// The lock is held and the items are read; nothing is written yet.
    Read,
    /// The new items are flushed to the staged file; `store` is unchanged.
    Staged,
}

/// The store in one directory.
#[derive(Debug, Clone)]
pub(super) struct FileStore {
    dir: PathBuf,
    /// The user every path in the store belongs to: this process's effective user.
    owner: u32,
}

impl FileStore {
    pub(super) fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            owner: effective_uid(),
        }
    }

    /// Create the directory if there is none, and check it and any `store` in it, for a
    /// caller that offers to keep a value only where keeping one can work (setup).
    pub(super) fn open(&self) -> Result<(), String> {
        self.ensure_dir()?;
        self.read().map(drop)
    }

    pub(super) fn get(&self, name: &str) -> Result<Option<String>, String> {
        if !self.dir_exists()? {
            return Ok(None);
        }
        Ok(self.read()?.remove(name))
    }

    pub(super) fn set(&self, name: &str, value: &str) -> Result<(), String> {
        self.update(
            |items| {
                items.insert(name.to_string(), value.to_string());
                true
            },
            &mut |_| {},
        )
    }

    /// Remove `name`. Absent is not an error, and removing an absent item writes nothing.
    pub(super) fn delete(&self, name: &str) -> Result<(), String> {
        if !self.dir_exists()? {
            return Ok(());
        }
        self.update(|items| items.remove(name).is_some(), &mut |_| {})
    }

    /// Apply `edit` to the items under the lock, and write them back when it reports a
    /// change. `at` runs at each [`Step`]; outside tests it does nothing.
    pub(super) fn update(
        &self,
        edit: impl FnOnce(&mut Items) -> bool,
        at: &mut dyn FnMut(Step),
    ) -> Result<(), String> {
        self.ensure_dir()?;
        let lock = self.lock()?;
        let mut items = self.read()?;
        at(Step::Read);
        if edit(&mut items) {
            self.replace(&items, at)?;
        }
        drop(lock);
        Ok(())
    }

    /// Whether the directory exists, refusing one that is not safe to read.
    fn dir_exists(&self) -> Result<bool, String> {
        match std::fs::symlink_metadata(&self.dir) {
            Ok(metadata) => self.check(&self.dir, &metadata, Kind::Dir).map(|()| true),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
            Err(error) => Err(format!("could not read {}: {error}", tilde(&self.dir))),
        }
    }

    /// Create the directory, owner-only, if there is none, and check it.
    fn ensure_dir(&self) -> Result<(), String> {
        if self.dir_exists()? {
            return Ok(());
        }
        if let Some(parent) = self.dir.parent() {
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(DIR_MODE)
                .create(parent)
                .map_err(|error| format!("could not create {}: {error}", tilde(parent)))?;
        }
        match std::fs::DirBuilder::new().mode(DIR_MODE).create(&self.dir) {
            // Another process made it first; it is checked like any other.
            Ok(()) => {}
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
            Err(error) => {
                return Err(format!("could not create {}: {error}", tilde(&self.dir)));
            }
        }
        if self.dir_exists()? {
            Ok(())
        } else {
            Err(format!(
                "{} disappeared as it was created",
                tilde(&self.dir)
            ))
        }
    }

    /// Open `lock`, creating it owner-only, and wait for its exclusive lock. The lock is
    /// released when the file is dropped, or by the system when the process ends.
    fn lock(&self) -> Result<File, String> {
        let path = self.dir.join(LOCK);
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(FILE_MODE)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(&path)
            .map_err(|error| opening(&path, &error))?;
        self.check_open(&path, &file)?;
        file.lock()
            .map_err(|error| format!("could not lock {}: {error}", tilde(&path)))?;
        Ok(file)
    }

    /// The items in `store`, or none when there is no `store`.
    fn read(&self) -> Result<Items, String> {
        let path = self.dir.join(STORE);
        // `O_NONBLOCK` so a FIFO put in its place is refused rather than waited on.
        let mut file = match OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(&path)
        {
            Ok(file) => file,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Items::new()),
            Err(error) => return Err(opening(&path, &error)),
        };
        self.check_open(&path, &file)?;
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)
            .map_err(|error| format!("could not read {}: {error}", tilde(&path)))?;
        format::decode(&bytes).map_err(|why| {
            format!(
                "{} cannot be read as a secret store: {why}. It is left as it is; \
                 restore it from a backup, or move it aside to start an empty store",
                tilde(&path)
            )
        })
    }

    /// Write `items` to the staged file and rename it over `store`.
    fn replace(&self, items: &Items, at: &mut dyn FnMut(Step)) -> Result<(), String> {
        let staged = self.dir.join(STAGED);
        let store = self.dir.join(STORE);
        // Under the lock, a staged file is one a writer left when it died: no update
        // in progress has one.
        match std::fs::remove_file(&staged) {
            Ok(()) => {}
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => return Err(format!("could not remove {}: {error}", tilde(&staged))),
        }
        let written = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(FILE_MODE)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&staged)
            .and_then(|mut file| {
                file.write_all(&format::encode(items))?;
                file.sync_all()
            });
        if let Err(error) = written {
            let _ = std::fs::remove_file(&staged);
            return Err(format!("could not write {}: {error}", tilde(&staged)));
        }
        at(Step::Staged);
        std::fs::rename(&staged, &store).map_err(|error| {
            format!(
                "could not replace {} with {}: {error}",
                tilde(&store),
                tilde(&staged)
            )
        })?;
        // The rename is durable once the directory is flushed. A failure here leaves the
        // new items in place for every reader, so it is not reported as a failed write.
        if let Ok(dir) = File::open(&self.dir) {
            let _ = dir.sync_all();
        }
        Ok(())
    }

    /// Check a file opened at `path`, through the handle, so what is checked is what is
    /// read or locked.
    fn check_open(&self, path: &Path, file: &File) -> Result<(), String> {
        let metadata = file
            .metadata()
            .map_err(|error| format!("could not inspect {}: {error}", tilde(path)))?;
        self.check(path, &metadata, Kind::File)
    }

    /// Refuse a path that is a symbolic link, is not a `kind`, belongs to another user,
    /// or is open to other users.
    fn check(&self, path: &Path, metadata: &std::fs::Metadata, kind: Kind) -> Result<(), String> {
        let shown = tilde(path);
        let file_type = metadata.file_type();
        if file_type.is_symlink() {
            return Err(format!(
                "{shown} is a symbolic link; the secret store uses only its own {}",
                kind.noun()
            ));
        }
        let fits = match kind {
            Kind::Dir => file_type.is_dir(),
            Kind::File => file_type.is_file(),
        };
        if !fits {
            return Err(format!("{shown} is not a {}", kind.noun()));
        }
        if metadata.uid() != self.owner {
            return Err(format!(
                "{shown} belongs to another user (uid {}), so the secret store does not use it",
                metadata.uid()
            ));
        }
        let mode = metadata.mode() & 0o777;
        if mode & 0o077 != 0 {
            return Err(format!(
                "{shown} is open to other users (mode {mode:03o}), so the secret store does \
                 not use it; `chmod {:o} {shown}` makes it the owner's alone",
                kind.mode()
            ));
        }
        Ok(())
    }
}

/// What a path in the store is expected to be.
#[derive(Clone, Copy)]
enum Kind {
    Dir,
    File,
}

impl Kind {
    fn noun(self) -> &'static str {
        match self {
            Kind::Dir => "directory",
            Kind::File => "regular file",
        }
    }

    fn mode(self) -> u32 {
        match self {
            Kind::Dir => DIR_MODE,
            Kind::File => FILE_MODE,
        }
    }
}

/// A failed open of `path`, naming a symbolic link as one: `O_NOFOLLOW` reports it as
/// `ELOOP`.
fn opening(path: &Path, error: &std::io::Error) -> String {
    if error.raw_os_error() == Some(libc::ELOOP) {
        format!(
            "{} is a symbolic link; the secret store uses only its own regular file",
            tilde(path)
        )
    } else {
        format!("could not open {}: {error}", tilde(path))
    }
}

/// This process's effective user id.
fn effective_uid() -> u32 {
    // SAFETY: `geteuid` takes no arguments, reads no memory of the caller's, and cannot fail.
    #[allow(unsafe_code)]
    unsafe {
        libc::geteuid()
    }
}
