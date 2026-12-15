use crate::policy;
use harnesser_core::domain::{Inventory, ItemKind, Profile, Source, Warning};
use harnesser_core::ports::{FilePlan, LinkPlan, Plan};
use harnesser_core::Result;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

pub fn build(profile: &Profile, inventory: &Inventory, dest: &Path) -> Result<Plan> {
    let mut links = Vec::new();
    let mut warnings = Vec::new();

    for name in [
        "opencode.json",
        "opencode.jsonc",
        "cli.json",
        "tui.json",
        "package.json",
        // The generated dir replaces the config dir, so the global
        // instructions file would silently vanish — link it back.
        "AGENTS.md",
    ] {
        let source = inventory.source_dir.join(name);
        if source.exists() {
            links.push(LinkPlan {
                path: dest.join(name),
                target: source,
            });
        }
    }

    let mut files = Vec::new();
    for item in &inventory.items {
        if profile.disabled.is_disabled(item.kind, &item.id) {
            continue;
        }
        let Some(target) = &item.path else {
            continue;
        };
        if !target.exists() {
            warnings.push(Warning::new(
                "missing_source",
                format!(
                    "{} {} points at a missing path",
                    item.kind.singular(),
                    item.id
                ),
            ));
            continue;
        }
        if item.kind == ItemKind::Skill && profile.short_skills.contains(&item.id) {
            files.extend(skill_files_with_short_description(
                target,
                &dest.join("skills").join(&item.id),
            )?);
            continue;
        }
        let pinned_target = if item.kind == ItemKind::Plugin {
            profile
                .plugins
                .iter()
                .find(|pin| pin.spec == item.id)
                .map(|pin| pin.dir.clone())
        } else {
            None
        };
        let plugin_link_name = if item.kind == ItemKind::Plugin {
            item.path.as_ref().map(|path| file_name(path))
        } else {
            None
        };
        let target = pinned_target.as_ref().unwrap_or(target);
        let path = match item.kind {
            ItemKind::Agent if item.source != Source::Builtin => {
                dest.join("agents").join(format!("{}.md", item.id))
            }
            ItemKind::Command => dest.join("commands").join(format!("{}.md", item.id)),
            ItemKind::Skill if item.source == Source::Global => dest.join("skills").join(&item.id),
            ItemKind::Plugin if item.source != Source::Package => dest
                .join("plugins")
                .join(plugin_link_name.unwrap_or_else(|| file_name(target))),
            _ => continue,
        };
        links.push(LinkPlan {
            path,
            target: target.clone(),
        });
    }

    let mut plugin_names = BTreeMap::new();
    for link in &links {
        if let Some(name) = link.path.file_name().and_then(|name| name.to_str()) {
            if link
                .path
                .parent()
                .and_then(Path::file_name)
                .and_then(|part| part.to_str())
                == Some("plugins")
            {
                if let Some(previous) = plugin_names.insert(name.to_string(), link.path.clone()) {
                    warnings.push(Warning::new(
                        "plugin_name_collision",
                        format!(
                            "local plugins {} and {} share a directory name; one will win",
                            previous.display(),
                            link.path.display()
                        ),
                    ));
                }
            }
        }
    }

    for pin in &profile.plugins {
        if !pin.dir.exists() {
            warnings.push(Warning::new(
                "plugin_pin_missing",
                format!(
                    "{} pin directory is missing: {}",
                    pin.name,
                    pin.dir.display()
                ),
            ));
        }
        if let Some(current) = crate::packages::find(&pin.name) {
            if current.version != pin.version {
                warnings.push(Warning::new(
                    "plugin_update_available",
                    format!(
                        "{} is pinned at {} but {} is installed; run harn plugins update to re-pin",
                        pin.name, pin.version, current.version
                    ),
                ));
            } else if let Some(source) = current.source.as_deref() {
                let hash = crate::packages::source_hash(source);
                if !pin.hash.is_empty() && hash != pin.hash {
                    warnings.push(Warning::new(
                        "plugin_source_changed",
                        format!(
                            "{} {} source changed since pinning; the profile keeps the pinned copy",
                            pin.name, pin.version
                        ),
                    ));
                }
            }
        }
    }
    let (overrides, mut policy_warnings) = policy::build(profile, inventory);
    warnings.append(&mut policy_warnings);

    if !profile.plugins.is_empty() || !profile.disabled.plugins.is_empty() {
        links.retain(|link| {
            let name = link
                .path
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or_default();
            name != "opencode.json" && name != "opencode.jsonc"
        });
        let mut merged = serde_json::Map::new();
        for name in ["opencode.json", "opencode.jsonc"] {
            let path = inventory.source_dir.join(name);
            if let Ok(value) = crate::jsonc::read_jsonc(&path) {
                if let Some(object) = value.as_object() {
                    for (key, value) in object {
                        merged.insert(key.clone(), value.clone());
                    }
                }
            }
        }
        let pinned_specs: BTreeSet<&str> = profile
            .plugins
            .iter()
            .map(|pin| pin.spec.as_str())
            .collect();
        let mut used_pins: BTreeSet<String> = BTreeSet::new();
        for key in ["plugin", "plugins"] {
            let Some(list) = merged.get(key).and_then(|value| value.as_array()) else {
                continue;
            };
            let mut kept = Vec::new();
            for value in list {
                let Some(spec) = value.as_str() else {
                    continue;
                };
                if crate::config::is_local_spec(spec) {
                    let resolved = crate::config::resolve_local(spec, &inventory.source_dir);
                    let id = resolved.display().to_string();
                    let canonical = std::fs::canonicalize(&resolved)
                        .map(|path| path.display().to_string())
                        .unwrap_or_else(|_| id.clone());
                    if profile.disabled.is_disabled(ItemKind::Plugin, &id)
                        || profile.disabled.is_disabled(ItemKind::Plugin, &canonical)
                    {
                        continue;
                    }
                    if let Some(pin) = profile
                        .plugins
                        .iter()
                        .find(|pin| pin.spec == spec || pin.spec == id || pin.spec == canonical)
                    {
                        used_pins.insert(pin.spec.clone());
                        if !profile.disabled.is_disabled(ItemKind::Plugin, &pin.spec) {
                            kept.push(serde_json::Value::String(pin.dir.display().to_string()));
                        }
                        continue;
                    }
                    kept.push(serde_json::Value::String(spec.to_string()));
                    continue;
                }
                let id = crate::config::package_id(spec);
                if let Some(pin) = profile
                    .plugins
                    .iter()
                    .find(|pin| pin.spec == spec || pin.spec == id)
                {
                    used_pins.insert(pin.spec.clone());
                    if !profile.disabled.is_disabled(ItemKind::Plugin, &pin.spec) {
                        kept.push(serde_json::Value::String(pin.dir.display().to_string()));
                    }
                    continue;
                }
                if profile.disabled.is_disabled(ItemKind::Plugin, spec)
                    || profile.disabled.is_disabled(ItemKind::Plugin, &id)
                {
                    continue;
                }
                kept.push(serde_json::Value::String(spec.to_string()));
            }
            merged.insert(key.to_string(), serde_json::Value::Array(kept));
        }
        // Pins whose plugin was not listed in the config: add to the main key.
        let remaining: Vec<serde_json::Value> = profile
            .plugins
            .iter()
            .filter(|pin| {
                !used_pins.contains(&pin.spec)
                    && !pinned_specs.is_empty()
                    && !profile.disabled.is_disabled(ItemKind::Plugin, &pin.spec)
            })
            .map(|pin| serde_json::Value::String(pin.dir.display().to_string()))
            .collect();
        if !remaining.is_empty() {
            let key = if merged.contains_key("plugin") {
                "plugin"
            } else {
                "plugins"
            };
            let mut list = merged
                .get(key)
                .and_then(|value| value.as_array())
                .cloned()
                .unwrap_or_default();
            list.extend(remaining);
            merged.insert(key.to_string(), serde_json::Value::Array(list));
        }
        let mut bytes =
            serde_json::to_vec_pretty(&serde_json::Value::Object(merged)).unwrap_or_default();
        bytes.push(b'\n');
        files.push(FilePlan {
            path: dest.join("opencode.json"),
            contents: bytes,
        });
    }

    let managed_dirs = ["agents", "commands", "skills", "plugins"]
        .iter()
        .map(|name| dest.join(name))
        .collect();

    Ok(Plan {
        profile_id: String::new(),
        harness: inventory.harness.clone(),
        dest: dest.to_path_buf(),
        links: dedupe_links(links),
        files,
        managed_dirs,
        overrides,
        warnings,
    })
}

