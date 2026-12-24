//! What agents really used, counted from OpenCode's session database.
//! Read-only, and only tool names, results, and times leave this module,
//! except for `recent`, which also returns one redacted line per call.

use crate::tags::Tags;
use harnesser_core::domain::ItemKind;
use harnesser_core::{redact, Core, Error, Result, Roots};
use rusqlite::{Connection, OpenFlags};
use serde::Serialize;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

pub(crate) const DAY: u64 = 86_400;

#[derive(Clone, Debug, Default, Serialize)]
pub struct Count {
    pub calls: u64,
    pub failed: u64,
    pub sessions: u64,
    /// Unix seconds.
    pub last: u64,
    /// Calls per day, oldest first.
    pub days: Vec<u32>,
    /// Median run time. Zero when unknown.
    pub typical_ms: u64,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Usage {
    /// Days covered: the window asked for, or less when history is shorter.
    pub days: u64,
    pub calls: u64,
    pub sessions: u64,
    pub tools: BTreeMap<String, Count>,
    /// Calls made from JavaScript in Code Mode, such as `server.tool`.
    pub code_mode: BTreeMap<String, Count>,
    /// Skills an agent loaded. OpenCode does not record the ones you start
    /// yourself with `/`.
    pub skills: BTreeMap<String, Count>,
    /// Agents started as subagents.
    pub agents: BTreeMap<String, Count>,
}

impl Usage {
    /// Calls to one MCP server, direct or through Code Mode. `servers` are all
    /// known ones: `a_b_c` belongs to `a-b`, not to `a`, when both exist.
    pub fn server(&self, id: &str, servers: &[&str]) -> Option<Count> {
        let id = plain_names(id);
        let mut total: Option<Count> = None;
        for (name, count) in self.code_mode.iter().chain(&self.tools) {
            let owner = match name.split_once('.') {
                Some((server, _)) => Some(plain_names(server)),
                None => servers
                    .iter()
                    .map(|server| plain_names(server))
                    .filter(|server| plain_names(name).starts_with(&format!("{server}_")))
                    .max_by_key(String::len),
            };
            if owner.as_ref() == Some(&id) {
                total.get_or_insert_with(Count::default).add(count);
            }
        }
        total
    }

