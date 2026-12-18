//! SQLite storage: embedded migrations, owners, client grants, memories and the audit log.
//!
//! Every memory query is scoped to an owner. Memory ids are assigned per owner, starting at 1,
//! inside an immediate transaction so concurrent writers from separate processes stay ordered.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use sha2::{Digest, Sha256};

use crate::fsguard::{self, UnsafePath};

pub const DB_FILE: &str = "perconbase.db";
const BUSY_TIMEOUT: Duration = Duration::from_secs(30);
const TOKEN_PREFIX: &str = "pcb_";
const TOKEN_BYTES: usize = 32;

/// Actions a client can be granted in M2a.
pub const ACTIONS: [&str; 2] = ["read", "create"];

/// Schema migrations, applied in order; `PRAGMA user_version` records how many have run.
const MIGRATIONS: &[&str] = &[r#"
CREATE TABLE owners (
    id          INTEGER PRIMARY KEY,
    name        TEXT NOT NULL UNIQUE,
    created_at  INTEGER NOT NULL
);
CREATE TABLE clients (
    id          INTEGER PRIMARY KEY,
    owner_id    INTEGER NOT NULL REFERENCES owners(id),
    name        TEXT NOT NULL,
    token_hash  BLOB NOT NULL UNIQUE,
    created_at  INTEGER NOT NULL,
    revoked_at  INTEGER,
    UNIQUE (owner_id, name),
    UNIQUE (owner_id, id)
);
CREATE TABLE grants (
    client_id   INTEGER NOT NULL REFERENCES clients(id),
    action      TEXT NOT NULL CHECK (action IN ('read', 'create')),
    PRIMARY KEY (client_id, action)
);
CREATE TABLE memories (
    owner_id          INTEGER NOT NULL REFERENCES owners(id),
    id                INTEGER NOT NULL CHECK (id > 0),
    content           TEXT NOT NULL,
    author_client_id  INTEGER NOT NULL,
    version           INTEGER NOT NULL DEFAULT 1 CHECK (version > 0),
    created_at        INTEGER NOT NULL,
    updated_at        INTEGER NOT NULL,
    profile_visible   INTEGER NOT NULL CHECK (profile_visible IN (0, 1)),
    deleted_at        INTEGER,
    PRIMARY KEY (owner_id, id),
    FOREIGN KEY (owner_id, author_client_id) REFERENCES clients(owner_id, id)
);
CREATE TABLE audit_log (
    id          INTEGER PRIMARY KEY,
    at          INTEGER NOT NULL,
    operation   TEXT NOT NULL,
    owner_id    INTEGER,
    client_id   INTEGER,
    result      TEXT NOT NULL,
    record_id   INTEGER
);
"#];

#[derive(Debug)]
pub enum StoreError {
    Unsafe(UnsafePath),
    NotInitialized(PathBuf),
    Sqlite(rusqlite::Error),
    Invalid(String),
}

impl std::fmt::Display for StoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unsafe(e) => e.fmt(f),
            Self::NotInitialized(dir) => write!(
                f,
                "no PerconBase database in {}; run `perconbase init` first",
                dir.display()
            ),
            Self::Sqlite(e) => write!(f, "database error: {e}"),
            Self::Invalid(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for StoreError {}

impl From<rusqlite::Error> for StoreError {
    fn from(e: rusqlite::Error) -> Self {
        Self::Sqlite(e)
    }
}

impl From<UnsafePath> for StoreError {
    fn from(e: UnsafePath) -> Self {
        Self::Unsafe(e)
    }
}

pub type Result<T> = std::result::Result<T, StoreError>;

pub fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn db_files(dir: &Path) -> [PathBuf; 3] {
    [
        dir.join(DB_FILE),
        dir.join(format!("{DB_FILE}-wal")),
        dir.join(format!("{DB_FILE}-shm")),
    ]
}

fn verify_db_files(dir: &Path) -> Result<()> {
    for f in db_files(dir) {
        fsguard::verify_private_file_if_present(&f)?;
    }
    Ok(())
}

/// An open database, with its directory and files verified as private.
pub struct Store {
    conn: Connection,
}

impl Store {
    /// Create the private directory and database if needed, then open it.
    pub fn init(dir: &Path) -> Result<Self> {
        fsguard::restrict_process_creation_mode();
        fsguard::ensure_private_dir(dir)?;
        verify_db_files(dir)?;
        fsguard::create_private_file_if_missing(&dir.join(DB_FILE))?;
        Self::open_verified(dir)
    }

    /// Open an existing database. Fails if the directory or files are missing or unsafe.
    pub fn open(dir: &Path) -> Result<Self> {
        fsguard::restrict_process_creation_mode();
        fsguard::verify_private_dir(dir).map_err(|e| {
            if !dir.exists() {
                StoreError::NotInitialized(dir.to_path_buf())
            } else {
                e.into()
            }
        })?;
        if !dir.join(DB_FILE).exists() {
            return Err(StoreError::NotInitialized(dir.to_path_buf()));
        }
        verify_db_files(dir)?;
        Self::open_verified(dir)
    }

    fn open_verified(dir: &Path) -> Result<Self> {
        let conn = Connection::open(dir.join(DB_FILE))?;
        conn.busy_timeout(BUSY_TIMEOUT)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "foreign_keys", true)?;
        let mut store = Self { conn };
        store.migrate()?;
        // WAL and SHM files exist now; check SQLite created them private too.
        verify_db_files(dir)?;
        Ok(store)
    }

    fn migrate(&mut self) -> Result<()> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let applied: i64 = tx.pragma_query_value(None, "user_version", |r| r.get(0))?;
        let applied = usize::try_from(applied).unwrap_or(usize::MAX);
        if applied > MIGRATIONS.len() {
            return Err(StoreError::Invalid(format!(
                "database schema version {applied} is newer than this binary supports ({})",
                MIGRATIONS.len()
            )));
        }
        for sql in &MIGRATIONS[applied..] {
            tx.execute_batch(sql)?;
        }
        tx.pragma_update(None, "user_version", MIGRATIONS.len() as i64)?;
        tx.commit()?;
        Ok(())
    }

    pub fn schema_version(&self) -> Result<i64> {
        Ok(self
            .conn
            .pragma_query_value(None, "user_version", |r| r.get(0))?)
    }

    /// Create an owner if it does not exist. Returns (id, created).
    pub fn ensure_owner(&mut self, name: &str) -> Result<(i64, bool)> {
        validate_name("owner", name)?;
        if let Some(id) = self.owner_id(name)? {
            return Ok((id, false));
        }
        self.conn.execute(
            "INSERT INTO owners (name, created_at) VALUES (?1, ?2)",
            params![name, now()],
        )?;
        Ok((self.conn.last_insert_rowid(), true))
    }

    fn owner_id(&self, name: &str) -> Result<Option<i64>> {
        Ok(self
            .conn
            .query_row("SELECT id FROM owners WHERE name = ?1", [name], |r| {
                r.get(0)
            })
            .optional()?)
    }

    /// Resolve `--owner`, or the only owner when none is given.
    pub fn resolve_owner(&self, name: Option<&str>) -> Result<(i64, String)> {
        if let Some(name) = name {
            let id = self
                .owner_id(name)?
                .ok_or_else(|| StoreError::Invalid(format!("no owner named {name:?}")))?;
            return Ok((id, name.to_owned()));
        }
        let mut stmt = self
            .conn
            .prepare("SELECT id, name FROM owners ORDER BY id")?;
        let owners: Vec<(i64, String)> = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<std::result::Result<_, _>>()?;
        match owners.len() {
            1 => Ok(owners.into_iter().next().expect("one owner")),
            0 => Err(StoreError::Invalid(
                "no owner yet; run `perconbase init` first".into(),
            )),
            _ => Err(StoreError::Invalid(
                "several owners exist; pass --owner".into(),
            )),
        }
    }

    /// Register a client with the given actions. Returns the credential, which is not stored.
    pub fn add_client(&mut self, owner_id: i64, name: &str, actions: &[String]) -> Result<String> {
        validate_name("client", name)?;
        if actions.is_empty() {
            return Err(StoreError::Invalid("grant at least one action".into()));
        }
        for a in actions {
            if !ACTIONS.contains(&a.as_str()) {
                return Err(StoreError::Invalid(format!(
                    "unknown action {a:?}; allowed: {}",
                    ACTIONS.join(", ")
                )));
            }
        }
        let mut secret = [0u8; TOKEN_BYTES];
        getrandom::fill(&mut secret)
            .map_err(|e| StoreError::Invalid(format!("OS random generator failed: {e}")))?;
        let hash = Sha256::digest(secret).to_vec();
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let taken: bool = tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM clients WHERE owner_id = ?1 AND name = ?2)",
            params![owner_id, name],
            |r| r.get(0),
        )?;
        if taken {
            return Err(StoreError::Invalid(format!(
                "a client named {name:?} already exists for this owner; revoke it and use a new name"
            )));
        }
        tx.execute(
            "INSERT INTO clients (owner_id, name, token_hash, created_at) VALUES (?1, ?2, ?3, ?4)",
            params![owner_id, name, hash, now()],
        )?;
        let client_id = tx.last_insert_rowid();
        for a in actions {
            tx.execute(
                "INSERT OR IGNORE INTO grants (client_id, action) VALUES (?1, ?2)",
                params![client_id, a],
            )?;
        }
        tx.commit()?;
        Ok(format!("{TOKEN_PREFIX}{}", to_hex(&secret)))
    }

    pub fn list_clients(&self, owner_id: i64) -> Result<Vec<ClientInfo>> {
        let mut stmt = self.conn.prepare(
            "SELECT c.name, c.created_at, c.revoked_at,
                    COALESCE((SELECT group_concat(action, ',') FROM
                        (SELECT action FROM grants g WHERE g.client_id = c.id ORDER BY action)), '')
             FROM clients c WHERE c.owner_id = ?1 ORDER BY c.id",
        )?;
        let rows = stmt.query_map([owner_id], |r| {
            Ok(ClientInfo {
                name: r.get(0)?,
                created_at: r.get(1)?,
                revoked_at: r.get(2)?,
                actions: r.get(3)?,
            })
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// Revoke a client. Returns false if no active client has that name.
    pub fn revoke_client(&mut self, owner_id: i64, name: &str) -> Result<bool> {
        let n = self.conn.execute(
            "UPDATE clients SET revoked_at = ?3 WHERE owner_id = ?1 AND name = ?2 AND revoked_at IS NULL",
            params![owner_id, name, now()],
        )?;
        Ok(n == 1)
    }

    /// Look up an active client by credential. Unknown, malformed or revoked credentials give None.
    pub fn authenticate(&self, token: &str) -> Result<Option<Caller>> {
        let Some(hash) = token_hash(token) else {
            return Ok(None);
        };
        let found: Option<(i64, i64, String)> = self
            .conn
            .query_row(
                "SELECT id, owner_id, name FROM clients WHERE token_hash = ?1 AND revoked_at IS NULL",
                [hash],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        let Some((client_id, owner_id, name)) = found else {
            return Ok(None);
        };
        let mut stmt = self
            .conn
            .prepare("SELECT action FROM grants WHERE client_id = ?1")?;
        let actions = stmt
            .query_map([client_id], |r| r.get::<_, String>(0))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(Some(Caller {
            owner_id,
            client_id,
            client_name: name,
            actions,
        }))
    }

    /// Append a memory for the caller's owner and audit it, in one transaction.
    pub fn create_memory(
        &mut self,
        caller: &Caller,
        content: &str,
        profile_visible: bool,
    ) -> Result<i64> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let id: i64 = tx.query_row(
            "SELECT COALESCE(MAX(id), 0) + 1 FROM memories WHERE owner_id = ?1",
            [caller.owner_id],
            |r| r.get(0),
        )?;
        let t = now();
        tx.execute(
            "INSERT INTO memories (owner_id, id, content, author_client_id, version, created_at, updated_at, profile_visible)
             VALUES (?1, ?2, ?3, ?4, 1, ?5, ?5, ?6)",
            params![caller.owner_id, id, content, caller.client_id, t, profile_visible],
        )?;
        insert_audit(
            &tx,
            "create_memory",
            Some(caller.owner_id),
            Some(caller.client_id),
            "ok",
            Some(id),
        )?;
        tx.commit()?;
        Ok(id)
    }

    /// Active, profile-visible memories of the caller's owner, in insertion order.
    pub fn profile(&self, owner_id: i64) -> Result<Vec<ProfileRecord>> {
        let mut stmt = self.conn.prepare(
            "SELECT m.id, m.content, c.name FROM memories m
             JOIN clients c ON c.owner_id = m.owner_id AND c.id = m.author_client_id
             WHERE m.owner_id = ?1 AND m.profile_visible = 1 AND m.deleted_at IS NULL
             ORDER BY m.id",
        )?;
        let rows = stmt.query_map([owner_id], |r| {
            Ok(ProfileRecord {
                id: r.get(0)?,
                content: r.get(1)?,
                author: r.get(2)?,
            })
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// Record an operation without its payload.
    pub fn audit(
        &self,
        operation: &str,
        owner_id: Option<i64>,
        client_id: Option<i64>,
        result: &str,
        record_id: Option<i64>,
    ) -> Result<()> {
        insert_audit(
            &self.conn, operation, owner_id, client_id, result, record_id,
        )
    }
}

fn insert_audit(
    conn: &Connection,
    operation: &str,
    owner_id: Option<i64>,
    client_id: Option<i64>,
    result: &str,
    record_id: Option<i64>,
) -> Result<()> {
    conn.execute(
        "INSERT INTO audit_log (at, operation, owner_id, client_id, result, record_id) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![now(), operation, owner_id, client_id, result, record_id],
    )?;
    Ok(())
}

/// The authenticated identity behind a request. Built only from stored grants.
#[derive(Debug, Clone)]
pub struct Caller {
    pub owner_id: i64,
    pub client_id: i64,
    pub client_name: String,
    pub actions: Vec<String>,
}

impl Caller {
    pub fn can(&self, action: &str) -> bool {
        self.actions.iter().any(|a| a == action)
    }
}

#[derive(Debug, Clone, serde::Serialize, PartialEq, Eq)]
pub struct ProfileRecord {
    pub id: i64,
    pub content: String,
    pub author: String,
}

#[derive(Debug, Clone)]
pub struct ClientInfo {
    pub name: String,
    pub created_at: i64,
    pub revoked_at: Option<i64>,
    pub actions: String,
}

fn validate_name(kind: &str, name: &str) -> Result<()> {
    let ok = !name.is_empty()
        && name.len() <= 64
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
    if ok {
        Ok(())
    } else {
        Err(StoreError::Invalid(format!(
            "{kind} name must be 1-64 characters of letters, digits, '-', '_' or '.'"
        )))
    }
}

fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// SHA-256 of the credential's 32 secret bytes, or None if it is malformed.
fn token_hash(token: &str) -> Option<Vec<u8>> {
    let hex = token.strip_prefix(TOKEN_PREFIX)?;
    if hex.len() != TOKEN_BYTES * 2 {
        return None;
    }
    let mut secret = [0u8; TOKEN_BYTES];
    for (i, chunk) in hex.as_bytes().chunks(2).enumerate() {
        let s = std::str::from_utf8(chunk).ok()?;
        secret[i] = u8::from_str_radix(s, 16).ok()?;
    }
    Some(Sha256::digest(secret).to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_format() {
        let t = format!("{TOKEN_PREFIX}{}", "ab".repeat(32));
        assert!(token_hash(&t).is_some());
        assert!(token_hash(&t[..t.len() - 1]).is_none());
        assert!(token_hash(&"ab".repeat(32)).is_none());
        assert!(token_hash(&format!("{TOKEN_PREFIX}{}", "zz".repeat(32))).is_none());
        assert!(token_hash("").is_none());
    }

    #[test]
    fn names() {
        assert!(validate_name("client", "claude-desktop").is_ok());
        assert!(validate_name("client", "").is_err());
        assert!(validate_name("client", "has space").is_err());
        assert!(validate_name("client", &"x".repeat(65)).is_err());
    }
}
