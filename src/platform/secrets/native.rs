//! The platform's own store through `keyring-core` (docs/secrets.md): the login keychain
//! for an identity-signed macOS binary, and the Secret Service on Linux. Opened by the first
//! operation that needs it, and once per process.

use std::sync::{Mutex, PoisonError};

use keyring_core::{Entry, Error};

#[cfg(target_os = "macos")]
pub const DESCRIPTION: &str = "the login keychain";
#[cfg(target_os = "linux")]
pub const DESCRIPTION: &str = "the Secret Service (login collection)";
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub const DESCRIPTION: &str = "no store on this platform";

/// Whether the platform store is `keyring-core`'s default yet. Held for
/// the length of an open, so concurrent first operations make one
/// connection between them.
static OPENED: Mutex<bool> = Mutex::new(false);

/// Make the platform store `keyring-core`'s default if no earlier call
/// has. A failure is not kept: the next operation tries again, so a
/// store that comes up later serves a process that is already running.
pub fn open() -> Result<(), super::OpenError> {
    let mut opened = OPENED.lock().unwrap_or_else(PoisonError::into_inner);
    if !*opened {
        let store = platform_store().map_err(|error| super::OpenError {
            absent: absent(&error),
            reason: format!("{DESCRIPTION} could not be opened: {error}"),
        })?;
        keyring_core::set_default_store(store);
        *opened = true;
    }
    Ok(())
}

/// Connect to this platform's store. On Linux this is the D-Bus dial.
fn platform_store() -> keyring_core::Result<std::sync::Arc<keyring_core::CredentialStore>> {
    #[cfg(target_os = "macos")]
    {
        let store = apple_native_keyring_store::keychain::Store::new()?;
        Ok(store)
    }
    #[cfg(target_os = "linux")]
    {
        let store = zbus_secret_service_keyring_store::Store::new()?;
        Ok(store)
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        Err(Error::NotSupportedByStore(
            "efference has no store backend for this platform".to_string(),
        ))
    }
}

// `absent` downcasts to this crate's `secret_service::Error`, and the store boxes its
// own; with two major versions in the tree the downcast compiles and never matches. The
// store's `platform_failure` takes its `secret_service::Error`, so this fails to compile
// unless the two are one type.
#[cfg(target_os = "linux")]
const _: fn(secret_service::Error) -> Error =
    zbus_secret_service_keyring_store::errors::platform_failure;

/// Whether a failed open shows there is no Secret Service to open: no session bus,
/// which the `secret-service` crate reports as `Unavailable` (no bus address, or no
/// socket at it), or a bus on which nothing owns the service's name and nothing is
/// installed to start for it. A locked collection, a refused or failed call, and a
/// service that is installed but fails to start are other failures (docs/secrets.md).
#[cfg(target_os = "linux")]
fn absent(error: &Error) -> bool {
    use std::error::Error as _;
    use zbus::fdo::Error as Fdo;
    let Some(error) = error
        .source()
        .and_then(|source| source.downcast_ref::<secret_service::Error>())
    else {
        return false;
    };
    match error {
        secret_service::Error::Unavailable
        | secret_service::Error::ZbusFdo(Fdo::ServiceUnknown(_) | Fdo::NameHasNoOwner(_)) => true,
        secret_service::Error::Zbus(zbus::Error::MethodError(name, _, _)) => matches!(
            name.as_str(),
            "org.freedesktop.DBus.Error.ServiceUnknown"
                | "org.freedesktop.DBus.Error.NameHasNoOwner"
        ),
        secret_service::Error::Zbus(zbus::Error::FDO(error)) => {
            matches!(**error, Fdo::ServiceUnknown(_) | Fdo::NameHasNoOwner(_))
        }
        _ => false,
    }
}

/// Off Linux the platform store is never the Secret Service, so no failure shows it
/// absent.
#[cfg(not(target_os = "linux"))]
fn absent(_: &Error) -> bool {
    false
}

fn entry(name: &str) -> Result<Entry, String> {
    Entry::new(super::SERVICE, name).map_err(|error| error.to_string())
}

pub fn get(name: &str) -> Result<Option<String>, String> {
    match entry(name)?.get_password() {
        Ok(value) => Ok(Some(value)),
        Err(Error::NoEntry) => Ok(None),
        Err(error) => Err(error.to_string()),
    }
}

pub fn set(name: &str, value: &str) -> Result<(), String> {
    entry(name)?
        .set_password(value)
        .map_err(|error| error.to_string())
}

pub fn delete(name: &str) -> Result<(), String> {
    match entry(name)?.delete_credential() {
        Ok(()) | Err(Error::NoEntry) => Ok(()),
        Err(error) => Err(error.to_string()),
    }
}
