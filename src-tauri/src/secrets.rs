//! API keys in the system keychain (macOS Keychain, Windows Credential Manager, Secret Service
//! on Linux), as in RapidRAW – never in settings files, sessions or logs.

use keyring_core::{Entry, Error};
use rapidlocate_core::CoreError;

/// The keychain entries' service name; each key's account is the service connection's id.
const KEYCHAIN_SERVICE: &str = "io.github.sebastian-xyz.rapidlocate";

/// Picks the platform's keychain. Without one (a Linux system without Secret Service), keys
/// cannot be stored and connecting a service says so.
pub fn init() {
    // End-to-end tests run where no keychain exists; keys then live in memory for this run
    // only. Nothing is written anywhere, so this cannot leak a key.
    if std::env::var_os("RAPIDLOCATE_TEST_KEYCHAIN").is_some_and(|v| v == "memory") {
        log::warn!("keys are kept in memory only (RAPIDLOCATE_TEST_KEYCHAIN=memory)");
        match keyring_core::mock::Store::new() {
            Ok(store) => keyring_core::set_default_store(store),
            Err(err) => log::warn!("no in-memory keychain: {err}"),
        }
        return;
    }
    #[cfg(target_os = "linux")]
    let store = std::thread::spawn(zbus_secret_service_keyring_store::Store::new)
        .join()
        .map_err(|_| Error::PlatformFailure("keychain init panicked".into()))
        .and_then(|r| r);
    #[cfg(target_os = "macos")]
    let store = apple_native_keyring_store::keychain::Store::new();
    #[cfg(windows)]
    let store = windows_native_keyring_store::Store::new();
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    match store {
        Ok(store) => keyring_core::set_default_store(store),
        Err(err) => log::warn!("no system keychain: {err}"),
    }
}

/// Runs a blocking keychain call on a plain OS thread outside any Tokio runtime context.
/// On Linux, `zbus-secret-service-keyring-store` uses `zbus`'s blocking client, whose
/// `block_on` creates/enters its own Tokio runtime and panics with
/// "Cannot start a runtime from within a runtime" if called on a Tokio worker or
/// `spawn_blocking` thread.
fn off_runtime<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, CoreError> + Send + 'static,
) -> Result<T, CoreError> {
    std::thread::spawn(f)
        .join()
        .map_err(|_| CoreError::KeychainUnavailable {
            detail: "keychain worker panicked".into(),
        })?
}

/// Async wrapper around [`off_runtime`] so async Tauri commands neither panic in `zbus` nor
/// block a Tokio worker thread while waiting for the OS keychain.
async fn off_runtime_async<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, CoreError> + Send + 'static,
) -> Result<T, CoreError> {
    tauri::async_runtime::spawn_blocking(move || off_runtime(f))
        .await
        .map_err(|err| CoreError::KeychainUnavailable {
            detail: err.to_string(),
        })?
}

pub async fn save_async(account: &str, key: &str) -> Result<(), CoreError> {
    let account = account.to_string();
    let key = key.to_string();
    off_runtime_async(move || entry(&account)?.set_password(&key).map_err(unavailable)).await
}

pub async fn load_async(account: &str) -> Result<String, CoreError> {
    let account = account.to_string();
    off_runtime_async(move || {
        entry(&account)?.get_password().map_err(|err| match err {
            Error::NoEntry => CoreError::KeychainUnavailable {
                detail: "no key stored for this service; connect it again".into(),
            },
            other => unavailable(other),
        })
    })
    .await
}

/// Succeeds if there was no key.
pub fn delete(account: &str) -> Result<(), CoreError> {
    let account = account.to_string();
    off_runtime(move || match entry(&account)?.delete_credential() {
        Ok(()) | Err(Error::NoEntry) => Ok(()),
        Err(err) => Err(unavailable(err)),
    })
}

fn entry(account: &str) -> Result<Entry, CoreError> {
    Entry::new(KEYCHAIN_SERVICE, account).map_err(unavailable)
}

/// The error text of keyring never contains the secret.
fn unavailable(err: Error) -> CoreError {
    CoreError::KeychainUnavailable {
        detail: err.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_round_trip_and_go_away() {
        keyring_core::set_default_store(keyring_core::mock::Store::new().unwrap());
        tauri::async_runtime::block_on(async {
            save_async("dawarich-1", "s3cret").await.unwrap();
            assert_eq!(load_async("dawarich-1").await.unwrap(), "s3cret");
            delete("dawarich-1").unwrap();
            assert!(load_async("dawarich-1").await.is_err());
            delete("dawarich-1").unwrap();
        });
    }
}
