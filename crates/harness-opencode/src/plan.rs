use crate::policy;
use harnesser_core::domain::{Inventory, Item, ItemKind, Profile, Source, Warning};
use harnesser_core::ports::{FilePlan, Plan};
use harnesser_core::{Error, Result};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

pub fn build(
    profile: &Profile,
    inventory: &Inventory,
    dest: &Path,
    overlay_dir: Option<&Path>,
) -> Result<Plan> {
    let mut files = Vec::new();
    let mut warnings = Vec::new();
    let mut copied_plugins: BTreeMap<String, String> = BTreeMap::new();
    let mut pin_names: BTreeMap<String, String> = BTreeMap::new();
    let mut copied_pins: BTreeSet<String> = BTreeSet::new();
    let mut used_pins: BTreeSet<String> = BTreeSet::new();
    let mut plugin_names: BTreeMap<String, PathBuf> = BTreeMap::new();
    let mut profile_plugins: Vec<String> = Vec::new();
    let overlay_dir = overlay_dir.filter(|dir| dir.is_dir());

    for item in &inventory.items {
        if profile.item_disabled(item) {
            continue;
        }
        let pin = if item.kind == ItemKind::Plugin {
            profile.plugins.iter().find(|pin| pin.spec == item.id)
        } else {
            None
        };
        if let Some(path) = &item.path {
            if !path.exists() {
                warnings.push(missing_source(item));
                continue;
            }
        }
        let target = pin.map(|pin| &pin.dir).or(item.path.as_ref());
        let Some(target) = target else {
            continue;
        };
        if !target.exists() {
            if pin.is_none() {
                warnings.push(missing_source(item));
            }
            continue;
        }

        match item.kind {
            ItemKind::Agent if item.source != Source::Builtin => {
                let path = dest.join("agents").join(format!("{}.md", item.id));
                copy_path(target, &path, &mut files)?;
            }
            ItemKind::Command => {
                let path = dest.join("commands").join(format!("{}.md", item.id));
                copy_path(target, &path, &mut files)?;
            }
            ItemKind::Skill if matches!(item.source, Source::Global | Source::Profile) => {
                let skill_dest = dest.join("skills").join(&item.id);
                if profile.short_skills.contains(&item.id) && target.is_dir() {
                    files.extend(skill_files_with_short_description(target, &skill_dest)?);
                } else {
                    copy_path(target, &skill_dest, &mut files)?;
                }
            }
            ItemKind::Plugin if item.source != Source::Package || pin.is_some() => {
                let plugin_name = pin.map(|pin| pin.name.clone()).unwrap_or_else(|| {
                    if item.source == Source::Profile {
                        item.id.clone()
                    } else {
                        item.path
                            .as_ref()
                            .map(|path| file_name(path))
                            .unwrap_or_else(|| file_name(target))
                    }
                });
                let plugin_dest = dest.join("plugins").join(&plugin_name);
                if let Some(previous) = plugin_names.insert(plugin_name.clone(), target.clone()) {
                    warnings.push(Warning::new(
                        "plugin_name_collision",
                        format!(
                            "local plugins {} and {} share a directory name; one will win",
                            previous.display(),
                            plugin_dest.display()
                        ),
                    ));
                }
                copy_path(target, &plugin_dest, &mut files)?;
                record_plugin(&mut copied_plugins, &item.id, &plugin_name);
                if let Some(path) = &item.path {
                    record_plugin(
                        &mut copied_plugins,
                        &path.display().to_string(),
                        &plugin_name,
                    );
                    if let Ok(canonical) = fs::canonicalize(path) {
                        record_plugin(
                            &mut copied_plugins,
                            &canonical.display().to_string(),
                            &plugin_name,
                        );
                    }
                }
                if let Ok(canonical) = fs::canonicalize(target) {
                    record_plugin(
                        &mut copied_plugins,
                        &canonical.display().to_string(),
                        &plugin_name,
                    );
                }
                if item.source == Source::Profile {
                    profile_plugins.push(plugin_name.clone());
                    if let Some(pin) = pin {
                        used_pins.insert(pin.spec.clone());
                    }
                }
                if let Some(pin) = pin {
                    pin_names.insert(pin.spec.clone(), plugin_name.clone());
                    pin_names.insert(pin.name.clone(), plugin_name);
                    copied_pins.insert(pin.spec.clone());
                }
            }
            _ => {}
        }
    }

    // Pins whose plugin was not in the inventory still get their code copied.
    for pin in &profile.plugins {
        if copied_pins.contains(&pin.spec)
            || profile.disabled.is_disabled(ItemKind::Plugin, &pin.spec)
        {
            continue;
        }
        if !pin.dir.is_dir() {
            continue;
        }
        let plugin_name = pin.name.clone();
        let plugin_dest = dest.join("plugins").join(&plugin_name);
        copy_path(&pin.dir, &plugin_dest, &mut files)?;
        pin_names.insert(pin.spec.clone(), plugin_name.clone());
        pin_names.insert(pin.name.clone(), plugin_name.clone());
        copied_pins.insert(pin.spec.clone());
        record_plugin(&mut copied_plugins, &pin.spec, &plugin_name);
        if let Ok(canonical) = fs::canonicalize(&pin.dir) {
            record_plugin(
                &mut copied_plugins,
                &canonical.display().to_string(),
                &plugin_name,
            );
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

    let mut merged = serde_json::Map::new();
    let mut had_config = false;
    let mut parsed_config = false;
    let mut fallback: Option<PathBuf> = None;
    for name in ["opencode.json", "opencode.jsonc"] {
        let path = inventory.source_dir.join(name);
        if !path.is_file() {
            continue;
        }
        had_config = true;
        if fallback.is_none() {
            fallback = Some(path.clone());
        }
        if let Ok(value) = crate::jsonc::read_jsonc(&path) {
            if let Some(object) = value.as_object() {
                parsed_config = true;
                merge_maps(&mut merged, object);
            }
        }
    }
    if let Some(overlay) = overlay_dir {
        for name in ["opencode.json", "opencode.jsonc"] {
            let path = overlay.join(name);
            if !path.is_file() {
                continue;
            }
            had_config = true;
            let value = crate::jsonc::read_jsonc(&path)?;
            let object = value.as_object().ok_or_else(|| {
                Error::InvalidInput(format!("{} must contain a JSON object", path.display()))
            })?;
            parsed_config = true;
            merge_maps(&mut merged, object);
        }
        let mcp_path = overlay.join("mcp.json");
        if mcp_path.is_file() {
            let value = crate::jsonc::read_jsonc(&mcp_path)?;
            let object = value.as_object().ok_or_else(|| {
                Error::InvalidInput(format!("{} must contain a JSON object", mcp_path.display()))
            })?;
            let servers = object
                .get("servers")
                .and_then(serde_json::Value::as_object)
                .cloned()
                .unwrap_or_else(|| {
                    let mut map = object.clone();
                    map.remove("timeout");
                    map
                });
            if !servers.is_empty() {
                merge_mcp_servers(&mut merged, &servers);
                had_config = true;
                parsed_config = true;
            }
        }
    }
    if !had_config && (!profile_plugins.is_empty() || !profile.plugins.is_empty()) {
        had_config = true;
        parsed_config = true;
    }
    if had_config {
        if parsed_config {
            for key in ["plugin", "plugins"] {
                let Some(list) = merged.get(key).and_then(|value| value.as_array()).cloned() else {
                    continue;
                };
                let mut kept = Vec::new();
                for value in list {
                    let Some(spec) = value.as_str() else {
                        kept.push(value);
                        continue;
                    };
                    if crate::config::is_local_spec(spec) {
                        let resolved = crate::config::resolve_local(spec, &inventory.source_dir);
                        let id = resolved
                            .file_name()
                            .and_then(|name| name.to_str())
                            .unwrap_or("plugin")
                            .to_string();
                        let id_path = resolved.display().to_string();
                        let canonical = fs::canonicalize(&resolved)
                            .map(|path| path.display().to_string())
                            .unwrap_or_else(|_| id_path.clone());
                        let item = inventory.items.iter().find(|item| {
                            item.kind == ItemKind::Plugin
                                && (item.id == id
                                    || item.path.as_ref().is_some_and(|path| {
                                        path == &resolved
                                            || fs::canonicalize(path).ok()
                                                == fs::canonicalize(&resolved).ok()
                                    }))
                        });
                        if profile.disabled.is_disabled(ItemKind::Plugin, &id)
                            || profile.disabled.is_disabled(ItemKind::Plugin, &id_path)
                            || profile.disabled.is_disabled(ItemKind::Plugin, &canonical)
                            || item.is_some_and(|item| profile.item_disabled(item))
                        {
                            continue;
                        }
                        if let Some(pin) = profile.plugins.iter().find(|pin| {
                            pin.spec == spec
                                || pin.spec == id
                                || pin.spec == id_path
                                || pin.spec == canonical
                        }) {
                            used_pins.insert(pin.spec.clone());
                            if profile.disabled.is_disabled(ItemKind::Plugin, &pin.spec) {
                                continue;
                            }
                            let name = pin_names
                                .get(&pin.spec)
                                .cloned()
                                .or_else(|| pin_names.get(&id).cloned())
                                .or_else(|| copied_plugins.get(&id).cloned())
                                .or_else(|| copied_plugins.get(&id_path).cloned())
                                .or_else(|| copied_plugins.get(&canonical).cloned());
                            if let Some(name) = name {
                                kept.push(serde_json::Value::String(format!("./plugins/{name}")));
                            }
                            continue;
                        }
                        if let Some(name) = copied_plugins
                            .get(&id)
                            .or_else(|| copied_plugins.get(&id_path))
                            .or_else(|| copied_plugins.get(&canonical))
                        {
                            kept.push(serde_json::Value::String(format!("./plugins/{name}")));
                        } else {
                            kept.push(serde_json::Value::String(spec.to_string()));
                        }
                        continue;
                    }
                    let id = crate::config::package_id(spec);
                    if let Some(pin) = profile
                        .plugins
                        .iter()
                        .find(|pin| pin.spec == spec || pin.spec == id)
                    {
                        used_pins.insert(pin.spec.clone());
                        if profile.disabled.is_disabled(ItemKind::Plugin, &pin.spec) {
                            continue;
                        }
                        if let Some(name) = pin_names.get(&pin.spec).or_else(|| pin_names.get(&id))
                        {
                            kept.push(serde_json::Value::String(format!("./plugins/{name}")));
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
            if !profile_plugins.is_empty() {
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
                for name in &profile_plugins {
                    let spec = format!("./plugins/{name}");
                    let exists = list.iter().any(|value| match value {
                        serde_json::Value::String(current) => {
                            current == &spec
                                || Path::new(current)
                                    .file_name()
                                    .and_then(|name| name.to_str())
                                    == Some(name.as_str())
                        }
                        _ => false,
                    });
                    if !exists {
                        list.push(serde_json::Value::String(spec));
                    }
                }
                merged.insert(key.to_string(), serde_json::Value::Array(list));
            }
            let remaining: Vec<serde_json::Value> = profile
                .plugins
                .iter()
                .filter(|pin| {
                    !used_pins.contains(&pin.spec)
                        && !profile.disabled.is_disabled(ItemKind::Plugin, &pin.spec)
                })
                .filter_map(|pin| {
                    pin_names
                        .get(&pin.spec)
                        .or_else(|| pin_names.get(&pin.name))
                        .map(|name| serde_json::Value::String(format!("./plugins/{name}")))
                })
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
                for entry in remaining {
                    if !list.contains(&entry) {
                        list.push(entry);
                    }
                }
                merged.insert(key.to_string(), serde_json::Value::Array(list));
            }
            let mut bytes =
                serde_json::to_vec_pretty(&serde_json::Value::Object(merged)).unwrap_or_default();
            bytes.push(b'\n');
            files.push(FilePlan {
                path: dest.join("opencode.json"),
                contents: bytes,
            });
        } else if let Some(path) = fallback {
            let contents = fs::read(&path)
                .map_err(|err| Error::io(format!("read {}", path.display()), err))?;
            files.push(FilePlan {
                path: dest.join("opencode.json"),
                contents,
            });
        }
    }

    for name in ["cli.json", "tui.json"] {
        let catalog = inventory.source_dir.join(name);
        let overlay = overlay_dir
            .map(|dir| dir.join(name))
            .filter(|path| path.is_file());
        if let Some(overlay_path) = overlay {
            let mut base = if catalog.is_file() {
                crate::jsonc::read_jsonc(&catalog)?
            } else {
                serde_json::Value::Object(serde_json::Map::new())
            };
            let extra = crate::jsonc::read_jsonc(&overlay_path)?;
            let expected_plugins = if name == "cli.json" {
                let mut expected = cli_plugins(&base);
                expected.extend(cli_plugins(&extra));
                expected
            } else {
                Vec::new()
            };
            merge_value(&mut base, &extra);
            if name == "cli.json" {
                ensure_plugins_present(&expected_plugins, &base, &dest.join(name))?;
            }
            let mut bytes = serde_json::to_vec_pretty(&base)?;
            bytes.push(b'\n');
            files.push(FilePlan {
                path: dest.join(name),
                contents: bytes,
            });
        } else if catalog.is_file() {
            let contents = fs::read(&catalog)
                .map_err(|err| Error::io(format!("read {}", catalog.display()), err))?;
            files.push(FilePlan {
                path: dest.join(name),
                contents,
            });
        }
    }
    let package_json = inventory.source_dir.join("package.json");
    if package_json.is_file() {
        let contents = fs::read(&package_json)
            .map_err(|err| Error::io(format!("read {}", package_json.display()), err))?;
        files.push(FilePlan {
            path: dest.join("package.json"),
            contents,
        });
    }
    let agents = overlay_dir
        .map(|dir| dir.join("AGENTS.md"))
        .filter(|path| path.is_file())
        .unwrap_or_else(|| inventory.source_dir.join("AGENTS.md"));
    if agents.is_file() {
        let contents = fs::read(&agents)
            .map_err(|err| Error::io(format!("read {}", agents.display()), err))?;
        files.push(FilePlan {
            path: dest.join("AGENTS.md"),
            contents,
        });
    }

    let (overrides, mut policy_warnings) = policy::build(profile, inventory);
    warnings.append(&mut policy_warnings);

    let managed_dirs = ["agents", "commands", "skills", "plugins"]
        .iter()
        .map(|name| dest.join(name))
        .collect();

    Ok(Plan {
        profile_id: String::new(),
        harness: inventory.harness.clone(),
        dest: dest.to_path_buf(),
        links: Vec::new(),
        files,
        managed_dirs,
        overrides,
        warnings,
    })
}

/// Plugin entries declared in a generated cli.json.
fn cli_plugins(value: &serde_json::Value) -> Vec<String> {
    value
        .get("plugins")
        .and_then(serde_json::Value::as_array)
        .map(|plugins| {
            plugins
                .iter()
                .filter_map(|plugin| plugin.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

fn ensure_plugins_present(
    expected: &[String],
    generated: &serde_json::Value,
    path: &Path,
) -> Result<()> {
    let present = cli_plugins(generated);
    let missing: Vec<&str> = expected
        .iter()
        .map(String::as_str)
        .filter(|plugin| !present.iter().any(|entry| entry == plugin))
        .collect();
    if !missing.is_empty() {
        return Err(Error::InvalidInput(format!(
            "generated {} lost cli.json plugins: {}",
            path.display(),
            missing.join(", ")
        )));
    }
    Ok(())
}

/// Fails loudly if OpenCode rewrote the generated cli.json without its
/// plugins while it was running.
pub(crate) fn verify_cli_plugins(plan: &Plan) -> Result<()> {
    let Some(file) = plan
        .files
        .iter()
        .find(|file| file.path.file_name().and_then(|name| name.to_str()) == Some("cli.json"))
    else {
        return Ok(());
    };
    let expected = cli_plugins(&serde_json::from_slice::<serde_json::Value>(
        &file.contents,
    )?);
    if expected.is_empty() {
        return Ok(());
    }
    let current = crate::jsonc::read_jsonc(&file.path)?;
    let present = cli_plugins(&current);
    let missing: Vec<&str> = expected
        .iter()
        .map(String::as_str)
        .filter(|plugin| !present.iter().any(|entry| entry == plugin))
        .collect();
    if !missing.is_empty() {
        return Err(Error::InvalidInput(format!(
            "{} lost cli.json plugins while OpenCode ran: {}; run `harn apply` before the next launch",
            file.path.display(),
            missing.join(", ")
        )));
    }
    Ok(())
}

fn merge_maps(
    base: &mut serde_json::Map<String, serde_json::Value>,
    extra: &serde_json::Map<String, serde_json::Value>,
) {
    let mut value = serde_json::Value::Object(std::mem::take(base));
    merge_value(&mut value, &serde_json::Value::Object(extra.clone()));
    if let serde_json::Value::Object(object) = value {
        *base = object;
    }
}

fn merge_value(base: &mut serde_json::Value, extra: &serde_json::Value) {
    match (base, extra) {
        (serde_json::Value::Object(existing), serde_json::Value::Object(extra)) => {
            for (key, value) in extra {
                match key.as_str() {
                    "permissions" | "policies" => {
                        if let Some(serde_json::Value::Array(existing)) = existing.get_mut(key) {
                            if let serde_json::Value::Array(extra) = value {
                                existing.extend(extra.clone());
                                continue;
                            }
                        }
                        existing.insert(key.clone(), value.clone());
                    }
                    "plugin" | "plugins" => {
                        let other = if key == "plugin" { "plugins" } else { "plugin" };
                        if let Some(serde_json::Value::Array(existing)) = existing.get_mut(key) {
                            if let serde_json::Value::Array(extra) = value {
                                merge_plugin_array(existing, extra);
                                continue;
                            }
                        }
                        if let Some(serde_json::Value::Array(existing)) = existing.get_mut(other) {
                            if let serde_json::Value::Array(extra) = value {
                                merge_plugin_array(existing, extra);
                                continue;
                            }
                        }
                        existing.insert(key.clone(), value.clone());
                    }
                    _ => match existing.get_mut(key) {
                        Some(current) => merge_value(current, value),
                        None => {
                            existing.insert(key.clone(), value.clone());
                        }
                    },
                }
            }
        }
        (base, extra) => *base = extra.clone(),
    }
}

fn merge_plugin_array(base: &mut Vec<serde_json::Value>, extra: &[serde_json::Value]) {
    let mut seen: BTreeSet<String> = base.iter().filter_map(plugin_entry_key).collect();
    for value in extra {
        match plugin_entry_key(value) {
            Some(key) if !seen.insert(key.clone()) => {}
            _ => base.push(value.clone()),
        }
    }
}

fn plugin_entry_key(value: &serde_json::Value) -> Option<String> {
    let spec = match value {
        serde_json::Value::String(spec) => spec.as_str(),
        serde_json::Value::Object(object) => {
            object.get("package").and_then(|value| value.as_str())?
        }
        _ => return None,
    };
    if crate::config::is_local_spec(spec) {
        let name = Path::new(spec)
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or(spec);
        Some(format!("local:{name}"))
    } else {
        Some(format!("package:{}", crate::config::package_id(spec)))
    }
}

fn merge_mcp_servers(
    merged: &mut serde_json::Map<String, serde_json::Value>,
    servers: &serde_json::Map<String, serde_json::Value>,
) {
    let existing = merged
        .entry("mcp".to_string())
        .or_insert_with(|| serde_json::Value::Object(serde_json::Map::new()));
    let object = match existing {
        serde_json::Value::Object(object) => object,
        _ => {
            *existing = serde_json::Value::Object(serde_json::Map::new());
            existing.as_object_mut().unwrap()
        }
    };
    if !object.contains_key("servers") && !object.is_empty() {
        let mut legacy = std::mem::take(object);
        let timeout = legacy.remove("timeout");
        let mut v2 = serde_json::Map::new();
        if let Some(timeout) = timeout {
            v2.insert("timeout".to_string(), timeout);
        }
        if let Some(servers) = legacy.remove("servers") {
            v2.insert("servers".to_string(), servers);
        } else {
            v2.insert("servers".to_string(), serde_json::Value::Object(legacy));
        }
        *object = v2;
    }
    let server_map = object
        .entry("servers".to_string())
        .or_insert_with(|| serde_json::Value::Object(serde_json::Map::new()));
    if let serde_json::Value::Object(server_map) = server_map {
        for (name, value) in servers {
            server_map.insert(name.clone(), value.clone());
        }
    }
}

fn missing_source(item: &Item) -> Warning {
    Warning::new(
        "missing_source",
        format!(
            "{} {} points at a missing path",
            item.kind.singular(),
            item.id
        ),
    )
}

fn record_plugin(map: &mut BTreeMap<String, String>, key: &str, name: &str) {
    map.entry(key.to_string())
        .or_insert_with(|| name.to_string());
}

fn copy_path(source: &Path, dest: &Path, files: &mut Vec<FilePlan>) -> Result<()> {
    if source.is_dir() {
        let mut stack = vec![source.to_path_buf()];
        while let Some(dir) = stack.pop() {
            let entries = fs::read_dir(&dir)
                .map_err(|err| Error::io(format!("read {}", dir.display()), err))?;
            for entry in entries {
                let entry =
                    entry.map_err(|err| Error::io(format!("read {}", dir.display()), err))?;
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                    continue;
                }
                let relative = path.strip_prefix(source).map_err(|_| {
                    Error::InvalidInput(format!("path leaves source: {}", path.display()))
                })?;
                let contents = fs::read(&path)
                    .map_err(|err| Error::io(format!("read {}", path.display()), err))?;
                files.push(FilePlan {
                    path: dest.join(relative),
                    contents,
                });
            }
        }
    } else if source.is_file() {
        let contents =
            fs::read(source).map_err(|err| Error::io(format!("read {}", source.display()), err))?;
        files.push(FilePlan {
            path: dest.to_path_buf(),
            contents,
        });
    }
    Ok(())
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

#[cfg(test)]
mod tests {
    use super::*;
    use harnesser_core::domain::{Disabled, Item};
    use std::fs;

    #[test]
    fn pinned_plugin_copies_the_pinned_copy() {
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
                shadows_catalog: false,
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
        let plan = build(&profile, &inventory, &temp.join("generated"), None).unwrap();
        assert!(plan.links.is_empty());
        let file = plan
            .files
            .iter()
            .find(|file| file.path.ends_with("plugins/local/index.js"))
            .expect("copied plugin file");
        assert_eq!(file.contents, b"pinned");

        let mut disabled = harnesser_core::domain::Disabled::default();
        disabled.set(ItemKind::Plugin, &id, true);
        let off = Profile {
            disabled,
            ..profile
        };
        let plan = build(&off, &inventory, &temp.join("generated-off"), None).unwrap();
        assert!(!plan
            .files
            .iter()
            .any(|file| file.path.ends_with("plugins/local/index.js")));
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
                shadows_catalog: false,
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
        let plan = build(&profile, &inventory, &temp.join("generated"), None).unwrap();
        let file = plan
            .files
            .iter()
            .find(|file| file.path.ends_with("opencode.json"))
            .expect("generated config");
        let value: serde_json::Value = serde_json::from_slice(&file.contents).unwrap();
        let plugins = value["plugin"].as_array().unwrap();
        assert_eq!(plugins.len(), 1);
        assert_eq!(plugins[0].as_str(), Some("./plugins/local"));
        let copied = plan
            .files
            .iter()
            .find(|file| file.path.ends_with("plugins/local/index.js"))
            .expect("pinned plugin copied into profile");
        assert_eq!(copied.contents, b"pinned");
        let _ = fs::remove_dir_all(&temp);
    }

    #[test]
    fn copies_only_enabled_commands() {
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
                    shadows_catalog: false,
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
                    shadows_catalog: false,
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
        let plan = build(&profile, &inventory, &temp.join("generated"), None).unwrap();
        assert!(plan.links.is_empty());
        let one = plan
            .files
            .iter()
            .find(|file| file.path.ends_with("commands/one.md"))
            .expect("enabled command copied");
        assert_eq!(one.contents, b"one");
        assert!(!plan
            .files
            .iter()
            .any(|file| file.path.ends_with("commands/two.md")));
        let _ = fs::remove_dir_all(&temp);
    }

    #[test]
    fn copies_global_config_files_instead_of_linking() {
        let temp =
            std::env::temp_dir().join(format!("harnesser-plan-config-{}", std::process::id()));
        let _ = fs::remove_dir_all(&temp);
        let config = temp.join("config");
        fs::create_dir_all(&config).unwrap();
        fs::write(config.join("opencode.json"), r#"{"model":"x"}"#).unwrap();
        fs::write(config.join("cli.json"), r#"{"theme":"dark"}"#).unwrap();
        fs::write(config.join("AGENTS.md"), "rules").unwrap();
        let inventory = Inventory {
            harness: "opencode".into(),
            source_dir: config.clone(),
            items: vec![],
            warnings: vec![],
        };
        let plan = build(
            &Profile::default(),
            &inventory,
            &temp.join("generated"),
            None,
        )
        .unwrap();
        assert!(plan.links.is_empty());
        let opencode = plan
            .files
            .iter()
            .find(|file| file.path.ends_with("opencode.json"))
            .expect("generated opencode.json");
        let value: serde_json::Value = serde_json::from_slice(&opencode.contents).unwrap();
        assert_eq!(value["model"], "x");
        assert!(plan
            .files
            .iter()
            .any(|file| file.path.ends_with("cli.json")));
        assert!(plan
            .files
            .iter()
            .any(|file| file.path.ends_with("AGENTS.md")));
        let _ = fs::remove_dir_all(&temp);
    }

    #[test]
    fn overlay_merges_config_mcp_instructions_and_profile_plugins() {
        let temp = std::env::temp_dir().join(format!(
            "harnesser-plan-overlay-{}-{}",
            std::process::id(),
            harnesser_core::util::now_unix()
        ));
        let _ = fs::remove_dir_all(&temp);
        let config = temp.join("catalog");
        let overlay = temp.join("overlay");
        fs::create_dir_all(config.join("agents")).unwrap();
        fs::create_dir_all(config.join("plugins/caveman")).unwrap();
        fs::write(config.join("agents/coder.md"), "catalog coder").unwrap();
        fs::write(config.join("plugins/caveman/index.js"), "catalog plugin").unwrap();
        fs::write(config.join("AGENTS.md"), "catalog instructions").unwrap();
        fs::write(
            config.join("cli.json"),
            r#"{"theme":"dark","model":"base"}"#,
        )
        .unwrap();
        fs::write(
            config.join("opencode.json"),
            r#"{
                "model":"base",
                "permissions":[{"action":"shell","resource":"*","effect":"ask"}],
                "plugins":["./plugins/caveman"],
                "mcp":{"servers":{"cat":{"type":"local","command":["node","cat.js"]}}}
            }"#,
        )
        .unwrap();
        fs::create_dir_all(overlay.join("agents")).unwrap();
        fs::create_dir_all(overlay.join("plugins/caveman")).unwrap();
        fs::create_dir_all(overlay.join("plugins/extra")).unwrap();
        fs::write(overlay.join("agents/coder.md"), "profile coder").unwrap();
        fs::write(overlay.join("plugins/caveman/index.js"), "profile plugin").unwrap();
        fs::write(overlay.join("plugins/extra/index.js"), "extra plugin").unwrap();
        fs::write(overlay.join("AGENTS.md"), "profile instructions").unwrap();
        fs::write(overlay.join("cli.json"), r#"{"theme":"profile"}"#).unwrap();
        fs::write(
            overlay.join("mcp.json"),
            r#"{"extra":{"type":"local","command":["node","extra.js"]}}"#,
        )
        .unwrap();
        fs::write(
            overlay.join("opencode.json"),
            r#"{
                "model":"profile-model",
                "permissions":[{"action":"edit","resource":"*","effect":"deny"}],
                "policies":[{"action":"provider.use","resource":"local","effect":"allow"}],
                "plugins":["./plugins/caveman"]
            }"#,
        )
        .unwrap();
        let inventory = crate::scan::scan(&harnesser_core::ports::ScanContext {
            home: temp.clone(),
            config_dir: config.clone(),
            overlay_dir: Some(overlay.clone()),
        })
        .unwrap();
        let dest = temp.join("generated");
        let plan = build(&Profile::default(), &inventory, &dest, Some(&overlay)).unwrap();
        let file = |suffix: &str| {
            plan.files
                .iter()
                .find(|file| file.path.ends_with(suffix))
                .unwrap_or_else(|| panic!("missing file {suffix}"))
        };
        assert_eq!(
            std::str::from_utf8(&file("AGENTS.md").contents).unwrap(),
            "profile instructions"
        );
        assert_eq!(
            std::str::from_utf8(&file("agents/coder.md").contents).unwrap(),
            "profile coder"
        );
        assert_eq!(
            std::str::from_utf8(&file("plugins/caveman/index.js").contents).unwrap(),
            "profile plugin"
        );
        assert_eq!(
            std::str::from_utf8(&file("plugins/extra/index.js").contents).unwrap(),
            "extra plugin"
        );
        let cli: serde_json::Value = serde_json::from_slice(&file("cli.json").contents).unwrap();
        assert_eq!(cli["theme"], "profile");
        assert_eq!(cli["model"], "base");
        let opencode: serde_json::Value =
            serde_json::from_slice(&file("opencode.json").contents).unwrap();
        assert_eq!(opencode["model"], "profile-model");
        assert_eq!(opencode["permissions"].as_array().unwrap().len(), 2);
        assert_eq!(opencode["policies"].as_array().unwrap().len(), 1);
        let plugins: Vec<&str> = opencode["plugins"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|value| value.as_str())
            .collect();
        assert!(plugins.contains(&"./plugins/caveman"), "{plugins:?}");
        assert!(plugins.contains(&"./plugins/extra"), "{plugins:?}");
        assert_eq!(opencode["mcp"]["servers"]["cat"]["type"], "local");
        assert_eq!(opencode["mcp"]["servers"]["extra"]["type"], "local");

        let mut profile = Profile::default();
        profile.disabled.set(ItemKind::Plugin, "extra", true);
        let plan = build(&profile, &inventory, &dest, Some(&overlay)).unwrap();
        assert!(!plan
            .files
            .iter()
            .any(|file| file.path.ends_with("plugins/extra/index.js")));
        let opencode: serde_json::Value = serde_json::from_slice(
            plan.files
                .iter()
                .find(|file| file.path.ends_with("opencode.json"))
                .unwrap()
                .contents
                .as_slice(),
        )
        .unwrap();
        let plugins: Vec<&str> = opencode["plugins"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|value| value.as_str())
            .collect();
        assert!(!plugins.contains(&"./plugins/extra"), "{plugins:?}");
        let _ = fs::remove_dir_all(&temp);
    }

    #[test]
    fn cli_json_keeps_plugins_and_verify_catches_removal() {
        let temp = std::env::temp_dir().join(format!(
            "harnesser-plan-cli-plugins-{}-{}",
            std::process::id(),
            harnesser_core::util::now_unix()
        ));
        let _ = fs::remove_dir_all(&temp);
        let config = temp.join("catalog");
        let overlay = temp.join("overlay");
        fs::create_dir_all(&config).unwrap();
        fs::create_dir_all(&overlay).unwrap();
        fs::write(
            config.join("cli.json"),
            r#"{"theme":"dark","plugins":["a","b"]}"#,
        )
        .unwrap();
        fs::write(
            overlay.join("cli.json"),
            r#"{"theme":"profile","plugins":["b","c"]}"#,
        )
        .unwrap();
        let inventory = Inventory {
            harness: "opencode".into(),
            source_dir: config,
            items: vec![],
            warnings: vec![],
        };
        let dest = temp.join("generated");
        let plan = build(&Profile::default(), &inventory, &dest, Some(&overlay)).unwrap();
        let file = plan
            .files
            .iter()
            .find(|file| file.path.ends_with("cli.json"))
            .expect("generated cli.json");
        let cli: serde_json::Value = serde_json::from_slice(&file.contents).unwrap();
        let plugins = cli_plugins(&cli);
        assert_eq!(plugins, vec!["a", "b", "c"]);

        fs::create_dir_all(&dest).unwrap();
        fs::write(dest.join("cli.json"), &file.contents).unwrap();
        verify_cli_plugins(&plan).unwrap();

        fs::write(dest.join("cli.json"), r#"{"theme":"profile"}"#).unwrap();
        let err = verify_cli_plugins(&plan).unwrap_err();
        assert!(err.to_string().contains("lost cli.json plugins"), "{err}");
        let _ = fs::remove_dir_all(&temp);
    }

    #[test]
    fn cli_plugin_guard_rejects_a_plugin_dropped_by_merge() {
        let expected = vec!["a".to_string(), "b".to_string()];
        let generated = serde_json::json!({"plugins": ["a"]});
        let err = ensure_plugins_present(&expected, &generated, Path::new("cli.json")).unwrap_err();
        assert!(
            err.to_string().contains("lost cli.json plugins: b"),
            "{err}"
        );
    }
}
