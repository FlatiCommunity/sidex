//! Secret storage implementation.
//!
//! The system keyring is the default backend. Once a dedicated KDBX vault is
//! enabled, the vault is authoritative for secrets and SQLite holds only
//! ordinary settings and migration metadata.

use std::path::{Path, PathBuf};

use parking_lot::Mutex;
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde::Serialize;
use zeroize::Zeroizing;

use crate::vault::{VaultError, VaultSession};

const SERVICE_NAME: &str = "sidex";
const SCHEMA: &str = r"
CREATE TABLE IF NOT EXISTS secret_index (
    key         TEXT PRIMARY KEY,
    fallback    BLOB,
    updated_at  INTEGER NOT NULL,
    is_plain    INTEGER NOT NULL DEFAULT 0 CHECK(is_plain IN (0, 1))
);
CREATE TABLE IF NOT EXISTS secret_vault_config (
    id INTEGER PRIMARY KEY CHECK(id = 1)
);
CREATE TABLE IF NOT EXISTS secret_vault_cleanup (
    key TEXT PRIMARY KEY
);
";

#[derive(Debug, thiserror::Error)]
pub enum StorageError {
    #[error("keyring error: {0}")]
    Keyring(#[from] keyring::Error),

    #[error("sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),

    #[error("io error: {0}")]
    Io(#[from] std::io::Error),

    #[error("value missing")]
    Missing,
    #[error("stored secret has invalid UTF-8")]
    InvalidSecret,
    #[error("KeePassXC vault is locked; unlock it in Settings > Privacy")]
    VaultLocked,
    #[error("KeePassXC vault is already enabled")]
    VaultAlreadyEnabled,
    #[error("KeePassXC vault is not enabled")]
    VaultNotEnabled,
    #[error("KeePassXC vault recovery requires the original migrated values")]
    VaultRecoveryConflict,
    #[error(
        "legacy keyring cleanup is pending for this secret; lock and unlock the vault to retry"
    )]
    VaultCleanupPending,
    #[error("key is already reserved for another storage type")]
    KeyConflict,
    #[error("KeePassXC vault: {0}")]
    Vault(String),
}

impl From<VaultError> for StorageError {
    fn from(error: VaultError) -> Self {
        Self::Vault(error.to_string())
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VaultStatus {
    pub enabled: bool,
    pub unlocked: bool,
    pub path: String,
    pub cleanup_pending: i64,
    pub recovery_pending: bool,
}

pub struct SecretStorage {
    db: Mutex<Connection>,
    // Всегда захватывается после db, включая смену режима.
    vault: Mutex<Option<VaultSession>>,
    vault_path: PathBuf,
    /// When false, the OS keyring is bypassed entirely and every value lives
    /// in the `SQLite` fallback. Tests need this: a test binary is unsigned and
    /// gets a fresh code signature on each build, so keyring access blocks on
    /// a permission prompt (and on headless CI there is no keyring at all).
    use_keyring: bool,
}

impl SecretStorage {
    /// Opens the storage, creating the `SQLite` index file beneath
    /// `<app-data>/UserData`.
    pub fn open(db_path: PathBuf) -> Result<Self, StorageError> {
        if let Some(parent) = db_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        Self::open_with_keyring(db_path, true)
    }

    /// Opens storage backed only by the `SQLite` file, never the OS keyring.
    ///
    /// Intended for isolated tests only. Never use for production secrets.
    pub fn open_without_keyring(db_path: PathBuf) -> Result<Self, StorageError> {
        Self::open_with_keyring(db_path, false)
    }

    fn open_with_keyring(db_path: PathBuf, use_keyring: bool) -> Result<Self, StorageError> {
        if let Some(parent) = db_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let vault_path = db_path.with_extension("secrets.kdbx");
        let mut conn = Connection::open(db_path)?;
        conn.pragma_update(None, "secure_delete", "ON")?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute_batch(SCHEMA)?;
        let has_plain_column: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('secret_index') WHERE name = 'is_plain')",
            [],
            |r| r.get(0),
        )?;
        if !has_plain_column {
            tx.execute_batch(
                "ALTER TABLE secret_index ADD COLUMN is_plain INTEGER NOT NULL DEFAULT 0 CHECK(is_plain IN (0, 1));
                 UPDATE secret_index SET is_plain = 1 WHERE fallback IS NOT NULL AND
                 (key GLOB 'sidex.baseurl.?*' OR key GLOB 'sidex.cli-auth.?*' OR key GLOB 'sidex.provider-off.?*');",
            )?;
        }
        tx.commit()?;
        Ok(Self {
            db: Mutex::new(conn),
            vault: Mutex::new(None),
            vault_path,
            use_keyring,
        })
    }

