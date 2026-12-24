//! Copies OpenCode's recorded tool calls into harn's own activity store.
//!
//! OpenCode remains the source of truth. The sync is incremental by
//! `session_part.rowid`, refreshes sessions with running calls so status and
//! duration updates are picked up, and re-evaluates profile ownership when
//! the tag files change. Calls from boxes come from harn's own copy of them.

use crate::box_usage;
use crate::tags::{self, Tags};
use crate::usage::{self, DAY};
use harnesser_core::{redact, util, Error, Result};
use harnesser_store::{CallRow, OwnerChange, SessionRow, Store};
use rusqlite::Connection;
use serde_json::Value;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

pub const HARNESS: &str = "opencode";
/// Calls older than this are not kept in the cache.
pub const RETENTION_DAYS: u64 = 366;
const BATCH: usize = 1_000;
/// How often cached rows are checked against the source for deletions.
const RECONCILE_SECS: u64 = 300;
static SYNC: Mutex<()> = Mutex::new(());

fn unavailable() -> harnesser_core::Error {
    harnesser_core::Error::InvalidInput("OpenCode sessions are unavailable".into())
}

struct SyncLock {
    path: PathBuf,
    pid: u32,
}

impl SyncLock {
    fn acquire(state_dir: &Path) -> Result<Self> {
        let dir = state_dir.join("locks");
        fs::create_dir_all(&dir).map_err(|err| Error::io("create activity lock folder", err))?;
        let path = dir.join("activity-opencode.lock");
        let pid = std::process::id();
        for _ in 0..400 {
            match OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(mut file) => {
                    let _ = write!(file, "{pid}");
                    return Ok(Self { path, pid });
                }
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                    let holder = fs::read_to_string(&path)
                        .ok()
                        .and_then(|text| text.trim().parse::<u32>().ok());
                    match holder {
                        Some(holder) if holder != pid && util::pid_alive(holder) => {
                            std::thread::sleep(Duration::from_millis(25));
                        }
                        _ => {
                            let _ = fs::remove_file(&path);
                        }
                    }
                }
                Err(err) => return Err(Error::io("create activity sync lock", err)),
            }
        }
        Err(Error::Locked("activity sync".into()))
    }
}

impl Drop for SyncLock {
    fn drop(&mut self) {
        if let Ok(text) = fs::read_to_string(&self.path) {
            if text.trim() == self.pid.to_string() {
                let _ = fs::remove_file(&self.path);
            }
        }
    }
}

pub fn sync_to_store(state_dir: &Path, database: &Path, store: &mut Store, now: u64) -> Result<()> {
    let _serial = SYNC.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let result = (|| {
        let _lock = SyncLock::acquire(state_dir)?;
        let tags = tags::load(state_dir);
        let boxes = box_usage::file(state_dir);
        if boxes.is_file() {
            sync_inner(&harnesser_store::boxes(HARNESS), &tags, &boxes, store, now)?;
        }
        sync_inner(HARNESS, &tags, database, store, now)
    })();
    if result.is_err() {
        let _ = store.record_error(HARNESS, "OpenCode sessions are unavailable", now);
    }
    result
}

fn source_max_rowid(open: &Connection) -> Result<i64> {
    open.query_row(
        "SELECT COALESCE(max(rowid), 0) FROM session_part",
        [],
        |row| row.get(0),
    )
    .map_err(|_| unavailable())
}

