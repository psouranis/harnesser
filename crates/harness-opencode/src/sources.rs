//! Plugin source fetching and content hashing shared by the catalog and
//! per-profile overlay installers.

use harnesser_core::{Error, Result};
use std::path::{Path, PathBuf};

pub struct GitPluginSpec {
    pub name: String,
    pub url: String,
    pub branch: Option<String>,
}

pub fn fetch_plugin(source: &str) -> Result<(String, PathBuf)> {
    let stamp = harnesser_core::util::now_unix();
    let temp = std::env::temp_dir().join(format!(
        "harn-plugin-source-{}-{stamp}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.subsec_nanos())
            .unwrap_or(0)
    ));
    let _ = std::fs::remove_dir_all(&temp);
    if let Some(spec) = git_spec(source) {
        let dest = temp.join(&spec.name);
        std::fs::create_dir_all(&temp)
            .map_err(|err| Error::io(format!("create {}", temp.display()), err))?;
        let mut cmd = std::process::Command::new("git");
        cmd.arg("clone").arg("--quiet").arg("--depth").arg("1");
        if let Some(branch) = &spec.branch {
            cmd.arg("--branch").arg(branch);
        }
        cmd.arg(&spec.url).arg(&dest);
        let output = cmd
            .output()
            .map_err(|err| Error::io("run git clone", err))?;
        if !output.status.success() {
            let _ = std::fs::remove_dir_all(&dest);
            let mut retry = std::process::Command::new("git");
            retry.arg("clone").arg("--quiet").arg(&spec.url).arg(&dest);
            let out = retry
                .output()
                .map_err(|err| Error::io("run git clone", err))?;
            if !out.status.success() {
                return Err(Error::InvalidInput(format!(
                    "git clone failed: {}",
                    String::from_utf8_lossy(&out.stderr).trim()
                )));
            }
            if let Some(branch) = &spec.branch {
                let checkout = std::process::Command::new("git")
                    .args(["-C", &dest.to_string_lossy(), "checkout", branch])
                    .output()
                    .map_err(|err| Error::io("run git checkout", err))?;
                if !checkout.status.success() {
                    return Err(Error::InvalidInput(format!(
                        "git checkout failed: {}",
                        String::from_utf8_lossy(&checkout.stderr).trim()
                    )));
                }
            }
        }
        let _ = std::fs::remove_dir_all(dest.join(".git"));
        return Ok((spec.name, dest));
    }
    let package = source.split('@').next().unwrap_or(source);
    let name = if let Some(rest) = source.strip_prefix('@') {
        format!("@{}", rest.split('@').next().unwrap_or(rest))
    } else {
        package.to_string()
    };
    std::fs::create_dir_all(&temp)
        .map_err(|err| Error::io(format!("create {}", temp.display()), err))?;
    let output = std::process::Command::new("npm")
        .args(["pack", "--silent", "--pack-destination"])
        .arg(&temp)
        .arg(source)
        .output()
        .map_err(|err| Error::io("run npm pack", err))?;
    if !output.status.success() {
        return Err(Error::InvalidInput(format!(
            "npm pack failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    let tgz = std::fs::read_dir(&temp)
        .map_err(|err| Error::io(format!("read {}", temp.display()), err))?
        .flatten()
        .map(|entry| entry.path())
        .find(|path| path.extension().and_then(|ext| ext.to_str()) == Some("tgz"))
        .ok_or_else(|| Error::InvalidInput("npm pack produced no tarball".to_string()))?;
    let output = std::process::Command::new("tar")
        .args(["-xzf"])
        .arg(&tgz)
        .arg("-C")
        .arg(&temp)
        .output()
        .map_err(|err| Error::io("run tar", err))?;
    if !output.status.success() {
        return Err(Error::InvalidInput(format!(
            "tar failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    let extracted = temp.join("package");
    if !extracted.is_dir() {
        return Err(Error::InvalidInput(
            "npm package had no package/ directory".to_string(),
        ));
    }
    let dir_name = name.rsplit('/').next().unwrap_or("plugin").to_string();
    let renamed = temp.join(&dir_name);
    if renamed != extracted {
        std::fs::rename(&extracted, &renamed)
            .map_err(|err| Error::io("rename unpacked package", err))?;
    }
    Ok((dir_name, renamed))
}

pub fn git_spec(source: &str) -> Option<GitPluginSpec> {
    let (prefix_name, rest) = if let Some((name, rest)) = source.split_once("@git+") {
        (Some(name.to_string()), format!("git+{rest}"))
    } else {
        (None, source.to_string())
    };
    let (clean, branch) = match rest.split_once('#') {
        Some((left, right)) => (left.to_string(), Some(right.to_string())),
        None => (rest.clone(), None),
    };
    if let Some(repo) = clean.strip_prefix("github:") {
        let name = repo
            .rsplit('/')
            .next()
            .unwrap_or(repo)
            .trim_end_matches(".git")
            .to_string();
        return Some(GitPluginSpec {
            name: prefix_name.unwrap_or(name),
            url: format!("https://github.com/{repo}.git"),
            branch,
        });
    }
    let url = clean.strip_prefix("git+").unwrap_or(&clean).to_string();
    if url.starts_with("http://")
        || url.starts_with("https://")
        || url.starts_with("git@")
        || url.starts_with("ssh://")
    {
        let name = url
            .trim_end_matches('/')
            .rsplit('/')
            .next()
            .unwrap_or("plugin")
            .trim_end_matches(".git")
            .to_string();
        return Some(GitPluginSpec {
            name: prefix_name.unwrap_or(name),
            url,
            branch,
        });
    }
    None
}

pub fn path_hash(path: &Path) -> String {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    if path.is_file() {
        if let Ok(bytes) = std::fs::read(path) {
            bytes.hash(&mut hasher);
        }
    } else if path.is_dir() {
        let mut entries: Vec<(PathBuf, Vec<u8>)> = Vec::new();
        let mut stack = vec![path.to_path_buf()];
        while let Some(dir) = stack.pop() {
            let Ok(read) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in read.flatten() {
                let child = entry.path();
                let name = entry.file_name().to_string_lossy().to_string();
                if name == ".git" || name == "node_modules" {
                    continue;
                }
                if child.is_dir() {
                    stack.push(child);
                } else if let Ok(bytes) = std::fs::read(&child) {
                    let relative = child.strip_prefix(path).unwrap_or(&child);
                    entries.push((relative.to_path_buf(), bytes));
                }
            }
        }
        entries.sort_by(|left, right| left.0.cmp(&right.0));
        for (relative, bytes) in entries {
            relative.hash(&mut hasher);
            bytes.hash(&mut hasher);
        }
    }
    format!("{:x}", hasher.finish())
}

pub fn package_version(path: &Path) -> String {
    let manifest = if path.is_dir() {
        path.join("package.json")
    } else {
        match path.parent() {
            Some(parent) => parent.join("package.json"),
            None => return "local".to_string(),
        }
    };
    let Ok(bytes) = std::fs::read(&manifest) else {
        return "local".to_string();
    };
    serde_json::from_slice::<serde_json::Value>(&bytes)
        .ok()
        .and_then(|value| {
            value
                .get("version")
                .and_then(|v| v.as_str())
                .map(str::to_string)
        })
        .unwrap_or_else(|| "local".to_string())
}

pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 80
        && !name.starts_with('.')
        && !name.contains('/')
        && !name.contains('\\')
        && name
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.' | '@'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identifies_git_specs_and_names() {
        let spec = git_spec("github:owner/repo#main").unwrap();
        assert_eq!(spec.name, "repo");
        assert_eq!(spec.url, "https://github.com/owner/repo.git");
        assert_eq!(spec.branch.as_deref(), Some("main"));
        let named = git_spec("demo@git+https://example.com/demo.git").unwrap();
        assert_eq!(named.name, "demo");
        assert!(valid_name("caveman"));
        assert!(!valid_name("../evil"));
    }

    #[test]
    fn hashes_files_and_directories() {
        let base = std::env::temp_dir().join(format!(
            "harn-source-hash-{}-{}",
            std::process::id(),
            harnesser_core::util::now_unix()
        ));
        let _ = std::fs::remove_dir_all(&base);
        let dir = base.join("plugin");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("package.json"), r#"{"version":"1.2.3"}"#).unwrap();
        let first = path_hash(&dir);
        std::fs::write(dir.join("index.js"), "export default {}\n").unwrap();
        let second = path_hash(&dir);
        assert_ne!(first, second);
        assert_eq!(package_version(&dir), "1.2.3");
        let _ = std::fs::remove_dir_all(&base);
    }
}
