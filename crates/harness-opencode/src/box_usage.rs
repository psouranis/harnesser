//! Tool calls from boxes, for the usage counts. A box's session database is
//! written by its agent, so harn reads it once, after the agent exited, and
//! keeps a small clean copy. The counts only ever read that copy.

use crate::{activity, tags, usage};
use harnesser_core::sandbox::Launch;
use harnesser_core::util::now_unix;
use harnesser_core::{Error, Result};
use rusqlite::limits::Limit;
use rusqlite::{params, Connection};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// What one launch can add at most, and how long reading it may take.
const MAX_CALLS: u32 = 20_000;
const MAX_SESSIONS: u32 = 2_000;
const PATIENCE: Duration = Duration::from_secs(20);

/// Laid out like OpenCode's own database, so the same code can read both.
const TABLES: &str = "
    CREATE TABLE IF NOT EXISTS session_v2 (id TEXT PRIMARY KEY, title TEXT, parent_id TEXT);
    CREATE TABLE IF NOT EXISTS session_part (
        part TEXT UNIQUE, session_id TEXT, type TEXT, time_created INTEGER, data TEXT);
    CREATE INDEX IF NOT EXISTS session_part_created ON session_part(time_created);";

pub fn file(state_dir: &Path) -> PathBuf {
    state_dir.join("box-sessions.db")
}

/// Copies the calls in the box home `home` that are not in the copy yet.
pub fn keep(state_dir: &Path, home: &Path, box_name: &str, launch: &Launch) -> Result<()> {
    let Some(source) = open_untrusted(home)? else {
        return Ok(());
    };
    let path = file(state_dir);
    // Tool inputs can hold secrets.
    OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(&path)
        .map_err(|err| Error::io(format!("create {}", path.display()), err))?;
    let mut copy = Connection::open(&path).map_err(failed)?;
    copy.busy_timeout(Duration::from_secs(10)).map_err(failed)?;
    copy.execute_batch(TABLES).map_err(failed)?;
    let copy = copy.transaction().map_err(failed)?;

    // Another box may use the same ids, by chance or on purpose.
    let own = |id: &str| format!("{box_name}:{}", clean_text(id, 100));
    let mut query = source
        .prepare("SELECT id, title, parent_id FROM session_v2 ORDER BY rowid DESC LIMIT ?1")
        .map_err(failed)?;
    let mut rows = query.query([MAX_SESSIONS]).map_err(failed)?;
    while let Some(row) = rows.next().map_err(failed)? {
        let text = |index: usize| row.get::<_, Option<String>>(index).ok().flatten();
        let Some(id) = text(0) else { continue };
        copy.execute(
            "INSERT OR REPLACE INTO session_v2 VALUES (?1, ?2, ?3)",
            params![
                own(&id),
                clean_text(&text(1).unwrap_or_default(), 200),
                text(2).map(|id| own(&id))
            ],
        )
        .map_err(failed)?;
    }

    let (now, start) = (now_unix(), Instant::now());
    let mut sessions = BTreeSet::new();
    let mut query = source
        .prepare(
            "SELECT message_id, ordinal, session_id, time_created, data FROM (
                SELECT rowid AS at, * FROM session_part WHERE type = 'tool'
                ORDER BY rowid DESC LIMIT ?1) ORDER BY at",
        )
        .map_err(failed)?;
    let mut rows = query.query([MAX_CALLS]).map_err(failed)?;
    while let Some(row) = rows.next().map_err(failed)? {
        if start.elapsed() > PATIENCE {
            return Err(Error::InvalidInput(
                "its session database is too big".into(),
            ));
        }
        let text = |index: usize| row.get::<_, String>(index).ok();
        let number = |index: usize| row.get::<_, i64>(index).ok();
        let (Some(message), Some(ordinal), Some(session), Some(at), Some(data)) =
            (text(0), number(1), text(2), number(3), text(4))
        else {
            continue;
        };
        let Some(data) = clean_call(&data) else {
            continue;
        };
        let (session, at) = (own(&session), at.clamp(0, now as i64 * 1000));
        let added = copy
            .execute(
                "INSERT OR IGNORE INTO session_part VALUES (?1, ?2, 'tool', ?3, ?4)",
                params![format!("{}:{ordinal}", own(&message)), session, at, data],
            )
            .map_err(failed)?;
        if added > 0 && sessions.len() < MAX_SESSIONS as usize {
            sessions.insert(session);
        }
    }
    let oldest = now.saturating_sub(activity::RETENTION_DAYS * usage::DAY) * 1000;
    copy.execute(
        "DELETE FROM session_part WHERE time_created < ?1",
        [oldest as i64],
    )
    .map_err(failed)?;
    tag(state_dir, launch, &sessions)?;
    copy.commit().map_err(failed)
}

