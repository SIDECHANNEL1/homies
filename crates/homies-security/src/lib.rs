//! Security primitives for Homies: OS keystore, Argon2id KDF, encrypted media vault, and proxy policy.

pub mod error;
pub mod file_keystore;
pub mod kdf;
pub mod keys;
pub mod network;
pub mod vault;

pub use error::{SecurityError, SecurityResult};
/// The zeroizing string returned by `KeyStore::get_secret`.
pub type StoredSecret = zeroize::Zeroizing<String>;
pub use file_keystore::{
    resolve_keystore_backend, FileKeyStore, KeyStoreBackend, FILE_KEYSTORE_DIR_NAME,
    KEYSTORE_BACKEND_ENV,
};
pub use kdf::{
    unwrap_master_key, wrap_master_key, Argon2Params, DerivedWrap, PasscodeKdf,
    DERIVED_WRAP_VERSION, KEYWRAP_AAD, MIN_PASSCODE_LEN, SALT_LEN, WRAP_NONCE_LEN,
};
pub use keys::{
    delete_account_db_key, ensure_account_db_key, KeyStore, MasterKey, MemoryKeyStore, OsKeyStore,
    SecretBytes, SecretKey, KEYRING_SERVICE, MASTER_KEY_LEN,
};
pub use network::{
    NetworkPolicy, PrivacyAudit, PrivacyAuditReport, ProxyConfig, ProxyKind,
    REQUIRED_PRIVACY_OPTIONS,
};
pub use vault::{
    open_column, seal_column, secure_delete_file, MediaVault, VaultEntry, HMX1_MAGIC,
    HMX1_MIN_BLOB_LEN, HMX1_NONCE_LEN, HMX1_TAG_LEN,
};

/// Crate version marker.
pub const CRATE_VERSION: &str = env!("CARGO_PKG_VERSION");
