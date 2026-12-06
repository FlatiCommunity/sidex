//! Выделенное KDBX 4.1-хранилище SideX.
//!
//! Поддерживаем собственный формат без сжатия, вложенных групп и истории.
//! Внешний редактор может читать файл; произвольные базы для записи не принимаем.

use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use keepass::config::{
    CompressionConfig, DatabaseVersion, InnerCipherConfig, KdfConfig, OuterCipherConfig,
};
use keepass::db::{fields, EntryId, EntryMut, History, MemoryProtection, Times};
use keepass::{Database, DatabaseKey};
use quick_xml::events::{BytesStart, Event};
use quick_xml::Reader;
use sha2::{Digest, Sha256};
use tempfile::NamedTempFile;
use zeroize::Zeroizing;

const ROOT_NAME: &str = "SideX";
const MANAGED_MARKER: &str = "SideX managed secret vault v1";
const MAX_FILE_BYTES: usize = 8 * 1024 * 1024;
const MAX_ENTRIES: usize = 1024;
const MAX_KEY_BYTES: usize = 4096;
const MAX_VALUE_BYTES: usize = 256 * 1024;
const MAX_TOTAL_TEXT_BYTES: usize = 1024 * 1024;
const KDF_MEMORY: u64 = 64 * 1024 * 1024;
const KDF_ITERATIONS: u64 = 3;
const KDF_PARALLELISM: u32 = 1;

const KDBX_41: [u8; 12] = [3, 217, 162, 154, 103, 251, 75, 181, 1, 0, 4, 0];
const AES256_ID: [u8; 16] = [
    0x31, 0xc1, 0xf2, 0xe6, 0xbf, 0x71, 0x43, 0x50, 0xbe, 0x58, 0x05, 0x21, 0x6a, 0xfc, 0x5a, 0xff,
];
const ARGON2ID_ID: [u8; 16] = [
    0x9e, 0x29, 0x8b, 0x19, 0x56, 0xdb, 0x47, 0x73, 0xb2, 0x3d, 0xfc, 0x3e, 0xc6, 0xf0, 0xa1, 0xe6,
];

type Fingerprint = [u8; 32];

// Не сохраняем исходные ошибки библиотек: они могут содержать XML, путь или ключ.
#[derive(Debug, thiserror::Error)]
pub enum VaultError {
    #[error("vault already exists")]
    AlreadyExists,
    #[error("vault lock could not be acquired")]
    Locked,
    #[error("vault could not be read")]
    ReadFailed,
    #[error("vault could not be written")]
    WriteFailed,
    #[error("vault has changed externally; reopen it before continuing")]
    Conflict,
    #[error("vault format or encryption settings are unsupported")]
    UnsupportedFormat,
    #[error("vault exceeds supported size limits")]
    LimitExceeded,
    #[error("vault could not be unlocked; password or file is invalid")]
    UnlockFailed,
    #[error("database is not a supported SideX managed vault")]
    NotManaged,
    #[error("vault contains malformed entries")]
    Malformed,
    #[error("vault contains duplicate keys")]
    DuplicateKey,
    #[error("vault input is invalid")]
    InvalidInput,
    #[error("vault write could not be verified; reopen the vault")]
    VerificationFailed,
}

// DatabaseKey сам реализует ZeroizeOnDrop; не добавляем Debug или копию пароля.
pub(crate) struct VaultSession {
    path: PathBuf,
    _lock: File,
    key: DatabaseKey,
    database: Database,
    fingerprint: Fingerprint,
}

impl VaultSession {
    pub(crate) fn create(
        path: &Path,
        passphrase: &str,
        values: &[(String, Zeroizing<String>)],
    ) -> Result<Self, VaultError> {
        let key = database_key(passphrase)?;
        let path = canonical_target(path)?;
        let lock = acquire_lock(&path)?;
        ensure_absent(&path)?;

        if values.len() > MAX_ENTRIES {
            return Err(VaultError::LimitExceeded);
        }
        let mut database = new_database();
        let mut seen = HashSet::new();
        let mut total = 0;
        for (name, value) in values {
            validate_input(name, value)?;
            if !seen.insert(name.as_str()) {
                return Err(VaultError::DuplicateKey);
            }
            total += name.len() + value.len();
            if total > MAX_TOTAL_TEXT_BYTES {
                return Err(VaultError::LimitExceeded);
            }
            populate_entry(database.root_mut().add_entry(), name, value);
        }

        let (database, fingerprint) = publish(&path, &key, &database, None)?;
        Ok(Self {
            path,
            _lock: lock,
            key,
            database,
            fingerprint,
        })
    }

