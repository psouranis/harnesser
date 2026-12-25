//! Named services and their sync state.
//!
//! A service links a profile to something that consumes it (on the homelab
//! server: T3 Code). A `services.json` under the config directory holds both
//! sides of the link: a bind (profile + listen address + token) on the machine
//! that receives syncs, and a remote (URL + token) on the machine that pushes
//! them. Tokens are secrets, so the file is private (0600) and never printed
//! by `harn service list`.

use crate::error::{Error, Result};
use crate::roots::Roots;
use crate::util::atomic_write;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::Read;
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path, PathBuf};

pub const SERVICES_FILE: &str = "services.json";
pub const SNAPSHOT_VERSION: u32 = 1;

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct Service {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub listen: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
}

pub fn file(config_dir: &Path) -> PathBuf {
    config_dir.join(SERVICES_FILE)
}

pub fn all(config_dir: &Path) -> Result<BTreeMap<String, Service>> {
    let path = file(config_dir);
    let bytes = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
        Err(err) => return Err(Error::io(format!("read {}", path.display()), err)),
    };
    serde_json::from_slice(&bytes)
        .map_err(|err| Error::json(format!("parse {}", path.display()), err))
}

pub fn save(config_dir: &Path, services: &BTreeMap<String, Service>) -> Result<()> {
    fs::create_dir_all(config_dir)
        .map_err(|err| Error::io(format!("create {}", config_dir.display()), err))?;
    let mut bytes = serde_json::to_vec_pretty(services)?;
    bytes.push(b'\n');
    atomic_write(&file(config_dir), &bytes, 0o600)?;
    let path = file(config_dir);
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600))
        .map_err(|err| Error::io(format!("chmod {}", path.display()), err))
}

pub fn validate_name(name: &str) -> Result<()> {
    if name.is_empty()
        || name.len() > 64
        || !name
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
    {
        return Err(Error::InvalidInput(format!(
            "invalid service name {name:?}: use lowercase letters, digits and hyphens"
        )));
    }
    Ok(())
}

pub fn get(config_dir: &Path, name: &str) -> Result<Option<Service>> {
    validate_name(name)?;
    Ok(all(config_dir)?.remove(name))
}

pub fn set(config_dir: &Path, name: &str, service: Service) -> Result<()> {
    validate_name(name)?;
    let mut services = all(config_dir)?;
    services.insert(name.to_string(), service);
    save(config_dir, &services)
}

pub fn remove(config_dir: &Path, name: &str) -> Result<bool> {
    validate_name(name)?;
    let mut services = all(config_dir)?;
    let removed = services.remove(name).is_some();
    if removed {
        save(config_dir, &services)?;
    }
    Ok(removed)
}

pub fn new_token() -> Result<String> {
    let mut bytes = [0u8; 32];
    File::open("/dev/urandom")
        .and_then(|mut file| file.read_exact(&mut bytes))
        .map_err(|err| Error::io("read /dev/urandom", err))?;
    let mut token = String::with_capacity(64);
    for byte in bytes {
        let _ = write!(&mut token, "{byte:02x}");
    }
    Ok(token)
}

pub fn constant_time_eq(left: &str, right: &str) -> bool {
    let left = left.as_bytes();
    let right = right.as_bytes();
    if left.len() != right.len() {
        return false;
    }
    let mut diff = 0u8;
    for (a, b) in left.iter().zip(right) {
        diff |= a ^ b;
    }
    diff == 0
}

/// A complete copy of the catalog and profiles, as hex-encoded file contents.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Snapshot {
    pub version: u32,
    #[serde(default)]
    pub catalog: BTreeMap<String, String>,
    #[serde(default)]
    pub profiles: BTreeMap<String, String>,
}

