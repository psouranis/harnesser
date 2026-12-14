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
        let path = match item.kind {
            ItemKind::Agent if item.source != Source::Builtin => {
                dest.join("agents").join(format!("{}.md", item.id))
            }
            ItemKind::Command => dest.join("commands").join(format!("{}.md", item.id)),
            ItemKind::Skill if item.source == Source::Global => dest.join("skills").join(&item.id),
            ItemKind::Plugin if item.source != Source::Package => {
                dest.join("plugins").join(file_name(target))
            }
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
                let hash = crate::overrides::source_hash(source);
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

    let mut files = Vec::new();
    if !profile.plugins.is_empty() {
        links.retain(|link| {
            let name = link
                .path
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or_default();
            name != "opencode.json" && name != "opencode.jsonc"
        });
        let pinned_specs: BTreeSet<&str> = profile
            .plugins
            .iter()
            .map(|pin| pin.spec.as_str())
            .collect();
        let mut pinned: Vec<String> = profile
            .plugins
            .iter()
            .filter(|pin| !profile.disabled.is_disabled(ItemKind::Plugin, &pin.spec))
            .map(|pin| pin.dir.display().to_string())
            .collect();
        // Unpinned package plugins keep following the installed versions.
        for item in &inventory.items {
            if item.kind == ItemKind::Plugin
                && item.source == Source::Package
                && !profile.disabled.is_disabled(ItemKind::Plugin, &item.id)
                && !pinned_specs.contains(item.id.as_str())
            {
                pinned.push(item.id.clone());
            }
        }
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
        let used_v1 = merged.contains_key("plugin");
        merged.remove("plugin");
        merged.remove("plugins");
        let list: Vec<serde_json::Value> = pinned
            .iter()
            .map(|path| serde_json::Value::String(path.clone()))
            .collect();
        // Keep the key family the user's config used; OpenCode ignores the
        // other one on the versions we support.
        if used_v1 {
            merged.insert("plugin".into(), serde_json::Value::Array(list));
        } else {
            merged.insert("plugins".into(), serde_json::Value::Array(list));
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