    pub(crate) fn unlock(path: &Path, passphrase: &str) -> Result<Self, VaultError> {
        let key = database_key(passphrase)?;
        let path = canonical_target(path)?;
        let lock = acquire_lock(&path)?;
        let bytes = read_ciphertext(&path)?;
        let database = load_managed(&bytes, &key)?;
        let fingerprint = fingerprint(&bytes);
        check_fingerprint(&path, fingerprint)?;
        Ok(Self {
            path,
            _lock: lock,
            key,
            database,
            fingerprint,
        })
    }

    pub(crate) fn get(&self, key: &str) -> Result<Option<String>, VaultError> {
        check_fingerprint(&self.path, self.fingerprint)?;
        Ok(self.database.root().entries().find_map(|entry| {
            (entry.get_title() == Some(key))
                .then(|| entry.get_password().map(str::to_owned))
                .flatten()
        }))
    }

    pub(crate) fn keys(&self) -> Result<Vec<String>, VaultError> {
        check_fingerprint(&self.path, self.fingerprint)?;
        let mut keys: Vec<_> = self
            .database
            .root()
            .entries()
            .filter_map(|entry| entry.get_title().map(str::to_owned))
            .collect();
        keys.sort_unstable();
        Ok(keys)
    }

    pub(crate) fn set(&mut self, key: &str, value: &str) -> Result<(), VaultError> {
        validate_input(key, value)?;
        check_fingerprint(&self.path, self.fingerprint)?;
        let mut candidate = self.database.clone();
        if let Some(id) = find_entry(&candidate, key) {
            let mut entry = candidate.entry_mut(id).ok_or(VaultError::Malformed)?;
            entry.set_protected(fields::PASSWORD, value);
            entry.times.last_modification = Some(Times::now());
        } else {
            populate_entry(candidate.root_mut().add_entry(), key, value);
        }
        self.commit(&candidate)
    }

    pub(crate) fn delete(&mut self, key: &str) -> Result<(), VaultError> {
        check_fingerprint(&self.path, self.fingerprint)?;
        let Some(id) = find_entry(&self.database, key) else {
            return Ok(());
        };
        let mut candidate = self.database.clone();
        candidate
            .entry_mut(id)
            .ok_or(VaultError::Malformed)?
            .remove();
        self.commit(&candidate)
    }

    fn commit(&mut self, candidate: &Database) -> Result<(), VaultError> {
        let (database, fingerprint) =
            publish(&self.path, &self.key, candidate, Some(self.fingerprint))?;
        self.database = database;
        self.fingerprint = fingerprint;
        Ok(())
    }
}

fn database_key(passphrase: &str) -> Result<DatabaseKey, VaultError> {
    if passphrase.is_empty() || passphrase.len() > 4096 {
        return Err(VaultError::InvalidInput);
    }
    Ok(DatabaseKey::new().with_password(passphrase))
}

fn new_database() -> Database {
    let mut database = Database::new();
    database.config.version = DatabaseVersion::KDB4(1);
    database.config.outer_cipher_config = OuterCipherConfig::AES256;
    database.config.inner_cipher_config = InnerCipherConfig::ChaCha20;
    // Не используем gzip: размер распакованного XML должен быть ограничен размером файла.
    database.config.compression_config = CompressionConfig::None;
    database.config.kdf_config = KdfConfig::Argon2id {
        iterations: KDF_ITERATIONS,
        memory: KDF_MEMORY,
        parallelism: KDF_PARALLELISM,
        version: argon2::Version::Version13,
    };
    database.meta.database_name = Some(ROOT_NAME.to_owned());
    database.meta.database_description = Some(MANAGED_MARKER.to_owned());
    database.meta.memory_protection = Some(MemoryProtection::default());
    database.meta.recyclebin_enabled = Some(false);
    database.root_mut().name = ROOT_NAME.to_owned();
    database
}

fn populate_entry(mut entry: EntryMut<'_>, key: &str, value: &str) {
    entry.set_unprotected(fields::TITLE, key);
    entry.set_protected(fields::PASSWORD, value);
    // Старая версия секрета не должна попадать в историю при обновлении.
    entry.history = Some(History::default());
}

fn find_entry(database: &Database, key: &str) -> Option<EntryId> {
    database
        .root()
        .entries()
        .find_map(|entry| (entry.get_title() == Some(key)).then(|| entry.id()))
}