impl Snapshot {
    pub fn collect(roots: &Roots) -> Result<Self> {
        let mut catalog = BTreeMap::new();
        collect_dir(&roots.catalog_dir, Path::new(""), &mut catalog)?;
        let mut profiles = BTreeMap::new();
        collect_dir(&roots.profiles_dir, Path::new(""), &mut profiles)?;
        Ok(Self {
            version: SNAPSHOT_VERSION,
            catalog,
            profiles,
        })
    }

    pub fn file_count(&self) -> usize {
        self.catalog.len() + self.profiles.len()
    }

    /// Write the snapshot into the catalog and profiles directories. Only
    /// files whose contents changed are rewritten; stale files are removed.
    /// Returns how many files were created, updated or removed.
    pub fn apply(&self, roots: &Roots) -> Result<usize> {
        if self.version != SNAPSHOT_VERSION {
            return Err(Error::InvalidInput(format!(
                "unsupported snapshot version {}",
                self.version
            )));
        }
        let catalog = decode_tree(&self.catalog)?;
        let profiles = decode_tree(&self.profiles)?;
        Ok(apply_tree(&roots.catalog_dir, &catalog)? + apply_tree(&roots.profiles_dir, &profiles)?)
    }
}

fn collect_dir(root: &Path, relative: &Path, out: &mut BTreeMap<String, String>) -> Result<()> {
    if !root.is_dir() {
        return Err(Error::InvalidInput(format!(
            "{} is not a directory",
            root.display()
        )));
    }
    let mut entries: Vec<_> = fs::read_dir(root)
        .map_err(|err| Error::io(format!("read {}", root.display()), err))?
        .collect::<std::result::Result<_, _>>()
        .map_err(|err| Error::io(format!("read {}", root.display()), err))?;
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let name = entry.file_name();
        let path = entry.path();
        let rel = relative.join(&name);
        let kind = entry
            .file_type()
            .map_err(|err| Error::io(format!("stat {}", path.display()), err))?;
        if kind.is_dir() {
            collect_dir(&path, &rel, out)?;
        } else if kind.is_file() {
            let bytes = fs::read(&path)
                .map_err(|err| Error::io(format!("read {}", path.display()), err))?;
            let key = rel
                .components()
                .map(|part| part.as_os_str().to_string_lossy())
                .collect::<Vec<_>>()
                .join("/");
            out.insert(key, hex_encode(&bytes));
        }
        // Symlinks and special files are not part of the portable copy.
    }
    Ok(())
}

fn decode_tree(files: &BTreeMap<String, String>) -> Result<BTreeMap<PathBuf, Vec<u8>>> {
    let mut out = BTreeMap::new();
    let mut total = 0usize;
    for (key, value) in files {
        let rel = safe_relative(key)?;
        let bytes = hex_decode(value)
            .map_err(|message| Error::InvalidInput(format!("{key}: {message}")))?;
        total = total.saturating_add(bytes.len());
        if total > 64 * 1024 * 1024 {
            return Err(Error::InvalidInput("snapshot is larger than 64 MiB".into()));
        }
        out.insert(rel, bytes);
    }
    Ok(out)
}

fn safe_relative(key: &str) -> Result<PathBuf> {
    if key.is_empty() || key.contains('\\') {
        return Err(Error::UnsafePath(format!("{key:?}")));
    }
    let path = Path::new(key);
    if path.is_absolute() {
        return Err(Error::UnsafePath(format!("{key:?}")));
    }
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Normal(part) => out.push(part),
            _ => return Err(Error::UnsafePath(format!("{key:?}"))),
        }
    }
    if out.as_os_str().is_empty() {
        return Err(Error::UnsafePath(format!("{key:?}")));
    }
    Ok(out)
}

