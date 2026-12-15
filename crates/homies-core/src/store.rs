//! Encrypted local SQLite index store with HMX1 ChaCha20-Poly1305 column sealing,
//! `PRAGMA secure_delete=ON`, and automatic `PRAGMA quick_check` corruption salvage.

use std::collections::HashMap;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use directories::ProjectDirs;
use homies_hermes::AgentEndpoint;
use homies_security::{open_column, seal_column, DerivedWrap, MasterKey};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{de::DeserializeOwned, Deserialize, Serialize};

use crate::error::{CoreError, CoreResult};

const SCHEMA_SQL: &str = "
CREATE TABLE IF NOT EXISTS agent_endpoints (
    agent_id TEXT PRIMARY KEY,
    payload_hmx1 BLOB NOT NULL,
    updated_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS conversation_prefs (
    conversation_id TEXT PRIMARY KEY,
    payload_hmx1 BLOB NOT NULL,
    updated_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS conversation_drafts (
    conversation_id TEXT PRIMARY KEY,
    payload_hmx1 BLOB NOT NULL,
    updated_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS app_meta (
    meta_key TEXT PRIMARY KEY,
    payload_hmx1 BLOB NOT NULL,
    updated_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS outbound_intents (
    intent_id TEXT PRIMARY KEY,
    kind TEXT NOT NULL,
    conversation_id TEXT NOT NULL,
    payload_hmx1 BLOB NOT NULL,
    updated_at INTEGER NOT NULL
);
";

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConversationPref {
    pub conversation_id: String,
    pub is_pinned: bool,
    pub is_archived: bool,
}

/// Encrypted SQLite index store backed by bundled `rusqlite`.
pub struct LocalIndexStore {
    pub(crate) conn: Connection,
    key: MasterKey,
    path: PathBuf,
    salvaged_from_corruption: bool,
}

impl LocalIndexStore {
    pub fn default_db_path() -> CoreResult<PathBuf> {
        let proj = ProjectDirs::from("fail", "haunted", "homies").ok_or_else(|| {
            CoreError::Io(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "could not resolve platform application data directory",
            ))
        })?;
        let dir = proj.data_local_dir();
        fs::create_dir_all(dir)?;
        Ok(dir.join("index.sqlite3"))
    }

    pub fn open_default(key: MasterKey) -> CoreResult<Self> {
        let path = Self::default_db_path()?;
        Self::open_at(path, key)
    }

    pub fn open_at(path: impl AsRef<Path>, key: MasterKey) -> CoreResult<Self> {
        let path = path.as_ref().to_path_buf();
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)?;
            }
        }

        match try_open_and_verify(&path) {
            Ok(conn) => Ok(Self {
                conn,
                key,
                path,
                salvaged_from_corruption: false,
            }),
            Err(first_err) => {
                tracing::warn!(
                    path = %path.display(),
                    error = %first_err,
                    "SQLite local index failed integrity check; salvaging database"
                );
                remove_corrupt_sqlite_files(&path)?;
                let conn = try_open_and_verify(&path)?;
                Ok(Self {
                    conn,
                    key,
                    path,
                    salvaged_from_corruption: true,
                })
            }
        }
    }

    pub fn salvaged_from_corruption(&self) -> bool {
        self.salvaged_from_corruption
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn verify_pragmas(&self) -> CoreResult<(String, bool, bool)> {
        let journal: String = self
            .conn
            .query_row("PRAGMA journal_mode;", [], |row| row.get(0))?;
        let secure_delete: i64 = self
            .conn
            .query_row("PRAGMA secure_delete;", [], |row| row.get(0))?;
        let foreign_keys: i64 = self
            .conn
            .query_row("PRAGMA foreign_keys;", [], |row| row.get(0))?;
        Ok((
            journal.to_ascii_lowercase(),
            secure_delete != 0,
            foreign_keys != 0,
        ))
    }

    pub fn checkpoint(&self) -> CoreResult<()> {
        let _ = self.conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
        Ok(())
    }

    pub fn save_agent_endpoint(&self, endpoint: &AgentEndpoint) -> CoreResult<()> {
        let aad = agent_aad(&endpoint.id);
        let sealed = self.seal_json(&aad, endpoint)?;
        self.conn.execute(
            "INSERT INTO agent_endpoints (agent_id, payload_hmx1, updated_at)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(agent_id) DO UPDATE SET
                payload_hmx1 = excluded.payload_hmx1,
                updated_at = excluded.updated_at",
            params![&endpoint.id, sealed, now_unix_secs()],
        )?;
        Ok(())
    }

    pub fn load_agent_endpoints(&self) -> CoreResult<Vec<AgentEndpoint>> {
        let mut stmt = self
            .conn
            .prepare("SELECT agent_id, payload_hmx1 FROM agent_endpoints ORDER BY agent_id ASC")?;
        let rows = stmt.query_map([], |row| {
            let id: String = row.get(0)?;
            let blob: Vec<u8> = row.get(1)?;
            Ok((id, blob))
        })?;

        let mut out = Vec::new();
        for row in rows {
            let (id, blob) = row?;
            let aad = agent_aad(&id);
            out.push(self.open_json(&aad, &blob)?);
        }
        Ok(out)
    }

    pub(crate) fn delete_gateway(&self, id: &str) -> CoreResult<()> {
        let tx = self.conn.unchecked_transaction()?;
        self.delete_agent_endpoint(id)?;
        self.delete_gateway_identity(id)?;
        tx.commit()?;
        Ok(())
    }

    pub fn delete_agent_endpoint(&self, agent_id: &str) -> CoreResult<()> {
        self.conn.execute(
            "DELETE FROM agent_endpoints WHERE agent_id = ?1",
            params![agent_id],
        )?;
        Ok(())
    }

    pub fn load_gateway_identities(&self) -> CoreResult<HashMap<String, String>> {
        let blob: Option<Vec<u8>> = self
            .conn
            .query_row(
                "SELECT payload_hmx1 FROM app_meta WHERE meta_key = 'gateway_identities'",
                [],
                |r| r.get(0),
            )
            .optional()?;
        match blob {
            Some(blob) => self.open_json(GATEWAY_IDENTITIES_AAD, &blob),
            None => Ok(HashMap::new()),
        }
    }

    /// Retain the last identity a gateway reported. Disconnected aliases then keep folding into
    /// the same Hermes conversation even when the remote endpoint is offline at launch.
    pub fn save_gateway_identity(&self, gateway_id: &str, instance_id: &str) -> CoreResult<()> {
        let mut identities = self.load_gateway_identities().unwrap_or_default();
        if identities.get(gateway_id).map(String::as_str) == Some(instance_id) {
            return Ok(());
        }
        identities.insert(gateway_id.to_string(), instance_id.to_string());
        let sealed = self.seal_json(GATEWAY_IDENTITIES_AAD, &identities)?;
        self.conn.execute(
            "INSERT INTO app_meta (meta_key, payload_hmx1, updated_at)
             VALUES ('gateway_identities', ?1, ?2)
             ON CONFLICT(meta_key) DO UPDATE SET
                payload_hmx1 = excluded.payload_hmx1,
                updated_at = excluded.updated_at",
            params![sealed, now_unix_secs()],
        )?;
        Ok(())
    }

    pub fn delete_gateway_identity(&self, gateway_id: &str) -> CoreResult<()> {
        let mut identities = self.load_gateway_identities()?;
        if identities.remove(gateway_id).is_none() {
            return Ok(());
        }
        let sealed = self.seal_json(GATEWAY_IDENTITIES_AAD, &identities)?;
        self.conn.execute(
            "INSERT INTO app_meta (meta_key, payload_hmx1, updated_at)
             VALUES ('gateway_identities', ?1, ?2)
             ON CONFLICT(meta_key) DO UPDATE SET
                payload_hmx1 = excluded.payload_hmx1,
                updated_at = excluded.updated_at",
            params![sealed, now_unix_secs()],
        )?;
        Ok(())
    }

    pub fn save_conversation_pref(&self, pref: &ConversationPref) -> CoreResult<()> {
        let aad = pref_aad(&pref.conversation_id);
        let sealed = self.seal_json(&aad, pref)?;
        self.conn.execute(
            "INSERT INTO conversation_prefs (conversation_id, payload_hmx1, updated_at)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(conversation_id) DO UPDATE SET
                payload_hmx1 = excluded.payload_hmx1,
                updated_at = excluded.updated_at",
            params![&pref.conversation_id, sealed, now_unix_secs()],
        )?;
        Ok(())
    }

    pub fn delete_conversation_pref(&self, conversation_id: &str) -> CoreResult<()> {
        self.conn.execute(
            "DELETE FROM conversation_prefs WHERE conversation_id = ?1",
            params![conversation_id],
        )?;
        Ok(())
    }

    pub fn load_conversation_prefs(&self) -> CoreResult<HashMap<String, ConversationPref>> {
        let mut stmt = self.conn.prepare(
            "SELECT conversation_id, payload_hmx1 FROM conversation_prefs ORDER BY conversation_id ASC",
        )?;
        let rows = stmt.query_map([], |row| {
            let cid: String = row.get(0)?;
            let blob: Vec<u8> = row.get(1)?;
            Ok((cid, blob))
        })?;

        let mut out = HashMap::new();
        for row in rows {
            let (cid, blob) = row?;
            let aad = pref_aad(&cid);
            let pref: ConversationPref = self.open_json(&aad, &blob)?;
            out.insert(cid, pref);
        }
        Ok(out)
    }

    pub fn save_draft(&self, conversation_id: &str, draft_text: &str) -> CoreResult<()> {
        if draft_text.is_empty() {
            return self.delete_draft(conversation_id);
        }
        let aad = draft_aad(conversation_id);
        let sealed = seal_column(&self.key, &aad, draft_text.as_bytes())?;
        self.conn.execute(
            "INSERT INTO conversation_drafts (conversation_id, payload_hmx1, updated_at)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(conversation_id) DO UPDATE SET
                payload_hmx1 = excluded.payload_hmx1,
                updated_at = excluded.updated_at",
            params![conversation_id, sealed, now_unix_secs()],
        )?;
        Ok(())
    }

    pub fn load_draft(&self, conversation_id: &str) -> CoreResult<Option<String>> {
        let blob: Option<Vec<u8>> = self
            .conn
            .query_row(
                "SELECT payload_hmx1 FROM conversation_drafts WHERE conversation_id = ?1",
                params![conversation_id],
                |row| row.get(0),
            )
            .optional()?;
        match blob {
            Some(bytes) => {
                let aad = draft_aad(conversation_id);
                let plaintext = open_column(&self.key, &aad, &bytes)?;
                let text = String::from_utf8(plaintext).map_err(|err| {
                    CoreError::InvalidCommand(format!("decrypted draft is not valid UTF-8: {err}"))
                })?;
                Ok(Some(text))
            }
            None => Ok(None),
        }
    }

    pub fn load_all_drafts(&self) -> CoreResult<HashMap<String, String>> {
        let mut stmt = self
            .conn
            .prepare("SELECT conversation_id, payload_hmx1 FROM conversation_drafts")?;
        let rows = stmt.query_map([], |row| {
            let cid: String = row.get(0)?;
            let blob: Vec<u8> = row.get(1)?;
            Ok((cid, blob))
        })?;

        let mut out = HashMap::new();
        for row in rows {
            let (cid, blob) = row?;
            let aad = draft_aad(&cid);
            let plaintext = open_column(&self.key, &aad, &blob)?;
            let text = String::from_utf8(plaintext).map_err(|err| {
                CoreError::InvalidCommand(format!("decrypted draft is not valid UTF-8: {err}"))
            })?;
            out.insert(cid, text);
        }
        Ok(out)
    }

    pub fn delete_draft(&self, conversation_id: &str) -> CoreResult<()> {
        self.conn.execute(
            "DELETE FROM conversation_drafts WHERE conversation_id = ?1",
            params![conversation_id],
        )?;
        Ok(())
    }

    pub fn save_passcode_wrap(&self, wrap: &DerivedWrap) -> CoreResult<()> {
        let sealed = self.seal_json(b"homies:index:v1:app_meta:passcode_wrap", wrap)?;
        self.conn.execute(
            "INSERT INTO app_meta (meta_key, payload_hmx1, updated_at) VALUES ('passcode_wrap', ?1, ?2)
             ON CONFLICT(meta_key) DO UPDATE SET payload_hmx1 = excluded.payload_hmx1, updated_at = excluded.updated_at",
            params![sealed, now_unix_secs()],
        )?;
        Ok(())
    }

    pub fn load_passcode_wrap(&self) -> CoreResult<Option<DerivedWrap>> {
        let blob: Option<Vec<u8>> = self
            .conn
            .query_row(
                "SELECT payload_hmx1 FROM app_meta WHERE meta_key = 'passcode_wrap'",
                [],
                |r| r.get(0),
            )
            .optional()?;
        blob.map(|b| self.open_json(b"homies:index:v1:app_meta:passcode_wrap", &b))
            .transpose()
    }

    pub(crate) fn seal_json<T: Serialize>(&self, aad: &[u8], value: &T) -> CoreResult<Vec<u8>> {
        let bytes = serde_json::to_vec(value)?;
        Ok(seal_column(&self.key, aad, &bytes)?)
    }

    pub(crate) fn open_json<T: DeserializeOwned>(&self, aad: &[u8], blob: &[u8]) -> CoreResult<T> {
        let plaintext = open_column(&self.key, aad, blob)?;
        Ok(serde_json::from_slice(&plaintext)?)
    }
}

fn try_open_and_verify(path: &Path) -> CoreResult<Connection> {
    let conn = Connection::open(path)?;
    conn.execute_batch(
        "PRAGMA journal_mode=WAL;
         PRAGMA secure_delete=ON;
         PRAGMA foreign_keys=ON;",
    )?;

    let mut stmt = conn.prepare("PRAGMA quick_check;")?;
    let checks: Vec<String> = stmt
        .query_map([], |row| row.get(0))?
        .collect::<Result<Vec<_>, _>>()?;
    drop(stmt);

    let ok = !checks.is_empty() && checks.iter().all(|row| row.eq_ignore_ascii_case("ok"));
    if !ok {
        return Err(CoreError::InvalidCommand(format!(
            "PRAGMA quick_check failed: {}",
            checks.join("; ")
        )));
    }

    conn.execute_batch(SCHEMA_SQL)?;
    Ok(conn)
}

fn remove_corrupt_sqlite_files(path: &Path) -> CoreResult<()> {
    for suffix in ["-wal", "-shm"] {
        let sidecar = PathBuf::from(format!("{}{suffix}", path.display()));
        if sidecar.exists() {
            let _ = fs::remove_file(&sidecar);
        }
    }
    if path.exists() && fs::remove_file(path).is_err() {
        let _ = File::create(path)?;
    }
    Ok(())
}

fn pref_aad(conversation_id: &str) -> Vec<u8> {
    format!("homies:index:v1:conversation_prefs:{conversation_id}").into_bytes()
}

fn draft_aad(conversation_id: &str) -> Vec<u8> {
    format!("homies:index:v1:conversation_drafts:{conversation_id}").into_bytes()
}

const GATEWAY_IDENTITIES_AAD: &[u8] = b"homies:index:v1:app_meta:gateway_identities";

fn agent_aad(agent_id: &str) -> Vec<u8> {
    format!("homies:index:v1:agent_endpoints:{agent_id}").into_bytes()
}

pub(crate) fn now_unix_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}
