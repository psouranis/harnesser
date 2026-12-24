//! OpenCode's saved logins: API keys, and browser sign-ins with a token that
//! expires. OpenCode renews those; harn only asks it to.

use crate::usage;
use harnesser_core::gate::{Auth, Key, Login};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime};

/// Less than this left, and a token is renewed first. OpenCode itself renews
/// one with less than five minutes left, so asking then has an effect.
const MARGIN: Duration = Duration::from_secs(60);
/// How long a renewal may take, and how long to wait after one that failed.
const RENEWAL: Duration = Duration::from_secs(45);

/// Where a sign-in is good for the addresses harn sends it to.
const CONSOLES: [&str; 2] = ["https://opencode.ai/console", "https://console.opencode.ai"];

struct Saved {
    auth: Auth,
    /// Unix time in milliseconds; `None` for one that does not expire.
    expires: Option<u64>,
}

impl Saved {
    fn lasts(&self, margin: Duration) -> bool {
        let now = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap_or_default();
        self.expires
            .is_none_or(|at| Duration::from_millis(at) > now + margin)
    }
}

/// When a renewal was last tried. Shared, because providers share logins.
pub type LastTry = Arc<Mutex<Option<Instant>>>;

/// The login OpenCode has saved for the first of `integrations` with one.
pub fn saved(
    database: &Path,
    integrations: &'static [&'static str],
    last_try: &LastTry,
) -> Option<Login> {
    login(database, integrations, last_try, renew)
}

fn login(
    database: &Path,
    integrations: &'static [&'static str],
    last_try: &LastTry,
    renew: impl Fn() + Send + Sync + 'static,
) -> Option<Login> {
    let database: PathBuf = database.to_path_buf();
    let find = move || integrations.iter().find_map(|id| read(&database, id));
    find()?;
    let last_try = Arc::clone(last_try);
    Some(Arc::new(move || {
        let current = find()?;
        if current.lasts(MARGIN) {
            return Some(current.auth);
        }
        // One at a time; the others find the renewed one.
        let mut last_try = last_try.lock().unwrap_or_else(PoisonError::into_inner);
        let mut current = find()?;
        if !current.lasts(MARGIN) && last_try.is_none_or(|at| at.elapsed() > RENEWAL) {
            renew();
            *last_try = Some(Instant::now());
            current = find()?;
        }
        current.lasts(Duration::ZERO).then_some(current.auth)
    }))
}

/// The login OpenCode would use for `integration`.
fn read(database: &Path, integration: &str) -> Option<Saved> {
    let value: String = usage::open(database)
        .ok()?
        .query_row(
            "SELECT value FROM credential WHERE integration_id = ?1
             ORDER BY active DESC, time_created DESC, id DESC LIMIT 1",
            [integration],
            |row| row.get(0),
        )
        .ok()?;
    let value: Value = serde_json::from_str(&value).ok()?;
    let text = |name: &str| value.get(name)?.as_str();
    let (key, expires) = match text("type")? {
        "key" => (text("key")?, None),
        "oauth" => {
            let at = value.get("expires")?.as_u64()?;
            (text("access")?, Some(at).filter(|at| *at != 0))
        }
        _ => return None,
    };
    let about = |name: &str| value.get("metadata")?.get(name)?.as_str();
    if about("server").is_some_and(|url| !CONSOLES.contains(&url.trim_end_matches('/'))) {
        return None;
    }
    let workspace = about("orgID").and_then(Key::new);
    Some(Saved {
        auth: Auth {
            key: Some(Key::new(key)?),
            headers: workspace
                .map(|id| ("x-opencode-org-id".to_string(), id))
                .into_iter()
                .collect(),
        },
        expires,
    })
}