fn apply_tree(dest: &Path, files: &BTreeMap<PathBuf, Vec<u8>>) -> Result<usize> {
    fs::create_dir_all(dest).map_err(|err| Error::io(format!("create {}", dest.display()), err))?;
    let mut changed = 0;
    for (rel, bytes) in files {
        ensure_no_symlink_parents(dest, rel)?;
        let path = dest.join(rel);
        if fs::read(&path).ok().as_deref() == Some(bytes.as_slice()) {
            continue;
        }
        atomic_write(&path, bytes, 0o644)?;
        changed += 1;
    }
    let desired: BTreeSet<&Path> = files.keys().map(PathBuf::as_path).collect();
    let mut stale = Vec::new();
    collect_relative_files(dest, Path::new(""), &mut stale)?;
    for rel in stale {
        if !desired.contains(rel.as_path()) {
            let path = dest.join(&rel);
            let meta = fs::symlink_metadata(&path)
                .map_err(|err| Error::io(format!("stat {}", path.display()), err))?;
            if meta.file_type().is_symlink() || meta.is_file() {
                fs::remove_file(&path)
                    .map_err(|err| Error::io(format!("remove {}", path.display()), err))?;
                changed += 1;
            }
        }
    }
    remove_empty_dirs(dest)?;
    Ok(changed)
}

fn ensure_no_symlink_parents(dest: &Path, rel: &Path) -> Result<()> {
    let mut current = dest.to_path_buf();
    let parent = rel.parent().unwrap_or_else(|| Path::new(""));
    for component in parent.components() {
        if let Component::Normal(part) = component {
            current.push(part);
            if let Ok(meta) = fs::symlink_metadata(&current) {
                if meta.file_type().is_symlink() {
                    return Err(Error::UnsafePath(format!(
                        "{} is a symlink",
                        current.display()
                    )));
                }
            }
        }
    }
    Ok(())
}

fn collect_relative_files(root: &Path, relative: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
    let entries = match fs::read_dir(root) {
        Ok(entries) => entries,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(Error::io(format!("read {}", root.display()), err)),
    };
    for entry in entries {
        let entry = entry.map_err(|err| Error::io(format!("read {}", root.display()), err))?;
        let rel = relative.join(entry.file_name());
        let path = entry.path();
        let kind = entry
            .file_type()
            .map_err(|err| Error::io(format!("stat {}", path.display()), err))?;
        if kind.is_dir() {
            collect_relative_files(&path, &rel, out)?;
        } else {
            out.push(rel);
        }
    }
    Ok(())
}

