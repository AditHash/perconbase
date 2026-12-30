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
const MIGRATIONS: &[&str] = &[
    r#"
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
"#,
    // Clients can now sign in by local credential or by OAuth, so the credential moves out of
    // `clients`. Dropping a NOT NULL UNIQUE column needs a table rebuild, which SQLite only
    // allows with foreign keys off; `migrate` handles that and checks them before committing.
    r#"
CREATE TABLE stdio_credentials (
    client_id   INTEGER PRIMARY KEY REFERENCES clients(id),
    token_hash  BLOB NOT NULL UNIQUE
);
INSERT INTO stdio_credentials (client_id, token_hash) SELECT id, token_hash FROM clients;
CREATE TABLE clients_new (
    id          INTEGER PRIMARY KEY,
    owner_id    INTEGER NOT NULL REFERENCES owners(id),
    name        TEXT NOT NULL,
    created_at  INTEGER NOT NULL,
    revoked_at  INTEGER,
    UNIQUE (owner_id, name),
    UNIQUE (owner_id, id)
);
INSERT INTO clients_new (id, owner_id, name, created_at, revoked_at)
    SELECT id, owner_id, name, created_at, revoked_at FROM clients;
DROP TABLE clients;
ALTER TABLE clients_new RENAME TO clients;
CREATE TABLE oauth_identities (
    issuer      TEXT NOT NULL,
    subject     TEXT NOT NULL,
    owner_id    INTEGER NOT NULL REFERENCES owners(id),
    PRIMARY KEY (issuer, subject),
    UNIQUE (issuer, subject, owner_id)
);
CREATE TABLE oauth_bindings (
    issuer           TEXT NOT NULL,
    subject          TEXT NOT NULL,
    oauth_client_id  TEXT NOT NULL,
    owner_id         INTEGER NOT NULL,
    client_id        INTEGER NOT NULL UNIQUE,
    PRIMARY KEY (issuer, subject, oauth_client_id),
    FOREIGN KEY (issuer, subject, owner_id) REFERENCES oauth_identities(issuer, subject, owner_id),
    FOREIGN KEY (owner_id, client_id) REFERENCES clients(owner_id, id)
);
"#,
];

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
        let mut store = Self { conn };
        store.back_up_before_upgrade(dir)?;
        store.conn.pragma_update(None, "foreign_keys", false)?;
        store.migrate()?;
        store.conn.pragma_update(None, "foreign_keys", true)?;
        // WAL and SHM files exist now; check SQLite created them private too.
        verify_db_files(dir)?;
        Ok(store)
    }

    /// Keep a private copy of a database that is about to be upgraded, for rollback.
    fn back_up_before_upgrade(&self, dir: &Path) -> Result<()> {
        let version = self.schema_version()?;
        if version == 0 || version >= MIGRATIONS.len() as i64 {
            return Ok(());
        }
        // Several assistants can start, and so upgrade, at the same moment.
        let mut unique = [0u8; 4];
        getrandom::fill(&mut unique)
            .map_err(|e| StoreError::Invalid(format!("OS random generator failed: {e}")))?;
        let name = format!("{DB_FILE}.v{version}-{}-{}.bak", now(), to_hex(&unique));
        let path = dir.join(name);
        fsguard::create_private_file_if_missing(&path)?;
        // VACUUM INTO accepts an existing empty file and copies a consistent snapshot.
        self.conn
            .execute("VACUUM INTO ?1", [path.to_string_lossy()])?;
        Ok(())
    }

    /// Needs foreign keys off, because a migration may rebuild a table others refer to.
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
        if applied == MIGRATIONS.len() {
            return Ok(());
        }
        for sql in &MIGRATIONS[applied..] {
            tx.execute_batch(sql)?;
        }
        if tx.prepare("PRAGMA foreign_key_check")?.exists([])? {
            return Err(StoreError::Invalid(
                "database upgrade stopped: it would break links between records".into(),
            ));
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
        let mut secret = [0u8; TOKEN_BYTES];
        getrandom::fill(&mut secret)
            .map_err(|e| StoreError::Invalid(format!("OS random generator failed: {e}")))?;
        let hash = Sha256::digest(secret).to_vec();
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let client_id = insert_client(&tx, owner_id, name, actions)?;
        tx.execute(
            "INSERT INTO stdio_credentials (client_id, token_hash) VALUES (?1, ?2)",
            params![client_id, hash],
        )?;
        tx.commit()?;
        Ok(format!("{TOKEN_PREFIX}{}", to_hex(&secret)))
    }

    /// Say which owner an OAuth subject is. A subject belongs to one owner only.
    pub fn bind_identity(&mut self, owner_id: i64, issuer: &str, subject: &str) -> Result<()> {
        self.conn.execute(
            "INSERT INTO oauth_identities (issuer, subject, owner_id) VALUES (?1, ?2, ?3)",
            params![issuer, subject, owner_id],
        )?;
        Ok(())
    }

    /// Register a client that signs in with OAuth as `subject`. It has no local credential.
    pub fn add_oauth_client(
        &mut self,
        owner_id: i64,
        name: &str,
        actions: &[String],
        identity: &OAuthIdentity,
    ) -> Result<()> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let client_id = insert_client(&tx, owner_id, name, actions)?;
        tx.execute(
            "INSERT INTO oauth_bindings (issuer, subject, oauth_client_id, owner_id, client_id)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                identity.issuer,
                identity.subject,
                identity.client_id,
                owner_id,
                client_id
            ],
        )?;
        tx.commit()?;
        Ok(())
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
        self.active_caller(
            "SELECT c.id, c.owner_id, c.name FROM clients c
             JOIN stdio_credentials s ON s.client_id = c.id
             WHERE s.token_hash = ?1 AND c.revoked_at IS NULL",
            [hash],
        )
    }

    /// Look up the active client bound to a verified OAuth identity.
    pub fn authenticate_oauth(&self, identity: &OAuthIdentity) -> Result<Option<Caller>> {
        self.active_caller(
            "SELECT c.id, c.owner_id, c.name FROM clients c
             JOIN oauth_bindings b ON b.client_id = c.id AND b.owner_id = c.owner_id
             WHERE b.issuer = ?1 AND b.subject = ?2 AND b.oauth_client_id = ?3
               AND c.revoked_at IS NULL",
            params![identity.issuer, identity.subject, identity.client_id],
        )
    }

    fn active_caller(&self, sql: &str, params: impl rusqlite::Params) -> Result<Option<Caller>> {
        let found: Option<(i64, i64, String)> = self
            .conn
            .query_row(sql, params, |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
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

    /// Append a memory for the caller's owner and audit it, in one transaction. Returns None,
    /// saving nothing, if the owner already has `visible_limit` profile-visible memories.
    pub fn create_memory(
        &mut self,
        caller: &Caller,
        content: &str,
        profile_visible: bool,
        visible_limit: Option<i64>,
    ) -> Result<Option<i64>> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if let (true, Some(limit)) = (profile_visible, visible_limit) {
            let visible: i64 = tx.query_row(
                "SELECT COUNT(*) FROM memories
                 WHERE owner_id = ?1 AND profile_visible = 1 AND deleted_at IS NULL",
                [caller.owner_id],
                |r| r.get(0),
            )?;
            if visible >= limit {
                return Ok(None);
            }
        }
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
        Ok(Some(id))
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

fn insert_client(tx: &Connection, owner_id: i64, name: &str, actions: &[String]) -> Result<i64> {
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
        "INSERT INTO clients (owner_id, name, created_at) VALUES (?1, ?2, ?3)",
        params![owner_id, name, now()],
    )?;
    let client_id = tx.last_insert_rowid();
    for a in actions {
        tx.execute(
            "INSERT OR IGNORE INTO grants (client_id, action) VALUES (?1, ?2)",
            params![client_id, a],
        )?;
    }
    Ok(client_id)
}

/// Who a verified access token speaks for: a user at an issuer, through one OAuth client.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct OAuthIdentity {
    pub issuer: String,
    pub subject: String,
    pub client_id: String,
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

    /// A database as M2a left it, with two owners, a revoked client and a hidden memory.
    fn m2a_database(dir: &Path) {
        fsguard::ensure_private_dir(dir).unwrap();
        fsguard::create_private_file_if_missing(&dir.join(DB_FILE)).unwrap();
        let conn = Connection::open(dir.join(DB_FILE)).unwrap();
        conn.pragma_update(None, "journal_mode", "WAL").unwrap();
        conn.execute_batch(MIGRATIONS[0]).unwrap();
        let hash = |b: &str| token_hash(&format!("{TOKEN_PREFIX}{}", b.repeat(32))).unwrap();
        conn.execute_batch(
            "INSERT INTO owners VALUES (1, 'default', 1), (2, 'other', 1);
             PRAGMA user_version = 1;",
        )
        .unwrap();
        for (id, owner, name, h, revoked) in [
            (1, 1, "claude", hash("aa"), None),
            (2, 1, "old", hash("bb"), Some(5)),
            (3, 2, "claude", hash("cc"), None),
        ] {
            conn.execute(
                "INSERT INTO clients VALUES (?1, ?2, ?3, ?4, 1, ?5)",
                params![id, owner, name, h, revoked],
            )
            .unwrap();
        }
        conn.execute_batch(
            "INSERT INTO grants VALUES (1, 'read'), (1, 'create'), (2, 'read'), (3, 'read');
             INSERT INTO memories VALUES
                (1, 1, 'one', 2, 1, 1, 1, 1, NULL),
                (1, 2, 'hidden', 1, 1, 1, 1, 0, NULL),
                (2, 1, 'theirs', 3, 1, 1, 1, 1, NULL);
             INSERT INTO audit_log VALUES (1, 1, 'create_memory', 1, 1, 'ok', 1);",
        )
        .unwrap();
    }

    fn check_upgraded(store: &mut Store) {
        assert_eq!(store.schema_version().unwrap(), 2);
        let sign_in = |s: &Store, b: &str| {
            s.authenticate(&format!("{TOKEN_PREFIX}{}", b.repeat(32)))
                .unwrap()
        };
        let a = sign_in(store, "aa").unwrap();
        assert_eq!((a.owner_id, a.client_id), (1, 1));
        assert!(a.can("read") && a.can("create"));
        assert!(sign_in(store, "bb").is_none(), "revoked stays revoked");
        let c = sign_in(store, "cc").unwrap();
        assert_eq!((c.owner_id, c.client_id, c.can("create")), (2, 3, false));
        let profile = store.profile(1).unwrap();
        assert_eq!(profile.len(), 1);
        assert_eq!((profile[0].id, profile[0].author.as_str()), (1, "old"));
        let count = |t: &str| -> i64 {
            store
                .conn
                .query_row(&format!("SELECT COUNT(*) FROM {t}"), [], |r| r.get(0))
                .unwrap()
        };
        assert_eq!((count("memories"), count("audit_log")), (3, 1));
        let check: String = store
            .conn
            .pragma_query_value(None, "integrity_check", |r| r.get(0))
            .unwrap();
        assert_eq!(check, "ok");
        // Foreign keys are on again and still point at the rebuilt table.
        assert!(
            store
                .conn
                .execute("INSERT INTO grants VALUES (99, 'read')", [])
                .is_err()
        );
    }

    #[test]
    fn an_m2a_database_upgrades_with_a_backup() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("data");
        m2a_database(&dir);
        check_upgraded(&mut Store::open(&dir).unwrap());
        check_upgraded(&mut Store::open(&dir).unwrap());
        let backups: Vec<PathBuf> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|x| x == "bak"))
            .collect();
        assert_eq!(backups.len(), 1, "only the upgrade makes a backup");
        fsguard::verify_private_file_if_present(&backups[0]).unwrap();
        let old = Connection::open(&backups[0]).unwrap();
        let (version, hashes): (i64, i64) = old
            .query_row(
                "SELECT (SELECT user_version FROM pragma_user_version), COUNT(token_hash) FROM clients",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!((version, hashes), (1, 3));
    }

    #[test]
    fn processes_can_upgrade_at_the_same_time() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("data");
        m2a_database(&dir);
        std::thread::scope(|s| {
            for _ in 0..4 {
                s.spawn(|| check_upgraded(&mut Store::open(&dir).unwrap()));
            }
        });
    }

    #[test]
    fn an_oauth_subject_belongs_to_one_owner() {
        let tmp = tempfile::tempdir().unwrap();
        let mut store = Store::init(&tmp.path().join("data")).unwrap();
        let (a, _) = store.ensure_owner("a").unwrap();
        let (b, _) = store.ensure_owner("b").unwrap();
        store.bind_identity(a, "iss", "sub").unwrap();
        assert!(store.bind_identity(b, "iss", "sub").is_err());
        let id = OAuthIdentity {
            issuer: "iss".into(),
            subject: "sub".into(),
            client_id: "app".into(),
        };
        let read = ["read".to_owned()];
        assert!(store.add_oauth_client(b, "app", &read, &id).is_err());
        store.add_oauth_client(a, "app", &read, &id).unwrap();
        assert_eq!(store.authenticate_oauth(&id).unwrap().unwrap().owner_id, a);
        assert!(store.revoke_client(a, "app").unwrap());
        assert!(store.authenticate_oauth(&id).unwrap().is_none());
    }
}
