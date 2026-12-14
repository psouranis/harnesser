//! Per-profile plugin prompt overrides.
//!
//! An override is applied by rewriting the injection source inside the
//! profile's pinned plugin copy (see `packages::store`). Upstream packages are
//! never touched and nothing is injected at runtime: the plugin keeps reading
//! its own file, so no harnesser code runs inside a session. `clear` restores
//! the original bytes saved with the override.

use harnesser_core::{Core, Error, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Override {
    pub profile: String,
    /// Literal marker the injected text contains, e.g. "PONYTAIL MODE ACTIVE".
    pub r#match: String,
    pub text: String,
    pub plugin: String,
    #[serde(default)]
    pub source_path: String,
    #[serde(default)]
    pub source_hash: String,
    #[serde(default)]
    pub version: String,
    /// The file's contents before the override, kept so clear() restores it.
    #[serde(default)]
    pub original: String,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct Overrides {
    #[serde(default)]
    pub overrides: Vec<Override>,
}

pub fn file(core: &Core) -> PathBuf {
    core.roots().config_dir.join("plugin-overrides.json")
}

pub fn load(core: &Core) -> Overrides {
    let Ok(bytes) = std::fs::read(file(core)) else {
        return Overrides::default();
    };
    serde_json::from_slice(&bytes).unwrap_or_default()
}

pub fn save(core: &Core, overrides: &Overrides) -> Result<()> {
    let bytes =
        serde_json::to_vec_pretty(overrides).map_err(|err| Error::InvalidInput(err.to_string()))?;
    harnesser_core::util::atomic_write(&file(core), &bytes, 0o644)
        .map_err(|err| Error::io("write plugin-overrides.json", std::io::Error::other(err)))
}

pub fn set(core: &Core, value: Override) -> Result<()> {
    let mut all = load(core);
    all.overrides
        .retain(|entry| !(entry.profile == value.profile && entry.plugin == value.plugin));
    all.overrides.push(value);
    save(core, &all)
}

pub fn clear(core: &Core, profile: &str, plugin: &str) -> Result<()> {
    let mut all = load(core);
    let restore: Vec<Override> = all
        .overrides
        .iter()
        .filter(|entry| entry.profile == profile && entry.plugin == plugin)
        .cloned()
        .collect();
    for entry in restore {
        if !entry.original.is_empty() && !entry.source_path.is_empty() {
            let _ = harnesser_core::util::atomic_write(
                Path::new(&entry.source_path),
                entry.original.as_bytes(),
                0o644,
            );
        }
    }
    all.overrides
        .retain(|entry| !(entry.profile == profile && entry.plugin == plugin));
    save(core, &all)
}

/// Hash of the file that produces a plugin's injected text, when it can be
/// located (ponytail: skills/ponytail/SKILL.md). Used to detect updates.
pub fn source_hash(path: &Path) -> String {
    use std::hash::{Hash, Hasher};
    let Ok(bytes) = std::fs::read(path) else {
        return String::new();
    };
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    bytes.hash(&mut hasher);
    format!("{:x}", hasher.finish())
}

/// Applies an override by rewriting the injection source inside the profile's
/// pinned plugin copy. Upstream packages are never touched, and nothing is
/// injected at runtime: the plugin keeps reading its own file.
pub fn store(
    core: &Core,
    profile: &str,
    item: &harnesser_core::domain::Item,
    text: &str,
) -> Result<()> {
    let value = core.profile(profile)?;
    let Some(pin) = value.plugins.iter().find(|pin| pin.name == item.name) else {
        return Err(Error::InvalidInput(format!(
            "{} is not pinned in {profile}; run harn plugins {profile} pin {} first",
            item.name, item.name
        )));
    };
    let source = injection_source(&pin.dir, &pin.name).ok_or_else(|| {
        Error::InvalidInput(format!(
            "no injection source found in the pinned copy ({})",
            pin.dir.display()
        ))
    })?;
    let original = std::fs::read_to_string(&source).unwrap_or_default();
    harnesser_core::util::atomic_write(&source, text.as_bytes(), 0o644)?;
    let marker = text
        .lines()
        .find(|line| !line.trim().is_empty())
        .map(|line| {
            let line = line.trim();
            line.split('—').next().unwrap_or(line).trim().to_string()
        })
        .filter(|line| line.len() > 6)
        .unwrap_or_else(|| item.name.clone());
    set(
        core,
        Override {
            profile: profile.to_string(),
            r#match: marker,
            text: text.to_string(),
            plugin: item.name.clone(),
            source_path: source.display().to_string(),
            source_hash: source_hash(&source),
            version: pin.version.clone(),
            original,
        },
    )
}

pub fn pinned_source(dir: &Path, name: &str) -> Option<PathBuf> {
    injection_source(dir, name)
}

fn injection_source(dir: &Path, name: &str) -> Option<PathBuf> {
    let skill = dir.join("skills").join(name).join("SKILL.md");
    if skill.is_file() {
        return Some(skill);
    }
    let plugins = dir.join(".opencode/plugins");
    for entry in std::fs::read_dir(plugins).ok()?.flatten() {
        let path = entry.path();
        if path.extension().and_then(|value| value.to_str()) == Some("mjs") {
            return Some(path);
        }
    }
    None
}

pub fn status(_core: &Core, value: &Override) -> &'static str {
    if value.source_path.is_empty() {
        return "override";
    }
    let current = source_hash(Path::new(&value.source_path));
    if current.is_empty() {
        return "source gone";
    }
    if current == value.source_hash {
        "override current"
    } else {
        "override STALE · plugin updated"
    }
}