/// Starts a private OpenCode outside the box, which renews its logins as it
/// loads. It runs in `/`, so that no project's config applies.
fn renew() {
    let mut command = Command::new(crate::launch::program());
    command
        .args(["models", "--standalone"])
        .current_dir("/")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    for name in [
        "OPENCODE_CONFIG",
        "OPENCODE_CONFIG_DIR",
        "OPENCODE_CONFIG_CONTENT",
    ] {
        command.env_remove(name);
    }
    let Ok(mut child) = command.spawn() else {
        return;
    };
    let start = Instant::now();
    while start.elapsed() < RENEWAL {
        if !matches!(child.try_wait(), Ok(None)) {
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use rusqlite::Connection;
    use std::fs;
    use std::sync::atomic::{AtomicU32, Ordering};

    /// OpenCode's database in `home`, with these logins.
    pub(crate) fn database(home: &Path, logins: &[(&str, &str, Option<i64>, i64)]) -> PathBuf {
        let path = home.join(".local/share/opencode/opencode.db");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let open = Connection::open(&path).unwrap();
        open.execute_batch(
            "CREATE TABLE credential (id TEXT PRIMARY KEY, integration_id TEXT, value TEXT,
             active INTEGER, time_created INTEGER)",
        )
        .unwrap();
        for (at, (integration, value, active, created)) in logins.iter().enumerate() {
            open.execute(
                "INSERT INTO credential VALUES (?1, ?2, ?3, ?4, ?5)",
                (format!("cred_{at}"), integration, value, active, created),
            )
            .unwrap();
        }
        path
    }

    struct Home(PathBuf);

    impl Home {
        fn new(name: &str) -> Self {
            let home =
                std::env::temp_dir().join(format!("harn-login-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&home);
            Self(home)
        }
    }

    impl Drop for Home {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn in_seconds(seconds: i64) -> i64 {
        let now = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap();
        (now.as_secs() as i64 + seconds) * 1000
    }

    fn sign_in(token: &str, expires: i64) -> String {
        format!(
            r#"{{"type":"oauth","access":"{token}","refresh":"never-sent","expires":{expires},
               "metadata":{{"server":"https://opencode.ai/console","orgID":"wrk_1"}}}}"#
        )
    }

    #[test]
    fn the_login_opencode_would_use_is_the_one_sent() {
        let home = Home::new("active");
        let other_server = r#"{"type":"oauth","access":"x","expires":0,
            "metadata":{"server":"https://console.example.com"}}"#;
        let database = database(
            &home.0,
            &[
                ("opencode", r#"{"type":"key","key":"off"}"#, Some(0), 9),
                ("opencode", r#"{"type":"key","key":"active"}"#, Some(1), 5),
                ("opencode", r#"{"type":"key","key":"unset"}"#, None, 10),
                ("signed-in", &sign_in("token", in_seconds(600)), Some(1), 1),
                ("elsewhere", other_server, Some(1), 1),
                ("external", r#"{"type":"external"}"#, Some(1), 1),
                (
                    "refused",
                    r#"{"type":"oauth","access":"","expires":0}"#,
                    Some(1),
                    1,
                ),
            ],
        );
        let never = || panic!("nothing to renew");
        let auth =
            |ids: &'static [&'static str]| login(&database, ids, &LastTry::default(), never)?();
        let key = auth(&["missing", "opencode"]).unwrap();
        assert_eq!(key.key, Key::new("active"));
        assert!(key.headers.is_empty());
        let token = auth(&["signed-in"]).unwrap();
        assert_eq!(token.key, Key::new("token"));
        let workspace = Key::new("wrk_1").unwrap();
        assert_eq!(token.headers, [("x-opencode-org-id".into(), workspace)]);
        for id in [&["missing"], &["elsewhere"], &["external"], &["refused"]] {
            assert!(auth(id).is_none(), "{id:?}");
        }
        assert!(saved(&home.0.join("no.db"), &["opencode"], &LastTry::default()).is_none());
    }

    #[test]
    fn a_token_about_to_expire_is_renewed_once() {
        let home = Home::new("renew");
        let database = database(
            &home.0,
            &[
                ("works", &sign_in("old", in_seconds(30)), Some(1), 1),
                ("soon", &sign_in("soon", in_seconds(30)), Some(1), 1),
                ("late", &sign_in("late", in_seconds(-30)), Some(1), 1),
            ],
        );
        let tries = Arc::new(AtomicU32::new(0));
        let (path, count) = (database.clone(), Arc::clone(&tries));
        let works = login(&database, &["works"], &LastTry::default(), move || {
            count.fetch_add(1, Ordering::SeqCst);
            Connection::open(&path)
                .unwrap()
                .execute(
                    "UPDATE credential SET value = ?1 WHERE integration_id = 'works'",
                    [sign_in("new", in_seconds(3600))],
                )
                .unwrap();
        })
        .unwrap();
        let calls: Vec<_> = (0..4)
            .map(|_| {
                let works = Arc::clone(&works);
                std::thread::spawn(move || works().unwrap().key)
            })
            .collect();
        for call in calls {
            assert_eq!(call.join().unwrap(), Key::new("new"));
        }
        assert_eq!(tries.load(Ordering::SeqCst), 1);

        // OpenCode could not renew it: use what is left, then stop, and do
        // not start OpenCode again for every call.
        for (id, left) in [(&["soon"], Key::new("soon")), (&["late"], None)] {
            let tries = Arc::new(AtomicU32::new(0));
            let count = Arc::clone(&tries);
            let fails = login(&database, id, &LastTry::default(), move || {
                count.fetch_add(1, Ordering::SeqCst);
            })
            .unwrap();
            for _ in 0..3 {
                assert_eq!(fails().and_then(|auth| auth.key), left, "{id:?}");
            }
            assert_eq!(tries.load(Ordering::SeqCst), 1);
        }
    }
}