    pub fn get(&self, key: &str) -> Result<Option<String>, StorageError> {
        let mut db = self.db.lock();
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if self.vault_enabled(&tx)? {
            return self
                .vault
                .lock()
                .as_ref()
                .ok_or(StorageError::VaultLocked)?
                .get(key)
                .map_err(Into::into);
        }
        let value = legacy_get(&tx, key, self.use_keyring, true)?.0;
        tx.commit()?;
        Ok(value.map(|value| value.to_string()))
    }

    pub fn set(&self, key: &str, value: &str) -> Result<(), StorageError> {
        let mut db = self.db.lock();
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if self.vault_enabled(&tx)? {
            ensure_cleanup_complete(&tx, key)?;
            return self
                .vault
                .lock()
                .as_mut()
                .ok_or(StorageError::VaultLocked)?
                .set(key, value)
                .map_err(Into::into);
        }
        ensure_key_type(&tx, key, false)?;
        let fallback = if self.use_keyring {
            keyring_entry(key)?.set_password(value)?;
            None
        } else {
            Some(value.as_bytes())
        };
        tx.execute(
            "INSERT OR REPLACE INTO secret_index(key, fallback, updated_at, is_plain) VALUES (?1, ?2, ?3, 0)",
            params![key, fallback, now_millis()],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn delete(&self, key: &str) -> Result<(), StorageError> {
        let mut db = self.db.lock();
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if self.vault_enabled(&tx)? {
            ensure_cleanup_complete(&tx, key)?;
            return self
                .vault
                .lock()
                .as_mut()
                .ok_or(StorageError::VaultLocked)?
                .delete(key)
                .map_err(Into::into);
        }
        ensure_key_type(&tx, key, false)?;
        if self.use_keyring {
            match keyring_entry(key)?.delete_credential() {
                Ok(()) | Err(keyring::Error::NoEntry) => {}
                Err(err) => return Err(err.into()),
            }
        }
        tx.execute(
            "DELETE FROM secret_index WHERE key = ?1 AND is_plain = 0",
            params![key],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Reads a value the local index owns outright, never touching the keyring.
    ///
    /// Not everything a caller wants to persist is a secret. Base URLs, feature
    /// switches and opt-in flags are ordinary settings; routing them through
    /// the OS keyring buys no protection and costs the user an access prompt
    /// every time the app is rebuilt and re-signed.
    pub fn get_plain(&self, key: &str) -> Result<Option<String>, StorageError> {
        let db = self.db.lock();
        let row: Option<Option<Vec<u8>>> = db
            .query_row(
                "SELECT fallback FROM secret_index WHERE key = ?1 AND is_plain = 1",
                params![key],
                |r| r.get(0),
            )
            .optional()?;
        row.flatten()
            .map(String::from_utf8)
            .transpose()
            .map_err(|_| StorageError::InvalidSecret)
    }

    /// Stores a non-secret value in the local index only. See [`Self::get_plain`].
    pub fn set_plain(&self, key: &str, value: &str) -> Result<(), StorageError> {
        let mut db = self.db.lock();
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        ensure_key_type(&tx, key, true)?;
        tx.execute(
            "INSERT OR REPLACE INTO secret_index(key, fallback, updated_at, is_plain) VALUES (?1, ?2, ?3, 1)",
            params![key, value.as_bytes(), now_millis()],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Removes a non-secret value. See [`Self::get_plain`].
    pub fn delete_plain(&self, key: &str) -> Result<(), StorageError> {
        let db = self.db.lock();
        db.execute(
            "DELETE FROM secret_index WHERE key = ?1 AND is_plain = 1",
            params![key],
        )?;
        Ok(())
    }

    /// Reports whether a secret is indexed without accessing the system keyring.
    /// The vault must be unlocked before its contents can be inspected.
    pub fn has(&self, key: &str) -> Result<bool, StorageError> {
        let db = self.db.lock();
        if self.vault_enabled(&db)? {
            return Ok(self
                .vault
                .lock()
                .as_ref()
                .ok_or(StorageError::VaultLocked)?
                .keys()?
                .iter()
                .any(|entry| entry == key));
        }
        db.query_row(
            "SELECT EXISTS(SELECT 1 FROM secret_index WHERE key = ?1 AND is_plain = 0)",
            params![key],
            |r| r.get(0),
        )
        .map_err(Into::into)
    }

    pub fn keys(&self) -> Result<Vec<String>, StorageError> {
        let db = self.db.lock();
        if self.vault_enabled(&db)? {
            return self
                .vault
                .lock()
                .as_ref()
                .ok_or(StorageError::VaultLocked)?
                .keys()
                .map_err(Into::into);
        }
        indexed_keys(&db)
    }

    pub fn vault_status(&self) -> Result<VaultStatus, StorageError> {
        let db = self.db.lock();
        self.status_inner(&db, self.vault.lock().is_some())
    }

    /// Creates a new dedicated vault and moves existing indexed secrets into it.
    /// The backend switch and removal of plaintext rows happen only after the
    /// encrypted vault has been persisted and verified.
    pub fn enable_vault(&self, passphrase: String) -> Result<VaultStatus, StorageError> {
        let passphrase = Zeroizing::new(passphrase);
        if passphrase.is_empty() || passphrase.len() > 4096 {
            return Err(VaultError::InvalidInput.into());
        }
        let mut db = self.db.lock();
        let mut vault = self.vault.lock();
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if self.vault_enabled(&tx)? {
            return Err(StorageError::VaultAlreadyEnabled);
        }
        let snapshot = legacy_snapshot(&tx, self.use_keyring)?;
        let session = VaultSession::create(&self.vault_path, &passphrase, &snapshot.values)?;
        finish_migration(&tx, &snapshot.cleanup)?;
        tx.commit()?;
        cleanup_legacy(&db, self.use_keyring, &session)?;
        *vault = Some(session);
        self.status_inner(&db, true)
    }

    pub fn unlock_vault(&self, passphrase: String) -> Result<VaultStatus, StorageError> {
        let passphrase = Zeroizing::new(passphrase);
        let mut db = self.db.lock();
        let mut vault = self.vault.lock();
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if !self.vault_enabled(&tx)? {
            return Err(StorageError::VaultNotEnabled);
        }
        if vault.is_some() {
            return self.status_inner(&tx, true);
        }
        let session = VaultSession::unlock(&self.vault_path, &passphrase)?;
        if !vault_configured(&tx)? {
            // Восстановление после прерывания между записью файла и commit
            // SQLite. Нельзя автоматически заменять расходящиеся значения.
            let snapshot = legacy_snapshot(&tx, self.use_keyring)?;
            let mut expected_keys: Vec<_> =
                snapshot.values.iter().map(|(key, _)| key.clone()).collect();
            expected_keys.sort_unstable();
            if session.keys()? != expected_keys {
                return Err(StorageError::VaultRecoveryConflict);
            }
            for (key, value) in &snapshot.values {
                let recovered = session.get(key)?.map(Zeroizing::new);
                if recovered.as_deref().map(String::as_str) != Some(value.as_str()) {
                    return Err(StorageError::VaultRecoveryConflict);
                }
            }
            finish_migration(&tx, &snapshot.cleanup)?;
        }
        tx.commit()?;
        cleanup_legacy(&db, self.use_keyring, &session)?;
        *vault = Some(session);
        self.status_inner(&db, true)
    }

    pub fn lock_vault(&self) -> Result<VaultStatus, StorageError> {
        let db = self.db.lock();
        self.vault.lock().take();
        self.status_inner(&db, false)
    }

    fn vault_enabled(&self, db: &Connection) -> Result<bool, StorageError> {
        Ok(vault_configured(db)? || file_present(&self.vault_path)?)
    }

    fn status_inner(&self, db: &Connection, unlocked: bool) -> Result<VaultStatus, StorageError> {
        let configured = vault_configured(db)?;
        let present = file_present(&self.vault_path)?;
        Ok(VaultStatus {
            enabled: configured || present,
            unlocked,
            path: self.vault_path.to_string_lossy().into_owned(),
            cleanup_pending: db.query_row(
                "SELECT COUNT(*) FROM secret_vault_cleanup",
                [],
                |r| r.get(0),
            )?,
            recovery_pending: !configured && present,
        })
    }
}

fn file_present(path: &Path) -> Result<bool, StorageError> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.into()),
    }
}

fn vault_configured(db: &Connection) -> Result<bool, StorageError> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM secret_vault_config WHERE id = 1)",
        [],
        |r| r.get(0),
    )?)
}

