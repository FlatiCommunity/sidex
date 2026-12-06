# KeePassXC-compatible secret storage

The desktop application uses the operating-system keyring by default. In SideX Settings → Privacy, create a dedicated encrypted vault with a master password to migrate the indexed native secret store. The vault is stored as `User/globalStorage/state.secrets.kdbx` beneath the actual application data directory, including portable installations. The settings panel displays the full path.

The vault uses KDBX 4.1, AES-256, ChaCha20 protected entry fields and Argon2id with 64 MiB memory and three iterations. It is a SideX-managed database; after locking it in SideX, you can open it in KeePassXC for viewing or back up the encrypted file. Importing arbitrary databases, key files, external edits and simultaneous writes by other applications are unsupported. Keep a backup of the encrypted file and retain the master password independently. SideX does not persist the master password and cannot recover a lost one.

## Migration and lifecycle

- Creating a vault reads existing indexed native secrets, verifies the encrypted file before switching the backend, and keeps ordinary provider configuration in SQLite. Legacy keyring cleanup is attempted after the switch; the settings panel reports pending entries. A lock/unlock cycle retries cleanup. Updates and deletion of an individual secret with pending cleanup are blocked until its original keyring copy is removed.
- After a restart, unlock the vault explicitly. Locked secret reads, writes, deletes and enumeration fail closed. A missing file does not silently re-enable the old backend. If the file exists but the metadata switch was interrupted, unlock attempts recovery and verifies the legacy values before finalizing.
- Locking releases the session and restarts the bundled AI agent with freshly resolved credentials. External CLI accounts, environment variables, SSH credentials, running remote sessions and secrets already delivered to extensions or external processes are outside the vault's revocation boundary. Historical backups and operating-system copies may still exist.
- The database is written using a same-directory temporary file, validation/readback, replacement and file synchronization. Windows publication requests write-through; Unix synchronizes the parent directory. SideX instances coordinate with a sidecar lock and detect changed ciphertext. These mechanisms do not guarantee simultaneous editing with external applications or power-loss durability on every filesystem.

The managed profile limits the encrypted file to 8 MiB, entries to 1,024, an individual value to 256 KiB and combined key/value text to 1 MiB. Operations that exceed these limits fail instead of truncating secrets. Browser-only sessions use ephemeral memory storage.

While the vault is locked, provider credential resolution fails closed, including for normally keyless providers whose saved credential state cannot be determined. The managed server receives an explicit disabled marker for unresolved providers. A known limitation of the pinned KDBX parser is that a malformed authenticated inner header may panic during parsing; in an abort-on-panic build this can terminate the application. Only use the SideX-managed database and trusted backups.

## Validation

`cargo test -p sidex-auth --lib --locked` exercises migration, restart/lock, incorrect passwords, conflict handling and validation using synthetic temporary databases. To check external format interoperability with KeePassXC installed on `PATH`, run `cargo test -p sidex-auth --lib --locked keepassxc_cli_can_list_synthetic_vault -- --ignored`. This checks that the external CLI can open and list the generated database.