fn validate_input(key: &str, value: &str) -> Result<(), VaultError> {
    if key.trim().is_empty() || key.chars().any(char::is_control) {
        return Err(VaultError::InvalidInput);
    }
    if key.len() > MAX_KEY_BYTES || value.len() > MAX_VALUE_BYTES {
        return Err(VaultError::LimitExceeded);
    }
    Ok(())
}

fn validate_managed(database: &Database) -> Result<(), VaultError> {
    let root = database.root();
    if root.name != ROOT_NAME
        || database.meta.database_name.as_deref() != Some(ROOT_NAME)
        || database.meta.database_description.as_deref() != Some(MANAGED_MARKER)
        || database.config.inner_cipher_config != InnerCipherConfig::ChaCha20
        || database.num_groups() != 1
        || database.num_attachments() != 0
        || database.num_custom_icons() != 0
        || !database.deleted_objects.is_empty()
        || root.entry_ids().count() != database.num_entries()
    {
        return Err(VaultError::NotManaged);
    }
    if database.num_entries() > MAX_ENTRIES {
        return Err(VaultError::LimitExceeded);
    }
    let mut keys = HashSet::new();
    let mut total = 0;
    for entry in root.entries() {
        let title = entry
            .fields
            .get(fields::TITLE)
            .ok_or(VaultError::Malformed)?;
        let password = entry
            .fields
            .get(fields::PASSWORD)
            .ok_or(VaultError::Malformed)?;
        if entry.fields.len() != 2
            || title.is_protected()
            || !password.is_protected()
            || entry
                .history
                .as_ref()
                .is_some_and(|history| !history.get_entries().is_empty())
        {
            return Err(VaultError::Malformed);
        }
        validate_input(title.get(), password.get())?;
        if !keys.insert(title.get().clone()) {
            return Err(VaultError::DuplicateKey);
        }
        total += title.len() + password.len();
        if total > MAX_TOTAL_TEXT_BYTES {
            return Err(VaultError::LimitExceeded);
        }
    }
    Ok(())
}

fn parent_of(path: &Path) -> &Path {
    path.parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
}

fn canonical_target(path: &Path) -> Result<PathBuf, VaultError> {
    let name = path.file_name().ok_or(VaultError::InvalidInput)?;
    let parent = fs::canonicalize(parent_of(path)).map_err(|_| VaultError::ReadFailed)?;
    Ok(parent.join(name))
}

fn ensure_absent(path: &Path) -> Result<(), VaultError> {
    match fs::symlink_metadata(path) {
        Ok(_) => Err(VaultError::AlreadyExists),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(_) => Err(VaultError::ReadFailed),
    }
}

fn acquire_lock(path: &Path) -> Result<File, VaultError> {
    let mut name = path
        .file_name()
        .ok_or(VaultError::InvalidInput)?
        .to_os_string();
    name.push(".lock");
    let lock_path = path.with_file_name(name);
    match fs::symlink_metadata(&lock_path) {
        Ok(meta) if !meta.file_type().is_file() => return Err(VaultError::Locked),
        Ok(_) => (),
        Err(error) if error.kind() == io::ErrorKind::NotFound => (),
        Err(_) => return Err(VaultError::Locked),
    }
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(lock_path)
        .map_err(|_| VaultError::Locked)?;
    if !lock.metadata().map_err(|_| VaultError::Locked)?.is_file() {
        return Err(VaultError::Locked);
    }
    // Lock-файл имеет постоянное имя и никогда не удаляется при закрытии сессии.
    lock.try_lock().map_err(|_| VaultError::Locked)?;
    Ok(lock)
}

fn read_ciphertext(path: &Path) -> Result<Vec<u8>, VaultError> {
    let meta = fs::symlink_metadata(path).map_err(|_| VaultError::ReadFailed)?;
    if !meta.file_type().is_file() {
        return Err(VaultError::ReadFailed);
    }
    let file = File::open(path).map_err(|_| VaultError::ReadFailed)?;
    let meta = file.metadata().map_err(|_| VaultError::ReadFailed)?;
    if !meta.is_file() || meta.len() > MAX_FILE_BYTES as u64 {
        return Err(VaultError::LimitExceeded);
    }
    let mut bytes = Vec::new();
    file.take(MAX_FILE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| VaultError::ReadFailed)?;
    if bytes.len() > MAX_FILE_BYTES {
        return Err(VaultError::LimitExceeded);
    }
    Ok(bytes)
}

fn fingerprint(bytes: &[u8]) -> Fingerprint {
    Sha256::digest(bytes).into()
}