    /// Counts for every known MCP server, including configured servers with
    /// zero recorded calls.
    pub fn mcps(&self, servers: &[String]) -> BTreeMap<String, Count> {
        let refs: Vec<&str> = servers.iter().map(String::as_str).collect();
        servers
            .iter()
            .map(|id| (id.clone(), self.server(id, &refs).unwrap_or_default()))
            .collect()
    }
}

fn plain_names(text: &str) -> String {
    text.replace(|ch: char| !ch.is_ascii_alphanumeric(), "_")
        .to_ascii_lowercase()
}

fn belongs_to_server(tool: &str, server: &str) -> bool {
    let server = plain_names(server);
    match tool.split_once('.') {
        Some((owner, _)) => plain_names(owner) == server,
        None => plain_names(tool).starts_with(&format!("{server}_")),
    }
}

/// MCP server or agent ids from one profile's inventory, or across the
/// catalog and every profile when `profile` is None.
pub fn inventory_ids(core: &Core, profile: Option<&str>, kind: ItemKind) -> Result<Vec<String>> {
    let mut ids = BTreeSet::new();
    match profile {
        Some(id) => {
            for item in core.inventory_for(id)?.of_kind(kind) {
                ids.insert(item.id.clone());
            }
        }
        None => {
            for item in core.inventory()?.of_kind(kind) {
                ids.insert(item.id.clone());
            }
            for summary in core.profiles()? {
                if let Ok(inventory) = core.inventory_for(&summary.id) {
                    for item in inventory.of_kind(kind) {
                        ids.insert(item.id.clone());
                    }
                }
            }
        }
    }
    Ok(ids.into_iter().collect())
}

impl Count {
    /// Sessions may overlap, so the larger number is kept, not the sum.
    pub fn add(&mut self, other: &Count) {
        self.calls += other.calls;
        self.failed += other.failed;
        self.sessions = self.sessions.max(other.sessions);
        self.last = self.last.max(other.last);
        self.typical_ms = self.typical_ms.max(other.typical_ms);
        self.days.resize(self.days.len().max(other.days.len()), 0);
        for (day, calls) in self.days.iter_mut().zip(&other.days) {
            *day += calls;
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct Call {
    pub at: u64,
    pub status: String,
    pub ms: Option<u64>,
    pub session: String,
    pub input: String,
}

/// OpenCode's database for a home folder.
pub fn database(home: &Path) -> PathBuf {
    std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".local/share"))
        .join("opencode/opencode.db")
}

/// Every database to count: OpenCode's own, and what harn kept of boxes.
pub fn databases(roots: &Roots) -> Vec<PathBuf> {
    let boxes = crate::box_usage::file(&roots.state_dir);
    let mut all = vec![database(&roots.home)];
    all.extend(Some(boxes).filter(|path| path.is_file()));
    all
}

pub(crate) fn open(database: &Path) -> Result<Connection> {
    if !database.is_file() {
        return Err(Error::InvalidInput(format!(
            "no OpenCode sessions at {}",
            database.display()
        )));
    }
    let open = Connection::open_with_flags(
        database,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(failed)?;
    open.busy_timeout(std::time::Duration::from_secs(5))
        .map_err(failed)?;
    Ok(open)
}

fn failed(err: rusqlite::Error) -> Error {
    Error::InvalidInput(format!("cannot read OpenCode's sessions: {err}"))
}

#[derive(Default)]
struct Tally {
    count: Count,
    sessions: HashSet<String>,
    times: Vec<u64>,
}

struct Row {
    session: String,
    at: u64,
    failed: bool,
    ms: Option<u64>,
}

impl Tally {
    fn add(&mut self, row: &Row, failed: bool, ms: Option<u64>, start: u64, days: usize) {
        let count = &mut self.count;
        count.calls += 1;
        count.failed += u64::from(failed);
        count.last = count.last.max(row.at);
        count.days.resize(days, 0);
        let day = (row.at.saturating_sub(start) / DAY) as usize;
        count.days[day.min(days - 1)] += 1;
        if !self.sessions.contains(&row.session) {
            self.sessions.insert(row.session.clone());
        }
        self.times.extend(ms);
    }

    fn finish(mut self) -> Count {
        self.times.sort_unstable();
        self.count.typical_ms = self
            .times
            .get(self.times.len() / 2)
            .copied()
            .unwrap_or_default();
        self.count.sessions = self.sessions.len() as u64;
        self.count
    }
}

type Tallies = BTreeMap<String, Tally>;

/// Everything counted so far for one owner.
#[derive(Default)]
struct Acc {
    tools: Tallies,
    code_mode: Tallies,
    skills: Tallies,
    agents: Tallies,
    sessions: HashSet<String>,
    calls: u64,
}

impl Acc {
    fn add(&mut self, row: &Row, name: &str, extra: Option<&str>, start: u64, days: usize) {
        self.calls += 1;
        self.sessions.insert(row.session.clone());
        let add = |to: &mut Tallies, name: String, failed: bool, ms: Option<u64>| {
            to.entry(name)
                .or_default()
                .add(row, failed, ms, start, days);
        };
        match (name, extra) {
            ("skill", Some(id)) => add(&mut self.skills, id.to_string(), row.failed, row.ms),
            ("subagent", Some(id)) => add(&mut self.agents, id.to_string(), row.failed, row.ms),
            ("execute", Some(list)) => {
                let list: Vec<Value> = serde_json::from_str(list).unwrap_or_default();
                for call in list {
                    if let Some(name) = call.get("tool").and_then(Value::as_str) {
                        let failed = call.get("status").and_then(Value::as_str) == Some("error");
                        add(&mut self.code_mode, name.to_string(), failed, None);
                    }
                }
            }
            _ => {}
        }
        add(&mut self.tools, name.to_string(), row.failed, row.ms);
    }

    fn finish(self, days: u64) -> Usage {
        let finish = |all: Tallies| {
            all.into_iter()
                .map(|(name, tally)| (name, tally.finish()))
                .collect()
        };
        Usage {
            days,
            calls: self.calls,
            sessions: self.sessions.len() as u64,
            tools: finish(self.tools),
            code_mode: finish(self.code_mode),
            skills: finish(self.skills),
            agents: finish(self.agents),
        }
    }
}

/// One profile's own counts.
#[derive(Clone, Debug, Default, Serialize)]
pub struct ProfileUsage {
    pub usage: Usage,
    /// Unix seconds of the profile's first tagged session.
    pub first_tag: u64,
    /// Top-level sessions tagged with it inside its window.
    pub sessions: u64,
}

/// Counts split by the profile each call ran under.
#[derive(Clone, Debug, Default, Serialize)]
pub struct Owned {
    pub all: Usage,
    pub profiles: BTreeMap<String, ProfileUsage>,
    /// Calls no harn profile was tagged for.
    pub other: Usage,
}

pub fn read(databases: &[PathBuf], days: u64, now: u64) -> Result<Usage> {
    read_owned(databases, days, now, &Tags::default()).map(|owned| owned.all)
}

/// Like `read`, and also per profile. A call belongs to the profile tagged
/// on its session most recently before it; a session without a tag yet
/// belongs to whoever ran its parent session then; anything else is other.
pub fn read_owned(databases: &[PathBuf], days: u64, now: u64, tags: &Tags) -> Result<Owned> {
    let open: Vec<Connection> = databases
        .iter()
        .map(|path| open(path))
        .collect::<Result<_>>()?;
    let days = days.clamp(1, 36_500);
    let asked = now.saturating_sub(days * DAY);
    let mut oldest: Option<i64> = None;
    for open in &open {
        let found: Option<i64> = open
            .query_row("SELECT min(time_created) FROM session_part", [], |row| {
                row.get(0)
            })
            .map_err(failed)?;
        oldest = oldest.into_iter().chain(found).min();
    }
    let start = asked.max(oldest.unwrap_or_default().max(0) as u64 / 1000);
    let days = now.saturating_sub(start).div_ceil(DAY).clamp(1, days);
    let start = now.saturating_sub(days * DAY);

    // Older databases or other layouts may lack parents; then none inherit.
    let parents: HashMap<String, String> = open.iter().flat_map(parent_map).collect();

    // Each profile counts from its first tag, or the window start if later.
    let mut windows: BTreeMap<String, (u64, u64, u64)> = BTreeMap::new();
    for profile in tags.0.values().flatten().map(|(_, id)| id) {
        if windows.contains_key(profile) {
            continue;
        }
        let first = tags.first(profile).unwrap_or(start);
        let from = start.max(first);
        let own_days = now.saturating_sub(from).div_ceil(DAY).clamp(1, days);
        windows.insert(
            profile.clone(),
            (first, now.saturating_sub(own_days * DAY), own_days),
        );
    }

    let owner = |session: &str, at: u64| -> Option<String> {
        let mut session = session;
        for _ in 0..32 {
            if let Some(profile) = tags.at(session, at) {
                return Some(profile.to_string());
            }
            session = parents.get(session)?;
        }
        None
    };

    let (mut all, mut other) = (Acc::default(), Acc::default());
    let mut profiles: BTreeMap<String, Acc> = BTreeMap::new();
    for open in &open {
        let mut query = open
            .prepare(
                "SELECT session_id, time_created,
                data ->> '$.name',
                data ->> '$.state.status',
                data ->> '$.time.ran',
                data ->> '$.time.completed',
                CASE data ->> '$.name'
                    WHEN 'skill' THEN data ->> '$.state.input.id'
                    WHEN 'subagent' THEN data ->> '$.state.input.agent'
                    WHEN 'execute' THEN data -> '$.state.metadata.toolCalls'
                END
             FROM session_part
             WHERE type = 'tool' AND time_created >= ?1",
            )
            .map_err(failed)?;
        let mut rows = query.query([(start * 1000) as i64]).map_err(failed)?;
        while let Some(found) = rows.next().map_err(failed)? {
            // Unexpected types count as missing, so one odd row cannot hide the rest.
            let text = |index: usize| found.get::<_, Option<String>>(index).ok().flatten();
            let number = |index: usize| {
                let value = found.get::<_, Option<f64>>(index).ok().flatten()?;
                (value > 0.0).then_some(value as u64)
            };
            let (Some(session), Some(at), Some(name)) = (text(0), number(1), text(2)) else {
                continue;
            };
            let row = Row {
                session,
                at: at / 1000,
                failed: text(3).as_deref() == Some("error"),
                ms: number(4)
                    .zip(number(5))
                    .map(|(ran, done)| done.saturating_sub(ran)),
            };
            let extra = text(6);
            all.add(&row, &name, extra.as_deref(), start, days as usize);
            match owner(&row.session, row.at) {
                Some(profile) => {
                    let (_, from, own_days) = windows[&profile];
                    profiles.entry(profile).or_default().add(
                        &row,
                        &name,
                        extra.as_deref(),
                        from,
                        own_days as usize,
                    );
                }
                None => other.add(&row, &name, extra.as_deref(), start, days as usize),
            }
        }
    }

    let profiles = windows
        .into_iter()
        .map(|(profile, (first, from, own_days))| {
            let sessions = tags
                .0
                .iter()
                .filter(|(session, list)| {
                    !parents.contains_key(*session)
                        && list.iter().any(|(at, id)| *id == profile && *at >= from)
                })
                .count() as u64;
            let usage = profiles
                .remove(&profile)
                .unwrap_or_default()
                .finish(own_days);
            let own = ProfileUsage {
                usage,
                first_tag: first,
                sessions,
            };
            (profile, own)
        })
        .collect();
    Ok(Owned {
        all: all.finish(days),
        profiles,
        other: other.finish(days),
    })
}

/// Which calls to list.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    Tool,
    CodeMode,
    Skill,
    Agent,
    Mcp,
}

/// The latest calls, newest first. Inputs are one redacted line each.
pub fn recent(databases: &[PathBuf], kind: Kind, name: &str, limit: usize) -> Result<Vec<Call>> {
    let mut calls = Vec::new();
    for database in databases {
        calls.extend(recent_in(database, kind, name, limit)?);
    }
    calls.sort_by_key(|call| std::cmp::Reverse(call.at));
    calls.truncate(limit);
    Ok(calls)
}

fn recent_in(database: &Path, kind: Kind, name: &str, limit: usize) -> Result<Vec<Call>> {
    let open = open(database)?;
    let filter = match kind {
        Kind::Tool => "data ->> '$.name' = ?1",
        Kind::Skill => "data ->> '$.name' = 'skill' AND data ->> '$.state.input.id' = ?1",
        Kind::Agent => "data ->> '$.name' = 'subagent' AND data ->> '$.state.input.agent' = ?1",
        Kind::CodeMode => {
            "data ->> '$.name' = 'execute' AND EXISTS (
                SELECT 1 FROM json_each(data, '$.state.metadata.toolCalls')
                WHERE value ->> '$.tool' = ?1)"
        }
        Kind::Mcp => "1 = 1",
    };
    let raw_limit = if kind == Kind::Mcp {
        (limit as i64 * 20).clamp(limit as i64, 2_000)
    } else {
        limit as i64
    };
    let mut query = open
        .prepare(&format!(
            "SELECT part.time_created, part.data ->> '$.state.status',
                (part.data ->> '$.time.completed') - (part.data ->> '$.time.ran'),
                session.title, part.data -> '$.state.input',
                part.data -> '$.state.metadata.toolCalls',
                part.data ->> '$.name'
             FROM (SELECT * FROM session_part WHERE type = 'tool' AND {filter}
                   ORDER BY time_created DESC LIMIT ?2) AS part
             LEFT JOIN session_v2 AS session ON session.id = part.session_id
             ORDER BY part.time_created DESC"
        ))
        .map_err(failed)?;
    let mut rows = query.query((name, raw_limit)).map_err(failed)?;
    let mut calls = Vec::new();
    while let Some(row) = rows.next().map_err(failed)? {
        let text = |index: usize| row.get::<_, Option<String>>(index).ok().flatten();
        let number = |index: usize| row.get::<_, Option<f64>>(index).ok().flatten();
        let parse = |index: usize| -> Value {
            text(index)
                .and_then(|raw| serde_json::from_str(&raw).ok())
                .unwrap_or_default()
        };
        let base = Call {
            at: number(0).unwrap_or_default() as u64 / 1000,
            status: text(1).unwrap_or_default(),
            ms: number(2).filter(|ms| *ms >= 0.0).map(|ms| ms as u64),
            session: redact::line(&text(3).unwrap_or_default()),
            input: summary(&parse(4)),
        };
        if kind == Kind::Mcp {
            let row_name = text(6).unwrap_or_default();
            if row_name == "execute" {
                for call in parse(5).as_array().into_iter().flatten() {
                    let field = |key: &str| call.get(key).and_then(Value::as_str);
                    let Some(tool) = field("tool") else {
                        continue;
                    };
                    if belongs_to_server(tool, name) {
                        calls.push(Call {
                            status: field("status").unwrap_or_default().to_string(),
                            ms: None,
                            input: summary(call.get("input").unwrap_or(&Value::Null)),
                            ..base.clone()
                        });
                    }
                }
            } else if belongs_to_server(&row_name, name) {
                calls.push(base);
            }
            continue;
        }
        if kind != Kind::CodeMode {
            calls.push(base);
            continue;
        }
        for call in parse(5).as_array().into_iter().flatten() {
            let field = |key: &str| call.get(key).and_then(Value::as_str);
            if field("tool") == Some(name) {
                calls.push(Call {
                    status: field("status").unwrap_or_default().to_string(),
                    ms: None,
                    input: summary(call.get("input").unwrap_or(&Value::Null)),
                    ..base.clone()
                });
            }
        }
    }
    calls.truncate(limit);
    Ok(calls)
}

/// One recent tool call, Code Mode inner call, skill load or subagent launch.
#[derive(Clone, Debug, Serialize)]
pub struct ActivityCall {
    pub at: u64,
    pub kind: String,
    pub name: String,
    pub status: String,
    pub ms: Option<u64>,
    pub session: String,
    pub input: String,
}

/// A call OpenCode explicitly recorded as running.
#[derive(Clone, Debug, Serialize)]
pub struct LiveCall {
    pub at: u64,
    pub session_id: String,
    pub session: String,
    pub parent_session: Option<String>,
    pub name: String,
    pub input: String,
}

fn parent_map(open: &Connection) -> HashMap<String, String> {
    open.prepare("SELECT id, parent_id FROM session_v2 WHERE parent_id IS NOT NULL")
        .and_then(|mut query| {
            let rows = query.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
            rows.collect()
        })
        .unwrap_or_default()
}

pub(crate) fn owner_of(
    session: &str,
    at: u64,
    tags: &Tags,
    parents: &HashMap<String, String>,
) -> Option<String> {
    let mut session = session;
    for _ in 0..32 {
        if let Some(profile) = tags.at(session, at) {
            return Some(profile.to_string());
        }
        session = parents.get(session)?;
    }
    None
}

/// The latest calls for one profile (or every call when `profile` is None),
/// newest first. Code Mode rows are split into the functions they called.
/// Inputs and session titles are redacted.
pub fn latest_calls(
    database: &Path,
    since: u64,
    limit: usize,
    tags: &Tags,
    profile: Option<&str>,
) -> Result<Vec<ActivityCall>> {
    let limit = limit.clamp(1, 200);
    let open = open(database)?;
    let parents = parent_map(&open);
    let raw_limit = if profile.is_some() {
        (limit * 10).clamp(limit, 1_000)
    } else {
        (limit * 2).clamp(limit, 400)
    };
    let mut query = open
        .prepare(
            "SELECT time_created, session_id,
                data ->> '$.name',
                data ->> '$.state.status',
                (data ->> '$.time.completed') - (data ->> '$.time.ran'),
                session.title, data -> '$.state.input',
                data -> '$.state.metadata.toolCalls'
             FROM (SELECT * FROM session_part
                   WHERE type = 'tool' AND time_created >= ?1
                   ORDER BY time_created DESC LIMIT ?2) AS part
             LEFT JOIN session_v2 AS session ON session.id = part.session_id
             ORDER BY part.time_created DESC",
        )
        .map_err(failed)?;
    let mut rows = query
        .query((since.saturating_mul(1000) as i64, raw_limit as i64))
        .map_err(failed)?;
    let mut calls = Vec::new();
    while let Some(row) = rows.next().map_err(failed)? {
        if calls.len() >= limit {
            break;
        }
        let text = |index: usize| row.get::<_, Option<String>>(index).ok().flatten();
        let number = |index: usize| row.get::<_, Option<f64>>(index).ok().flatten();
        let parse = |index: usize| -> Value {
            text(index)
                .and_then(|raw| serde_json::from_str(&raw).ok())
                .unwrap_or_default()
        };
        let (Some(created), Some(session_id), Some(name)) = (number(0), text(1), text(2)) else {
            continue;
        };
        let at = (created.max(0.0) as u64) / 1000;
        if let Some(wanted) = profile {
            if owner_of(&session_id, at, tags, &parents).as_deref() != Some(wanted) {
                continue;
            }
        }
        let status = text(3).unwrap_or_default();
        let ms = number(4).filter(|ms| *ms >= 0.0).map(|ms| ms as u64);
        let session = redact::line(&text(5).unwrap_or_default());
        let input = parse(6);
        let mut push = |kind: &str, call_name: String, call_status: String, ms, input: String| {
            if calls.len() < limit {
                calls.push(ActivityCall {
                    at,
                    kind: kind.to_string(),
                    name: call_name,
                    status: call_status,
                    ms,
                    session: session.clone(),
                    input,
                });
            }
        };
        match name.as_str() {
            "skill" => {
                let id = input
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or("skill")
                    .to_string();
                push("skill", id, status, ms, summary(&input));
            }
            "subagent" => {
                let id = input
                    .get("agent")
                    .and_then(Value::as_str)
                    .unwrap_or("subagent")
                    .to_string();
                push("subagent", id, status, ms, summary(&input));
            }
            "execute" => {
                let inner = parse(7);
                let list: Vec<Value> = inner.as_array().cloned().unwrap_or_default();
                if list.is_empty() {
                    push("tool", name, status, ms, summary(&input));
                }
                for call in list {
                    let Some(tool) = call.get("tool").and_then(Value::as_str) else {
                        continue;
                    };
                    let status = call
                        .get("status")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string();
                    let input = summary(call.get("input").unwrap_or(&Value::Null));
                    push("code", tool.to_string(), status, None, input);
                }
            }
            _ => push("tool", name, status, ms, summary(&input)),
        }
    }
    Ok(calls)
}

/// Calls OpenCode explicitly marks running, scoped to one profile.
pub fn live(database: &Path, tags: &Tags, profile: &str, limit: usize) -> Result<Vec<LiveCall>> {
    let limit = limit.clamp(1, 100);
    let open = open(database)?;
    let parents = parent_map(&open);
    let mut query = open
        .prepare(
            "SELECT part.time_created, part.session_id, session.title, session.parent_id,
                part.data ->> '$.name', part.data -> '$.state.input'
             FROM (SELECT * FROM session_part
                   WHERE type = 'tool' AND data ->> '$.state.status' = 'running'
                   ORDER BY time_created DESC LIMIT ?1) AS part
             LEFT JOIN session_v2 AS session ON session.id = part.session_id
             ORDER BY part.time_created DESC",
        )
        .map_err(failed)?;
    let mut rows = query.query([(limit as i64) * 10]).map_err(failed)?;
    let mut calls = Vec::new();
    while let Some(row) = rows.next().map_err(failed)? {
        if calls.len() >= limit {
            break;
        }
        let text = |index: usize| row.get::<_, Option<String>>(index).ok().flatten();
        let number = |index: usize| row.get::<_, Option<f64>>(index).ok().flatten();
        let (Some(created), Some(session_id), Some(name)) = (number(0), text(1), text(4)) else {
            continue;
        };
        let at = (created.max(0.0) as u64) / 1000;
        if owner_of(&session_id, at, tags, &parents).as_deref() != Some(profile) {
            continue;
        }
        let raw_input = text(5)
            .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
            .unwrap_or(Value::Null);
        calls.push(LiveCall {
            at,
            session_id,
            session: redact::line(&text(2).unwrap_or_default()),
            parent_session: text(3),
            name,
            input: summary(&raw_input),
        });
    }
    Ok(calls)
}

/// The part of a tool input that says what it did.
pub(crate) fn summary(input: &Value) -> String {
    const KEYS: &[&str] = &[
        "command",
        "path",
        "filePath",
        "pattern",
        "url",
        "query",
        "description",
        "id",
        "code",
    ];
    let input = match input {
        Value::String(text) => serde_json::from_str(text).unwrap_or_else(|_| input.clone()),
        input => input.clone(),
    };
    let text = KEYS
        .iter()
        .find_map(|key| input.get(key)?.as_str().map(str::to_string))
        .unwrap_or_else(|| match &input {
            Value::Null => String::new(),
            Value::String(text) => text.clone(),
            input => {
                let mut input = input.clone();
                redact::json(&mut input);
                input.to_string()
            }
        });
    // Redact before cutting, so a cut cannot hide where a secret starts.
    redact::line(&text).chars().take(300).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_800_000_000;

    fn database(name: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!("harn-{name}-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let open = Connection::open(&path).unwrap();
        open.execute_batch(
            "CREATE TABLE session_part (session_id TEXT, type TEXT, time_created INTEGER, data TEXT);
             CREATE TABLE session_v2 (id TEXT, title TEXT, parent_id TEXT);
             INSERT INTO session_v2 VALUES ('a', 'Fix the parser', NULL);",
        )
        .unwrap();
        let add = |session: &str, days_ago: u64, data: Value| {
            let at = ((NOW - days_ago * DAY - 60) * 1000) as i64;
            open.execute(
                "INSERT INTO session_part VALUES (?1, 'tool', ?2, ?3)",
                (session, at, data.to_string()),
            )
            .unwrap();
        };
        let call = |name: &str, status: &str, input: Value| {
            serde_json::json!({
                "name": name,
                "state": { "status": status, "input": input },
                "time": { "ran": 1000, "completed": 1250 },
            })
        };
        let shell = |command: &str| serde_json::json!({ "command": command });
        add(
            "a",
            0,
            call("shell", "completed", shell("deploy --token pw1")),
        );
        add("a", 1, call("shell", "error", shell("make")));
        add("b", 9, call("shell", "completed", shell("ls")));
        add("b", 90, call("shell", "completed", shell("old")));
        add(
            "a",
            2,
            call("skill", "completed", serde_json::json!({ "id": "docs" })),
        );
        add(
            "a",
            3,
            call(
                "subagent",
                "completed",
                serde_json::json!({ "agent": "coder" }),
            ),
        );
        let mut execute = call("execute", "completed", serde_json::json!({ "code": "x" }));
        execute["state"]["metadata"] = serde_json::json!({ "toolCalls": [
            { "tool": "claude-mem.search", "status": "completed", "input": { "query": "bugs" } },
            { "tool": "claude-mem.search", "status": "error" },
            { "tool": "Claude_Mem_search", "status": "completed" },
            { "tool": "fetch", "status": "completed" },
        ] });
        add("b", 4, execute);
        add("b", 5, serde_json::json!({ "name": 7, "state": "odd" }));
        path
    }

    /// Sessions `x` (top), `y` (subagent of `x`), and `z`, with calls at
    /// known times after `T`.
    fn owned_database(name: &str) -> (PathBuf, crate::tags::Tags) {
        const T: u64 = NOW - 5 * DAY;
        let path =
            std::env::temp_dir().join(format!("harn-owned-{name}-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let open = Connection::open(&path).unwrap();
        open.execute_batch(
            "CREATE TABLE session_part (session_id TEXT, type TEXT, time_created INTEGER, data TEXT);
             CREATE TABLE session_v2 (id TEXT, title TEXT, parent_id TEXT);
             INSERT INTO session_v2 VALUES ('x', '', NULL), ('y', '', 'x'), ('z', '', NULL);",
        )
        .unwrap();
        for (session, after, skill) in [
            ("x", 50, "early"),
            ("x", 150, "later"),
            ("y", 60, "child"),
            ("z", 10, "loose"),
        ] {
            let data = serde_json::json!({
                "name": "skill",
                "state": { "status": "completed", "input": { "id": skill } },
            });
            open.execute(
                "INSERT INTO session_part VALUES (?1, 'tool', ?2, ?3)",
                (session, ((T + after) * 1000) as i64, data.to_string()),
            )
            .unwrap();
        }
        let mut tags = crate::tags::Tags::default();
        tags.0.insert(
            "x".into(),
            vec![(T, "lean".to_string()), (T + 100, "slim".to_string())],
        );
        (path, tags)
    }

    #[test]
    fn calls_go_to_the_profile_running_at_the_time() {
        let (path, tags) = owned_database("at");
        let owned = read_owned(std::slice::from_ref(&path), 30, NOW, &tags).unwrap();
        let lean = &owned.profiles["lean"].usage;
        let slim = &owned.profiles["slim"].usage;
        assert!(lean.skills.contains_key("early") && !lean.skills.contains_key("later"));
        assert!(slim.skills.contains_key("later") && !slim.skills.contains_key("early"));
        // A subagent belongs to whoever ran its parent at that moment.
        assert!(lean.skills.contains_key("child"));
        assert_eq!(owned.other.calls, 1);
        assert!(owned.other.skills.contains_key("loose"));
        assert_eq!(owned.all.calls, 4);
        assert_eq!(
            owned.all.skills.len(),
            read(std::slice::from_ref(&path), 30, NOW)
                .unwrap()
                .skills
                .len()
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn profile_window_starts_at_its_first_tag() {
        let (path, tags) = owned_database("window");
        let owned = read_owned(std::slice::from_ref(&path), 30, NOW, &tags).unwrap();
        let lean = &owned.profiles["lean"];
        assert_eq!(lean.usage.days, 5);
        assert_eq!(lean.first_tag, NOW - 5 * DAY);
        // Only top-level sessions count, and `x` once.
        assert_eq!(lean.sessions, 1);
        assert_eq!(owned.profiles["slim"].sessions, 1);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn counts_every_kind_inside_the_window() {
        let path = database("usage");
        let usage = read(std::slice::from_ref(&path), 30, NOW).unwrap();
        let shell = &usage.tools["shell"];
        assert_eq!((shell.calls, shell.failed, shell.sessions), (3, 1, 2));
        assert_eq!(shell.typical_ms, 250);
        assert_eq!(shell.days.len(), 30);
        assert_eq!((shell.days[29], shell.days[28], shell.days[20]), (1, 1, 1));
        assert_eq!(shell.last, NOW - 60);
        assert_eq!(usage.skills["docs"].calls, 1);
        assert_eq!(usage.agents["coder"].calls, 1);
        assert_eq!(usage.code_mode["fetch"].calls, 1);
        let servers = ["claude", "claude-mem", "other"];
        let server = usage.server("claude-mem", &servers).unwrap();
        assert_eq!((server.calls, server.failed), (3, 1));
        assert!(usage.server("claude", &servers).is_none());
        assert!(usage.server("other", &servers).is_none());
        let listed: Vec<String> = servers.iter().map(|id| id.to_string()).collect();
        let mcps = usage.mcps(&listed);
        assert_eq!(
            (mcps["claude-mem"].calls, mcps["claude-mem"].failed),
            (3, 1)
        );
        assert_eq!(mcps["claude"].calls, 0);
        assert_eq!(mcps["other"].calls, 0);
        assert!(read(std::slice::from_ref(&path), u64::MAX, NOW).is_ok());
        assert_eq!(
            read(std::slice::from_ref(&path), 3650, NOW).unwrap().days,
            91
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn recent_calls_are_newest_first_and_redacted() {
        let path = database("recent");
        let calls = recent(std::slice::from_ref(&path), Kind::Tool, "shell", 2).unwrap();
        let inputs: Vec<&str> = calls.iter().map(|call| call.input.as_str()).collect();
        assert_eq!(inputs, ["deploy --token ***", "make"]);
        assert_eq!(calls[0].session, "Fix the parser");
        let calls = recent(
            std::slice::from_ref(&path),
            Kind::CodeMode,
            "claude-mem.search",
            9,
        )
        .unwrap();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].input, "bugs");
        let mcp = recent(std::slice::from_ref(&path), Kind::Mcp, "claude-mem", 9).unwrap();
        assert_eq!(mcp.len(), 3);
        assert_eq!(mcp[0].input, "bugs");
        assert_eq!(mcp[1].status, "error");
        assert_eq!(
            recent(std::slice::from_ref(&path), Kind::Agent, "coder", 9)
                .unwrap()
                .len(),
            1
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn a_missing_or_foreign_database_is_an_error() {
        assert!(read(&["/nonexistent/x.db".into()], 30, NOW).is_err());
        let path = std::env::temp_dir().join(format!("harn-empty-{}.db", std::process::id()));
        Connection::open(&path)
            .unwrap()
            .execute_batch("CREATE TABLE other (id TEXT)")
            .unwrap();
        assert!(read(std::slice::from_ref(&path), 30, NOW).is_err());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn latest_calls_expand_code_mode_redact_and_bound() {
        let path = database("latest");
        let tags = Tags::default();
        let calls = latest_calls(&path, NOW - 30 * DAY, 100, &tags, None).unwrap();
        assert_eq!(calls[0].kind, "tool");
        assert_eq!(calls[0].name, "shell");
        assert_eq!(calls[0].input, "deploy --token ***");
        assert_eq!(calls[0].session, "Fix the parser");
        assert_eq!(calls[0].ms, Some(250));
        assert_eq!(
            (calls[1].name.as_str(), calls[1].status.as_str()),
            ("shell", "error")
        );
        assert_eq!(
            (calls[2].kind.as_str(), calls[2].name.as_str()),
            ("skill", "docs")
        );
        assert_eq!(
            (calls[3].kind.as_str(), calls[3].name.as_str()),
            ("subagent", "coder")
        );
        let code: Vec<&ActivityCall> = calls.iter().filter(|call| call.kind == "code").collect();
        assert_eq!(code.len(), 4);
        assert_eq!(code[0].name, "claude-mem.search");
        assert_eq!(code[0].input, "bugs");
        assert_eq!(code[0].status, "completed");
        assert_eq!(code[0].ms, None);
        assert_eq!(code[1].status, "error");
        assert_eq!(code[3].name, "fetch");
        assert!(calls.iter().all(|call| call.at >= NOW - 30 * DAY));
        assert!(!calls.iter().any(|call| call.name == "old"));
        let short = latest_calls(&path, NOW - 30 * DAY, 3, &tags, None).unwrap();
        assert_eq!(short.len(), 3);
        assert_eq!(short[2].name, "docs");
        let _ = std::fs::remove_file(&path);
    }

    fn activity_database(name: &str) -> (PathBuf, Tags) {
        const T: u64 = NOW - 5 * DAY;
        let path =
            std::env::temp_dir().join(format!("harn-activity-{name}-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let open = Connection::open(&path).unwrap();
        open.execute_batch(
            "CREATE TABLE session_part (session_id TEXT, type TEXT, time_created INTEGER, data TEXT);
             CREATE TABLE session_v2 (id TEXT, title TEXT, parent_id TEXT);
             INSERT INTO session_v2 VALUES
               ('x', 'Parent', NULL), ('y', 'Child', 'x'), ('z', 'Loose', NULL);",
        )
        .unwrap();
        let add = |session: &str, at: u64, name: &str, status: &str, input: Value| {
            let data = serde_json::json!({
                "name": name,
                "state": { "status": status, "input": input },
                "time": { "ran": 1000, "completed": 1400 },
            });
            open.execute(
                "INSERT INTO session_part VALUES (?1, 'tool', ?2, ?3)",
                (session, (at * 1000) as i64, data.to_string()),
            )
            .unwrap();
        };
        add(
            "x",
            T + 10,
            "shell",
            "completed",
            serde_json::json!({ "command": "echo hi" }),
        );
        add(
            "y",
            T + 20,
            "read",
            "completed",
            serde_json::json!({ "path": "src/lib.rs" }),
        );
        add(
            "z",
            T + 30,
            "shell",
            "completed",
            serde_json::json!({ "command": "ls" }),
        );
        let mut tags = Tags::default();
        tags.0.insert("x".into(), vec![(T, "lean".to_string())]);
        (path, tags)
    }

    #[test]
    fn latest_calls_scope_to_profile_and_inherit_parent_owner() {
        let (path, tags) = activity_database("scope");
        let all = latest_calls(&path, NOW - 30 * DAY, 50, &tags, None).unwrap();
        assert_eq!(all.len(), 3);
        assert_eq!(all[0].session, "Loose");
        let lean = latest_calls(&path, NOW - 30 * DAY, 50, &tags, Some("lean")).unwrap();
        assert_eq!(lean.len(), 2);
        assert_eq!(lean[0].session, "Child");
        assert_eq!(lean[1].session, "Parent");
        assert!(latest_calls(&path, NOW - 30 * DAY, 50, &tags, Some("slim"))
            .unwrap()
            .is_empty());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn live_lists_only_explicit_running_calls_for_the_profile() {
        let (path, tags) = activity_database("live");
        let lean = live(&path, &tags, "lean", 20).unwrap();
        assert!(lean.is_empty());
        const T: u64 = NOW - 5 * DAY;
        let open = Connection::open(&path).unwrap();
        let add = |session: &str, at: u64, status: &str, command: &str| {
            let data = serde_json::json!({
                "name": "shell",
                "state": { "status": status, "input": { "command": command } },
            });
            open.execute(
                "INSERT INTO session_part VALUES (?1, 'tool', ?2, ?3)",
                (session, (at * 1000) as i64, data.to_string()),
            )
            .unwrap();
        };
        add("y", T + 40, "running", "deploy --token pw1");
        add("x", T + 50, "completed", "echo done");
        add("z", T + 60, "running", "ls");
        let lean = live(&path, &tags, "lean", 20).unwrap();
        assert_eq!(lean.len(), 1);
        assert_eq!(lean[0].session_id, "y");
        assert_eq!(lean[0].session, "Child");
        assert_eq!(lean[0].parent_session.as_deref(), Some("x"));
        assert_eq!(lean[0].name, "shell");
        assert_eq!(lean[0].input, "deploy --token ***");
        assert!(live(&path, &tags, "slim", 20).unwrap().is_empty());
        let _ = std::fs::remove_file(&path);
    }
}