fn ensure_key_type(db: &Connection, key: &str, is_plain: bool) -> Result<(), StorageError> {
    let existing: Option<bool> = db
        .query_row(
            "SELECT is_plain FROM secret_index WHERE key = ?1",
            params![key],
            |r| r.get(0),
        )
        .optional()?;
    if existing.is_some_and(|value| value != is_plain) {
        return Err(StorageError::KeyConflict);
    }
    Ok(())
}

fn ensure_cleanup_complete(db: &Connection, key: &str) -> Result<(), StorageError> {
    let pending: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM secret_vault_cleanup WHERE key = ?1)",
        params![key],
        |r| r.get(0),
    )?;
    if pending {
        return Err(StorageError::VaultCleanupPending);
    }
    Ok(())
}

fn indexed_keys(db: &Connection) -> Result<Vec<String>, StorageError> {
    let mut stmt = db.prepare("SELECT key FROM secret_index WHERE is_plain = 0 ORDER BY key")?;
    let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

// В режиме миграции не меняем источник до фиксации зашифрованной копии.
fn legacy_get(
    db: &Connection,
    key: &str,
    use_keyring: bool,
    migrate_fallback: bool,
) -> Result<(Option<Zeroizing<String>>, bool), StorageError> {
    let row: Option<Option<Vec<u8>>> = db
        .query_row(
            "SELECT fallback FROM secret_index WHERE key = ?1 AND is_plain = 0",
            params![key],
            |r| r.get(0),
        )
        .optional()?;
    let Some(fallback) = row else {
        return Ok((None, false));
    };
    let fallback = fallback.map(Zeroizing::new);
    let fallback_value = || -> Result<Option<Zeroizing<String>>, StorageError> {
        fallback
            .as_ref()
            .map(|bytes| {
                std::str::from_utf8(bytes)
                    .map(|value| Zeroizing::new(value.to_owned()))
                    .map_err(|_| StorageError::InvalidSecret)
            })
            .transpose()
    };
    if !use_keyring {
        return Ok((fallback_value()?, false));
    }
    let entry = keyring_entry(key)?;
    let (value, in_keyring) = match entry.get_password() {
        Ok(value) => (Some(Zeroizing::new(value)), true),
        Err(keyring::Error::NoEntry) => {
            let value = fallback_value()?;
            if migrate_fallback {
                if let Some(value) = &value {
                    entry.set_password(value)?;
                }
            }
            (value, migrate_fallback)
        }
        Err(error) => return Err(error.into()),
    };
    if migrate_fallback && fallback.is_some() && value.is_some() {
        db.execute(
            "UPDATE secret_index SET fallback = NULL WHERE key = ?1 AND is_plain = 0",
            params![key],
        )?;
    }
    Ok((value, in_keyring))
}

struct LegacySnapshot {
    values: Vec<(String, Zeroizing<String>)>,
    cleanup: Vec<String>,
}

fn legacy_snapshot(db: &Connection, use_keyring: bool) -> Result<LegacySnapshot, StorageError> {
    let mut values = Vec::new();
    let mut cleanup = Vec::new();
    for key in indexed_keys(db)? {
        let (value, in_keyring) = legacy_get(db, &key, use_keyring, false)?;
        if let Some(value) = value {
            if in_keyring {
                cleanup.push(key.clone());
            }
            values.push((key, value));
        }
    }
    Ok(LegacySnapshot { values, cleanup })
}

fn finish_migration(db: &Connection, cleanup: &[String]) -> Result<(), StorageError> {
    db.execute("INSERT INTO secret_vault_config(id) VALUES (1)", [])?;
    for key in cleanup {
        db.execute(
            "INSERT OR IGNORE INTO secret_vault_cleanup(key) VALUES (?1)",
            params![key],
        )?;
    }
    db.execute("DELETE FROM secret_index WHERE is_plain = 0", [])?;
    Ok(())
}

fn cleanup_legacy(
    db: &Connection,
    use_keyring: bool,
    vault: &VaultSession,
) -> Result<(), StorageError> {
    if !use_keyring {
        return Ok(());
    }
    let mut stmt = db.prepare("SELECT key FROM secret_vault_cleanup ORDER BY key")?;
    let keys = stmt
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    drop(stmt);
    for key in keys {
        // Если значение в системном хранилище изменилось после миграции,
        // его нельзя удалять. Неудачные операции остаются в очереди.
        let Ok(entry) = keyring_entry(&key) else {
            continue;
        };
        let removed = match entry.get_password() {
            Err(keyring::Error::NoEntry) => true,
            Ok(value) => {
                let value = Zeroizing::new(value);
                let recovered = vault.get(&key)?.map(Zeroizing::new);
                recovered.as_deref().map(String::as_str) == Some(value.as_str())
                    && matches!(
                        entry.delete_credential(),
                        Ok(()) | Err(keyring::Error::NoEntry)
                    )
            }
            Err(_) => false,
        };
        if removed {
            db.execute(
                "DELETE FROM secret_vault_cleanup WHERE key = ?1",
                params![key],
            )?;
        }
    }
    Ok(())
}

fn keyring_entry(key: &str) -> keyring::Result<keyring::Entry> {
    keyring::Entry::new(SERVICE_NAME, key)
}

fn now_millis() -> i64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    i64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_millis()),
    )
    .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Non-secret values must survive a round trip without the keyring being
    /// involved at all — that is the whole point of the plain API.
    #[test]
    fn plain_values_round_trip_without_the_keyring() {
        let tmp = tempfile::tempdir().unwrap();
        let storage = SecretStorage::open_without_keyring(tmp.path().join("secrets.db")).unwrap();

        assert_eq!(storage.get_plain("sidex.baseurl.ollama").unwrap(), None);
        storage
            .set_plain("sidex.baseurl.ollama", "http://127.0.0.1:11434/v1")
            .unwrap();
        assert_eq!(
            storage
                .get_plain("sidex.baseurl.ollama")
                .unwrap()
                .as_deref(),
            Some("http://127.0.0.1:11434/v1")
        );

        storage.delete_plain("sidex.baseurl.ollama").unwrap();
        assert_eq!(storage.get_plain("sidex.baseurl.ollama").unwrap(), None);
    }

    /// `has` answers from the index alone, so callers can avoid a keyring read
    /// — and its access prompt — for keys that were never set.
    #[test]
    fn has_reports_presence_without_reading_the_value() {
        let tmp = tempfile::tempdir().unwrap();
        let storage = SecretStorage::open_without_keyring(tmp.path().join("secrets.db")).unwrap();

        assert!(!storage.has("sidex.apikey.openai").unwrap());
        storage.set("sidex.apikey.openai", "sk-test").unwrap();
        assert!(storage.has("sidex.apikey.openai").unwrap());
    }

    /// An unset secret must resolve to `None` without consulting the keyring.
    #[test]
    fn unset_secret_short_circuits_before_the_keyring() {
        let tmp = tempfile::tempdir().unwrap();
        let storage = SecretStorage::open(tmp.path().join("secrets.db")).unwrap();

        assert_eq!(storage.get("sidex.apikey.never-set").unwrap(), None);
    }

    #[test]
    fn sqlite_fallback_round_trips() {
        let tmp = tempfile::tempdir().unwrap();
        let db_path = tmp.path().join("secrets.db");
        let storage = SecretStorage::open_without_keyring(db_path).unwrap();

        // The isolated test backend does not depend on an OS keyring.
        storage.set("unit-test-key", "unit-test-value").unwrap();
        let keys = storage.keys().unwrap();
        assert!(keys.iter().any(|k| k == "unit-test-key"));

        storage.delete("unit-test-key").unwrap();
        let keys = storage.keys().unwrap();
        assert!(!keys.iter().any(|k| k == "unit-test-key"));
    }

    #[test]
    fn migration_preserves_secrets_and_keeps_plain_settings_separate() {
        let tmp = tempfile::tempdir().unwrap();
        let db_path = tmp.path().join("secrets.db");
        let storage = SecretStorage::open_without_keyring(db_path.clone()).unwrap();
        let key = r#"{"extensionId":"test.extension","key":"token"}"#;
        storage.set(key, "synthetic secret").unwrap();
        storage
            .set_plain("sidex.baseurl.ollama", "http://127.0.0.1:11434")
            .unwrap();
        let status = storage
            .enable_vault("synthetic master passphrase".into())
            .unwrap();
        assert!(status.enabled && status.unlocked && !status.recovery_pending);
        assert_eq!(
            storage.get(key).unwrap().as_deref(),
            Some("synthetic secret")
        );
        assert_eq!(storage.keys().unwrap(), vec![key.to_string()]);
        assert!(storage.get_plain(key).unwrap().is_none());
        let secret_rows: i64 = storage
            .db
            .lock()
            .query_row(
                "SELECT COUNT(*) FROM secret_index WHERE is_plain = 0",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(secret_rows, 0);

        storage.set(key, "updated synthetic secret").unwrap();
        let locked = storage.lock_vault().unwrap();
        assert!(locked.enabled && !locked.unlocked);
        assert!(matches!(storage.get(key), Err(StorageError::VaultLocked)));
        assert!(matches!(
            storage.set(key, "rejected"),
            Err(StorageError::VaultLocked)
        ));
        assert!(matches!(
            storage.delete(key),
            Err(StorageError::VaultLocked)
        ));
        assert!(matches!(storage.keys(), Err(StorageError::VaultLocked)));
        assert!(matches!(storage.has(key), Err(StorageError::VaultLocked)));
        assert_eq!(
            storage
                .get_plain("sidex.baseurl.ollama")
                .unwrap()
                .as_deref(),
            Some("http://127.0.0.1:11434")
        );
        drop(storage);

        let reopened = SecretStorage::open_without_keyring(db_path).unwrap();
        assert!(reopened.vault_status().unwrap().enabled);
        assert!(reopened
            .unlock_vault("wrong master passphrase".into())
            .is_err());
        assert!(matches!(reopened.get(key), Err(StorageError::VaultLocked)));
        reopened
            .unlock_vault("synthetic master passphrase".into())
            .unwrap();
        assert_eq!(
            reopened.get(key).unwrap().as_deref(),
            Some("updated synthetic secret")
        );
        reopened.delete(key).unwrap();
        assert_eq!(reopened.get(key).unwrap(), None);
    }

    #[test]
    fn missing_vault_never_reactivates_the_legacy_backend() {
        let tmp = tempfile::tempdir().unwrap();
        let db_path = tmp.path().join("secrets.db");
        let storage = SecretStorage::open_without_keyring(db_path.clone()).unwrap();
        let status = storage
            .enable_vault("synthetic master passphrase".into())
            .unwrap();
        storage.lock_vault().unwrap();
        drop(storage);
        let backup = tmp.path().join("backup.kdbx");
        std::fs::rename(status.path, &backup).unwrap();
        let reopened = SecretStorage::open_without_keyring(db_path).unwrap();
        assert!(reopened.vault_status().unwrap().enabled);
        assert!(matches!(
            reopened.set("test", "rejected"),
            Err(StorageError::VaultLocked)
        ));
        assert!(matches!(
            reopened.enable_vault("other password".into()),
            Err(StorageError::VaultAlreadyEnabled)
        ));
        assert!(reopened
            .unlock_vault("synthetic master passphrase".into())
            .is_err());
        assert_eq!(
            reopened
                .db
                .lock()
                .query_row(
                    "SELECT COUNT(*) FROM secret_index WHERE is_plain=0",
                    [],
                    |row| row.get::<_, i64>(0)
                )
                .unwrap(),
            0
        );
    }

    #[test]
    fn migration_recovers_when_file_was_saved_before_sqlite_commit() {
        let tmp = tempfile::tempdir().unwrap();
        let storage = SecretStorage::open_without_keyring(tmp.path().join("secrets.db")).unwrap();
        storage
            .set("legacy-key", "original synthetic value")
            .unwrap();
        let values = vec![(
            "legacy-key".to_string(),
            Zeroizing::new("original synthetic value".to_string()),
        )];
        let session =
            VaultSession::create(&storage.vault_path, "synthetic master passphrase", &values)
                .unwrap();
        drop(session);
        let status = storage.vault_status().unwrap();
        assert!(status.enabled && status.recovery_pending && !status.unlocked);
        assert!(matches!(
            storage.get("legacy-key"),
            Err(StorageError::VaultLocked)
        ));
        let status = storage
            .unlock_vault("synthetic master passphrase".into())
            .unwrap();
        assert!(status.unlocked && !status.recovery_pending);
        assert_eq!(
            storage.get("legacy-key").unwrap().as_deref(),
            Some("original synthetic value")
        );
    }

    #[test]
    fn conflicting_recovery_never_deletes_the_legacy_secret() {
        let tmp = tempfile::tempdir().unwrap();
        let storage = SecretStorage::open_without_keyring(tmp.path().join("secrets.db")).unwrap();
        storage
            .set("legacy-key", "original synthetic value")
            .unwrap();
        let values = vec![(
            "legacy-key".to_string(),
            Zeroizing::new("different synthetic value".to_string()),
        )];
        drop(
            VaultSession::create(&storage.vault_path, "synthetic master passphrase", &values)
                .unwrap(),
        );
        assert!(matches!(
            storage.unlock_vault("synthetic master passphrase".into()),
            Err(StorageError::VaultRecoveryConflict)
        ));
        assert!(storage.vault_status().unwrap().recovery_pending);
        assert_eq!(
            legacy_get(&storage.db.lock(), "legacy-key", false, false)
                .unwrap()
                .0
                .as_deref()
                .map(String::as_str),
            Some("original synthetic value")
        );
    }

    #[test]
    fn pending_cleanup_blocks_rotation_and_deletion_without_losing_value() {
        let tmp = tempfile::tempdir().unwrap();
        let storage = SecretStorage::open_without_keyring(tmp.path().join("secrets.db")).unwrap();
        storage
            .set("legacy-key", "original synthetic value")
            .unwrap();
        storage
            .enable_vault("synthetic master passphrase".into())
            .unwrap();
        storage
            .db
            .lock()
            .execute(
                "INSERT INTO secret_vault_cleanup(key) VALUES (?1)",
                ["legacy-key"],
            )
            .unwrap();
        assert!(matches!(
            storage.set("legacy-key", "changed"),
            Err(StorageError::VaultCleanupPending)
        ));
        assert!(matches!(
            storage.delete("legacy-key"),
            Err(StorageError::VaultCleanupPending)
        ));
        assert_eq!(
            storage.get("legacy-key").unwrap().as_deref(),
            Some("original synthetic value")
        );
        storage
            .db
            .lock()
            .execute(
                "DELETE FROM secret_vault_cleanup WHERE key = ?1",
                ["legacy-key"],
            )
            .unwrap();
        storage.set("legacy-key", "changed").unwrap();
        storage.delete("legacy-key").unwrap();
        assert_eq!(storage.get("legacy-key").unwrap(), None);
    }

    #[test]
    fn recovery_rejects_unexpected_extra_keys() {
        let tmp = tempfile::tempdir().unwrap();
        let storage = SecretStorage::open_without_keyring(tmp.path().join("secrets.db")).unwrap();
        let values = vec![(
            "extra-key".to_string(),
            Zeroizing::new("synthetic value".to_string()),
        )];
        drop(
            VaultSession::create(&storage.vault_path, "synthetic master passphrase", &values)
                .unwrap(),
        );
        assert!(matches!(
            storage.unlock_vault("synthetic master passphrase".into()),
            Err(StorageError::VaultRecoveryConflict)
        ));
        assert!(storage.vault_status().unwrap().recovery_pending);
    }

    #[test]
    fn upgrades_legacy_sqlite_without_treating_provider_settings_as_secrets() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("secrets.db");
        let db = Connection::open(&path).unwrap();
        db.execute_batch("CREATE TABLE secret_index (key TEXT PRIMARY KEY, fallback BLOB, updated_at INTEGER NOT NULL);").unwrap();
        db.execute(
            "INSERT INTO secret_index VALUES (?1, ?2, 0)",
            params!["sidex.baseurl.ollama", b"http://127.0.0.1".as_slice()],
        )
        .unwrap();
        db.execute(
            "INSERT INTO secret_index VALUES (?1, ?2, 0)",
            params!["sidex.apikey.test", b"synthetic-key".as_slice()],
        )
        .unwrap();
        drop(db);
        let storage = SecretStorage::open_without_keyring(path).unwrap();
        assert_eq!(
            storage
                .get_plain("sidex.baseurl.ollama")
                .unwrap()
                .as_deref(),
            Some("http://127.0.0.1")
        );
        assert_eq!(
            storage.get("sidex.apikey.test").unwrap().as_deref(),
            Some("synthetic-key")
        );
        assert_eq!(
            storage.keys().unwrap(),
            vec!["sidex.apikey.test".to_string()]
        );
    }
}
