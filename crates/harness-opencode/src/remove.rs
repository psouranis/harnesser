use crate::config::{is_local_spec, package_id, resolve_local};
use crate::jsonc;
use harnesser_core::domain::{Item, ItemKind, RemovalReport, Warning};
use harnesser_core::util::atomic_write;
use harnesser_core::{Error, Result};
use serde::Serialize;
use serde_json::Value;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

#[derive(Serialize)]
struct Manifest {
    kind: ItemKind,
    id: String,
    removed: Vec<PathBuf>,
    config_files: Vec<PathBuf>,
}

pub fn remove(config_dir: &Path, item: &Item, backup: &Path) -> Result<RemovalReport> {
    let mut removed = Vec::new();
    let mut config_files = Vec::new();
    let mut warnings = Vec::new();
    match item.kind {
        ItemKind::Mcp => remove_mcp(config_dir, item, backup, &mut config_files)?,
        ItemKind::Plugin => remove_plugin(
            config_dir,
            item,
            backup,
            &mut removed,
            &mut config_files,
            &mut warnings,
        )?,
        _ => {
            return Err(Error::InvalidInput(
                "removal supports plugins and MCP servers".to_string(),
            ))
        }
    }

    let manifest = Manifest {
        kind: item.kind,
        id: item.id.clone(),
        removed: removed.clone(),
        config_files: config_files.clone(),
    };
    let mut bytes = serde_json::to_vec_pretty(&manifest)?;
    bytes.push(b'\n');
    atomic_write(&backup.join("manifest.json"), &bytes, 0o600)?;

    Ok(RemovalReport {
        kind: item.kind,
        id: item.id.clone(),
        backup: backup.to_path_buf(),
        removed,
        config_files,
        warnings,
    })
}

fn remove_plugin(
    config_dir: &Path,
    item: &Item,
    backup: &Path,
    removed: &mut Vec<PathBuf>,
    config_files: &mut Vec<PathBuf>,
    warnings: &mut Vec<Warning>,
) -> Result<()> {
    if let Some(path) = &item.path {
        if path.exists() || fs::symlink_metadata(path).is_ok() {
            let asset_backup = backup.join("assets").join(file_name(path));
            if let Some(parent) = asset_backup.parent() {
                fs::create_dir_all(parent)
                    .map_err(|err| Error::io(format!("create {}", parent.display()), err))?;
            }
            fs::rename(path, &asset_backup).map_err(|err| {
                Error::io(
                    format!("back up {} -> {}", path.display(), asset_backup.display()),
                    err,
                )
            })?;
            removed.push(path.clone());
        } else {
            warnings.push(Warning::new(
                "missing_asset",
                format!("{} is already missing", path.display()),
            ));
        }
        if let Some(path) = edit_json(&config_dir.join("tui.json"), backup, |value| {
            clean_tui_plugins(value, path)
        })? {
            config_files.push(path);
        }
        if let Some(path) = edit_json(&config_dir.join("opencode.jsonc"), backup, |value| {
            clean_plugin_array(value, config_dir, item)
        })? {
            config_files.push(path);
        }
    } else {
        let mut changed = false;
        if let Some(path) = edit_json(&config_dir.join("opencode.jsonc"), backup, |value| {
            clean_plugin_array(value, config_dir, item)
        })? {
            config_files.push(path);
            changed = true;
        }
        if let Some(path) = edit_json(&config_dir.join("tui.json"), backup, |value| {
            clean_tui_package(value, item)
        })? {
            config_files.push(path);
            changed = true;
        }
        if !changed {
            return Err(Error::InvalidInput(format!(
                "plugin {:?} is not listed in a writable config",
                item.id
            )));
        }
    }
    Ok(())
}

fn remove_mcp(
    config_dir: &Path,
    item: &Item,
    backup: &Path,
    config_files: &mut Vec<PathBuf>,
) -> Result<()> {
    for name in ["opencode.jsonc", "opencode.json"] {
        let path = config_dir.join(name);
        if !path.is_file() {
            continue;
        }
        let is_shared = fs::symlink_metadata(&path)
            .map(|meta| meta.file_type().is_symlink())
            .unwrap_or(false);
        if is_shared {
            continue;
        }
        if let Some(path) = edit_json(&path, backup, |value| remove_mcp_value(value, &item.id))? {
            config_files.push(path);
            return Ok(());
        }
    }
    Err(Error::InvalidInput(format!(
        "MCP {:?} is not in a writable config (project or shared config left untouched)",
        item.id
    )))
}

