//! Harn's own activity store: a small local SQLite index that adapters fill
//! with normalized session calls, and that the board and usage views read
//! instead of scanning a harness's database on every request.
//!
//! The harness remains the source of truth. Everything stored here is
//! already redacted by the adapter.

use harnesser_core::{Error, Result};
use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const SCHEMA_VERSION: i64 = 2;
pub const DAY: u64 = 86_400;

const SCHEMA: &str = "
CREATE TABLE harnesses (
    name TEXT PRIMARY KEY,
    cursor INTEGER NOT NULL DEFAULT 0,
    tags_hash INTEGER NOT NULL DEFAULT 0,
    sessions_hash INTEGER NOT NULL DEFAULT 0,
    last_reconcile_at INTEGER NOT NULL DEFAULT 0,
    last_synced_at INTEGER NOT NULL DEFAULT 0,
    last_error TEXT
);
CREATE TABLE sessions (
    harness TEXT NOT NULL,
    session_id TEXT NOT NULL,
    title TEXT NOT NULL DEFAULT '',
    parent_id TEXT,
    PRIMARY KEY (harness, session_id)
);
CREATE INDEX sessions_parent ON sessions(harness, parent_id);
CREATE TABLE calls (
    harness TEXT NOT NULL,
    source_rowid INTEGER NOT NULL,
    sub_index INTEGER NOT NULL,
    session_id TEXT NOT NULL,
    at INTEGER NOT NULL,
    kind TEXT NOT NULL,
    name TEXT NOT NULL,
    tool TEXT,
    skill_id TEXT,
    agent_id TEXT,
    status TEXT NOT NULL,
    duration_ms INTEGER,
    input TEXT NOT NULL,
    owner TEXT,
    hidden INTEGER NOT NULL DEFAULT 0,
    error TEXT NOT NULL DEFAULT '',
    PRIMARY KEY (harness, source_rowid, sub_index)
);
CREATE INDEX calls_owner_at ON calls(owner, at);
CREATE INDEX calls_harness_at ON calls(harness, at);
CREATE INDEX calls_session ON calls(harness, session_id);
CREATE INDEX calls_running ON calls(harness, owner, at)
    WHERE status = 'running' AND tool IS NOT NULL;
PRAGMA user_version = 2;
";

fn db(context: &str, err: rusqlite::Error) -> Error {
    Error::InvalidInput(format!("activity store: {context}: {err}"))
}

fn path_err(context: &str, err: std::io::Error) -> Error {
    Error::io(context, err)
}

fn to_i64(value: u64) -> i64 {
    value.min(i64::MAX as u64) as i64
}

fn to_u64(value: i64) -> u64 {
    value.max(0) as u64
}

#[cfg(unix)]
fn secure_mode(path: &Path, mode: u32) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    if path.exists() {
        fs::set_permissions(path, fs::Permissions::from_mode(mode))
            .map_err(|err| path_err("set activity store permissions", err))?;
    }
    Ok(())
}

#[cfg(not(unix))]
fn secure_mode(_path: &Path, _mode: u32) -> Result<()> {
    Ok(())
}

/// The name that calls from this harness's boxes are kept under. Everything
/// that counts or lists a harness's calls includes them.
pub fn boxes(harness: &str) -> String {
    format!("{harness}:boxes")
}