/// OpenCode's database in a box home, or `None` if it was never used.
/// Whatever the agent left there instead must not run code, reach other
/// files, or keep harn busy.
fn open_untrusted(home: &Path) -> Result<Option<Connection>> {
    let path = home.join(".local/share/opencode/opencode.db");
    if path.symlink_metadata().is_err() {
        return Ok(None);
    }
    let odd = || Error::UnsafePath(format!("{} is not a plain database", path.display()));
    let real = |path: &Path| fs::canonicalize(path).map_err(|_| odd());
    let mut linked = real(&path)? != real(home)?.join(".local/share/opencode/opencode.db");
    for end in ["-wal", "-shm", "-journal"] {
        linked |= path
            .with_file_name(format!("opencode.db{end}"))
            .is_symlink();
    }
    if linked {
        return Err(odd());
    }
    let open = usage::open(&path)?;
    open.pragma_update(None, "trusted_schema", false)
        .map_err(failed)?;
    open.set_limit(Limit::SQLITE_LIMIT_LENGTH, 32 << 20);
    let start = Instant::now();
    open.progress_handler(10_000, Some(move || start.elapsed() > PATIENCE));
    // Not views, which could compute anything.
    let tables: u32 = open
        .query_row(
            "SELECT count(*) FROM sqlite_master WHERE type = 'table'
             AND name IN ('session_part', 'session_v2') AND sql LIKE 'CREATE TABLE%'",
            [],
            |row| row.get(0),
        )
        .map_err(failed)?;
    if tables != 2 {
        return Err(odd());
    }
    Ok(Some(open))
}

/// The parts of a tool call that the counts and lists use.
fn clean_call(data: &str) -> Option<String> {
    let data: Value = serde_json::from_str(data).ok()?;
    let name = data.get("name")?.as_str()?;
    let state = data.get("state").unwrap_or(&Value::Null);
    let part = |name: &str| clean(state.get(name).unwrap_or(&Value::Null));
    let time = |name: &str| {
        data.pointer(&format!("/time/{name}"))
            .and_then(Value::as_u64)
    };
    // Nothing runs any more once the agent exited.
    let done = state.get("status").and_then(Value::as_str) == Some("completed");
    let mut call = json!({
        "name": clean_text(name, 200),
        "state": {
            "status": if done { "completed" } else { "error" },
            "input": part("input"),
            "error": part("error"),
            "metadata": {
                "toolCalls": clean(state.pointer("/metadata/toolCalls").unwrap_or(&Value::Null)),
            },
        },
        "time": { "ran": time("ran"), "completed": time("completed") },
    });
    if call.to_string().len() > 64 * 1024 {
        call["state"]["input"] = Value::Null;
        call["state"]["metadata"] = Value::Null;
    }
    Some(call.to_string())
}

fn clean(value: &Value) -> Value {
    match value {
        Value::String(text) => Value::String(clean_text(text, 1000)),
        Value::Array(items) => items.iter().take(100).map(clean).collect(),
        Value::Object(map) => map
            .iter()
            .take(100)
            .map(|(name, value)| (clean_text(name, 200), clean(value)))
            .collect(),
        other => other.clone(),
    }
}