fn remove_mcp_value(value: &mut Value, id: &str) -> bool {
    let Some(mcp) = value.get_mut("mcp").and_then(Value::as_object_mut) else {
        return false;
    };
    if let Some(servers) = mcp.get_mut("servers").and_then(Value::as_object_mut) {
        if servers.remove(id).is_some() {
            return true;
        }
    }
    mcp.remove(id).is_some()
}

fn clean_plugin_array(value: &mut Value, config_dir: &Path, item: &Item) -> bool {
    let mut changed = false;
    for key in ["plugins", "plugin"] {
        let Some(entries) = value.get_mut(key).and_then(Value::as_array_mut) else {
            continue;
        };
        let before = entries.len();
        entries.retain(|entry| !matches_plugin_entry(entry, config_dir, item));
        changed |= entries.len() != before;
    }
    changed
}

fn matches_plugin_entry(entry: &Value, config_dir: &Path, item: &Item) -> bool {
    let spec = match entry {
        Value::String(spec) => spec.as_str(),
        Value::Object(object) => match object.get("package").and_then(Value::as_str) {
            Some(spec) => spec,
            None => return false,
        },
        _ => return false,
    };
    if is_local_spec(spec) {
        let path = resolve_local(spec, config_dir);
        return match &item.path {
            Some(target) => path == *target || path.starts_with(target),
            None => false,
        };
    }
    package_id(spec) == item.id
        || spec == item.id
        || item
            .detail
            .as_deref()
            .and_then(|detail| detail.strip_prefix("package plugin: "))
            .map(|raw| raw == spec)
            .unwrap_or(false)
}

fn clean_tui_plugins(value: &mut Value, removed_path: &Path) -> bool {
    let Some(entries) = value.get_mut("plugin").and_then(Value::as_array_mut) else {
        return false;
    };
    let before = entries.len();
    entries.retain(|entry| {
        let Some(spec) = entry.as_str() else {
            return true;
        };
        let path = spec.strip_prefix("file://").unwrap_or(spec);
        let path = PathBuf::from(path);
        !(path == removed_path || path.starts_with(removed_path))
    });
    entries.len() != before
}

fn clean_tui_package(value: &mut Value, item: &Item) -> bool {
    let Some(entries) = value.get_mut("plugin").and_then(Value::as_array_mut) else {
        return false;
    };
    let before = entries.len();
    entries.retain(|entry| {
        let Some(spec) = entry.as_str() else {
            return true;
        };
        package_id(spec) != item.id && spec != item.id
    });
    entries.len() != before
}

