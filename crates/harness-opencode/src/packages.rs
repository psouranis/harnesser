//! Locating installed package plugins (OpenCode's npm/git cache) so their
//! injection source and version can be shown, hashed, and watched.

use std::path::{Path, PathBuf};

pub fn source_hash(path: &Path) -> String {
    use std::hash::{Hash, Hasher};
    let Ok(bytes) = std::fs::read(path) else {
        return String::new();
    };
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    bytes.hash(&mut hasher);
    format!("{:x}", hasher.finish())
}

pub struct Package {
    pub dir: PathBuf,
    pub version: String,
    pub source: Option<PathBuf>,
}

fn cache_root() -> PathBuf {
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
    Path::new(&home).join(".cache/opencode/npm")
}

/// Newest installed copy of a package, matched by its package name.
pub fn find(name: &str) -> Option<Package> {
    find_in(&cache_root(), name)
}

fn find_in(root: &Path, name: &str) -> Option<Package> {
    let mut best: Option<(std::time::SystemTime, Package)> = None;
    for entry in std::fs::read_dir(root).ok()?.flatten() {
        let versions = entry.path();
        let Ok(installs) = std::fs::read_dir(&versions) else {
            continue;
        };
        for install in installs.flatten() {
            let modules = install.path().join("node_modules");
            let direct = modules.join(name);
            let dir = if direct.join("package.json").is_file() {
                direct
            } else {
                // scoped: node_modules/@scope/name
                let Ok(scopes) = std::fs::read_dir(&modules) else {
                    continue;
                };
                scopes
                    .flatten()
                    .map(|scope| scope.path().join(name))
                    .find(|candidate| candidate.join("package.json").is_file())
                    .unwrap_or(direct)
            };
            let manifest = dir.join("package.json");
            if !manifest.is_file() {
                continue;
            }
            let Ok(bytes) = std::fs::read(&manifest) else {
                continue;
            };
            let value: serde_json::Value = serde_json::from_slice(&bytes).unwrap_or_default();
            let version = value
                .get("version")
                .and_then(|value| value.as_str())
                .unwrap_or("?")
                .to_string();
            let stamp = std::fs::metadata(&manifest)
                .and_then(|meta| meta.modified())
                .unwrap_or(std::time::UNIX_EPOCH);
            let source = injection_source(&dir, name);
            let candidate = Package {
                dir,
                version,
                source,
            };
            let better = match best.as_ref() {
                None => true,
                Some((seen, current)) => {
                    // Prefer an install that actually carries an injection source;
                    // among equals, the newest.
                    (candidate.source.is_some() && current.source.is_none())
                        || (candidate.source.is_some() == current.source.is_some() && stamp > *seen)
                }
            };
            if better {
                best = Some((stamp, candidate));
            }
        }
    }
    best.map(|(_, package)| package)
}

/// Copies a package into a stable per-profile, per-version store.
pub fn store(package: &Package, profile: &str, name: &str, store_dir: &Path) -> Option<PathBuf> {
    let dest = store_dir.join(profile).join(name).join(&package.version);
    if dest.join("package.json").is_file() {
        return Some(dest);
    }
    std::fs::create_dir_all(dest.parent()?).ok()?;
    copy_tree(&package.dir, &dest).ok()?;
    Some(dest)
}

fn dir_hash(dir: &Path) -> String {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    let mut stack = vec![dir.to_path_buf()];
    let mut entries = Vec::new();
    while let Some(path) = stack.pop() {
        let Ok(read) = std::fs::read_dir(&path) else {
            continue;
        };
        for entry in read.flatten() {
            let child = entry.path();
            if child.is_dir() {
                stack.push(child);
            } else if let Ok(bytes) = std::fs::read(&child) {
                entries.push((child, bytes));
            }
        }
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    for (path, bytes) in entries {
        path.hash(&mut hasher);
        bytes.hash(&mut hasher);
    }
    format!("{:x}", hasher.finish())
}

/// Copies a local plugin directory into the per-profile store, replacing an
/// older copy so explicit update picks up changes.
fn store_local(source: &Path, profile: &str, name: &str, store_dir: &Path) -> Option<PathBuf> {
    let dest = store_dir.join(profile).join(name).join("local");
    let _ = std::fs::remove_dir_all(&dest);
    std::fs::create_dir_all(dest.parent()?).ok()?;
    copy_tree(source, &dest).ok()?;
    Some(dest)
}

fn copy_tree(source: &Path, dest: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dest)?;
    for entry in std::fs::read_dir(source)? {
        let entry = entry?;
        let path = entry.path();
        let target = dest.join(entry.file_name());
        if path.is_dir() {
            copy_tree(&path, &target)?;
        } else if path.is_file() {
            std::fs::copy(&path, &target)?;
        }
    }
    Ok(())
}