/// Control characters could move the cursor of the terminal this is shown in.
fn clean_text(text: &str, longest: usize) -> String {
    text.chars()
        .take(longest)
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect()
}

/// Notes which profile these sessions ran under. In a box the plugin that
/// does this elsewhere cannot reach the file.
fn tag(state_dir: &Path, launch: &Launch, sessions: &BTreeSet<String>) -> Result<()> {
    let path = tags::file(state_dir, &launch.profile);
    let failed = |err| Error::io(format!("write {}", path.display()), err);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(failed)?;
    }
    let mut lines = String::new();
    for session in sessions {
        let line = json!({ "session": session, "profile": launch.profile, "at": launch.at });
        lines += &format!("{line}\n");
    }
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .map_err(failed)?;
    file.write_all(lines.as_bytes()).map_err(failed)
}

fn failed(err: rusqlite::Error) -> Error {
    Error::InvalidInput(format!("cannot read the box's sessions: {err}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use harnesser_store::Store;

    struct Fixture {
        root: PathBuf,
        now: u64,
    }

    impl Fixture {
        fn new(name: &str) -> Self {
            let root =
                std::env::temp_dir().join(format!("harn-box-usage-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&root);
            fs::create_dir_all(root.join("home/.local/share/opencode")).unwrap();
            fs::create_dir_all(root.join("state")).unwrap();
            Self {
                root,
                now: now_unix(),
            }
        }

        fn home(&self) -> PathBuf {
            self.root.join("home")
        }

        fn state(&self) -> PathBuf {
            self.root.join("state")
        }

        fn database(&self) -> PathBuf {
            self.home().join(".local/share/opencode/opencode.db")
        }

        fn source(&self) -> Connection {
            let open = Connection::open(self.database()).unwrap();
            open.execute_batch(
                "CREATE TABLE IF NOT EXISTS session_part (message_id TEXT, ordinal INTEGER,
                    session_id TEXT, type TEXT, time_created INTEGER, data TEXT);
                 CREATE TABLE IF NOT EXISTS session_v2 (id TEXT, title TEXT, parent_id TEXT);",
            )
            .unwrap();
            open
        }

        fn call(&self, open: &Connection, message: &str, session: &str, data: Value) {
            open.execute(
                "INSERT INTO session_part VALUES (?1, 0, ?2, 'tool', ?3, ?4)",
                params![
                    message,
                    session,
                    self.now as i64 * 1000 - 5000,
                    data.to_string()
                ],
            )
            .unwrap();
        }

        fn keep(&self, box_name: &str, profile: &str) -> Result<()> {
            let launch = Launch {
                at: self.now - 60,
                profile: profile.into(),
            };
            keep(&self.state(), &self.home(), box_name, &launch)
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    fn shell(status: &str) -> Value {
        json!({
            "name": "shell",
            "state": {
                "status": status,
                "input": { "command": "echo \u{1b}]0;x\u{7}" },
                "content": [{ "text": "output that is not kept" }],
            },
            "time": { "ran": 1000, "completed": 1250 },
        })
    }

    #[test]
    fn calls_from_boxes_count_for_the_profile_they_ran_under() {
        let fixture = Fixture::new("counts");
        fixture.keep("api/unused", "lean").unwrap();
        assert!(!file(&fixture.state()).exists());

        let source = fixture.source();
        source
            .execute_batch(
                "INSERT INTO session_v2 VALUES ('s', 'Fix it', NULL), ('child', '', 's');",
            )
            .unwrap();
        fixture.call(&source, "m1", "s", shell("completed"));
        fixture.call(&source, "m2", "child", shell("running"));
        fixture.keep("api/one", "lean").unwrap();
        // The next launch, with another profile, only adds what is new.
        fixture.call(&source, "m3", "s", shell("completed"));
        fixture.keep("api/one", "lean").unwrap();
        fixture.keep("api/two", "slim").unwrap();

        let host = fixture.root.join("host.db");
        Connection::open(&host)
            .unwrap()
            .execute_batch(
                "CREATE TABLE session_part (session_id TEXT, type TEXT, time_created INTEGER, data TEXT);
                 CREATE TABLE session_v2 (id TEXT, title TEXT, parent_id TEXT);",
            )
            .unwrap();
        let copy = file(&fixture.state());
        let found = tags::load(&fixture.state());
        let databases = [host.clone(), copy.clone()];
        let owned = usage::read_owned(&databases, 30, fixture.now, &found).unwrap();
        assert_eq!(owned.all.calls, 6);
        assert_eq!(owned.other.calls, 0);
        let lean = &owned.profiles["lean"];
        assert_eq!((lean.usage.calls, lean.sessions), (3, 1));
        assert_eq!(lean.usage.tools["shell"].failed, 1, "the one cut short");
        assert_eq!(owned.profiles["slim"].usage.calls, 3);
        let recent = usage::recent(&databases, usage::Kind::Tool, "shell", 50).unwrap();
        assert_eq!(recent.len(), 6);
        assert!(recent.iter().all(|call| !call.input.contains('\u{1b}')));

        let mut store = Store::open(&fixture.root.join("store.db")).unwrap();
        for _ in 0..2 {
            activity::sync_to_store(&fixture.state(), &host, &mut store, fixture.now).unwrap();
        }
        let from = fixture.now - usage::DAY;
        let lean = store
            .usage(activity::HARNESS, "lean", from, 1, fixture.now)
            .unwrap();
        assert_eq!(lean.calls, 3);
        let live = store.live_calls(activity::HARNESS, "lean", 9).unwrap();
        assert!(live.is_empty(), "nothing runs in a box that ended");
        assert_eq!(store.parent_map(activity::HARNESS).unwrap().len(), 2);

        let text = fs::read(&copy).unwrap();
        let kept = String::from_utf8_lossy(&text);
        assert!(!kept.contains("output that is not kept"));
    }

    #[test]
    fn a_database_the_agent_tampered_with_is_not_read() {
        let fixture = Fixture::new("hostile");
        let start = Instant::now();
        let refused = |what: &str| {
            assert!(fixture.keep("api/one", "lean").is_err(), "{what}");
            let _ = fs::remove_dir_all(fixture.database().parent().unwrap());
            fs::create_dir_all(fixture.database().parent().unwrap()).unwrap();
        };
        fs::write(fixture.database(), "not a database").unwrap();
        refused("garbage");

        let outside = fixture.root.join("outside.db");
        fs::write(&outside, "").unwrap();
        std::os::unix::fs::symlink(&outside, fixture.database()).unwrap();
        refused("a link to another file");

        drop(fixture.source());
        let wal = fixture.database().with_file_name("opencode.db-wal");
        std::os::unix::fs::symlink(&outside, wal).unwrap();
        refused("a link beside it");

        Connection::open(fixture.database())
            .unwrap()
            .execute_batch(
                "CREATE TABLE session_v2 (id TEXT, title TEXT, parent_id TEXT);
                 CREATE VIEW session_part AS
                    WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n)
                    SELECT i AS message_id, 0 AS ordinal, 's' AS session_id, 'tool' AS type,
                        1 AS time_created, '{}' AS data FROM n;",
            )
            .unwrap();
        refused("a view that never ends");
        assert!(start.elapsed() < PATIENCE);
        assert_eq!(fs::read(&outside).unwrap(), b"");
    }

    #[test]
    fn a_call_is_cut_to_size() {
        let data = json!({
            "name": "x".repeat(5000),
            "state": { "status": "odd", "input": vec!["y".repeat(5000); 200] },
            "time": { "ran": "soon" },
        });
        let call: Value = serde_json::from_str(&clean_call(&data.to_string()).unwrap()).unwrap();
        assert_eq!(call["name"].as_str().unwrap().len(), 200);
        assert_eq!(call["state"]["input"], Value::Null);
        assert_eq!(call["state"]["status"], "error");
        assert_eq!(call["time"]["ran"], Value::Null);
        assert!(clean_call("[]").is_none() && clean_call("{").is_none());
    }
}