fn edit_json<F>(path: &Path, backup: &Path, mut transform: F) -> Result<Option<PathBuf>>
where
    F: FnMut(&mut Value) -> bool,
{
    if !path.is_file() {
        return Ok(None);
    }
    if fs::symlink_metadata(path)
        .map(|meta| meta.file_type().is_symlink())
        .unwrap_or(false)
    {
        return Err(Error::InvalidInput(format!(
            "refusing to edit shared symlinked config {}",
            path.display()
        )));
    }
    let text = fs::read_to_string(path)
        .map_err(|err| Error::io(format!("read {}", path.display()), err))?;
    let clean = jsonc::strip(&text);
    let mut value: Value = serde_json::from_str(&clean)
        .map_err(|err| Error::json(format!("parse {}", path.display()), err))?;
    if !transform(&mut value) {
        return Ok(None);
    }
    let backup_path = backup.join("config").join(file_name(path));
    if let Some(parent) = backup_path.parent() {
        fs::create_dir_all(parent)
            .map_err(|err| Error::io(format!("create {}", parent.display()), err))?;
    }
    fs::copy(path, &backup_path)
        .map_err(|err| Error::io(format!("back up {}", path.display()), err))?;
    fs::set_permissions(&backup_path, fs::Permissions::from_mode(0o600))
        .map_err(|err| Error::io(format!("chmod {}", backup_path.display()), err))?;
    let mut bytes = serde_json::to_vec_pretty(&value)?;
    bytes.push(b'\n');
    atomic_write(path, &bytes, 0o644)?;
    Ok(Some(path.to_path_buf()))
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("removed")
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use harnesser_core::domain::Source;

    fn item(kind: ItemKind, id: &str, path: Option<PathBuf>) -> Item {
        Item {
            id: id.to_string(),
            kind,
            name: id.to_string(),
            description: String::new(),
            source: Source::Global,
            path,
            policy: None,
            detail: None,
            shadows_catalog: false,
        }
    }

    #[test]
    fn removes_local_plugin_and_tui_entry() {
        let temp = std::env::temp_dir().join(format!("harnesser-remove-{}", std::process::id()));
        let _ = fs::remove_dir_all(&temp);
        let config = temp.join("config");
        let plugin = config.join("plugins/orca");
        fs::create_dir_all(&plugin).unwrap();
        fs::write(plugin.join("tui.js"), "x").unwrap();
        let tui = format!("{{\"plugin\":[\"file://{}/tui.js\"]}}", plugin.display());
        fs::write(config.join("tui.json"), tui).unwrap();
        let item = item(ItemKind::Plugin, "orca", Some(plugin.clone()));
        fs::create_dir_all(temp.join("backup")).unwrap();
        let report = remove(&config, &item, &temp.join("backup")).unwrap();
        assert!(!plugin.exists());
        assert!(report.removed.contains(&plugin));
        let tui: Value =
            serde_json::from_str(&fs::read_to_string(config.join("tui.json")).unwrap()).unwrap();
        assert_eq!(tui["plugin"].as_array().unwrap().len(), 0);
        let _ = fs::remove_dir_all(&temp);
    }

    #[test]
    fn removes_package_plugin_entry() {
        let temp =
            std::env::temp_dir().join(format!("harnesser-remove-pkg-{}", std::process::id()));
        let _ = fs::remove_dir_all(&temp);
        let config = temp.join("config");
        fs::create_dir_all(&config).unwrap();
        fs::write(
            config.join("opencode.jsonc"),
            r#"{"plugins":["superpowers@git+https://github.com/obra/superpowers.git","other"]}"#,
        )
        .unwrap();
        fs::create_dir_all(temp.join("backup")).unwrap();
        let mut item = item(ItemKind::Plugin, "superpowers", None);
        item.detail =
            Some("package plugin: superpowers@git+https://github.com/obra/superpowers.git".into());
        let report = remove(&config, &item, &temp.join("backup")).unwrap();
        assert_eq!(report.config_files.len(), 1);
        let value: Value =
            serde_json::from_str(&fs::read_to_string(config.join("opencode.jsonc")).unwrap())
                .unwrap();
        assert_eq!(value["plugins"].as_array().unwrap().len(), 1);
        assert_eq!(value["plugins"][0], "other");
        let _ = fs::remove_dir_all(&temp);
    }

    #[test]
    fn removes_mcp_from_v2_servers() {
        let temp =
            std::env::temp_dir().join(format!("harnesser-remove-mcp-{}", std::process::id()));
        let _ = fs::remove_dir_all(&temp);
        let config = temp.join("config");
        fs::create_dir_all(&config).unwrap();
        fs::write(
            config.join("opencode.jsonc"),
            r#"{"mcp":{"servers":{"claude-mem":{"type":"local"}}}}"#,
        )
        .unwrap();
        fs::create_dir_all(temp.join("backup")).unwrap();
        let item = item(ItemKind::Mcp, "claude-mem", None);
        let report = remove(&config, &item, &temp.join("backup")).unwrap();
        assert_eq!(report.config_files.len(), 1);
        let value: Value =
            serde_json::from_str(&fs::read_to_string(config.join("opencode.jsonc")).unwrap())
                .unwrap();
        assert!(value["mcp"]["servers"].get("claude-mem").is_none());
        let _ = fs::remove_dir_all(&temp);
    }
}