/// Pins the installed version of one package plugin into the profile (or all
/// package plugins when `only` is None). Copies live per profile, so versions
/// and edits never leak between profiles.
pub fn pin_profile(
    core: &harnesser_core::Core,
    profile_id: &str,
    only: Option<&str>,
) -> harnesser_core::Result<Vec<String>> {
    let _lock = harnesser_core::LockGuard::acquire(&core.roots().lock_dir(), profile_id)?;
    let profile = core.profile(profile_id)?;
    let (pinned, messages) = prepare_pins(core, profile_id, &profile, only)?;
    let mut next = profile;
    apply_pins(&mut next, pinned, only);
    core.save_profile(profile_id, &next)?;
    Ok(messages)
}

/// Pin under the profile lock, revision check and apply, returning the
/// messages and the apply report.
pub fn pin_profile_checked(
    core: &harnesser_core::Core,
    profile_id: &str,
    expected: u64,
    only: Option<&str>,
) -> harnesser_core::Result<(Vec<String>, harnesser_core::ports::ApplyReport)> {
    let mut messages = Vec::new();
    let report = core.edit_profile(profile_id, expected, |profile| {
        let (pinned, msgs) = prepare_pins(core, profile_id, profile, only)?;
        apply_pins(profile, pinned, only);
        messages = msgs;
        Ok(())
    })?;
    Ok((messages, report))
}

fn prepare_pins(
    core: &harnesser_core::Core,
    profile_id: &str,
    profile: &harnesser_core::domain::Profile,
    only: Option<&str>,
) -> harnesser_core::Result<(Vec<harnesser_core::domain::PluginPin>, Vec<String>)> {
    let store_dir = core.roots().cache_dir.join("plugin-store");
    let mut pinned = Vec::new();
    let mut messages = Vec::new();
    for item in core.inventory_for(profile_id)?.items {
        if item.kind != harnesser_core::domain::ItemKind::Plugin {
            continue;
        }
        if profile.item_disabled(&item) {
            continue;
        }
        if let Some(only) = only {
            if item.name != only {
                continue;
            }
        }
        if let Some(local) = &item.path {
            let Some(dir) = store_local(local, profile_id, &item.name, &store_dir) else {
                messages.push(format!("{}: cannot copy", item.name));
                continue;
            };
            messages.push(format!("{} local copy pinned", item.name));
            pinned.push(harnesser_core::domain::PluginPin {
                name: item.name.clone(),
                spec: item.id.clone(),
                version: "local".to_string(),
                dir,
                hash: dir_hash(local),
                source: None,
            });
            continue;
        }
        let Some(package) = find(&item.name) else {
            messages.push(format!("{}: not installed", item.name));
            continue;
        };
        let Some(dir) = store(&package, profile_id, &item.name, &store_dir) else {
            messages.push(format!("{}: cannot copy", item.name));
            continue;
        };
        let hash = package
            .source
            .as_deref()
            .map(source_hash)
            .unwrap_or_default();
        messages.push(format!("{} {} pinned", item.name, package.version));
        pinned.push(harnesser_core::domain::PluginPin {
            name: item.name.clone(),
            spec: item.id.clone(),
            version: package.version.clone(),
            dir,
            hash,
            source: package.source.clone(),
        });
    }
    if pinned.is_empty() {
        return Err(harnesser_core::Error::InvalidInput("nothing to pin".into()));
    }
    Ok((pinned, messages))
}

fn apply_pins(
    profile: &mut harnesser_core::domain::Profile,
    pinned: Vec<harnesser_core::domain::PluginPin>,
    only: Option<&str>,
) {
    if only.is_none() {
        profile.plugins = pinned;
    } else {
        profile.plugins.retain(|pin| pin.name != pinned[0].name);
        profile.plugins.push(pinned[0].clone());
    }
}

/// Skills a plugin ships, as (id, description), sorted by id.
pub fn skills(dir: &Path) -> Vec<(String, String)> {
    let Ok(entries) = std::fs::read_dir(dir.join("skills")) else {
        return Vec::new();
    };
    let mut out: Vec<(String, String)> = entries
        .flatten()
        .filter_map(|entry| {
            let text = std::fs::read_to_string(entry.path().join("SKILL.md")).ok()?;
            let id = entry.file_name().to_string_lossy().to_string();
            Some((
                id,
                crate::frontmatter::parse(&text)
                    .description
                    .unwrap_or_default(),
            ))
        })
        .collect();
    out.sort();
    out
}

/// The skill catalog a plugin contributes to the prompt (id + description),
/// which is what actually enters every session from skill-only plugins.
pub fn skill_catalog(dir: &Path) -> Option<String> {
    let skills = skills(dir);
    if skills.is_empty() {
        return None;
    }
    let lines: Vec<String> = skills
        .iter()
        .map(|(id, description)| format!("{id}: {description}"))
        .collect();
    Some(format!(
        "Skills registered by this plugin (their descriptions are injected into\nevery session's skill catalog):\n\n{}",
        lines.join("\n")
    ))
}

