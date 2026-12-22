use crate::domain::RunningState;
use crate::error::{Error, Result};
use crate::util::{atomic_write, pid_alive, remove_any};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

#[derive(Clone, Debug)]
pub struct StateStore {
    dir: PathBuf,
}

impl StateStore {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    pub fn write(&self, state: &RunningState) -> Result<()> {
        fs::create_dir_all(&self.dir)
            .map_err(|err| Error::io(format!("create {}", self.dir.display()), err))?;
        let path = self.path(&state.profile);
        let contents = serde_json::to_vec_pretty(state)?;
        let mut contents = contents;
        contents.push(b'\n');
        atomic_write(&path, &contents, 0o644)
    }

    pub fn read(&self, profile: &str) -> Result<Option<RunningState>> {
        let path = self.path(profile);
        match fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map(Some)
                .map_err(|err| Error::json(format!("parse {}", path.display()), err)),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(Error::io(format!("read {}", path.display()), err)),
        }
    }

    pub fn list(&self) -> Result<Vec<RunningState>> {
        let mut states = Vec::new();
        let entries = match fs::read_dir(&self.dir) {
            Ok(entries) => entries,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(states),
            Err(err) => return Err(Error::io(format!("read {}", self.dir.display()), err)),
        };
        for entry in entries {
            let entry =
                entry.map_err(|err| Error::io(format!("read {}", self.dir.display()), err))?;
            if entry.path().extension().and_then(|ext| ext.to_str()) != Some("json") {
                continue;
            }
            let bytes = fs::read(entry.path())
                .map_err(|err| Error::io(format!("read {}", entry.path().display()), err))?;
            if let Ok(state) = serde_json::from_slice::<RunningState>(&bytes) {
                states.push(state);
            }
        }
        states.sort_by(|left, right| left.profile.cmp(&right.profile));
        Ok(states)
    }

    pub fn remove(&self, profile: &str) -> Result<()> {
        remove_any(&self.path(profile))
    }

    pub fn cleanup_stale(&self) -> Result<Vec<String>> {
        let mut removed = Vec::new();
        for state in self.list()? {
            if !pid_alive(state.pid) {
                self.remove(&state.profile)?;
                removed.push(state.profile);
            }
        }
        Ok(removed)
    }

    fn path(&self, profile: &str) -> PathBuf {
        self.dir.join(format!("{profile}.json"))
    }
}

pub struct LockGuard {
    path: PathBuf,
    pid: u32,
}

impl LockGuard {
    /// Acquire locks for several profiles in a stable order so concurrent
    /// two-profile operations cannot deadlock each other.
    pub fn acquire_all(dir: &Path, profiles: &[&str]) -> Result<Vec<Self>> {
        let mut ids: Vec<&str> = profiles.to_vec();
        ids.sort_unstable();
        ids.dedup();
        let mut guards = Vec::with_capacity(ids.len());
        for id in ids {
            guards.push(Self::acquire(dir, id)?);
        }
        Ok(guards)
    }

    pub fn acquire(dir: &Path, profile: &str) -> Result<Self> {
        fs::create_dir_all(dir)
            .map_err(|err| Error::io(format!("create {}", dir.display()), err))?;
        let path = dir.join(format!("{profile}.lock"));
        let pid = std::process::id();
        for _ in 0..40 {
            match OpenOptions::new().create_new(true).write(true).open(&path) {
                Ok(mut file) => {
                    let _ = write!(file, "{pid}");
                    return Ok(Self { path, pid });
                }
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                    let holder = fs::read_to_string(&path)
                        .ok()
                        .and_then(|text| text.trim().parse::<u32>().ok());
                    match holder {
                        Some(holder) if pid_alive(holder) => {
                            return Err(Error::Locked(profile.to_string()))
                        }
                        _ => {
                            let _ = fs::remove_file(&path);
                        }
                    }
                }
                Err(err) => {
                    return Err(Error::io(format!("create {}", path.display()), err));
                }
            }
            thread::sleep(Duration::from_millis(25));
        }
        Err(Error::Locked(profile.to_string()))
    }
}

impl Drop for LockGuard {
    fn drop(&mut self) {
        if let Ok(text) = fs::read_to_string(&self.path) {
            if text.trim() == self.pid.to_string() {
                let _ = fs::remove_file(&self.path);
            }
        }
    }
}