fn sync_inner(
    harness: &str,
    tags: &Tags,
    database: &Path,
    store: &mut Store,
    now: u64,
) -> Result<()> {
    let open = usage::open(database)?;
    let (sessions, parents) = load_sessions(&open)?;
    let source_max = source_max_rowid(&open)?;
    let mut state = store.state(harness)?;
    if state.cursor > source_max {
        // The source database was recreated or restored with lower row ids.
        store.reset_harness(harness)?;
        state = store.state(harness)?;
    }
    let sessions_hash = sessions_hash(&sessions);
    let sessions_changed = state.sessions_hash != sessions_hash;
    if sessions_changed {
        store.replace_sessions(harness, &sessions)?;
        store.set_sessions_hash(harness, sessions_hash)?;
    }

    let hash = tags_hash(tags);
    if state.tags_hash != hash || sessions_changed {
        let mut changes = Vec::new();
        for row in store.call_owners(harness)? {
            let owner = usage::owner_of(&row.session_id, row.at, tags, &parents);
            if owner != row.owner {
                changes.push(OwnerChange {
                    source_rowid: row.source_rowid,
                    sub_index: row.sub_index,
                    owner,
                });
            }
        }
        store.update_owners(harness, &changes, hash)?;
    }

    let cutoff = now.saturating_sub(RETENTION_DAYS * DAY);
    let mut cursor = store.state(harness)?.cursor;
    let mut active: BTreeSet<i64> = store.running_rows(harness)?.into_iter().collect();
    let mut touched: BTreeSet<String> = BTreeSet::new();
    loop {
        let batch = read_after(&open, cursor, BATCH, tags, &parents, cutoff)?;
        active.extend(batch.running_rows);
        for row in &batch.rows {
            touched.insert(row.session_id.clone());
        }
        if batch.max_rowid.is_some() || !batch.rows.is_empty() {
            store.replace_calls(harness, &batch.rows, batch.max_rowid, now)?;
        }
        if let Some(max) = batch.max_rowid {
            cursor = max;
        }
        if batch.scanned < BATCH {
            break;
        }
    }

    let mut missing = Vec::new();
    if !active.is_empty() {
        let mut updated = Vec::new();
        for rowid in &active {
            match read_rowid(&open, *rowid, tags, &parents, cutoff)? {
                Some(rows) => {
                    for row in &rows {
                        touched.insert(row.session_id.clone());
                    }
                    updated.extend(rows);
                }
                None => missing.push(*rowid),
            }
        }
        if !missing.is_empty() {
            store.delete_source_rows(harness, &missing)?;
        }
        if !updated.is_empty() {
            store.replace_calls(harness, &updated, None, now)?;
        }
    }
    if !touched.is_empty() {
        let rows: Vec<SessionRow> = sessions
            .iter()
            .filter(|session| touched.contains(&session.session_id))
            .cloned()
            .collect();
        store.upsert_sessions(harness, &rows)?;
    }

    if now.saturating_sub(store.state(harness)?.last_reconcile_at) >= RECONCILE_SECS {
        reconcile_source(harness, &open, store)?;
        store.set_last_reconcile(harness, now)?;
    }
    store.prune_before(harness, cutoff)?;
    store.prune_sessions(harness)?;
    store.replace_calls(harness, &[], None, now)?;
    Ok(())
}

fn reconcile_source(harness: &str, open: &Connection, store: &mut Store) -> Result<()> {
    let mut missing: HashSet<i64> = store.cached_source_rowids(harness)?.into_iter().collect();
    if missing.is_empty() {
        return Ok(());
    }
    let mut query = open
        .prepare("SELECT rowid FROM session_part")
        .map_err(|_| unavailable())?;
    let mut rows = query.query([]).map_err(|_| unavailable())?;
    while let Some(row) = rows.next().map_err(|_| unavailable())? {
        let rowid: i64 = row.get(0).map_err(|_| unavailable())?;
        missing.remove(&rowid);
    }
    if !missing.is_empty() {
        let ids: Vec<i64> = missing.into_iter().collect();
        store.delete_source_rows(harness, &ids)?;
    }
    Ok(())
}

fn load_sessions(open: &Connection) -> Result<(Vec<SessionRow>, HashMap<String, String>)> {
    let mut query = open
        .prepare("SELECT id, COALESCE(title, ''), parent_id FROM session_v2 ORDER BY id")
        .map_err(|_| unavailable())?;
    let mut rows = query.query([]).map_err(|_| unavailable())?;
    let mut sessions = Vec::new();
    let mut parents = HashMap::new();
    while let Some(row) = rows.next().map_err(|_| unavailable())? {
        let id: String = row.get(0).map_err(|_| unavailable())?;
        let title: String = row.get(1).map_err(|_| unavailable())?;
        let parent: Option<String> = row.get(2).map_err(|_| unavailable())?;
        if let Some(parent) = parent.as_deref().filter(|parent| !parent.is_empty()) {
            parents.insert(id.clone(), parent.to_string());
        }
        sessions.push(SessionRow {
            session_id: id,
            title: redact::line(&title),
            parent_id: parent.filter(|parent| !parent.is_empty()),
        });
    }
    Ok((sessions, parents))
}