/// The mode the plugin is configured to use right now.
pub fn current_mode(name: &str) -> Option<String> {
    if name != "ponytail" {
        return None;
    }
    let home = std::env::var("HOME").unwrap_or_default();
    let flag =
        std::fs::read_to_string(Path::new(&home).join(".harnesser/catalog/.ponytail-active"))
            .unwrap_or_default()
            .trim()
            .to_string();
    if !flag.is_empty() {
        return Some(flag);
    }
    let config = Path::new(&home).join(".config/ponytail/config.json");
    let mode = std::fs::read_to_string(config)
        .ok()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
        .and_then(|value| {
            value
                .get("defaultMode")
                .and_then(|mode| mode.as_str())
                .map(str::to_string)
        })
        .unwrap_or_else(|| "full".to_string());
    Some(mode)
}

pub fn modes(name: &str) -> &'static [&'static str] {
    if name == "ponytail" {
        &["off", "lite", "full", "ultra", "review"]
    } else {
        &[]
    }
}

/// Preview one explicit mode, without touching the runtime mode flag.
pub fn preview_mode(pin_dir: &Path, name: &str, mode: &str) -> Option<String> {
    if name == "ponytail" {
        let builder = pin_dir.join("hooks/ponytail-instructions.js");
        if builder.is_file() {
            let script = format!(
                "process.stdout.write(require('./hooks/ponytail-instructions').getPonytailInstructions({mode:?}))"
            );
            let output = std::process::Command::new("node")
                .arg("-e")
                .arg(&script)
                .current_dir(pin_dir)
                .output()
                .ok()?;
            if output.status.success() {
                return Some(String::from_utf8_lossy(&output.stdout).to_string());
            }
        }
    }
    None
}

pub fn preview(pin_dir: &Path, name: &str) -> Option<(String, String)> {
    if name == "ponytail" {
        let builder = pin_dir.join("hooks/ponytail-instructions.js");
        if builder.is_file() {
            let home = std::env::var("HOME").unwrap_or_default();
            let mode_file = Path::new(&home).join(".harnesser/catalog/.ponytail-active");
            let mode = std::fs::read_to_string(&mode_file)
                .unwrap_or_default()
                .trim()
                .to_string();
            let mode = if mode.is_empty() {
                let config = Path::new(&home).join(".config/ponytail/config.json");
                std::fs::read_to_string(config)
                    .ok()
                    .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
                    .and_then(|value| {
                        value
                            .get("defaultMode")
                            .and_then(|mode| mode.as_str())
                            .map(str::to_string)
                    })
                    .unwrap_or_else(|| "full".to_string())
            } else {
                mode
            };
            let script = format!(
                "process.stdout.write(require('./hooks/ponytail-instructions').getPonytailInstructions({mode:?}))"
            );
            let output = std::process::Command::new("node")
                .arg("-e")
                .arg(&script)
                .current_dir(pin_dir)
                .output()
                .ok()?;
            if output.status.success() {
                return Some((
                    String::from_utf8_lossy(&output.stdout).to_string(),
                    format!("mode {mode} · built by the plugin from its pinned copy"),
                ));
            }
        }
    }
    let source = injection_source(pin_dir, name)?;
    let text = std::fs::read_to_string(&source).ok()?;
    Some((text, format!("source file {}", source.display())))
}

/// The file whose text feeds the per-turn injection, when the package has one.
fn injection_source(dir: &Path, name: &str) -> Option<PathBuf> {
    let skill = dir.join("skills").join(name).join("SKILL.md");
    if skill.is_file() {
        return Some(skill);
    }
    let plugins = dir.join(".opencode/plugins");
    for entry in std::fs::read_dir(plugins).ok()?.flatten() {
        let path = entry.path();
        if matches!(
            path.extension().and_then(|value| value.to_str()),
            Some("mjs" | "js" | "ts")
        ) {
            return Some(path);
        }
    }
    let agents = dir.join("AGENTS.md");
    if agents.is_file() {
        return Some(agents);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_newest_package_copy_with_injection_source() {
        let base = std::env::temp_dir().join(format!(
            "harnesser-packages-test-{}-{}",
            std::process::id(),
            harnesser_core::util::now_unix()
        ));
        let _ = std::fs::remove_dir_all(&base);
        let install = base.join("git-superpowers/1/node_modules/superpowers");
        std::fs::create_dir_all(install.join(".opencode/plugins")).unwrap();
        std::fs::write(install.join("package.json"), r#"{"version":"7.0.2"}"#).unwrap();
        std::fs::write(
            install.join(".opencode/plugins/superpowers.js"),
            "export default {}\n",
        )
        .unwrap();
        let package = find_in(&base, "superpowers").unwrap();
        assert_eq!(package.version, "7.0.2");
        assert_eq!(package.dir, install);
        assert!(package.source.is_some());

        let scoped = base.join("git-foo/1/node_modules/@scope/bar");
        std::fs::create_dir_all(&scoped).unwrap();
        std::fs::write(scoped.join("package.json"), r#"{"version":"1.2.3"}"#).unwrap();
        let package = find_in(&base, "bar").unwrap();
        assert_eq!(package.version, "1.2.3");
        assert_eq!(package.dir, scoped);
        let _ = std::fs::remove_dir_all(&base);
    }
}
