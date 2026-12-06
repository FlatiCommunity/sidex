//! Secret storage commands — thin wrapper around `SecretStorage`.
//!
//! The system keyring is the default backend; an explicitly enabled KDBX
//! vault is shared by provider credentials and the extension secret service.

use std::sync::Arc;

use sidex_auth::{SecretStorage, StorageError, VaultStatus};
use tauri::{AppHandle, Manager};
use zeroize::Zeroizing;

pub struct SecretsStore {
    pub(crate) inner: SecretStorage,
}

impl SecretsStore {
    fn new(storage: SecretStorage) -> Self {
        Self { inner: storage }
    }
}

pub fn initialize(app: &AppHandle) -> Result<(), String> {
    let data_dir = crate::app_dirs::app_data_dir();
    // state.vscdb -> ItemTable, matching how the VS Code platform (and
    // Cursor, which this layout is modeled on) persist user-scoped state.
    let db_path = data_dir
        .join("User")
        .join("globalStorage")
        .join("state.vscdb");
    let storage = SecretStorage::open(db_path).map_err(|e| e.to_string())?;
    app.manage(Arc::new(SecretsStore::new(storage)));
    Ok(())
}

#[tauri::command]
pub async fn secret_get(
    store: tauri::State<'_, Arc<SecretsStore>>,
    key: String,
) -> Result<Option<String>, String> {
    let store = Arc::clone(store.inner());
    tauri::async_runtime::spawn_blocking(move || store.inner.get(&key).map_err(|e| e.to_string()))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub async fn secret_set(
    store: tauri::State<'_, Arc<SecretsStore>>,
    key: String,
    value: String,
) -> Result<(), String> {
    let store = Arc::clone(store.inner());
    let value = Zeroizing::new(value);
    tauri::async_runtime::spawn_blocking(move || {
        store.inner.set(&key, &value).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub async fn secret_delete(
    store: tauri::State<'_, Arc<SecretsStore>>,
    key: String,
) -> Result<(), String> {
    let store = Arc::clone(store.inner());
    tauri::async_runtime::spawn_blocking(move || {
        store.inner.delete(&key).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub fn secret_keys(store: tauri::State<'_, Arc<SecretsStore>>) -> Result<Vec<String>, String> {
    store.inner.keys().map_err(|e| e.to_string())
}

#[tauri::command]
pub fn secret_vault_status(
    store: tauri::State<'_, Arc<SecretsStore>>,
) -> Result<VaultStatus, String> {
    store.inner.vault_status().map_err(|e| e.to_string())
}

// KDF, keyring migration and restart are blocking operations. Run them away
// from the webview thread and return only the status, never the passphrase.
async fn change_vault(
    app: AppHandle,
    restart_on_error: bool,
    operation: impl FnOnce(&SecretStorage) -> Result<VaultStatus, StorageError> + Send + 'static,
) -> Result<VaultStatus, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let store = app
            .try_state::<Arc<SecretsStore>>()
            .ok_or("secret storage is not initialized")?;
        let result = operation(&store.inner);
        let vault_blocks_reads = store
            .inner
            .vault_status()
            .map_or(true, |status| status.enabled && !status.unlocked);
        if result.is_ok() || restart_on_error || vault_blocks_reads {
            // Restart the bundled agent so a locked vault is not represented
            // by the provider credentials inherited by its previous process.
            crate::server::server_restart(app.clone())?;
        }
        result.map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn secret_vault_enable(
    app: AppHandle,
    passphrase: String,
) -> Result<VaultStatus, String> {
    change_vault(app, false, move |store| store.enable_vault(passphrase)).await
}

#[tauri::command]
pub async fn secret_vault_unlock(
    app: AppHandle,
    passphrase: String,
) -> Result<VaultStatus, String> {
    change_vault(app, false, move |store| store.unlock_vault(passphrase)).await
}

#[tauri::command]
pub async fn secret_vault_lock(app: AppHandle) -> Result<VaultStatus, String> {
    change_vault(app, true, SecretStorage::lock_vault).await
}