fn check_fingerprint(path: &Path, expected: Fingerprint) -> Result<(), VaultError> {
    let actual = read_ciphertext(path).map_err(|_| VaultError::Conflict)?;
    if fingerprint(&actual) != expected {
        return Err(VaultError::Conflict);
    }
    Ok(())
}

fn publish(
    path: &Path,
    key: &DatabaseKey,
    candidate: &Database,
    expected: Option<Fingerprint>,
) -> Result<(Database, Fingerprint), VaultError> {
    validate_managed(candidate)?;
    let mut temp = NamedTempFile::new_in(parent_of(path)).map_err(|_| VaultError::WriteFailed)?;
    candidate
        .save(temp.as_file_mut(), key.clone())
        .map_err(|_| VaultError::WriteFailed)?;
    temp.as_file()
        .sync_all()
        .map_err(|_| VaultError::WriteFailed)?;

    // Проверяем реальный временный файл перед тем, как сделать его видимым.
    let bytes = read_ciphertext(temp.path())?;
    let verified = load_managed(&bytes, key).map_err(|_| VaultError::VerificationFailed)?;
    if &verified != candidate {
        return Err(VaultError::VerificationFailed);
    }
    let next = fingerprint(&bytes);

    // Последнее сравнение производится после дорогого KDF/readback, перед rename.
    // Для внешних программ, игнорирующих lock, остаётся окно TOCTOU.
    if let Some(expected) = expected {
        check_fingerprint(path, expected)?;
    }
    let published = publish_temp(temp, path, expected.is_some())?;
    published
        .sync_all()
        .map_err(|_| VaultError::VerificationFailed)?;
    #[cfg(unix)]
    File::open(parent_of(path))
        .and_then(|directory| directory.sync_all())
        .map_err(|_| VaultError::VerificationFailed)?;
    // Проверенный ciphertext должен совпадать с опубликованным по целевому пути.
    check_fingerprint(path, next).map_err(|_| VaultError::VerificationFailed)?;
    Ok((verified, next))
}

#[cfg(not(windows))]
fn publish_temp(temp: NamedTempFile, path: &Path, replace: bool) -> Result<File, VaultError> {
    if replace {
        temp.persist(path).map_err(|_| VaultError::WriteFailed)
    } else {
        temp.persist_noclobber(path).map_err(|error| {
            if error.error.kind() == io::ErrorKind::AlreadyExists {
                VaultError::AlreadyExists
            } else {
                VaultError::WriteFailed
            }
        })
    }
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn publish_temp(temp: NamedTempFile, path: &Path, replace: bool) -> Result<File, VaultError> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{
        MoveFileExW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH,
    };

    // Закрываем исходный handle и запрашиваем write-through при публикации.
    // Без COPY_ALLOWED перенос остаётся на том же томе; создание без replace
    // не может перезаписать существующую базу.
    let temporary = temp.into_temp_path();
    let source: &Path = &temporary;
    let source: Vec<u16> = source.as_os_str().encode_wide().chain(Some(0)).collect();
    let destination: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    let flags = MOVEFILE_WRITE_THROUGH
        | if replace {
            MOVEFILE_REPLACE_EXISTING
        } else {
            0
        };
    // SAFETY: обе строки завершены NUL и живут до возврата Win32 API.
    if unsafe { MoveFileExW(source.as_ptr(), destination.as_ptr(), flags) } == 0 {
        let error = io::Error::last_os_error();
        return Err(if error.kind() == io::ErrorKind::AlreadyExists {
            VaultError::AlreadyExists
        } else {
            VaultError::WriteFailed
        });
    }
    OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .map_err(|_| VaultError::VerificationFailed)
}

fn load_managed(bytes: &[u8], key: &DatabaseKey) -> Result<Database, VaultError> {
    preflight(bytes)?;
    // Проверяем XML до полноценного parser: legacy Binaries умеет отдельно распаковываться,
    // а повторяющиеся String-поля keepass преобразует в HashMap с потерей дубликатов.
    let mut reader = bytes;
    let xml = Zeroizing::new(
        Database::get_xml(&mut reader, key.clone()).map_err(|_| VaultError::UnlockFailed)?,
    );
    validate_xml(&xml)?;
    let database = Database::parse(bytes, key.clone()).map_err(|_| VaultError::UnlockFailed)?;
    validate_managed(&database)?;
    Ok(database)
}