/// The store file for a harn state directory.
pub fn path(state_dir: &Path) -> PathBuf {
    state_dir.join("activity").join("store.db")
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HarnessState {
    pub cursor: i64,
    pub tags_hash: u64,
    pub sessions_hash: u64,
    pub last_reconcile_at: u64,
    pub last_synced_at: u64,
    pub last_error: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SessionRow {
    pub session_id: String,
    pub title: String,
    pub parent_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CallRow {
    pub source_rowid: i64,
    pub sub_index: i64,
    pub session_id: String,
    pub at: u64,
    pub kind: String,
    pub name: String,
    pub tool: Option<String>,
    pub skill_id: Option<String>,
    pub agent_id: Option<String>,
    pub status: String,
    pub duration_ms: Option<u64>,
    pub input: String,
    pub owner: Option<String>,
    pub hidden: bool,
    pub error: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OwnerRow {
    pub source_rowid: i64,
    pub sub_index: i64,
    pub session_id: String,
    pub at: u64,
    pub owner: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OwnerChange {
    pub source_rowid: i64,
    pub sub_index: i64,
    pub owner: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Count {
    pub calls: u64,
    pub failed: u64,
    pub sessions: u64,
    pub last: u64,
    pub days: Vec<u32>,
    pub typical_ms: u64,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Usage {
    pub days: u64,
    pub calls: u64,
    pub sessions: u64,
    pub tools: BTreeMap<String, Count>,
    pub code_mode: BTreeMap<String, Count>,
    pub skills: BTreeMap<String, Count>,
    pub agents: BTreeMap<String, Count>,
}

#[derive(Clone, Copy, Debug)]
pub enum Scope<'a> {
    Owner(&'a str),
    NoOwner,
    All,
}

#[derive(Clone, Debug, Serialize)]
pub struct ActivityCall {
    pub at: u64,
    pub kind: String,
    pub name: String,
    pub status: String,
    pub ms: Option<u64>,
    pub session: String,
    pub input: String,
    pub error: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShellCall {
    pub at: u64,
    pub session_id: String,
    pub status: String,
    pub ms: Option<u64>,
    pub input: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct LiveCall {
    pub at: u64,
    pub session_id: String,
    pub session: String,
    pub parent_session: Option<String>,
    pub name: String,
    pub input: String,
}

pub struct Store {
    conn: Connection,
}

impl Store {
    /// Open the store, creating a private (`0600`) file and its schema.
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir).map_err(|err| path_err("create activity store folder", err))?;
            secure_mode(dir, 0o700)?;
        }
        if !path.exists() {
            let mut options = fs::OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            match options.open(path) {
                Ok(_) => {}
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(err) => return Err(path_err("create activity store", err)),
            }
        }
        secure_mode(path, 0o600)?;
        let conn = Connection::open(path).map_err(|err| db("open", err))?;
        let store = Self::prepare(conn)?;
        if let Some(name) = path.file_name().and_then(|name| name.to_str()) {
            for suffix in ["-wal", "-shm"] {
                let side = path.with_file_name(format!("{name}{suffix}"));
                secure_mode(&side, 0o600)?;
            }
        }
        Ok(store)
    }

    #[cfg(test)]
    fn in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory().map_err(|err| db("open memory", err))?;
        Self::prepare(conn)
    }

    fn prepare(conn: Connection) -> Result<Self> {
        conn.busy_timeout(Duration::from_secs(5))
            .map_err(|err| db("set busy timeout", err))?;
        let _: String = conn
            .query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0))
            .map_err(|err| db("set journal mode", err))?;
        conn.pragma_update(None, "synchronous", "NORMAL")
            .map_err(|err| db("set synchronous", err))?;
        conn.pragma_update(None, "foreign_keys", "ON")
            .map_err(|err| db("enable foreign keys", err))?;
        conn.execute_batch("PRAGMA auto_vacuum = INCREMENTAL;")
            .map_err(|err| db("set auto vacuum", err))?;
        let version: i64 = conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .map_err(|err| db("read schema version", err))?;
        if version == 0 {
            conn.execute_batch("BEGIN IMMEDIATE")
                .map_err(|err| db("begin schema init", err))?;
            let version: i64 = conn
                .query_row("PRAGMA user_version", [], |row| row.get(0))
                .map_err(|err| db("re-read schema version", err))?;
            if version == 0 {
                if let Err(err) = conn.execute_batch(SCHEMA) {
                    let _ = conn.execute_batch("ROLLBACK");
                    return Err(db("create schema", err));
                }
            }
            let version: i64 = conn
                .query_row("PRAGMA user_version", [], |row| row.get(0))
                .map_err(|err| db("check schema version", err))?;
            if version != SCHEMA_VERSION {
                let _ = conn.execute_batch("ROLLBACK");
                return Err(Error::InvalidInput(format!(
                    "activity store schema version {version} is not supported ({SCHEMA_VERSION})"
                )));
            }
            conn.execute_batch("COMMIT")
                .map_err(|err| db("commit schema init", err))?;
        } else if version == 1 {
            conn.execute_batch("BEGIN IMMEDIATE")
                .map_err(|err| db("begin schema migration", err))?;
            let migration = conn.execute_batch(
                "ALTER TABLE calls ADD COLUMN error TEXT NOT NULL DEFAULT '';
                 DELETE FROM calls;
                 DELETE FROM sessions;
                 DELETE FROM harnesses;
                 PRAGMA user_version = 2;",
            );
            if let Err(err) = migration {
                let _ = conn.execute_batch("ROLLBACK");
                return Err(db("migrate schema", err));
            }
            conn.execute_batch("COMMIT")
                .map_err(|err| db("commit schema migration", err))?;
        } else if version != SCHEMA_VERSION {
            return Err(Error::InvalidInput(format!(
                "activity store schema version {version} is newer than this harn supports ({SCHEMA_VERSION})"
            )));
        }
        Ok(Self { conn })
    }

    pub fn state(&self, harness: &str) -> Result<HarnessState> {
        let found = self
            .conn
            .query_row(
                "SELECT cursor, tags_hash, sessions_hash, last_reconcile_at, last_synced_at, last_error FROM harnesses WHERE name = ?1",
                [harness],
                |row| {
                    Ok(HarnessState {
                        cursor: row.get(0)?,
                        tags_hash: row.get::<_, i64>(1)? as u64,
                        sessions_hash: row.get::<_, i64>(2)? as u64,
                        last_reconcile_at: to_u64(row.get::<_, i64>(3)?),
                        last_synced_at: to_u64(row.get::<_, i64>(4)?),
                        last_error: row.get(5)?,
                    })
                },
            )
            .optional()
            .map_err(|err| db("read harness state", err))?;
        Ok(found.unwrap_or_default())
    }

    pub fn record_error(&mut self, harness: &str, message: &str, now: u64) -> Result<()> {
        self.conn
            .execute(
                "INSERT INTO harnesses(name, last_synced_at, last_error) VALUES (?1, ?2, ?3)
                 ON CONFLICT(name) DO UPDATE SET last_synced_at = excluded.last_synced_at,
                    last_error = excluded.last_error",
                params![harness, to_i64(now), message],
            )
            .map_err(|err| db("record harness error", err))?;
        Ok(())
    }

    pub fn reset_harness(&mut self, harness: &str) -> Result<()> {
        let tx = self.conn.transaction().map_err(|err| db("begin", err))?;
        tx.execute("DELETE FROM calls WHERE harness = ?1", [harness])
            .map_err(|err| db("reset calls", err))?;
        tx.execute("DELETE FROM sessions WHERE harness = ?1", [harness])
            .map_err(|err| db("reset sessions", err))?;
        tx.execute(
            "INSERT INTO harnesses(name) VALUES (?1)
             ON CONFLICT(name) DO UPDATE SET cursor = 0, tags_hash = 0, sessions_hash = 0,
                last_reconcile_at = 0, last_error = NULL",
            [harness],
        )
        .map_err(|err| db("reset harness", err))?;
        tx.commit().map_err(|err| db("commit reset", err))
    }

    pub fn set_last_reconcile(&mut self, harness: &str, now: u64) -> Result<()> {
        self.conn
            .execute(
                "INSERT INTO harnesses(name, last_reconcile_at) VALUES (?1, ?2)
                 ON CONFLICT(name) DO UPDATE SET last_reconcile_at = excluded.last_reconcile_at",
                params![harness, to_i64(now)],
            )
            .map_err(|err| db("update reconcile time", err))?;
        Ok(())
    }

    pub fn replace_sessions(&mut self, harness: &str, sessions: &[SessionRow]) -> Result<()> {
        let tx = self.conn.transaction().map_err(|err| db("begin", err))?;
        tx.execute("DELETE FROM sessions WHERE harness = ?1", [harness])
            .map_err(|err| db("clear sessions", err))?;
        {
            let mut insert = tx
                .prepare_cached(
                    "INSERT INTO sessions(harness, session_id, title, parent_id)
                     VALUES (?1, ?2, ?3, ?4)",
                )
                .map_err(|err| db("prepare session insert", err))?;
            for session in sessions {
                insert
                    .execute(params![
                        harness,
                        session.session_id,
                        session.title,
                        session.parent_id
                    ])
                    .map_err(|err| db("insert session", err))?;
            }
        }
        tx.commit().map_err(|err| db("commit sessions", err))
    }

    /// Drop session rows that are not referenced by cached calls or their
    /// parent chain.
    pub fn prune_sessions(&mut self, harness: &str) -> Result<usize> {
        self.conn
            .execute(
                "DELETE FROM sessions
                 WHERE harness = ?1 AND session_id NOT IN (
                    WITH RECURSIVE keep(id) AS (
                        SELECT session_id FROM calls WHERE harness = ?1
                        UNION
                        SELECT s.parent_id FROM sessions s JOIN keep ON s.session_id = keep.id
                        WHERE s.harness = ?1 AND s.parent_id IS NOT NULL
                    )
                    SELECT id FROM keep
                 )",
                [harness],
            )
            .map_err(|err| db("prune sessions", err))
    }

    pub fn cached_source_rowids(&self, harness: &str) -> Result<Vec<i64>> {
        let mut query = self
            .conn
            .prepare("SELECT DISTINCT source_rowid FROM calls WHERE harness = ?1")
            .map_err(|err| db("prepare cached rows", err))?;
        let rows = query
            .query_map([harness], |row| row.get(0))
            .map_err(|err| db("read cached rows", err))?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(|err| db("read cached rows", err))
    }

    pub fn delete_source_rows(&mut self, harness: &str, rowids: &[i64]) -> Result<usize> {
        if rowids.is_empty() {
            return Ok(0);
        }
        let tx = self.conn.transaction().map_err(|err| db("begin", err))?;
        let mut removed = 0;
        {
            let mut delete = tx
                .prepare_cached("DELETE FROM calls WHERE harness = ?1 AND source_rowid = ?2")
                .map_err(|err| db("prepare row delete", err))?;
            for rowid in rowids {
                removed += delete
                    .execute(params![harness, rowid])
                    .map_err(|err| db("delete source row", err))?;
            }
        }
        tx.commit().map_err(|err| db("commit row deletes", err))?;
        Ok(removed)
    }

    pub fn set_sessions_hash(&mut self, harness: &str, hash: u64) -> Result<()> {
        self.conn
            .execute(
                "INSERT INTO harnesses(name, sessions_hash) VALUES (?1, ?2)
                 ON CONFLICT(name) DO UPDATE SET sessions_hash = excluded.sessions_hash",
                params![harness, hash as i64],
            )
            .map_err(|err| db("update sessions hash", err))?;
        Ok(())
    }

    pub fn upsert_sessions(&mut self, harness: &str, sessions: &[SessionRow]) -> Result<()> {
        if sessions.is_empty() {
            return Ok(());
        }
        let tx = self.conn.transaction().map_err(|err| db("begin", err))?;
        {
            let mut query = tx
                .prepare_cached(
                    "INSERT INTO sessions(harness, session_id, title, parent_id)
                     VALUES (?1, ?2, ?3, ?4)
                     ON CONFLICT(harness, session_id) DO UPDATE SET
                        title = excluded.title, parent_id = excluded.parent_id",
                )
                .map_err(|err| db("prepare session upsert", err))?;
            for session in sessions {
                query
                    .execute(params![
                        harness,
                        session.session_id,
                        session.title,
                        session.parent_id
                    ])
                    .map_err(|err| db("upsert session", err))?;
            }
        }
        tx.commit().map_err(|err| db("commit sessions", err))
    }

    /// Replace all cached calls belonging to the given source rows and, when
    /// given, advance the harness cursor.
    pub fn replace_calls(
        &mut self,
        harness: &str,
        rows: &[CallRow],
        cursor: Option<i64>,
        now: u64,
    ) -> Result<()> {
        let tx = self.conn.transaction().map_err(|err| db("begin", err))?;
        {
            let mut deleted = HashSet::new();
            let mut delete = tx
                .prepare_cached("DELETE FROM calls WHERE harness = ?1 AND source_rowid = ?2")
                .map_err(|err| db("prepare call delete", err))?;
            let mut insert = tx
                .prepare_cached(
                    "INSERT INTO calls(harness, source_rowid, sub_index, session_id, at, kind,
                        name, tool, skill_id, agent_id, status, duration_ms, input, owner, hidden, error)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
                )
                .map_err(|err| db("prepare call insert", err))?;
            for row in rows {
                if deleted.insert(row.source_rowid) {
                    delete
                        .execute(params![harness, row.source_rowid])
                        .map_err(|err| db("delete old call", err))?;
                }
                insert
                    .execute(params![
                        harness,
                        row.source_rowid,
                        row.sub_index,
                        row.session_id,
                        to_i64(row.at),
                        row.kind,
                        row.name,
                        row.tool,
                        row.skill_id,
                        row.agent_id,
                        row.status,
                        row.duration_ms.map(to_i64),
                        row.input,
                        row.owner,
                        i64::from(row.hidden),
                        row.error,
                    ])
                    .map_err(|err| db("insert call", err))?;
            }
            tx.execute(
                "INSERT INTO harnesses(name, cursor, last_synced_at, last_error)
                 VALUES (?1, COALESCE(?2, 0), ?3, NULL)
                 ON CONFLICT(name) DO UPDATE SET
                    cursor = COALESCE(?2, harnesses.cursor),
                    last_synced_at = excluded.last_synced_at,
                    last_error = NULL",
                params![harness, cursor, to_i64(now)],
            )
            .map_err(|err| db("update cursor", err))?;
        }
        tx.commit().map_err(|err| db("commit calls", err))
    }

    pub fn call_owners(&self, harness: &str) -> Result<Vec<OwnerRow>> {
        let mut query = self
            .conn
            .prepare(
                "SELECT source_rowid, sub_index, session_id, at, owner
                 FROM calls WHERE harness = ?1 ORDER BY at, source_rowid, sub_index",
            )
            .map_err(|err| db("prepare owner scan", err))?;
        let rows = query
            .query_map([harness], |row| {
                Ok(OwnerRow {
                    source_rowid: row.get(0)?,
                    sub_index: row.get(1)?,
                    session_id: row.get(2)?,
                    at: to_u64(row.get(3)?),
                    owner: row.get(4)?,
                })
            })
            .map_err(|err| db("read owners", err))?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(|err| db("read owners", err))
    }

    pub fn update_owners(
        &mut self,
        harness: &str,
        changes: &[OwnerChange],
        tags_hash: u64,
    ) -> Result<()> {
        let tx = self.conn.transaction().map_err(|err| db("begin", err))?;
        {
            let mut update = tx
                .prepare_cached(
                    "UPDATE calls SET owner = ?1
                     WHERE harness = ?2 AND source_rowid = ?3 AND sub_index = ?4",
                )
                .map_err(|err| db("prepare owner update", err))?;
            for change in changes {
                update
                    .execute(params![
                        change.owner,
                        harness,
                        change.source_rowid,
                        change.sub_index
                    ])
                    .map_err(|err| db("update owner", err))?;
            }
            tx.execute(
                "INSERT INTO harnesses(name, tags_hash) VALUES (?1, ?2)
                 ON CONFLICT(name) DO UPDATE SET tags_hash = excluded.tags_hash",
                params![harness, tags_hash as i64],
            )
            .map_err(|err| db("update tags hash", err))?;
        }
        tx.commit().map_err(|err| db("commit owners", err))
    }

    /// Source row ids that currently have a running call (raw or Code Mode)
    /// and so may change on the next sync.
    pub fn running_rows(&self, harness: &str) -> Result<Vec<i64>> {
        let mut query = self
            .conn
            .prepare(
                "SELECT DISTINCT source_rowid FROM calls
                 WHERE harness = ?1 AND status = 'running'",
            )
            .map_err(|err| db("prepare running rows", err))?;
        let rows = query
            .query_map([harness], |row| row.get(0))
            .map_err(|err| db("read running rows", err))?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(|err| db("read running rows", err))
    }

    pub fn session_ids(&self, harness: &str) -> Result<Vec<String>> {
        let mut query = self
            .conn
            .prepare("SELECT session_id FROM sessions WHERE harness = ?1 ORDER BY session_id")
            .map_err(|err| db("prepare sessions", err))?;
        let rows = query
            .query_map([harness], |row| row.get(0))
            .map_err(|err| db("read sessions", err))?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(|err| db("read sessions", err))
    }

    pub fn parent_map(&self, harness: &str) -> Result<HashMap<String, String>> {
        let mut query = self
            .conn
            .prepare("SELECT session_id, parent_id FROM sessions WHERE harness IN (?1, ?1 || ':boxes') AND parent_id IS NOT NULL")
            .map_err(|err| db("prepare parents", err))?;
        let rows = query
            .query_map([harness], |row| Ok((row.get(0)?, row.get(1)?)))
            .map_err(|err| db("read parents", err))?;
        rows.collect::<std::result::Result<HashMap<_, _>, _>>()
            .map_err(|err| db("read parents", err))
    }

    pub fn oldest_at(&self, harness: &str) -> Result<Option<u64>> {
        let found: Option<i64> = self
            .conn
            .query_row(
                "SELECT min(at) FROM calls WHERE harness IN (?1, ?1 || ':boxes')",
                [harness],
                |row| row.get(0),
            )
            .map_err(|err| db("read oldest call", err))?;
        Ok(found.map(to_u64))
    }

    pub fn prune_before(&mut self, harness: &str, cutoff: u64) -> Result<usize> {
        let removed = self
            .conn
            .execute(
                "DELETE FROM calls WHERE harness = ?1 AND at < ?2",
                params![harness, to_i64(cutoff)],
            )
            .map_err(|err| db("prune calls", err))?;
        if removed > 0 {
            self.conn
                .execute_batch("PRAGMA incremental_vacuum;")
                .map_err(|err| db("vacuum pruned calls", err))?;
        }
        Ok(removed)
    }

    /// Counts for one owner scope inside `[from, from + days * DAY]`, with
    /// per-day buckets oldest first.
    pub fn usage_scope(
        &self,
        harness: &str,
        scope: Scope<'_>,
        from: u64,
        days: u64,
        now: u64,
    ) -> Result<Usage> {
        let days = days.clamp(1, 3_650);
        let mut values = vec![rusqlite::types::Value::Text(harness.to_string())];
        let filter = match scope {
            Scope::Owner(owner) => {
                values.push(rusqlite::types::Value::Text(owner.to_string()));
                values.push(rusqlite::types::Value::Integer(to_i64(from)));
                values.push(rusqlite::types::Value::Integer(to_i64(now)));
                "owner = ?2 AND at >= ?3 AND at <= ?4"
            }
            Scope::NoOwner => {
                values.push(rusqlite::types::Value::Integer(to_i64(from)));
                values.push(rusqlite::types::Value::Integer(to_i64(now)));
                "owner IS NULL AND at >= ?2 AND at <= ?3"
            }
            Scope::All => {
                values.push(rusqlite::types::Value::Integer(to_i64(from)));
                values.push(rusqlite::types::Value::Integer(to_i64(now)));
                "at >= ?2 AND at <= ?3"
            }
        };
        let sql = format!(
            "SELECT at, session_id, kind, name, tool, skill_id, agent_id, status, duration_ms
             FROM calls WHERE harness IN (?1, ?1 || ':boxes') AND {filter}"
        );
        let mut query = self
            .conn
            .prepare(&sql)
            .map_err(|err| db("prepare usage", err))?;
        let mut rows = query
            .query(rusqlite::params_from_iter(values))
            .map_err(|err| db("read usage", err))?;
        let mut acc = Acc::default();
        while let Some(row) = rows.next().map_err(|err| db("read usage row", err))? {
            let at = to_u64(row.get(0).map_err(|err| db("usage at", err))?);
            let session: String = row.get(1).map_err(|err| db("usage session", err))?;
            let kind: String = row.get(2).map_err(|err| db("usage kind", err))?;
            let name: String = row.get(3).map_err(|err| db("usage name", err))?;
            let tool: Option<String> = row.get(4).map_err(|err| db("usage tool", err))?;
            let skill: Option<String> = row.get(5).map_err(|err| db("usage skill", err))?;
            let agent: Option<String> = row.get(6).map_err(|err| db("usage agent", err))?;
            let status: String = row.get(7).map_err(|err| db("usage status", err))?;
            let duration: Option<i64> = row.get(8).map_err(|err| db("usage duration", err))?;
            let failed = status == "error";
            let duration = duration.map(to_u64);
            acc.raw += u64::from(tool.is_some());
            if tool.is_some() {
                acc.sessions.insert(session.clone());
            }
            if let Some(tool) = tool {
                acc.tool(tool)
                    .add(at, &session, failed, duration, from, days);
            }
            match kind.as_str() {
                "code" => acc
                    .code_mode
                    .entry(name)
                    .or_default()
                    .add(at, &session, failed, None, from, days),
                "skill" => {
                    if let Some(id) = skill {
                        acc.skills
                            .entry(id)
                            .or_default()
                            .add(at, &session, failed, duration, from, days);
                    }
                }
                "subagent" => {
                    if let Some(id) = agent {
                        acc.agents
                            .entry(id)
                            .or_default()
                            .add(at, &session, failed, duration, from, days);
                    }
                }
                _ => {}
            }
        }
        Ok(acc.finish(days))
    }

    /// Counts for one profile.
    pub fn usage(
        &self,
        harness: &str,
        owner: &str,
        from: u64,
        days: u64,
        now: u64,
    ) -> Result<Usage> {
        self.usage_scope(harness, Scope::Owner(owner), from, days, now)
    }

    /// Latest calls for one owner scope, newest first.
    pub fn latest_calls_scope(
        &self,
        harness: &str,
        scope: Scope<'_>,
        since: u64,
        limit: usize,
    ) -> Result<Vec<ActivityCall>> {
        let limit = limit.clamp(1, 200) as i64;
        let mut values = vec![rusqlite::types::Value::Text(harness.to_string())];
        let filter = match scope {
            Scope::Owner(owner) => {
                values.push(rusqlite::types::Value::Text(owner.to_string()));
                values.push(rusqlite::types::Value::Integer(to_i64(since)));
                values.push(rusqlite::types::Value::Integer(limit));
                "c.owner = ?2 AND c.at >= ?3 AND c.hidden = 0"
            }
            Scope::NoOwner => {
                values.push(rusqlite::types::Value::Integer(to_i64(since)));
                values.push(rusqlite::types::Value::Integer(limit));
                "c.owner IS NULL AND c.at >= ?2 AND c.hidden = 0"
            }
            Scope::All => {
                values.push(rusqlite::types::Value::Integer(to_i64(since)));
                values.push(rusqlite::types::Value::Integer(limit));
                "c.at >= ?2 AND c.hidden = 0"
            }
        };
        let last = values.len();
        let sql = format!(
            "SELECT c.at, c.kind, c.name, c.status, c.duration_ms, COALESCE(s.title, ''), c.input, c.error
             FROM calls c
             LEFT JOIN sessions s ON s.harness = c.harness AND s.session_id = c.session_id
             WHERE c.harness IN (?1, ?1 || ':boxes') AND {filter}
             ORDER BY c.at DESC, c.source_rowid DESC, c.sub_index ASC
             LIMIT ?{last}"
        );
        let mut query = self
            .conn
            .prepare(&sql)
            .map_err(|err| db("prepare activity", err))?;
        let rows = query
            .query_map(rusqlite::params_from_iter(values), |row| {
                Ok(ActivityCall {
                    at: to_u64(row.get::<_, i64>(0)?),
                    kind: row.get(1)?,
                    name: row.get(2)?,
                    status: row.get(3)?,
                    ms: row.get::<_, Option<i64>>(4)?.map(to_u64),
                    session: row.get(5)?,
                    input: row.get(6)?,
                    error: row.get(7)?,
                })
            })
            .map_err(|err| db("read activity", err))?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(|err| db("read activity", err))
    }

    /// Shell tool calls for one owner scope inside a time window, newest
    /// first. Used by the board to cluster repeated commands.
    pub fn shell_calls_scope(
        &self,
        harness: &str,
        scope: Scope<'_>,
        from: u64,
        to: u64,
        limit: usize,
    ) -> Result<Vec<ShellCall>> {
        let limit = limit.clamp(1, 5_000) as i64;
        let mut values = vec![rusqlite::types::Value::Text(harness.to_string())];
        let filter = match scope {
            Scope::Owner(owner) => {
                values.push(rusqlite::types::Value::Text(owner.to_string()));
                values.push(rusqlite::types::Value::Integer(to_i64(from)));
                values.push(rusqlite::types::Value::Integer(to_i64(to)));
                "c.owner = ?2 AND c.at >= ?3 AND c.at <= ?4"
            }
            Scope::NoOwner => {
                values.push(rusqlite::types::Value::Integer(to_i64(from)));
                values.push(rusqlite::types::Value::Integer(to_i64(to)));
                "c.owner IS NULL AND c.at >= ?2 AND c.at <= ?3"
            }
            Scope::All => {
                values.push(rusqlite::types::Value::Integer(to_i64(from)));
                values.push(rusqlite::types::Value::Integer(to_i64(to)));
                "c.at >= ?2 AND c.at <= ?3"
            }
        };
        values.push(rusqlite::types::Value::Integer(limit));
        let last = values.len();
        let sql = format!(
            "SELECT c.at, c.session_id, c.status, c.duration_ms, c.input
             FROM calls c
             WHERE c.harness IN (?1, ?1 || ':boxes') AND {filter}
               AND c.hidden = 0 AND c.kind = 'tool'
               AND COALESCE(c.tool, c.name) IN ('shell', 'bash')
               AND c.input <> ''
             ORDER BY c.at DESC, c.source_rowid DESC, c.sub_index ASC
             LIMIT ?{last}"
        );
        let mut query = self
            .conn
            .prepare(&sql)
            .map_err(|err| db("prepare shell calls", err))?;
        let rows = query
            .query_map(rusqlite::params_from_iter(values), |row| {
                Ok(ShellCall {
                    at: to_u64(row.get::<_, i64>(0)?),
                    session_id: row.get(1)?,
                    status: row.get(2)?,
                    ms: row.get::<_, Option<i64>>(3)?.map(to_u64),
                    input: row.get(4)?,
                })
            })
            .map_err(|err| db("read shell calls", err))?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(|err| db("read shell calls", err))
    }

    /// Latest calls for one profile, newest first.
    pub fn latest_calls(
        &self,
        harness: &str,
        owner: &str,
        since: u64,
        limit: usize,
    ) -> Result<Vec<ActivityCall>> {
        self.latest_calls_scope(harness, Scope::Owner(owner), since, limit)
    }

    /// Calls explicitly recorded as running, newest first.
    pub fn live_calls(&self, harness: &str, owner: &str, limit: usize) -> Result<Vec<LiveCall>> {
        let limit = limit.clamp(1, 100) as i64;
        let mut query = self
            .conn
            .prepare(
                "SELECT c.at, c.session_id, COALESCE(s.title, ''), s.parent_id,
                    COALESCE(c.tool, c.name), c.input
                 FROM calls c
                 LEFT JOIN sessions s ON s.harness = c.harness AND s.session_id = c.session_id
                 WHERE c.harness IN (?1, ?1 || ':boxes') AND c.owner = ?2 AND c.status = 'running' AND c.tool IS NOT NULL
                 ORDER BY c.at DESC, c.source_rowid DESC
                 LIMIT ?3",
            )
            .map_err(|err| db("prepare live", err))?;
        let rows = query
            .query_map(params![harness, owner, limit], |row| {
                Ok(LiveCall {
                    at: to_u64(row.get::<_, i64>(0)?),
                    session_id: row.get(1)?,
                    session: row.get(2)?,
                    parent_session: row.get(3)?,
                    name: row.get(4)?,
                    input: row.get(5)?,
                })
            })
            .map_err(|err| db("read live", err))?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(|err| db("read live", err))
    }
}

#[derive(Default)]
struct Tally {
    calls: u64,
    failed: u64,
    last: u64,
    days: Vec<u32>,
    sessions: HashSet<String>,
    times: Vec<u64>,
}

impl Tally {
    fn add(&mut self, at: u64, session: &str, failed: bool, ms: Option<u64>, from: u64, days: u64) {
        self.calls += 1;
        self.failed += u64::from(failed);
        self.last = self.last.max(at);
        if self.days.len() < days as usize {
            self.days.resize(days as usize, 0);
        }
        let day = (at.saturating_sub(from) / DAY) as usize;
        if let Some(slot) = self.days.get_mut(day.min(days as usize - 1)) {
            *slot += 1;
        }
        self.sessions.insert(session.to_string());
        if let Some(ms) = ms {
            self.times.push(ms);
        }
    }

    fn finish(mut self) -> Count {
        self.times.sort_unstable();
        let typical_ms = self.times.get(self.times.len() / 2).copied().unwrap_or(0);
        Count {
            calls: self.calls,
            failed: self.failed,
            sessions: self.sessions.len() as u64,
            last: self.last,
            days: self.days,
            typical_ms,
        }
    }
}

#[derive(Default)]
struct Acc {
    raw: u64,
    sessions: HashSet<String>,
    tools: BTreeMap<String, Tally>,
    code_mode: BTreeMap<String, Tally>,
    skills: BTreeMap<String, Tally>,
    agents: BTreeMap<String, Tally>,
}

impl Acc {
    fn tool(&mut self, name: String) -> &mut Tally {
        self.tools.entry(name).or_default()
    }

    fn finish(self, days: u64) -> Usage {
        fn finish_map(map: BTreeMap<String, Tally>) -> BTreeMap<String, Count> {
            map.into_iter()
                .map(|(name, tally)| (name, tally.finish()))
                .collect()
        }
        Usage {
            days,
            calls: self.raw,
            sessions: self.sessions.len() as u64,
            tools: finish_map(self.tools),
            code_mode: finish_map(self.code_mode),
            skills: finish_map(self.skills),
            agents: finish_map(self.agents),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HARNESS: &str = "opencode";

    fn call(
        rowid: i64,
        sub: i64,
        session: &str,
        at: u64,
        kind: &str,
        name: &str,
        tool: Option<&str>,
    ) -> CallRow {
        CallRow {
            source_rowid: rowid,
            sub_index: sub,
            session_id: session.into(),
            at,
            kind: kind.into(),
            name: name.into(),
            tool: tool.map(str::to_string),
            skill_id: if kind == "skill" {
                Some(name.into())
            } else {
                None
            },
            agent_id: if kind == "subagent" {
                Some(name.into())
            } else {
                None
            },
            status: "completed".into(),
            duration_ms: Some(40),
            input: "redacted input".into(),
            owner: Some("lean".into()),
            hidden: false,
            error: String::new(),
        }
    }

    #[test]
    fn schema_is_idempotent_and_newer_versions_are_refused() {
        let dir = std::env::temp_dir().join(format!("harn-store-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let file = path(&dir);
        let first = Store::open(&file).unwrap();
        assert_eq!(first.state(HARNESS).unwrap().cursor, 0);
        drop(first);
        let second = Store::open(&file).unwrap();
        assert_eq!(second.state(HARNESS).unwrap().cursor, 0);
        drop(second);
        let conn = Connection::open(&file).unwrap();
        conn.execute_batch("PRAGMA user_version = 3;").unwrap();
        drop(conn);
        let err = Store::open(&file).err().unwrap();
        assert!(matches!(err, Error::InvalidInput(_)));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn version_one_store_migrates_and_rebuilds_with_error_column() {
        let dir = std::env::temp_dir().join(format!("harn-store-migrate-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let file = path(&dir);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        let conn = Connection::open(&file).unwrap();
        conn.execute_batch(
            "CREATE TABLE harnesses (
                name TEXT PRIMARY KEY, cursor INTEGER NOT NULL DEFAULT 0,
                tags_hash INTEGER NOT NULL DEFAULT 0, sessions_hash INTEGER NOT NULL DEFAULT 0,
                last_reconcile_at INTEGER NOT NULL DEFAULT 0, last_synced_at INTEGER NOT NULL DEFAULT 0,
                last_error TEXT);
             CREATE TABLE sessions (
                harness TEXT NOT NULL, session_id TEXT NOT NULL,
                title TEXT NOT NULL DEFAULT '', parent_id TEXT,
                PRIMARY KEY (harness, session_id));
             CREATE TABLE calls (
                harness TEXT NOT NULL, source_rowid INTEGER NOT NULL, sub_index INTEGER NOT NULL,
                session_id TEXT NOT NULL, at INTEGER NOT NULL, kind TEXT NOT NULL, name TEXT NOT NULL,
                tool TEXT, skill_id TEXT, agent_id TEXT, status TEXT NOT NULL, duration_ms INTEGER,
                input TEXT NOT NULL, owner TEXT, hidden INTEGER NOT NULL DEFAULT 0,
                PRIMARY KEY (harness, source_rowid, sub_index));
             INSERT INTO calls VALUES ('opencode', 1, 0, 's1', 10, 'tool', 'shell', 'shell',
                NULL, NULL, 'completed', 5, 'echo hi', 'lean', 0);
             PRAGMA user_version = 1;",
        )
        .unwrap();
        drop(conn);
        let mut store = Store::open(&file).unwrap();
        assert_eq!(store.latest_calls(HARNESS, "lean", 0, 10).unwrap().len(), 0);
        let now = 1_800_000_000;
        let mut row = call(2, 0, "s1", now - 10, "tool", "webfetch", Some("webfetch"));
        row.status = "error".into();
        row.error = "rejected permission".into();
        store.replace_calls(HARNESS, &[row], Some(2), now).unwrap();
        let calls = store.latest_calls(HARNESS, "lean", now - DAY, 10).unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].error, "rejected permission");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn file_permissions_are_private() {
        let dir = std::env::temp_dir().join(format!("harn-store-perm-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let file = path(&dir);
        let _store = Store::open(&file).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&file).unwrap().permissions().mode() & 0o777,
                0o600
            );
            assert_eq!(
                fs::metadata(file.parent().unwrap())
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o700
            );
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn usage_aggregates_tools_code_mode_skills_agents_and_days() {
        let mut store = Store::in_memory().unwrap();
        let now = 1_800_000_000;
        let from = now - 3 * DAY;
        let mut rows = vec![
            call(1, 0, "s1", from + 10, "tool", "shell", Some("shell")),
            call(1, 1, "s1", from + 10, "code", "fetch", None),
            call(1, 2, "s1", from + 10, "code", "fetch", None),
            call(2, 0, "s1", from + DAY + 5, "tool", "shell", Some("shell")),
            call(
                3,
                0,
                "s2",
                from + 2 * DAY + 5,
                "skill",
                "docs",
                Some("skill"),
            ),
            call(
                4,
                0,
                "s2",
                from + 2 * DAY + 6,
                "subagent",
                "coder",
                Some("subagent"),
            ),
        ];
        rows[3].status = "error".into();
        rows[3].duration_ms = Some(100);
        rows[1].status = "error".into();
        store.replace_calls(HARNESS, &rows, Some(4), now).unwrap();
        let usage = store.usage(HARNESS, "lean", from, 3, now).unwrap();
        assert_eq!((usage.calls, usage.sessions, usage.days), (4, 2, 3));
        let shell = &usage.tools["shell"];
        assert_eq!((shell.calls, shell.failed, shell.sessions), (2, 1, 1));
        assert_eq!(shell.days, vec![1, 1, 0]);
        assert_eq!(shell.typical_ms, 100);
        assert_eq!(usage.tools["skill"].calls, 1);
        assert_eq!(usage.tools["subagent"].calls, 1);
        assert_eq!(usage.code_mode["fetch"].calls, 2);
        assert_eq!(usage.code_mode["fetch"].failed, 1);
        assert_eq!(usage.skills["docs"].calls, 1);
        assert_eq!(usage.agents["coder"].calls, 1);
        assert_eq!(usage.code_mode["fetch"].typical_ms, 0);
    }

    #[test]
    fn replacing_a_source_row_updates_its_calls_once() {
        let mut store = Store::in_memory().unwrap();
        let now = 1_800_000_000;
        let mut rows = vec![call(7, 0, "s1", now - 10, "tool", "shell", Some("shell"))];
        rows[0].status = "running".into();
        store.replace_calls(HARNESS, &rows, Some(7), now).unwrap();
        assert_eq!(store.running_rows(HARNESS).unwrap(), vec![7]);
        rows[0].status = "error".into();
        rows.push(call(7, 1, "s1", now - 10, "code", "fetch", None));
        store.replace_calls(HARNESS, &rows, None, now).unwrap();
        assert!(store.running_rows(HARNESS).unwrap().is_empty());
        let usage = store.usage(HARNESS, "lean", now - DAY, 1, now).unwrap();
        assert_eq!(usage.calls, 1);
        assert_eq!(usage.tools["shell"].failed, 1);
        assert_eq!(usage.code_mode["fetch"].calls, 1);
        assert_eq!(store.state(HARNESS).unwrap().cursor, 7);
    }

    #[test]
    fn activity_and_live_join_sessions_and_filter_owner() {
        let mut store = Store::in_memory().unwrap();
        let now = 1_800_000_000;
        store
            .upsert_sessions(
                HARNESS,
                &[
                    SessionRow {
                        session_id: "parent".into(),
                        title: "Parent task".into(),
                        parent_id: None,
                    },
                    SessionRow {
                        session_id: "child".into(),
                        title: "Child task".into(),
                        parent_id: Some("parent".into()),
                    },
                ],
            )
            .unwrap();
        let mut rows = vec![
            call(1, 0, "child", now - 20, "tool", "shell", Some("shell")),
            call(2, 0, "parent", now - 10, "tool", "read", Some("read")),
        ];
        rows[0].status = "running".into();
        rows[0].duration_ms = None;
        rows[0].input = "cargo test".into();
        store.replace_calls(HARNESS, &rows, Some(2), now).unwrap();
        let activity = store.latest_calls(HARNESS, "lean", now - DAY, 10).unwrap();
        assert_eq!(activity.len(), 2);
        assert_eq!(activity[0].session, "Parent task");
        assert_eq!(activity[1].session, "Child task");
        let live = store.live_calls(HARNESS, "lean", 10).unwrap();
        assert_eq!(live.len(), 1);
        assert_eq!(live[0].session_id, "child");
        assert_eq!(live[0].parent_session.as_deref(), Some("parent"));
        assert!(store.live_calls(HARNESS, "other", 10).unwrap().is_empty());
        assert_eq!(
            store
                .parent_map(HARNESS)
                .unwrap()
                .get("child")
                .map(String::as_str),
            Some("parent")
        );
    }

    #[test]
    fn owners_can_be_recomputed_and_old_calls_pruned() {
        let mut store = Store::in_memory().unwrap();
        let now = 1_800_000_000;
        let rows = vec![
            call(1, 0, "s1", now - 100 * DAY, "tool", "shell", Some("shell")),
            call(2, 0, "s1", now - 10, "tool", "shell", Some("shell")),
        ];
        store.replace_calls(HARNESS, &rows, Some(2), now).unwrap();
        assert_eq!(store.oldest_at(HARNESS).unwrap(), Some(now - 100 * DAY));
        let owners = store.call_owners(HARNESS).unwrap();
        assert_eq!(owners.len(), 2);
        store
            .update_owners(
                HARNESS,
                &[OwnerChange {
                    source_rowid: 2,
                    sub_index: 0,
                    owner: Some("renamed".into()),
                }],
                99,
            )
            .unwrap();
        assert_eq!(store.state(HARNESS).unwrap().tags_hash, 99);
        assert_eq!(
            store
                .usage(HARNESS, "renamed", now - DAY, 1, now)
                .unwrap()
                .calls,
            1
        );
        assert_eq!(
            store
                .usage(HARNESS, "lean", now - DAY, 1, now)
                .unwrap()
                .calls,
            0
        );
        assert_eq!(store.prune_before(HARNESS, now - 30 * DAY).unwrap(), 1);
        assert_eq!(store.prune_before(HARNESS, now - 30 * DAY).unwrap(), 0);
    }

    #[test]
    fn sessions_prune_drops_unreferenced_rows_and_keeps_ancestors() {
        let mut store = Store::in_memory().unwrap();
        let now = 1_800_000_000;
        store
            .replace_sessions(
                HARNESS,
                &[
                    SessionRow {
                        session_id: "root".into(),
                        title: "Root".into(),
                        parent_id: None,
                    },
                    SessionRow {
                        session_id: "child".into(),
                        title: "Child".into(),
                        parent_id: Some("root".into()),
                    },
                    SessionRow {
                        session_id: "unused".into(),
                        title: "Unused".into(),
                        parent_id: None,
                    },
                ],
            )
            .unwrap();
        assert_eq!(store.session_ids(HARNESS).unwrap().len(), 3);
        let mut row = call(1, 0, "child", now - 10, "tool", "shell", Some("shell"));
        row.status = "running".into();
        store.replace_calls(HARNESS, &[row], Some(1), now).unwrap();
        assert_eq!(store.prune_sessions(HARNESS).unwrap(), 1);
        assert_eq!(store.session_ids(HARNESS).unwrap(), vec!["child", "root"]);
        // A deleted source call can be removed directly.
        assert_eq!(store.delete_source_rows(HARNESS, &[1]).unwrap(), 1);
        assert!(store
            .session_ids(HARNESS)
            .unwrap()
            .contains(&"root".to_string()));
        store.prune_sessions(HARNESS).unwrap();
        assert!(store.session_ids(HARNESS).unwrap().is_empty());
    }

    #[test]
    fn shell_calls_scope_filters_owner_tool_hidden_and_window() {
        let mut store = Store::in_memory().unwrap();
        let now = 1_800_000_000;
        let mut rows = vec![
            call(1, 0, "s1", now - 10, "tool", "shell", Some("shell")),
            call(2, 0, "s2", now - 20, "tool", "bash", Some("bash")),
            call(3, 0, "s3", now - 30, "tool", "read", Some("read")),
            call(4, 0, "s4", now - 40, "tool", "shell", Some("shell")),
            call(5, 0, "s5", now - 50, "tool", "shell", Some("shell")),
            call(6, 0, "s6", now - 900, "tool", "shell", Some("shell")),
        ];
        rows[0].input = "cargo test".into();
        rows[1].input = "git status".into();
        rows[3].owner = Some("other".into());
        rows[4].hidden = true;
        rows[5].input = "too old".into();
        store.replace_calls(HARNESS, &rows, Some(0), now).unwrap();
        let calls = store
            .shell_calls_scope(HARNESS, Scope::Owner("lean"), now - 100, now, 10)
            .unwrap();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].input, "cargo test");
        assert_eq!(calls[1].input, "git status");
        let all = store
            .shell_calls_scope(HARNESS, Scope::All, now - 100, now, 10)
            .unwrap();
        assert_eq!(all.len(), 3);
        assert!(store
            .shell_calls_scope(HARNESS, Scope::NoOwner, now - 100, now, 10)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn resolving_tracks_last_reconcile_and_reset_clears_cache() {
        let mut store = Store::in_memory().unwrap();
        let now = 1_800_000_000;
        store.set_last_reconcile(HARNESS, now).unwrap();
        store.set_sessions_hash(HARNESS, 9).unwrap();
        store
            .conn
            .execute(
                "UPDATE harnesses SET tags_hash = 8 WHERE name = ?1",
                [HARNESS],
            )
            .unwrap();
        let rows = vec![call(1, 0, "s1", now - 10, "tool", "shell", Some("shell"))];
        store.replace_calls(HARNESS, &rows, Some(1), now).unwrap();
        assert_eq!(store.state(HARNESS).unwrap().last_reconcile_at, now);
        assert_eq!(store.state(HARNESS).unwrap().sessions_hash, 9);
        store.reset_harness(HARNESS).unwrap();
        let state = store.state(HARNESS).unwrap();
        assert_eq!(
            (
                state.cursor,
                state.sessions_hash,
                state.tags_hash,
                state.last_reconcile_at
            ),
            (0, 0, 0, 0)
        );
        assert!(store
            .latest_calls(HARNESS, "lean", 0, 10)
            .unwrap()
            .is_empty());
    }
}
