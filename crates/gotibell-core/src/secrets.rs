//! Storage of the client token.

use std::fmt;
use std::future::Future;
use std::sync::{Mutex, PoisonError};

use tokio::runtime::Runtime;

use crate::{APP_ID, PORTAL_TIMEOUT, in_flatpak};

/// A readable keyring failure. It never contains the token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecretError(pub String);

impl fmt::Display for SecretError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for SecretError {}

/// Blocking token storage. The engine calls it from its own worker thread.
pub trait SecretStore: Send + Sync {
    fn get(&self) -> Result<Option<String>, SecretError>;
    fn set(&self, token: &str) -> Result<(), SecretError>;
    fn delete(&self) -> Result<(), SecretError>;
}

/// The system keyring (Secret Service, or the secret portal in a sandbox).
///
/// Do not call its methods from async code; they block, possibly on an unlock
/// prompt.
#[derive(Debug, Default, Clone, Copy)]
pub struct Keyring;

const ATTRIBUTES: [(&str, &str); 2] = [("application", APP_ID), ("type", "client-token")];

fn readable(error: oo7::Error) -> SecretError {
    SecretError(format!("The system keyring is not available: {error}"))
}

/// The runtime for all keyring calls. In a sandbox the portal library keeps one
/// connection for the whole process, and it dies with the runtime it started on.
fn runtime() -> Result<&'static Runtime, SecretError> {
    static RUNTIME: Mutex<Option<&'static Runtime>> = Mutex::new(None);
    let mut slot = RUNTIME.lock().unwrap_or_else(PoisonError::into_inner);
    if slot.is_none() {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .thread_name("gotibell-keyring")
            .enable_all()
            .build()
            .map_err(|e| SecretError(format!("Cannot use the system keyring: {e}")))?;
        *slot = Some(Box::leak(Box::new(runtime)));
    }
    Ok(slot.expect("filled above"))
}

/// Runs a future to completion. The extra thread turns a panic in the keyring
/// library into an error.
fn block_on<T: Send>(
    future: impl Future<Output = Result<T, SecretError>> + Send,
) -> Result<T, SecretError> {
    let runtime = runtime()?;
    std::thread::scope(|scope| {
        scope
            .spawn(|| {
                runtime.block_on(async {
                    // The system keyring may wait for the user to unlock it. A
                    // portal that never answers would block all later calls.
                    if in_flatpak() {
                        tokio::time::timeout(PORTAL_TIMEOUT, future)
                            .await
                            .unwrap_or_else(|_| {
                                Err(SecretError("The system keyring did not answer".into()))
                            })
                    } else {
                        future.await
                    }
                })
            })
            .join()
            .unwrap_or_else(|_| Err(SecretError("The system keyring failed".into())))
    })
}

async fn open() -> Result<oo7::Keyring, SecretError> {
    let keyring = oo7::Keyring::new().await.map_err(readable)?;
    keyring.unlock().await.map_err(readable)?;
    Ok(keyring)
}

impl SecretStore for Keyring {
    fn get(&self) -> Result<Option<String>, SecretError> {
        block_on(async {
            let keyring = open().await?;
            let items = keyring.search_items(&ATTRIBUTES).await.map_err(readable)?;
            let Some(item) = items.first() else {
                return Ok(None);
            };
            item.unlock().await.map_err(readable)?;
            let secret = item.secret().await.map_err(readable)?;
            String::from_utf8(secret.as_bytes().to_vec())
                .map(Some)
                .map_err(|_| SecretError("The stored token is not valid text".into()))
        })
    }

    fn set(&self, token: &str) -> Result<(), SecretError> {
        block_on(async {
            open()
                .await?
                .create_item("Gotibell client token", &ATTRIBUTES, token, true)
                .await
                .map_err(readable)
        })
    }

    fn delete(&self) -> Result<(), SecretError> {
        block_on(async { open().await?.delete(&ATTRIBUTES).await.map_err(readable) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn background_tasks_outlive_a_call() {
        let (done, finished) = std::sync::mpsc::channel();
        block_on(async {
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(50)).await;
                let _ = done.send(());
            });
            Ok(())
        })
        .unwrap();
        assert!(finished.recv_timeout(Duration::from_secs(5)).is_ok());
    }
}