fn take<'a>(input: &mut &'a [u8], len: usize) -> Result<&'a [u8], VaultError> {
    let (head, tail) = (*input)
        .split_at_checked(len)
        .ok_or(VaultError::UnsupportedFormat)?;
    *input = tail;
    Ok(head)
}

fn byte(input: &mut &[u8]) -> Result<u8, VaultError> {
    Ok(take(input, 1)?[0])
}

fn length_tagged<'a>(input: &mut &'a [u8]) -> Result<&'a [u8], VaultError> {
    let len = u32::from_le_bytes(
        take(input, 4)?
            .try_into()
            .map_err(|_| VaultError::UnsupportedFormat)?,
    );
    take(input, len as usize)
}

// До вызова keepass принимаем только собственный точный набор KDF-параметров.
// Это также исключает сужающие преобразования больших u64 внутри библиотеки.
fn preflight_kdf(mut input: &[u8]) -> Result<(), VaultError> {
    if take(&mut input, 2)? != [0, 1] {
        return Err(VaultError::UnsupportedFormat);
    }
    let mut seen = HashSet::new();
    loop {
        let ty = byte(&mut input)?;
        if ty == 0 {
            break;
        }
        let name = length_tagged(&mut input)?;
        let value = length_tagged(&mut input)?;
        if !seen.insert(name) {
            return Err(VaultError::UnsupportedFormat);
        }
        let valid = match (ty, name) {
            (0x42, b"$UUID") => value == ARGON2ID_ID,
            (0x42, b"S") => value.len() == 32,
            (0x05, b"M") => value == KDF_MEMORY.to_le_bytes(),
            (0x05, b"I") => value == KDF_ITERATIONS.to_le_bytes(),
            (0x04, b"P") => value == KDF_PARALLELISM.to_le_bytes(),
            (0x04, b"V") => value == 0x13_u32.to_le_bytes(),
            _ => false,
        };
        if !valid {
            return Err(VaultError::UnsupportedFormat);
        }
    }
    if seen.len() != 6 || !input.is_empty() {
        return Err(VaultError::UnsupportedFormat);
    }
    Ok(())
}

fn preflight(bytes: &[u8]) -> Result<(), VaultError> {
    if bytes.len() > MAX_FILE_BYTES {
        return Err(VaultError::LimitExceeded);
    }
    let mut input = bytes
        .strip_prefix(&KDBX_41)
        .ok_or(VaultError::UnsupportedFormat)?;
    let mut seen = HashSet::new();
    loop {
        let ty = byte(&mut input)?;
        let field = length_tagged(&mut input)?;
        if ty == 0 {
            if !field.is_empty() && field != b"\r\n\r\n" {
                return Err(VaultError::UnsupportedFormat);
            }
            break;
        }
        if !seen.insert(ty) {
            return Err(VaultError::UnsupportedFormat);
        }
        let valid = match ty {
            2 => field == AES256_ID,
            3 => field == 0_u32.to_le_bytes(), // Без gzip.
            4 => field.len() == 32,
            7 => field.len() == 16,
            11 => {
                preflight_kdf(field)?;
                true
            }
            _ => false,
        };
        if !valid {
            return Err(VaultError::UnsupportedFormat);
        }
    }
    if seen.len() != 5 {
        return Err(VaultError::UnsupportedFormat);
    }
    // SHA-256 и HMAC заголовка; далее HMAC-блоки с обязательным терминатором.
    take(&mut input, 64)?;
    let mut payload_len = 0;
    loop {
        take(&mut input, 32)?;
        let block = length_tagged(&mut input)?;
        if block.is_empty() {
            break;
        }
        payload_len += block.len();
    }
    if !input.is_empty() || payload_len == 0 || payload_len % 16 != 0 {
        return Err(VaultError::UnsupportedFormat);
    }
    Ok(())
}