fn remove_empty_dirs(root: &Path) -> Result<()> {
    let entries = match fs::read_dir(root) {
        Ok(entries) => entries,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(Error::io(format!("read {}", root.display()), err)),
    };
    for entry in entries {
        let entry = entry.map_err(|err| Error::io(format!("read {}", root.display()), err))?;
        let path = entry.path();
        let kind = entry
            .file_type()
            .map_err(|err| Error::io(format!("stat {}", path.display()), err))?;
        if kind.is_dir() {
            remove_empty_dirs(&path)?;
            if fs::read_dir(&path)
                .map(|mut entries| entries.next().is_none())
                .unwrap_or(false)
            {
                let _ = fs::remove_dir(&path);
            }
        }
    }
    Ok(())
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

fn hex_decode(value: &str) -> std::result::Result<Vec<u8>, String> {
    if value.len() % 2 != 0 {
        return Err("odd hex length".into());
    }
    let mut out = Vec::with_capacity(value.len() / 2);
    let bytes = value.as_bytes();
    for pair in bytes.chunks_exact(2) {
        let high = hex_digit(pair[0]).ok_or_else(|| "invalid hex digit".to_string())?;
        let low = hex_digit(pair[1]).ok_or_else(|| "invalid hex digit".to_string())?;
        out.push((high << 4) | low);
    }
    Ok(out)
}

fn hex_digit(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT: AtomicU64 = AtomicU64::new(0);

    fn temp(prefix: &str) -> PathBuf {
        let id = NEXT.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!(
            "harn-services-{prefix}-{}-{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn services_file_is_private_and_round_trips() {
        let config = temp("config");
        let service = Service {
            profile: Some("server".into()),
            listen: Some("0.0.0.0:8095".into()),
            token: Some(new_token().unwrap()),
            ..Service::default()
        };
        set(&config, "t3code", service).unwrap();
        let mode = fs::metadata(file(&config)).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        let loaded = get(&config, "t3code").unwrap().unwrap();
        assert_eq!(loaded.profile.as_deref(), Some("server"));
        assert_eq!(loaded.token.as_ref().unwrap().len(), 64);
        assert!(remove(&config, "t3code").unwrap());
        assert!(get(&config, "t3code").unwrap().is_none());
        let _ = fs::remove_dir_all(&config);
    }

    #[test]
    fn tokens_are_random_and_compare_constant_time() {
        let a = new_token().unwrap();
        let b = new_token().unwrap();
        assert_ne!(a, b);
        assert!(constant_time_eq(&a, &a));
        assert!(!constant_time_eq(&a, &b));
        assert!(!constant_time_eq(&a, &a[..a.len() - 1]));
    }

    #[test]
    fn snapshot_round_trips_and_prunes_stale_files() {
        let source = temp("source");
        let target = temp("target");
        let sroots = Roots::for_home(&source);
        let troots = Roots::for_home(&target);
        fs::create_dir_all(sroots.catalog_dir.join("plugins/p")).unwrap();
        fs::create_dir_all(&sroots.profiles_dir).unwrap();
        fs::write(sroots.catalog_dir.join("opencode.json"), b"{}").unwrap();
        fs::write(sroots.catalog_dir.join("plugins/p/a.txt"), b"hello").unwrap();
        fs::write(
            sroots.profiles_dir.join("server.json"),
            b"{\"harness\":\"opencode\"}",
        )
        .unwrap();

        let snapshot = Snapshot::collect(&sroots).unwrap();
        assert_eq!(snapshot.apply(&troots).unwrap(), 3);
        assert_eq!(
            fs::read(troots.catalog_dir.join("plugins/p/a.txt")).unwrap(),
            b"hello"
        );
        assert_eq!(snapshot.apply(&troots).unwrap(), 0);

        fs::write(troots.catalog_dir.join("stale.txt"), b"old").unwrap();
        fs::remove_file(sroots.catalog_dir.join("opencode.json")).unwrap();
        fs::write(sroots.profiles_dir.join("server.json"), b"changed").unwrap();
        let changed = Snapshot::collect(&sroots).unwrap();
        assert_eq!(changed.apply(&troots).unwrap(), 3);
        assert!(!troots.catalog_dir.join("stale.txt").exists());
        assert!(!troots.catalog_dir.join("opencode.json").exists());
        assert_eq!(
            fs::read(troots.profiles_dir.join("server.json")).unwrap(),
            b"changed"
        );
        let _ = fs::remove_dir_all(&source);
        let _ = fs::remove_dir_all(&target);
    }

    #[test]
    fn snapshot_refuses_unsafe_paths_and_bad_hex() {
        let target = temp("unsafe");
        let roots = Roots::for_home(&target);
        let mut snapshot = Snapshot {
            version: SNAPSHOT_VERSION,
            catalog: BTreeMap::new(),
            profiles: BTreeMap::new(),
        };
        snapshot.catalog.insert("../escape".into(), "00".into());
        assert!(matches!(snapshot.apply(&roots), Err(Error::UnsafePath(_))));
        snapshot.catalog.clear();
        snapshot.catalog.insert("/abs".into(), "00".into());
        assert!(matches!(snapshot.apply(&roots), Err(Error::UnsafePath(_))));
        snapshot.catalog.clear();
        snapshot.catalog.insert("ok".into(), "zz".into());
        assert!(matches!(
            snapshot.apply(&roots),
            Err(Error::InvalidInput(_))
        ));
        let _ = fs::remove_dir_all(&target);
    }
}