fn sessions_hash(sessions: &[SessionRow]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let mut feed = |bytes: &[u8]| {
        for byte in bytes {
            hash ^= u64::from(*byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
    };
    for session in sessions {
        feed(session.session_id.as_bytes());
        feed(&[0]);
        feed(session.title.as_bytes());
        feed(&[0]);
        if let Some(parent) = &session.parent_id {
            feed(parent.as_bytes());
        }
        feed(&[1]);
    }
    hash
}

fn tags_hash(tags: &Tags) -> u64 {
    let mut sessions: Vec<(&String, &Vec<(u64, String)>)> = tags.0.iter().collect();
    sessions.sort_by(|left, right| left.0.cmp(right.0));
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let mut feed = |bytes: &[u8]| {
        for byte in bytes {
            hash ^= u64::from(*byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
    };
    for (session, list) in sessions {
        feed(session.as_bytes());
        feed(&[0]);
        for (at, profile) in list {
            feed(&at.to_le_bytes());
            feed(profile.as_bytes());
            feed(&[0]);
        }
    }
    hash
}

struct RawTool {
    source_rowid: i64,
    session_id: String,
    created: f64,
    name: String,
    status: String,
    input: Option<String>,
    ran: Option<f64>,
    completed: Option<f64>,
    tool_calls: Option<String>,
    error: Option<String>,
}

struct Batch {
    rows: Vec<CallRow>,
    max_rowid: Option<i64>,
    scanned: usize,
    running_rows: Vec<i64>,
}

fn parse(text: Option<&str>) -> Value {
    text.and_then(|text| serde_json::from_str(text).ok())
        .unwrap_or(Value::Null)
}

fn clean_error(text: &str) -> String {
    redact::line(text).chars().take(1_000).collect()
}

fn error_text(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(text) => clean_error(text),
        Value::Object(map) => {
            let name = map
                .get("name")
                .and_then(Value::as_str)
                .or_else(|| map.get("_tag").and_then(Value::as_str));
            let message = map
                .get("message")
                .and_then(Value::as_str)
                .or_else(|| map.get("error").and_then(Value::as_str))
                .or_else(|| {
                    map.get("data")
                        .and_then(|data| data.get("message"))
                        .and_then(Value::as_str)
                });
            match (name, message) {
                (Some(name), Some(message)) => clean_error(&format!("{name}: {message}")),
                (None, Some(message)) => clean_error(message),
                (Some(name), None) => clean_error(name),
                (None, None) => clean_error(&value.to_string()),
            }
        }
        other => clean_error(&other.to_string()),
    }
}

fn parse_error(raw: Option<&str>) -> String {
    let Some(raw) = raw.map(str::trim).filter(|text| !text.is_empty()) else {
        return String::new();
    };
    let value =
        serde_json::from_str::<Value>(raw).unwrap_or_else(|_| Value::String(raw.to_string()));
    error_text(&value)
}

fn build_rows(
    raw: RawTool,
    tags: &Tags,
    parents: &HashMap<String, String>,
) -> (Vec<CallRow>, bool) {
    let at = (raw.created.max(0.0) as u64) / 1000;
    let status = raw.status;
    let ms = raw
        .ran
        .filter(|value| *value > 0.0)
        .zip(raw.completed.filter(|value| *value > 0.0))
        .map(|(ran, done)| (done as u64).saturating_sub(ran as u64));
    let input = parse(raw.input.as_deref());
    let input_text = usage::summary(&input);
    let owner = usage::owner_of(&raw.session_id, at, tags, parents);
    let running = status == "running";
    let failed = status == "error";
    let error = parse_error(raw.error.as_deref());
    let base = |sub_index: i64, kind: &str, name: String, tool: Option<String>| CallRow {
        source_rowid: raw.source_rowid,
        sub_index,
        session_id: raw.session_id.clone(),
        at,
        kind: kind.to_string(),
        name,
        tool,
        skill_id: None,
        agent_id: None,
        status: status.clone(),
        duration_ms: ms,
        input: input_text.clone(),
        owner: owner.clone(),
        hidden: false,
        error: error.clone(),
    };
    let mut rows = Vec::new();
    match raw.name.as_str() {
        "skill" => {
            let id = input.get("id").and_then(Value::as_str).map(str::to_string);
            let display = id.clone().unwrap_or_else(|| "skill".to_string());
            let mut row = base(0, "skill", display, Some("skill".to_string()));
            row.skill_id = id;
            rows.push(row);
        }
        "subagent" => {
            let id = input
                .get("agent")
                .and_then(Value::as_str)
                .map(str::to_string);
            let display = id.clone().unwrap_or_else(|| "subagent".to_string());
            let mut row = base(0, "subagent", display, Some("subagent".to_string()));
            row.agent_id = id;
            rows.push(row);
        }
        "execute" => {
            let inner = parse(raw.tool_calls.as_deref());
            let list: Vec<Value> = inner
                .as_array()
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .filter(|call| call.get("tool").and_then(Value::as_str).is_some())
                .collect();
            let mut call = base(
                0,
                "tool",
                "execute".to_string(),
                Some("execute".to_string()),
            );
            call.hidden = !list.is_empty();
            rows.push(call);
            for (index, entry) in list.iter().enumerate() {
                let Some(tool) = entry.get("tool").and_then(Value::as_str) else {
                    continue;
                };
                let inner_status = entry
                    .get("status")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let inner_input = entry.get("input").unwrap_or(&Value::Null);
                let own_error = entry.get("error").map(error_text).unwrap_or_default();
                let inner_error = if inner_status == "error" {
                    if own_error.is_empty() && failed {
                        error.clone()
                    } else {
                        own_error
                    }
                } else {
                    String::new()
                };
                rows.push(CallRow {
                    source_rowid: raw.source_rowid,
                    sub_index: index as i64 + 1,
                    session_id: raw.session_id.clone(),
                    at,
                    kind: "code".to_string(),
                    name: tool.to_string(),
                    tool: None,
                    skill_id: None,
                    agent_id: None,
                    status: inner_status.to_string(),
                    duration_ms: None,
                    input: usage::summary(inner_input),
                    owner: owner.clone(),
                    hidden: false,
                    error: inner_error,
                });
            }
        }
        name => {
            rows.push(base(0, "tool", name.to_string(), Some(name.to_string())));
        }
    }
    (rows, running)
}

fn read_after(
    open: &Connection,
    cursor: i64,
    limit: usize,
    tags: &Tags,
    parents: &HashMap<String, String>,
    cutoff: u64,
) -> Result<Batch> {
    let mut query = open
        .prepare(
            "SELECT rowid, session_id, type, time_created,
                CASE WHEN type = 'tool' THEN data ->> '$.name' END,
                CASE WHEN type = 'tool' THEN data ->> '$.state.status' END,
                CASE WHEN type = 'tool' THEN data -> '$.state.input' END,
                CASE WHEN type = 'tool' THEN data ->> '$.time.ran' END,
                CASE WHEN type = 'tool' THEN data ->> '$.time.completed' END,
                CASE WHEN type = 'tool' THEN data -> '$.state.metadata.toolCalls' END,
                CASE WHEN type = 'tool' THEN data -> '$.state.error' END
             FROM session_part
             WHERE rowid > ?1
             ORDER BY rowid ASC
             LIMIT ?2",
        )
        .map_err(|_| unavailable())?;
    let mut rows = query
        .query(rusqlite::params![cursor, limit as i64])
        .map_err(|_| unavailable())?;
    let mut out = Batch {
        rows: Vec::new(),
        max_rowid: None,
        scanned: 0,
        running_rows: Vec::new(),
    };
    while let Some(row) = rows.next().map_err(|_| unavailable())? {
        let rowid: i64 = row.get(0).map_err(|_| unavailable())?;
        out.scanned += 1;
        out.max_rowid = Some(rowid);
        let kind: Option<String> = row.get(2).map_err(|_| unavailable())?;
        if kind.as_deref() != Some("tool") {
            continue;
        }
        let Some(created) = row.get::<_, Option<f64>>(3).map_err(|_| unavailable())? else {
            continue;
        };
        let Some(session_id) = row.get::<_, Option<String>>(1).map_err(|_| unavailable())? else {
            continue;
        };
        let Some(name) = row.get::<_, Option<String>>(4).map_err(|_| unavailable())? else {
            continue;
        };
        let raw = RawTool {
            source_rowid: rowid,
            session_id,
            created,
            name,
            status: row
                .get::<_, Option<String>>(5)
                .map_err(|_| unavailable())?
                .unwrap_or_default(),
            input: row.get(6).map_err(|_| unavailable())?,
            ran: row.get(7).map_err(|_| unavailable())?,
            completed: row.get(8).map_err(|_| unavailable())?,
            tool_calls: row.get(9).map_err(|_| unavailable())?,
            error: row.get(10).map_err(|_| unavailable())?,
        };
        if (raw.created.max(0.0) as u64) / 1000 < cutoff {
            continue;
        }
        let running = raw.status == "running";
        let rowid = raw.source_rowid;
        let (built, _) = build_rows(raw, tags, parents);
        out.rows.extend(built);
        if running {
            out.running_rows.push(rowid);
        }
    }
    Ok(out)
}

fn read_rowid(
    open: &Connection,
    rowid: i64,
    tags: &Tags,
    parents: &HashMap<String, String>,
    cutoff: u64,
) -> Result<Option<Vec<CallRow>>> {
    let mut query = open
        .prepare(
            "SELECT rowid, session_id, time_created, data ->> '$.name',
                data ->> '$.state.status', data -> '$.state.input',
                data ->> '$.time.ran', data ->> '$.time.completed',
                data -> '$.state.metadata.toolCalls', data -> '$.state.error'
             FROM session_part
             WHERE rowid = ?1 AND type = 'tool'",
        )
        .map_err(|_| unavailable())?;
    let mut rows = query.query([rowid]).map_err(|_| unavailable())?;
    let Some(row) = rows.next().map_err(|_| unavailable())? else {
        return Ok(None);
    };
    let source_rowid: i64 = row.get(0).map_err(|_| unavailable())?;
    let session_id: Option<String> = row.get(1).map_err(|_| unavailable())?;
    let Some(created) = row.get::<_, Option<f64>>(2).map_err(|_| unavailable())? else {
        return Ok(None);
    };
    let Some(name) = row.get::<_, Option<String>>(3).map_err(|_| unavailable())? else {
        return Ok(None);
    };
    let Some(session_id) = session_id else {
        return Ok(None);
    };
    let raw = RawTool {
        source_rowid,
        session_id,
        created,
        name,
        status: row
            .get::<_, Option<String>>(4)
            .map_err(|_| unavailable())?
            .unwrap_or_default(),
        input: row.get(5).map_err(|_| unavailable())?,
        ran: row.get(6).map_err(|_| unavailable())?,
        completed: row.get(7).map_err(|_| unavailable())?,
        tool_calls: row.get(8).map_err(|_| unavailable())?,
        error: row.get(9).map_err(|_| unavailable())?,
    };
    if (raw.created.max(0.0) as u64) / 1000 < cutoff {
        return Ok(Some(Vec::new()));
    }
    Ok(Some(build_rows(raw, tags, parents).0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use harnesser_core::Error;
    use rusqlite::Connection;
    use std::fs;
    use std::path::PathBuf;

    const NOW: u64 = 1_800_000_000;

    fn temp_dir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("harn-activity-{name}-{}-{NOW}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn source(path: &Path) -> Connection {
        let open = Connection::open(path).unwrap();
        open.execute_batch(
            "CREATE TABLE session_part (session_id TEXT, type TEXT, time_created INTEGER, data TEXT);
             CREATE TABLE session_v2 (id TEXT, title TEXT, parent_id TEXT);
             INSERT INTO session_v2 VALUES ('s1', 'Fix the parser', NULL);
             INSERT INTO session_v2 VALUES ('sc1', 'Child work', 's1');
             INSERT INTO session_v2 VALUES ('s2', 'Loose session', NULL);",
        )
        .unwrap();
        open
    }

    fn add(open: &Connection, session: &str, at: u64, data: Value) -> i64 {
        open.execute(
            "INSERT INTO session_part VALUES (?1, 'tool', ?2, ?3)",
            (session, (at * 1000) as i64, data.to_string()),
        )
        .unwrap();
        open.last_insert_rowid()
    }

    fn call(name: &str, status: &str, input: Value, ran: Option<u64>, done: Option<u64>) -> Value {
        let mut value = serde_json::json!({
            "name": name,
            "state": { "status": status, "input": input },
        });
        if let (Some(ran), Some(done)) = (ran, done) {
            value["time"] = serde_json::json!({"ran": ran, "completed": done});
        }
        value
    }

    fn setup(name: &str) -> (PathBuf, PathBuf, Store, Connection, i64) {
        let dir = temp_dir(name);
        let state_dir = dir.join("state");
        fs::create_dir_all(state_dir.join("sessions")).unwrap();
        let tag_at = NOW - 5 * DAY;
        fs::write(
            state_dir.join("sessions/lean.jsonl"),
            format!(
                "{}\n",
                serde_json::json!({"session": "s1", "profile": "lean", "at": tag_at})
            ),
        )
        .unwrap();
        let db = dir.join("opencode.db");
        let open = source(&db);
        let first = add(
            &open,
            "s1",
            NOW - 40,
            call(
                "shell",
                "completed",
                serde_json::json!({"command": "deploy --token pw1"}),
                Some(1_000),
                Some(1_250),
            ),
        );
        add(
            &open,
            "s1",
            NOW - 30,
            call(
                "skill",
                "completed",
                serde_json::json!({"id": "docs"}),
                Some(1_000),
                Some(1_150),
            ),
        );
        let mut execute = call(
            "execute",
            "completed",
            serde_json::json!({"code": "issues.search('bugs')"}),
            Some(1_000),
            Some(2_000),
        );
        execute["state"]["metadata"] = serde_json::json!({"toolCalls": [
            {"tool": "issues.search", "status": "completed", "input": {"query": "bugs"}},
            {"tool": "issues.search", "status": "error"}
        ]});
        add(&open, "s1", NOW - 20, execute);
        add(
            &open,
            "sc1",
            NOW - 15,
            call(
                "read",
                "running",
                serde_json::json!({"path": "src/lib.rs"}),
                None,
                None,
            ),
        );
        add(
            &open,
            "s2",
            NOW - 10,
            call(
                "shell",
                "completed",
                serde_json::json!({"command": "ls"}),
                Some(1_000),
                Some(1_100),
            ),
        );
        let mut store = Store::open(&dir.join("store.db")).unwrap();
        sync_to_store(&state_dir, &db, &mut store, NOW).unwrap();
        (dir, state_dir, store, open, first)
    }

    #[test]
    fn sync_expands_code_mode_redacts_and_tracks_live_and_owner() {
        let (dir, _state, store, _open, _first) = setup("basic");
        let from = NOW - 5 * DAY;
        let usage = store.usage(HARNESS, "lean", from, 5, NOW).unwrap();
        assert_eq!((usage.calls, usage.sessions), (4, 2));
        assert_eq!(usage.tools["shell"].calls, 1);
        assert_eq!(usage.tools["read"].calls, 1);
        assert_eq!(usage.tools["skill"].calls, 1);
        assert_eq!(usage.tools["execute"].calls, 1);
        assert_eq!(usage.skills["docs"].calls, 1);
        assert_eq!(usage.code_mode["issues.search"].calls, 2);
        assert_eq!(usage.code_mode["issues.search"].failed, 1);
        let activity = store.latest_calls(HARNESS, "lean", NOW - DAY, 50).unwrap();
        let shell = activity.iter().find(|call| call.name == "shell").unwrap();
        assert_eq!(shell.input, "deploy --token ***");
        assert_eq!(shell.session, "Fix the parser");
        assert_eq!(shell.ms, Some(250));
        assert!(!activity.iter().any(|call| call.name == "execute"));
        assert!(activity.iter().any(|call| call.name == "docs"));
        let live = store.live_calls(HARNESS, "lean", 10).unwrap();
        assert_eq!(live.len(), 1);
        assert_eq!(live[0].session_id, "sc1");
        assert_eq!(live[0].parent_session.as_deref(), Some("s1"));
        assert_eq!(
            store.usage(HARNESS, "other", from, 5, NOW).unwrap().calls,
            0
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn sync_captures_and_redacts_failure_reasons() {
        let (dir, state_dir, mut store, open, _first) = setup("errors");
        let mut webfetch = call(
            "webfetch",
            "error",
            serde_json::json!({"url": "docs.rs/tokio"}),
            Some(1_000),
            Some(1_100),
        );
        webfetch["state"]["error"] = serde_json::json!(
            "QuestionRejectedError: The user rejected permission to use this tool."
        );
        add(&open, "s1", NOW - 4, webfetch);
        let mut shell = call(
            "shell",
            "error",
            serde_json::json!({"command": "curl"}),
            Some(1_000),
            Some(1_100),
        );
        shell["state"]["error"] = serde_json::json!("tool failed with API_TOKEN=supersecret");
        add(&open, "s1", NOW - 3, shell);
        add(
            &open,
            "s1",
            NOW - 2,
            call(
                "grep",
                "error",
                serde_json::json!({"pattern": "todo"}),
                Some(1_000),
                Some(1_100),
            ),
        );
        let db = dir.join("opencode.db");
        sync_to_store(&state_dir, &db, &mut store, NOW + 20).unwrap();
        let activity = store.latest_calls(HARNESS, "lean", NOW - DAY, 50).unwrap();
        let webfetch = activity
            .iter()
            .find(|call| call.name == "webfetch")
            .unwrap();
        assert_eq!(webfetch.status, "error");
        assert!(webfetch.error.contains("QuestionRejectedError"));
        assert!(webfetch.error.contains("rejected permission"));
        let shell = activity
            .iter()
            .find(|call| call.name == "shell" && call.status == "error")
            .unwrap();
        assert!(shell.error.contains("API_TOKEN=***"));
        assert!(!shell.error.contains("supersecret"));
        let grep = activity.iter().find(|call| call.name == "grep").unwrap();
        assert_eq!(grep.error, "");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn incremental_sync_picks_up_new_calls_and_running_completion() {
        let (dir, state_dir, mut store, open, _first) = setup("incremental");
        let db = dir.join("opencode.db");
        // Complete the running child call without inserting a new row.
        let updated = call(
            "read",
            "completed",
            serde_json::json!({"path": "src/lib.rs"}),
            Some(1_000),
            Some(1_500),
        );
        open.execute(
            "UPDATE session_part SET data = ?1 WHERE session_id = 'sc1'",
            [updated.to_string()],
        )
        .unwrap();
        sync_to_store(&state_dir, &db, &mut store, NOW + 5).unwrap();
        assert!(store.live_calls(HARNESS, "lean", 10).unwrap().is_empty());
        let activity = store.latest_calls(HARNESS, "lean", NOW - DAY, 50).unwrap();
        let read = activity.iter().find(|call| call.name == "read").unwrap();
        assert_eq!(read.ms, Some(500));
        assert_eq!(read.status, "completed");
        // A new row after the cursor is picked up.
        add(
            &open,
            "s1",
            NOW - 5,
            call(
                "edit",
                "completed",
                serde_json::json!({"path": "a"}),
                Some(1_000),
                Some(1_200),
            ),
        );
        sync_to_store(&state_dir, &db, &mut store, NOW + 10).unwrap();
        let usage = store
            .usage(HARNESS, "lean", NOW - 5 * DAY, 5, NOW + 10)
            .unwrap();
        assert_eq!(usage.tools["edit"].calls, 1);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn renamed_profile_tags_reassign_owners_in_the_cache() {
        let (dir, state_dir, mut store, _open, _first) = setup("rename");
        let db = dir.join("opencode.db");
        fs::rename(
            state_dir.join("sessions/lean.jsonl"),
            state_dir.join("sessions/renamed.jsonl"),
        )
        .unwrap();
        sync_to_store(&state_dir, &db, &mut store, NOW + 5).unwrap();
        let from = NOW - 5 * DAY;
        assert_eq!(store.usage(HARNESS, "lean", from, 5, NOW).unwrap().calls, 0);
        assert_eq!(
            store.usage(HARNESS, "renamed", from, 5, NOW).unwrap().calls,
            4
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn old_calls_are_not_cached_and_bad_sources_are_reported() {
        let dir = temp_dir("old");
        let state_dir = dir.join("state");
        let db = dir.join("opencode.db");
        let open = source(&db);
        add(
            &open,
            "s1",
            NOW - 400 * DAY,
            call(
                "shell",
                "completed",
                serde_json::json!({"command": "old"}),
                Some(1_000),
                Some(1_100),
            ),
        );
        let mut store = Store::open(&dir.join("store.db")).unwrap();
        sync_to_store(&state_dir, &db, &mut store, NOW).unwrap();
        assert_eq!(store.oldest_at(HARNESS).unwrap(), None);
        let missing = dir.join("missing.db");
        let err = sync_to_store(&state_dir, &missing, &mut store, NOW + 1).unwrap_err();
        assert!(matches!(err, Error::InvalidInput(_)));
        assert_eq!(
            store.state(HARNESS).unwrap().last_error.as_deref(),
            Some("OpenCode sessions are unavailable")
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn deleted_source_rows_leave_live_and_reconcile_drops_old_calls() {
        let (dir, state_dir, mut store, open, _) = setup("delete");
        let db = dir.join("opencode.db");
        assert_eq!(store.live_calls(HARNESS, "lean", 10).unwrap().len(), 1);
        open.execute("DELETE FROM session_part WHERE session_id = 'sc1'", [])
            .unwrap();
        sync_to_store(&state_dir, &db, &mut store, NOW + 5).unwrap();
        assert!(store.live_calls(HARNESS, "lean", 10).unwrap().is_empty());
        let from = NOW - 5 * DAY;
        let usage = store.usage(HARNESS, "lean", from, 5, NOW + 5).unwrap();
        assert_eq!(usage.calls, 3);
        assert!(!usage.tools.contains_key("read"));

        let skill_rowid: i64 = open
            .query_row(
                "SELECT rowid FROM session_part WHERE session_id = 's1' AND data ->> '$.name' = 'skill'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        open.execute("DELETE FROM session_part WHERE rowid = ?1", [skill_rowid])
            .unwrap();
        // Reconciliation runs once the interval has passed.
        sync_to_store(&state_dir, &db, &mut store, NOW + RECONCILE_SECS + 10).unwrap();
        let usage = store
            .usage(HARNESS, "lean", from, 5, NOW + RECONCILE_SECS + 10)
            .unwrap();
        assert!(!usage.tools.contains_key("skill"));
        assert!(!usage.skills.contains_key("docs"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn recreated_source_resets_the_cursor_and_old_cache() {
        let (dir, state_dir, mut store, open, _) = setup("reset");
        drop(open);
        let db = dir.join("opencode.db");
        fs::remove_file(&db).unwrap();
        let fresh = source(&db);
        fresh
            .execute("INSERT INTO session_v2 VALUES ('n1', 'New task', NULL)", [])
            .unwrap();
        add(
            &fresh,
            "n1",
            NOW - 5,
            call(
                "shell",
                "completed",
                serde_json::json!({"command": "echo fresh"}),
                Some(1_000),
                Some(1_200),
            ),
        );
        let mut tags = fs::read_to_string(state_dir.join("sessions/lean.jsonl")).unwrap();
        tags.push_str(&format!(
            "{}\n",
            serde_json::json!({"session": "n1", "profile": "lean", "at": NOW - 10 * DAY})
        ));
        fs::write(state_dir.join("sessions/lean.jsonl"), tags).unwrap();
        sync_to_store(&state_dir, &db, &mut store, NOW + 10).unwrap();
        let usage = store
            .usage(HARNESS, "lean", NOW - 5 * DAY, 5, NOW + 10)
            .unwrap();
        assert_eq!(usage.calls, 1);
        assert_eq!(usage.tools["shell"].calls, 1);
        let activity = store.latest_calls(HARNESS, "lean", NOW - DAY, 10).unwrap();
        assert_eq!(activity.len(), 1);
        assert_eq!(activity[0].session, "New task");
        assert!(store.live_calls(HARNESS, "lean", 10).unwrap().is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn parent_changes_recompute_owner_and_unused_sessions_are_pruned() {
        let (dir, state_dir, mut store, open, _) = setup("parent");
        let db = dir.join("opencode.db");
        open.execute(
            "UPDATE session_v2 SET parent_id = NULL WHERE id = 'sc1'",
            [],
        )
        .unwrap();
        open.execute("INSERT INTO session_v2 VALUES ('u1', 'Unused', NULL)", [])
            .unwrap();
        sync_to_store(&state_dir, &db, &mut store, NOW + 5).unwrap();
        let from = NOW - 5 * DAY;
        let usage = store.usage(HARNESS, "lean", from, 5, NOW + 5).unwrap();
        assert_eq!(usage.calls, 3);
        assert!(!usage.tools.contains_key("read"));
        let sessions = store.session_ids(HARNESS).unwrap();
        assert!(!sessions.contains(&"u1".to_string()));
        assert!(sessions.contains(&"sc1".to_string()));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn two_stores_can_sync_the_same_source_without_corrupting_state() {
        let (dir, state_dir, mut first, _open, _) = setup("parallel");
        let db = dir.join("opencode.db");
        let mut second = Store::open(&dir.join("store.db")).unwrap();
        let (left, right) = std::thread::scope(|scope| {
            let left = scope.spawn(|| sync_to_store(&state_dir, &db, &mut first, NOW + 5));
            let right = scope.spawn(|| sync_to_store(&state_dir, &db, &mut second, NOW + 5));
            (left.join().unwrap(), right.join().unwrap())
        });
        assert!(left.is_ok(), "{left:?}");
        assert!(right.is_ok(), "{right:?}");
        let store = Store::open(&dir.join("store.db")).unwrap();
        let usage = store
            .usage(HARNESS, "lean", NOW - 5 * DAY, 5, NOW + 5)
            .unwrap();
        assert_eq!(usage.calls, 4);
        assert_eq!(store.live_calls(HARNESS, "lean", 10).unwrap().len(), 1);
        let _ = fs::remove_dir_all(&dir);
    }
}