// Узкий allowlist собственного XML-профиля. Неизвестные XML-данные не могут
// незаметно исчезнуть при повторной сериализации через keepass.
fn allowed_children(parent: &[u8]) -> &'static [&'static [u8]] {
    match parent {
        b"" => &[b"KeePassFile"],
        b"KeePassFile" => &[b"Meta", b"Root"],
        b"Meta" => &[
            b"Generator",
            b"DatabaseName",
            b"DatabaseNameChanged",
            b"DatabaseDescription",
            b"DatabaseDescriptionChanged",
            b"MemoryProtection",
            b"CustomIcons",
            b"CustomData",
            b"RecycleBinEnabled",
            b"HistoryMaxItems",
            b"HistoryMaxSize",
            b"MasterKeyChanged",
            b"SettingsChanged",
        ],
        b"MemoryProtection" => &[
            b"ProtectTitle",
            b"ProtectUserName",
            b"ProtectPassword",
            b"ProtectURL",
            b"ProtectNotes",
        ],
        b"Root" => &[b"Group", b"DeletedObjects"],
        b"Group" => &[
            b"UUID",
            b"Name",
            b"Times",
            b"IsExpanded",
            b"EnableAutoType",
            b"EnableSearching",
            b"Entry",
        ],
        b"Entry" => &[b"UUID", b"Times", b"String", b"History", b"QualityCheck"],
        b"String" => &[b"Key", b"Value"],
        b"Times" => &[
            b"CreationTime",
            b"LastModificationTime",
            b"LastAccessTime",
            b"ExpiryTime",
            b"Expires",
            b"UsageCount",
            b"LocationChanged",
        ],
        _ => &[],
    }
}

struct XmlFrame {
    name: Vec<u8>,
    children: HashSet<Vec<u8>>,
    strings: usize,
    entries: usize,
}

impl XmlFrame {
    fn new(name: &[u8]) -> Self {
        Self {
            name: name.to_vec(),
            children: HashSet::new(),
            strings: 0,
            entries: 0,
        }
    }
}

fn begin_element(stack: &mut Vec<XmlFrame>, event: &BytesStart<'_>) -> Result<(), VaultError> {
    let qualified = event.name();
    let name = qualified.as_ref().as_bytes();
    let parent = stack.last_mut().ok_or(VaultError::Malformed)?;
    if !allowed_children(&parent.name).contains(&name) {
        return Err(VaultError::NotManaged);
    }
    if name == b"String" {
        parent.strings += 1;
        if parent.strings > 2 {
            return Err(VaultError::Malformed);
        }
    } else if name == b"Entry" {
        parent.entries += 1;
        if parent.entries > MAX_ENTRIES {
            return Err(VaultError::LimitExceeded);
        }
    } else if !parent.children.insert(name.to_vec()) {
        return Err(VaultError::Malformed);
    }
    let mut protected_seen = false;
    for attribute in event.attributes() {
        let attribute = attribute.map_err(|_| VaultError::Malformed)?;
        if name != b"Value" || attribute.key.as_ref() != "Protected" || protected_seen {
            return Err(VaultError::NotManaged);
        }
        protected_seen = true;
    }
    stack.push(XmlFrame::new(name));
    Ok(())
}

fn end_element(stack: &mut Vec<XmlFrame>, name: &[u8]) -> Result<(), VaultError> {
    let frame = stack.pop().ok_or(VaultError::Malformed)?;
    if stack.is_empty() || frame.name != name {
        return Err(VaultError::Malformed);
    }
    let required: &[&[u8]] = match name {
        b"KeePassFile" => &[b"Meta", b"Root"],
        b"Root" => &[b"Group"],
        b"Group" => &[b"UUID", b"Name"],
        b"Entry" => {
            if frame.strings != 2 {
                return Err(VaultError::Malformed);
            }
            &[b"UUID"]
        }
        b"String" => &[b"Key", b"Value"],
        _ => &[],
    };
    if required.iter().any(|name| !frame.children.contains(*name)) {
        return Err(VaultError::Malformed);
    }
    Ok(())
}