/// Copies a skill directory into the profile, replacing the catalog
/// description in SKILL.md with one sentence. Resources ship unchanged.
fn skill_files_with_short_description(source: &Path, dest: &Path) -> Result<Vec<FilePlan>> {
    let mut files = Vec::new();
    let mut stack = vec![source.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            let Ok(relative) = path.strip_prefix(source) else {
                continue;
            };
            let Ok(bytes) = std::fs::read(&path) else {
                continue;
            };
            let contents = if relative == Path::new("SKILL.md") {
                let Ok(text) = String::from_utf8(bytes.clone()) else {
                    continue;
                };
                shorten_skill_description(&text).into_bytes()
            } else {
                bytes
            };
            files.push(FilePlan {
                path: dest.join(relative),
                contents,
            });
        }
    }
    Ok(files)
}

fn shorten_skill_description(text: &str) -> String {
    let mut lines = text.lines();
    let Some(first) = lines.next() else {
        return text.to_string();
    };
    if first.trim() != "---" {
        return text.to_string();
    }
    let mut front = Vec::new();
    let mut rest = Vec::new();
    let mut in_front = true;
    for line in lines {
        if in_front && line.trim() == "---" {
            in_front = false;
            continue;
        }
        if in_front {
            front.push(line);
        } else {
            rest.push(line);
        }
    }
    let mut description = String::new();
    let mut front_lines = Vec::new();
    let mut skipping = false;
    for line in front {
        if let Some(value) = line.strip_prefix("description:") {
            skipping = true;
            description.push_str(value.trim().trim_matches('"').trim());
            continue;
        }
        if skipping {
            if line.starts_with(' ') || line.starts_with('\t') || line.trim().is_empty() {
                if !line.trim().is_empty() && !line.contains(':') {
                    description.push(' ');
                    description.push_str(line.trim().trim_matches('"'));
                }
                continue;
            }
            skipping = false;
        }
        front_lines.push(line);
    }
    let flat = description.split_whitespace().collect::<Vec<_>>().join(" ");
    let short = if flat.chars().count() <= 180 {
        flat.trim_end_matches('.').to_string()
    } else {
        let cut: String = flat.chars().take(180).collect();
        let cut = match cut.rfind(' ') {
            Some(at) => &cut[..at],
            None => &cut[..],
        };
        cut.trim_end_matches([',', ';', ':']).to_string()
    };
    let mut out = String::from("---\n");
    for line in front_lines {
        out.push_str(line);
        out.push('\n');
    }
    out.push_str(&format!("description: \"{short}.\"\n---\n"));
    out.push_str(&rest.join("\n"));
    out
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("plugin")
        .to_string()
}

