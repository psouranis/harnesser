//! Which profile belongs to which folder, kept in `config.json`.

use crate::error::{Error, Result};
use crate::util::atomic_write;
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

const KEY: &str = "folders";

fn file(config_dir: &Path) -> PathBuf {
    config_dir.join("config.json")
}

fn read(config_dir: &Path) -> Result<Map<String, Value>> {
    let path = file(config_dir);
    let bytes = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Map::new()),
        Err(err) => return Err(Error::io(format!("read {}", path.display()), err)),
    };
    serde_json::from_slice(&bytes)
        .map_err(|err| Error::json(format!("parse {}", path.display()), err))
}

pub fn all(config_dir: &Path) -> Result<BTreeMap<String, String>> {
    let config = read(config_dir)?;
    let links = config.get(KEY).and_then(Value::as_object);
    Ok(links
        .into_iter()
        .flatten()
        .filter_map(|(folder, id)| Some((folder.clone(), id.as_str()?.to_string())))
        .collect())
}

fn write(config_dir: &Path, links: &BTreeMap<String, String>) -> Result<()> {
    let mut config = read(config_dir)?;
    if links.is_empty() {
        config.remove(KEY);
    } else {
        config.insert(KEY.to_string(), serde_json::to_value(links)?);
    }
    let mut bytes = serde_json::to_vec_pretty(&config)?;
    bytes.push(b'\n');
    atomic_write(&file(config_dir), &bytes, 0o644)
}

fn name(folder: &Path) -> String {
    fs::canonicalize(folder)
        .unwrap_or_else(|_| folder.to_path_buf())
        .display()
        .to_string()
}

/// Links a folder to a profile, or unlinks it.
pub fn set(config_dir: &Path, folder: &Path, profile: Option<&str>) -> Result<()> {
    let mut links = all(config_dir)?;
    match profile {
        Some(id) => links.insert(name(folder), id.to_string()),
        None => links.remove(&name(folder)),
    };
    write(config_dir, &links)
}

/// Keeps links pointing at a renamed profile; drops those of a deleted one.
pub fn rename(config_dir: &Path, old: &str, new: Option<&str>) -> Result<()> {
    let mut links = all(config_dir)?;
    let before = links.clone();
    links.retain(|_, id| {
        if id != old {
            return true;
        }
        if let Some(new) = new {
            *id = new.to_string();
        }
        new.is_some()
    });
    if links == before {
        return Ok(());
    }
    write(config_dir, &links)
}

/// The linked folder at or above `folder`, and its profile. A git worktree
/// counts as its main checkout, wherever it lives on disk.
pub fn find(config_dir: &Path, folder: &Path) -> Result<Option<(PathBuf, String)>> {
    let links = all(config_dir)?;
    let start = PathBuf::from(name(folder));
    let above = |start: &Path| {
        start.ancestors().find_map(|at| {
            let id = links.get(&at.display().to_string())?;
            Some((at.to_path_buf(), id.clone()))
        })
    };
    Ok(above(&start).or_else(|| above(&main_checkout(&start)?)))
}

fn main_checkout(folder: &Path) -> Option<PathBuf> {
    let text = folder
        .ancestors()
        .find_map(|at| fs::read_to_string(at.join(".git")).ok())?;
    let git = PathBuf::from(text.trim().strip_prefix("gitdir:")?.trim());
    // <main>/.git/worktrees/<name>
    let shared = git.parent()?;
    (shared.file_name()? == "worktrees")
        .then(|| shared.parent()?.parent().map(Path::to_path_buf))?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nearest_folder_wins_and_worktrees_follow_their_repo() {
        let temp = std::env::temp_dir().join(format!("harn-folders-{}", std::process::id()));
        let _ = fs::remove_dir_all(&temp);
        let (config, repo) = (temp.join("config"), temp.join("repo"));
        let tree = temp.join("trees/fix");
        for dir in [&config, &repo.join("src/deep"), &tree] {
            fs::create_dir_all(dir).unwrap();
        }
        let git = repo.join(".git/worktrees/fix");
        fs::write(tree.join(".git"), format!("gitdir: {}\n", git.display())).unwrap();
        fs::write(config.join("config.json"), r#"{ "theme": "nord" }"#).unwrap();

        let id = |folder: &Path| find(&config, folder).unwrap().map(|(_, id)| id);
        assert_eq!(id(&repo), None);
        set(&config, &repo, Some("lean")).unwrap();
        set(&config, &repo.join("src"), Some("full")).unwrap();
        assert_eq!(id(&repo).as_deref(), Some("lean"));
        assert_eq!(id(&repo.join("src/deep")).as_deref(), Some("full"));
        assert_eq!(id(&tree).as_deref(), Some("lean"));
        assert_eq!(id(&temp), None);

        rename(&config, "lean", Some("slim")).unwrap();
        assert_eq!(id(&repo).as_deref(), Some("slim"));
        rename(&config, "slim", None).unwrap();
        assert_eq!(id(&repo), None);
        set(&config, &repo.join("src"), None).unwrap();
        let text = fs::read_to_string(config.join("config.json")).unwrap();
        assert!(text.contains("nord") && !text.contains("folders"), "{text}");
        let _ = fs::remove_dir_all(&temp);
    }
}