fn validate_xml(xml: &[u8]) -> Result<(), VaultError> {
    let mut reader = Reader::from_reader(xml);
    let mut stack = vec![XmlFrame::new(b"")];
    loop {
        match reader.read_event().map_err(|_| VaultError::Malformed)? {
            Event::Start(event) => begin_element(&mut stack, &event)?,
            Event::Empty(event) => {
                begin_element(&mut stack, &event)?;
                end_element(&mut stack, event.name().as_ref().as_bytes())?;
            }
            Event::End(event) => end_element(&mut stack, event.name().as_ref().as_bytes())?,
            Event::Text(text) => {
                let frame = stack.last().ok_or(VaultError::Malformed)?;
                if (!allowed_children(&frame.name).is_empty()
                    || frame.name == b"History"
                    || frame.name == b"CustomIcons"
                    || frame.name == b"CustomData"
                    || frame.name == b"DeletedObjects")
                    && !text.as_ref().as_bytes().iter().all(u8::is_ascii_whitespace)
                {
                    return Err(VaultError::Malformed);
                }
            }
            Event::GeneralRef(_) | Event::CData(_) => {
                let frame = stack.last().ok_or(VaultError::Malformed)?;
                if !allowed_children(&frame.name).is_empty()
                    || frame.name == b"History"
                    || frame.name == b"CustomIcons"
                    || frame.name == b"CustomData"
                    || frame.name == b"DeletedObjects"
                {
                    return Err(VaultError::Malformed);
                }
            }
            Event::Decl(_) if stack.len() == 1 && stack[0].children.is_empty() => (),
            Event::Eof => break,
            _ => return Err(VaultError::NotManaged),
        }
    }
    if stack.len() != 1 || !stack[0].children.contains(b"KeePassFile".as_slice()) {
        return Err(VaultError::Malformed);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const PASSWORD: &str = "synthetic vault test passphrase";

    fn sample() -> Vec<(String, Zeroizing<String>)> {
        vec![(
            "key-a".to_owned(),
            Zeroizing::new("sample-value".to_owned()),
        )]
    }

    #[test]
    fn create_unlock_and_no_overwrite() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("vault.kdbx");
        let vault = VaultSession::create(&path, PASSWORD, &sample()).unwrap();
        assert_eq!(vault.keys().unwrap(), vec!["key-a"]);
        assert_eq!(vault.get("key-a").unwrap().as_deref(), Some("sample-value"));
        let before = fs::read(&path).unwrap();
        assert!(before.starts_with(&KDBX_41));
        assert!(matches!(
            VaultSession::unlock(&path, PASSWORD),
            Err(VaultError::Locked)
        ));
        drop(vault);
        assert!(matches!(
            VaultSession::create(&path, PASSWORD, &[]),
            Err(VaultError::AlreadyExists)
        ));
        assert_eq!(fs::read(&path).unwrap(), before);
        let vault = VaultSession::unlock(&path, PASSWORD).unwrap();
        assert_eq!(vault.get("key-a").unwrap().as_deref(), Some("sample-value"));
        assert_eq!(vault.get("absent").unwrap(), None);
    }

    #[test]
    fn incorrect_password() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("vault.kdbx");
        drop(VaultSession::create(&path, PASSWORD, &[]).unwrap());
        assert!(matches!(
            VaultSession::unlock(&path, "synthetic incorrect password"),
            Err(VaultError::UnlockFailed)
        ));
        assert!(VaultSession::unlock(&path, PASSWORD).is_ok());
    }

    #[test]
    fn update_delete_and_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("vault.kdbx");
        let mut vault = VaultSession::create(&path, PASSWORD, &sample()).unwrap();
        vault.set("key-a", "replacement").unwrap();
        drop(vault);
        let mut vault = VaultSession::unlock(&path, PASSWORD).unwrap();
        assert_eq!(vault.get("key-a").unwrap().as_deref(), Some("replacement"));
        vault.set("KEY-A", "").unwrap();
        assert_eq!(vault.keys().unwrap(), vec!["KEY-A", "key-a"]);
        vault.delete("key-a").unwrap();
        vault.delete("absent").unwrap();
        drop(vault);
        let vault = VaultSession::unlock(&path, PASSWORD).unwrap();
        assert_eq!(vault.keys().unwrap(), vec!["KEY-A"]);
        assert_eq!(vault.get("KEY-A").unwrap().as_deref(), Some(""));
        assert_eq!(vault.get("key-a").unwrap(), None);
        assert!(vault
            .database
            .root()
            .entries()
            .all(|entry| entry.fields[fields::PASSWORD].is_protected()));
    }

    #[test]
    fn duplicate_and_malformed_entries_are_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("vault.kdbx");
        let mut values = sample();
        values.push(("key-a".to_owned(), Zeroizing::new("other".to_owned())));
        assert!(matches!(
            VaultSession::create(&path, PASSWORD, &values),
            Err(VaultError::DuplicateKey)
        ));
        assert!(!path.exists());

        let mut database = new_database();
        populate_entry(database.root_mut().add_entry(), "key-a", "one");
        populate_entry(database.root_mut().add_entry(), "key-a", "two");
        database
            .save(
                &mut File::create(&path).unwrap(),
                database_key(PASSWORD).unwrap(),
            )
            .unwrap();
        assert!(matches!(
            VaultSession::unlock(&path, PASSWORD),
            Err(VaultError::DuplicateKey)
        ));

        let mut database = new_database();
        database
            .root_mut()
            .add_entry()
            .set_unprotected(fields::TITLE, "key-a");
        database
            .save(
                &mut File::create(&path).unwrap(),
                database_key(PASSWORD).unwrap(),
            )
            .unwrap();
        assert!(matches!(
            VaultSession::unlock(&path, PASSWORD),
            Err(VaultError::Malformed)
        ));
    }

    #[test]
    fn external_change_does_not_replace_disk_or_memory() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("vault.kdbx");
        let mut vault = VaultSession::create(&path, PASSWORD, &sample()).unwrap();
        let mut external = fs::read(&path).unwrap();
        external.push(42);
        fs::write(&path, &external).unwrap();
        assert!(matches!(
            vault.set("key-a", "new"),
            Err(VaultError::Conflict)
        ));
        assert!(matches!(vault.delete("key-a"), Err(VaultError::Conflict)));
        assert!(matches!(vault.get("key-a"), Err(VaultError::Conflict)));
        assert_eq!(fs::read(&path).unwrap(), external);
        assert_eq!(
            vault
                .database
                .root()
                .entries()
                .next()
                .unwrap()
                .get_password(),
            Some("sample-value")
        );
    }

    #[test]
    fn foreign_group_and_xml_are_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("vault.kdbx");
        let mut database = new_database();
        database.root_mut().add_group().name = "foreign".to_owned();
        database
            .save(
                &mut File::create(&path).unwrap(),
                database_key(PASSWORD).unwrap(),
            )
            .unwrap();
        assert!(matches!(
            VaultSession::unlock(&path, PASSWORD),
            Err(VaultError::NotManaged)
        ));
        let xml = b"<KeePassFile><Meta><Binaries/></Meta><Root><Group><UUID>x</UUID><Name>SideX</Name></Group></Root></KeePassFile>";
        assert!(matches!(validate_xml(xml), Err(VaultError::NotManaged)));
    }

    #[test]
    fn repeated_xml_string_fields_are_rejected_before_map_conversion() {
        let xml = br#"<KeePassFile><Meta/><Root><Group><UUID>x</UUID><Name>SideX</Name><Entry><UUID>y</UUID><String><Key>Title</Key><Value>a</Value></String><String><Key>Password</Key><Value Protected="True">AA==</Value></String><String><Key>Title</Key><Value>b</Value></String></Entry></Group></Root></KeePassFile>"#;
        assert!(matches!(validate_xml(xml), Err(VaultError::Malformed)));
    }

    #[test]
    fn excessive_kdf_and_duplicate_variant_rejected_before_parser() {
        fn push(dict: &mut Vec<u8>, ty: u8, name: &[u8], value: &[u8]) {
            dict.push(ty);
            dict.extend((name.len() as u32).to_le_bytes());
            dict.extend(name);
            dict.extend((value.len() as u32).to_le_bytes());
            dict.extend(value);
        }
        let mut dictionary = vec![0, 1];
        push(&mut dictionary, 0x42, b"$UUID", &ARGON2ID_ID);
        push(&mut dictionary, 0x42, b"S", &[0; 32]);
        push(&mut dictionary, 0x05, b"I", &KDF_ITERATIONS.to_le_bytes());
        push(&mut dictionary, 0x04, b"P", &KDF_PARALLELISM.to_le_bytes());
        push(&mut dictionary, 0x04, b"V", &0x13_u32.to_le_bytes());
        let mut excessive = dictionary.clone();
        push(&mut excessive, 0x05, b"M", &u64::MAX.to_le_bytes());
        excessive.push(0);
        assert!(preflight_kdf(&excessive).is_err());
        push(&mut dictionary, 0x05, b"M", &KDF_MEMORY.to_le_bytes());
        let mut valid = dictionary.clone();
        valid.push(0);
        assert!(preflight_kdf(&valid).is_ok());
        push(&mut dictionary, 0x05, b"M", &KDF_MEMORY.to_le_bytes());
        dictionary.push(0);
        assert!(preflight_kdf(&dictionary).is_err());
    }

    #[test]
    #[ignore = "requires keepassxc-cli in PATH"]
    fn keepassxc_cli_can_list_synthetic_vault() {
        use std::io::Write;
        use std::process::{Command, Stdio};

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("vault.kdbx");
        drop(VaultSession::create(&path, PASSWORD, &sample()).unwrap());
        let mut cli = Command::new("keepassxc-cli")
            .arg("ls")
            .arg(&path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        writeln!(cli.stdin.take().unwrap(), "{PASSWORD}").unwrap();
        let output = cli.wait_with_output().unwrap();
        assert!(output.status.success());
        assert!(String::from_utf8_lossy(&output.stdout)
            .lines()
            .any(|line| line.trim() == "key-a"));
    }
}