fn dedupe_links(links: Vec<LinkPlan>) -> Vec<LinkPlan> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for link in links {
        let key = link.path.display().to_string();
        if seen.insert(key) {
            out.push(link);
        }
    }
    out.sort_by(|left, right| left.path.cmp(&right.path));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use harnesser_core::domain::{Disabled, Item};
    use std::fs;

    #[test]
    fn pinned_plugin_links_the_pinned_copy() {
        let temp = std::env::temp_dir().join(format!("harnesser-plan-pin-{}", std::process::id()));
        let _ = fs::remove_dir_all(&temp);
        let source = temp.join("config/plugins/local");
        let pin_dir = temp.join("store/local");
        fs::create_dir_all(&source).unwrap();
        fs::create_dir_all(&pin_dir).unwrap();
        fs::write(source.join("index.js"), "old").unwrap();
        fs::write(pin_dir.join("index.js"), "pinned").unwrap();
        fs::write(temp.join("config/opencode.json"), "{}").unwrap();
        let id = source.display().to_string();
        let inventory = Inventory {
            harness: "opencode".into(),
            source_dir: temp.join("config"),
            items: vec![Item {
                id: id.clone(),
                kind: ItemKind::Plugin,
                name: "local".into(),
                description: String::new(),
                source: Source::Global,
                path: Some(source),
                policy: None,
                detail: None,
            }],
            warnings: vec![],
        };
        let profile = Profile {
            plugins: vec![harnesser_core::domain::PluginPin {
                name: "local".into(),
                spec: id.clone(),
                version: "local".into(),
                dir: pin_dir.clone(),
                hash: String::new(),
                source: None,
            }],
            ..Default::default()
        };
        let plan = build(&profile, &inventory, &temp.join("generated")).unwrap();
        let link = plan
            .links
            .iter()
            .find(|link| link.path.ends_with("plugins/local"))
            .expect("plugin link");
        assert_eq!(link.target, pin_dir);

        let mut disabled = harnesser_core::domain::Disabled::default();
        disabled.set(ItemKind::Plugin, &id, true);
        let off = Profile {
            disabled,
            ..profile
        };
        let plan = build(&off, &inventory, &temp.join("generated-off")).unwrap();
        assert!(!plan
            .links
            .iter()
            .any(|link| link.path.ends_with("plugins/local")));
        let _ = fs::remove_dir_all(&temp);
    }

    #[test]
    fn local_pin_replaces_config_entry_once() {
        let temp =
            std::env::temp_dir().join(format!("harnesser-plan-local-pin-{}", std::process::id()));
        let _ = fs::remove_dir_all(&temp);
        let source = temp.join("config/plugins/local");
        let pin_dir = temp.join("store/local");
        fs::create_dir_all(&source).unwrap();
        fs::create_dir_all(&pin_dir).unwrap();
        fs::write(source.join("index.js"), "old").unwrap();
        fs::write(pin_dir.join("index.js"), "pinned").unwrap();
        fs::write(
            temp.join("config/opencode.json"),
            r#"{"plugin":["./plugins/local"]}"#,
        )
        .unwrap();
        let id = source.display().to_string();
        let inventory = Inventory {
            harness: "opencode".into(),
            source_dir: temp.join("config"),
            items: vec![Item {
                id: id.clone(),
                kind: ItemKind::Plugin,
                name: "local".into(),
                description: String::new(),
                source: Source::Global,
                path: Some(source),
                policy: None,
                detail: None,
            }],
            warnings: vec![],
        };
        let profile = Profile {
            plugins: vec![harnesser_core::domain::PluginPin {
                name: "local".into(),
                spec: id,
                version: "local".into(),
                dir: pin_dir.clone(),
                hash: String::new(),
                source: None,
            }],
            ..Default::default()
        };
        let plan = build(&profile, &inventory, &temp.join("generated")).unwrap();
        let file = plan
            .files
            .iter()
            .find(|file| file.path.ends_with("opencode.json"))
            .expect("generated config");
        let value: serde_json::Value = serde_json::from_slice(&file.contents).unwrap();
        let plugins = value["plugin"].as_array().unwrap();
        assert_eq!(plugins.len(), 1);
        assert_eq!(
            plugins[0].as_str(),
            Some(pin_dir.display().to_string().as_str())
        );
        let _ = fs::remove_dir_all(&temp);
    }

    #[test]
    fn links_only_enabled_commands() {
        let temp = std::env::temp_dir().join(format!("harnesser-plan-{}", std::process::id()));
        let _ = fs::remove_dir_all(&temp);
        fs::create_dir_all(temp.join("config/commands")).unwrap();
        fs::write(temp.join("config/commands/one.md"), "one").unwrap();
        fs::write(temp.join("config/commands/two.md"), "two").unwrap();
        fs::write(temp.join("config/opencode.json"), "{}").unwrap();
        let inventory = Inventory {
            harness: "opencode".into(),
            source_dir: temp.join("config"),
            items: vec![
                Item {
                    id: "one".into(),
                    kind: ItemKind::Command,
                    name: "one".into(),
                    description: String::new(),
                    source: Source::Global,
                    path: Some(temp.join("config/commands/one.md")),
                    policy: None,
                    detail: None,
                },
                Item {
                    id: "two".into(),
                    kind: ItemKind::Command,
                    name: "two".into(),
                    description: String::new(),
                    source: Source::Global,
                    path: Some(temp.join("config/commands/two.md")),
                    policy: None,
                    detail: None,
                },
            ],
            warnings: vec![],
        };
        let mut disabled = Disabled::default();
        disabled.set(ItemKind::Command, "two", true);
        let profile = Profile {
            description: String::new(),
            harness: "opencode".into(),
            disabled,
            ..Default::default()
        };
        let plan = build(&profile, &inventory, &temp.join("generated")).unwrap();
        assert!(plan
            .links
            .iter()
            .any(|link| link.path.ends_with("commands/one.md")));
        assert!(!plan
            .links
            .iter()
            .any(|link| link.path.ends_with("commands/two.md")));
        let _ = fs::remove_dir_all(&temp);
    }
}
