//! Profile-local overlay install/update/remove operations.

use crate::sources;
use harnesser_core::domain::{ItemKind, Warning};
use harnesser_core::overlay::{
    overlay_entry_path, OverlayEntry, OverlayKind, OverlayOperationReport, OverlayOrigin,
    OverlayRemovalReport, OverlayStore,
};
use harnesser_core::util::{atomic_write, copy_dir_all, remove_any};
use harnesser_core::{Core, Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

const CONFIG_FILES: &[&str] = &["opencode.json", "opencode.jsonc", "cli.json", "tui.json"];

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct OverlayListItem {
    #[serde(flatten)]
    pub entry: OverlayEntry,
    pub path: PathBuf,
    pub exists: bool,
}

pub fn list(core: &Core, profile: &str) -> Result<Vec<OverlayListItem>> {
    core.profile(profile)?;
    let store = OverlayStore::new(core.roots().overlay_root());
    let dir = store.dir(profile);
    let manifest = store.load(profile)?;
    let mut items: Vec<OverlayListItem> = manifest
        .entries
        .into_iter()
        .map(|entry| {
            let path = overlay_entry_path(&dir, entry.kind, &entry.id);
            let exists = path.exists();
            OverlayListItem {
                entry,
                path,
                exists,
            }
        })
        .collect();
    items.sort_by(|left, right| {
        left.entry
            .kind
            .cmp(&right.entry.kind)
            .then_with(|| left.entry.id.cmp(&right.entry.id))
    });
    Ok(items)
}

pub fn install(
    core: &Core,
    profile: &str,
    kind: OverlayKind,
    source: &str,
    name: Option<&str>,
    replace: bool,
    from_catalog: bool,
) -> Result<OverlayOperationReport> {
    core.profile(profile)?;
    if kind == OverlayKind::Mcp {
        let id = name.ok_or_else(|| {
            Error::InvalidInput("install mcp needs a server name (--name <name>)".to_string())
        })?;
        return install_mcp(core, profile, id, source, replace);
    }

    let mut fetched: Option<PathBuf> = None;
    let id: String;
    let source_path: PathBuf;
    let origin: OverlayOrigin;
    let spec: String;
    match kind {
        OverlayKind::Plugin => {
            if from_catalog {
                let (item_id, path) = catalog_item_path(core, ItemKind::Plugin, source)?;
                id = name.unwrap_or(&item_id).to_string();
                spec = item_id;
                source_path = path;
                origin = OverlayOrigin::Catalog;
            } else {
                let path = PathBuf::from(source);
                if path.exists() {
                    if !path.is_dir() && !path.is_file() {
                        return Err(Error::InvalidInput(format!(
                            "plugin source is not a file or directory: {}",
                            path.display()
                        )));
                    }
                    let default_name = if path.is_dir() {
                        path.file_name()
                    } else {
                        path.file_stem()
                    }
                    .and_then(|name| name.to_str())
                    .unwrap_or("plugin");
                    id = name.unwrap_or(default_name).to_string();
                    let canonical = fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
                    spec = canonical.display().to_string();
                    source_path = canonical;
                    origin = OverlayOrigin::Path;
                } else {
                    if name.is_none() && !looks_like_plugin_spec(source) {
                        return Err(Error::InvalidInput(format!(
                            "plugin source does not exist: {source}"
                        )));
                    }
                    let (fetched_name, dir) = sources::fetch_plugin(source)?;
                    id = name.unwrap_or(&fetched_name).to_string();
                    spec = source.to_string();
                    source_path = dir.clone();
                    origin = if sources::git_spec(source).is_some() {
                        OverlayOrigin::Git
                    } else {
                        OverlayOrigin::Npm
                    };
                    fetched = Some(dir);
                }
            }
        }
        OverlayKind::Agent | OverlayKind::Command => {
            let item_kind = kind.item_kind().unwrap_or(ItemKind::Agent);
            if from_catalog {
                let (item_id, path) = catalog_item_path(core, item_kind, source)?;
                id = name.unwrap_or(&item_id).to_string();
                spec = item_id;
                source_path = path;
                origin = OverlayOrigin::Catalog;
            } else {
                let path = PathBuf::from(source);
                if !path.is_file() {
                    return Err(Error::InvalidInput(format!(
                        "{} source is not a file: {source}",
                        kind.singular()
                    )));
                }
                let default_name = path
                    .file_stem()
                    .and_then(|name| name.to_str())
                    .unwrap_or("item");
                id = name.unwrap_or(default_name).to_string();
                source_path = fs::canonicalize(&path).unwrap_or(path);
                spec = source_path.display().to_string();
                origin = OverlayOrigin::Path;
            }
        }
        OverlayKind::Skill => {
            if from_catalog {
                let (item_id, path) = catalog_item_path(core, ItemKind::Skill, source)?;
                id = name.unwrap_or(&item_id).to_string();
                spec = item_id;
                source_path = path;
                origin = OverlayOrigin::Catalog;
            } else {
                let path = PathBuf::from(source);
                if !path.exists() {
                    return Err(Error::InvalidInput(format!(
                        "skill source does not exist: {source}"
                    )));
                }
                if path.is_dir() && !path.join("SKILL.md").is_file() {
                    return Err(Error::InvalidInput(format!(
                        "skill directory must contain SKILL.md: {}",
                        path.display()
                    )));
                }
                if !path.is_dir() && !path.is_file() {
                    return Err(Error::InvalidInput(format!(
                        "skill source is not a directory or file: {}",
                        path.display()
                    )));
                }
                let default_name = if path.is_dir() {
                    path.file_name()
                } else {
                    path.file_stem()
                }
                .and_then(|name| name.to_str())
                .unwrap_or("skill");
                id = name.unwrap_or(default_name).to_string();
                source_path = fs::canonicalize(&path).unwrap_or(path);
                spec = source_path.display().to_string();
                origin = OverlayOrigin::Path;
            }
        }
        OverlayKind::Instructions => {
            id = "AGENTS.md".to_string();
            if from_catalog {
                let path = core.roots().opencode_config_dir.join("AGENTS.md");
                if !path.is_file() {
                    return Err(Error::InvalidInput(
                        "catalog has no AGENTS.md to copy".to_string(),
                    ));
                }
                source_path = path;
                spec = "AGENTS.md".to_string();
                origin = OverlayOrigin::Catalog;
            } else {
                let path = PathBuf::from(source);
                if !path.is_file() {
                    return Err(Error::InvalidInput(format!(
                        "instructions source is not a file: {source}"
                    )));
                }
                source_path = fs::canonicalize(&path).unwrap_or(path);
                spec = source_path.display().to_string();
                origin = OverlayOrigin::Path;
            }
        }
        OverlayKind::Config => {
            let config_name = name
                .filter(|value| !value.is_empty())
                .ok_or_else(|| {
                    Error::InvalidInput(format!(
                        "install config needs one of {}",
                        CONFIG_FILES.join(", ")
                    ))
                })?
                .to_string();
            if !CONFIG_FILES.contains(&config_name.as_str()) {
                return Err(Error::InvalidInput(format!(
                    "config patch must be one of {}, not {config_name:?}",
                    CONFIG_FILES.join(", ")
                )));
            }
            id = config_name;
            if from_catalog {
                let path = core.roots().opencode_config_dir.join(&id);
                if !path.is_file() {
                    return Err(Error::InvalidInput(format!(
                        "catalog has no {} to copy",
                        id
                    )));
                }
                source_path = path;
                spec = id.clone();
                origin = OverlayOrigin::Catalog;
            } else {
                let path = PathBuf::from(source);
                if !path.is_file() {
                    return Err(Error::InvalidInput(format!(
                        "config source is not a file: {source}"
                    )));
                }
                source_path = fs::canonicalize(&path).unwrap_or(path);
                spec = source_path.display().to_string();
                origin = OverlayOrigin::Path;
            }
        }
        OverlayKind::Mcp => unreachable!("handled above"),
    }

    match kind {
        OverlayKind::Plugin | OverlayKind::Mcp if !sources::valid_name(&id) => {
            return Err(Error::InvalidInput(format!(
                "invalid {} name {:?}; use letters, digits, '-', '_', '.', '@'",
                kind.singular(),
                id
            )));
        }
        OverlayKind::Agent | OverlayKind::Command | OverlayKind::Skill if !valid_asset_id(&id) => {
            return Err(Error::InvalidInput(format!(
                "invalid {} id {:?}",
                kind.singular(),
                id
            )));
        }
        _ => {}
    }

    let dir = core.roots().overlay_dir(profile);
    let target = overlay_entry_path(&dir, kind, &id);
    let overlay_exists = target.exists();
    if overlay_exists && !replace {
        return Err(Error::InvalidInput(format!(
            "profile {profile} already has overlay {} {}; pass --replace to overwrite it",
            kind.singular(),
            id
        )));
    }
    let shadow = catalog_has(core, kind, &id)?;
    if shadow
        && !replace
        && !from_catalog
        && !matches!(kind, OverlayKind::Instructions | OverlayKind::Config)
    {
        return Err(Error::InvalidInput(format!(
            "{} {} already exists in the catalog; pass --replace to shadow it in profile {profile} (or --from-catalog to fork it)",
            kind.singular(),
            id
        )));
    }
    if kind == OverlayKind::Config {
        match harnesser_core::jsonc::read_jsonc(&source_path) {
            Ok(Value::Object(_)) => {}
            Ok(_) => {
                return Err(Error::InvalidInput(format!(
                    "config patch {} must contain a JSON object",
                    source_path.display()
                )))
            }
            Err(err) => {
                return Err(Error::InvalidInput(format!(
                    "invalid config patch {}: {err}",
                    source_path.display()
                )))
            }
        }
    }

    if overlay_exists {
        remove_any(&target)?;
    }
    copy_asset(&source_path, &target, kind)?;
    let version = if kind == OverlayKind::Plugin {
        sources::package_version(&target)
    } else {
        "local".to_string()
    };
    let hash = sources::path_hash(&target);
    let entry = OverlayEntry {
        kind,
        id: id.clone(),
        source: origin,
        spec,
        version: version.clone(),
        hash,
        installed_at: harnesser_core::util::now_unix(),
        shadows_catalog: shadow,
    };
    let report_spec = entry.spec.clone();
    let store = OverlayStore::new(core.roots().overlay_root());
    let mut manifest = store.load(profile)?;
    manifest.upsert(entry);
    store.save(profile, &manifest)?;
    if let Some(path) = fetched {
        let _ = remove_any(&path);
    }
    Ok(OverlayOperationReport {
        profile: profile.to_string(),
        kind,
        id,
        path: target,
        manifest: store.manifest_path(profile),
        source: origin,
        spec: report_spec,
        version,
        shadows_catalog: shadow,
        warnings: Vec::new(),
    })
}

pub fn install_mcp(
    core: &Core,
    profile: &str,
    name: &str,
    source: &str,
    replace: bool,
) -> Result<OverlayOperationReport> {
    core.profile(profile)?;
    if !sources::valid_name(name) {
        return Err(Error::InvalidInput(format!(
            "invalid MCP server name {:?}",
            name
        )));
    }
    let (raw, origin, spec) = if Path::new(source).is_file() {
        let path = fs::canonicalize(source).unwrap_or_else(|_| PathBuf::from(source));
        let value = harnesser_core::jsonc::read_jsonc(&path)?;
        (value, OverlayOrigin::Path, path.display().to_string())
    } else if source.trim_start().starts_with('{') {
        let value: Value = serde_json::from_str(source)?;
        (value, OverlayOrigin::Local, source.to_string())
    } else {
        return Err(Error::InvalidInput(format!(
            "MCP definition is not a JSON file or inline JSON object: {source}"
        )));
    };
    let definition = extract_mcp_definition(raw, name)?;
    if !definition.is_object() {
        return Err(Error::InvalidInput(format!(
            "MCP server {name} definition must be a JSON object"
        )));
    }
    let dir = core.roots().overlay_dir(profile);
    let mcp_path = dir.join("mcp.json");
    let mut servers = load_mcp_servers(&mcp_path)?;
    let overlay_exists = servers.contains_key(name);
    if overlay_exists && !replace {
        return Err(Error::InvalidInput(format!(
            "profile {profile} already has overlay MCP {}, pass --replace to overwrite it",
            name
        )));
    }
    let shadow = catalog_has(core, OverlayKind::Mcp, name)?;
    if shadow && !replace {
        return Err(Error::InvalidInput(format!(
            "MCP server {name} already exists in the catalog; pass --replace to shadow it in profile {profile}"
        )));
    }
    servers.insert(name.to_string(), definition);
    fs::create_dir_all(&dir).map_err(|err| Error::io(format!("create {}", dir.display()), err))?;
    write_mcp_servers(&mcp_path, &servers)?;
    let mut report_spec = spec.clone();
    if origin == OverlayOrigin::Local && report_spec.chars().count() > 120 {
        report_spec = format!("{}…", report_spec.chars().take(119).collect::<String>());
    }
    let entry = OverlayEntry {
        kind: OverlayKind::Mcp,
        id: name.to_string(),
        source: origin,
        spec,
        version: "local".to_string(),
        hash: sources::path_hash(&mcp_path),
        installed_at: harnesser_core::util::now_unix(),
        shadows_catalog: shadow,
    };
    let store = OverlayStore::new(core.roots().overlay_root());
    let mut manifest = store.load(profile)?;
    manifest.upsert(entry);
    store.save(profile, &manifest)?;
    Ok(OverlayOperationReport {
        profile: profile.to_string(),
        kind: OverlayKind::Mcp,
        id: name.to_string(),
        path: mcp_path,
        manifest: store.manifest_path(profile),
        source: origin,
        spec: report_spec,
        version: "local".to_string(),
        shadows_catalog: shadow,
        warnings: Vec::new(),
    })
}

pub fn remove(
    core: &Core,
    profile: &str,
    kind: OverlayKind,
    id: &str,
) -> Result<OverlayRemovalReport> {
    core.profile(profile)?;
    let roots = core.roots();
    let dir = roots.overlay_dir(profile);
    let store = OverlayStore::new(roots.overlay_root());
    let mut manifest = store.load(profile)?;
    let entry = manifest.find(kind, id).cloned();
    let backup = fresh_backup_dir(roots, profile, kind, id)?;
    let mut removed = Vec::new();
    let mut warnings = Vec::new();

    if kind == OverlayKind::Mcp {
        let mcp_path = dir.join("mcp.json");
        let mut servers = if mcp_path.is_file() {
            let backup_config = backup.join("config/mcp.json");
            if let Some(parent) = backup_config.parent() {
                fs::create_dir_all(parent)
                    .map_err(|err| Error::io(format!("create {}", parent.display()), err))?;
            }
            fs::copy(&mcp_path, &backup_config)
                .map_err(|err| Error::io(format!("back up {}", mcp_path.display()), err))?;
            let _ = fs::set_permissions(&backup_config, fs::Permissions::from_mode(0o600));
            load_mcp_servers(&mcp_path)?
        } else {
            Map::new()
        };
        let existed_in_file = servers.remove(id).is_some();
        if entry.is_none() && !existed_in_file {
            return Err(Error::InvalidInput(format!(
                "MCP server {id} is not in profile {profile}'s overlay"
            )));
        }
        if !existed_in_file {
            warnings.push(Warning::new(
                "overlay_missing_asset",
                format!("MCP server {id} was recorded but missing from mcp.json"),
            ));
        }
        if servers.is_empty() {
            if mcp_path.is_file() {
                fs::remove_file(&mcp_path)
                    .map_err(|err| Error::io(format!("remove {}", mcp_path.display()), err))?;
                removed.push(mcp_path);
            }
        } else {
            write_mcp_servers(&mcp_path, &servers)?;
        }
    } else {
        let target = overlay_entry_path(&dir, kind, id);
        if target.exists() {
            let file_name = target
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("asset");
            let asset_backup = backup.join("assets").join(file_name);
            if let Some(parent) = asset_backup.parent() {
                fs::create_dir_all(parent)
                    .map_err(|err| Error::io(format!("create {}", parent.display()), err))?;
            }
            fs::rename(&target, &asset_backup)
                .map_err(|err| Error::io(format!("back up {}", target.display()), err))?;
            removed.push(target);
        } else if entry.is_none() {
            return Err(Error::InvalidInput(format!(
                "{} {id} is not in profile {profile}'s overlay",
                kind.singular()
            )));
        } else {
            warnings.push(Warning::new(
                "overlay_missing_asset",
                format!(
                    "{} {id} was recorded but {} is missing",
                    kind.singular(),
                    target.display()
                ),
            ));
        }
    }

    if manifest.remove(kind, id).is_none() && entry.is_none() {
        // The overlay file was unrecorded; still persist the remaining manifest.
    }
    store.save(profile, &manifest)?;
    let backup_manifest = serde_json::json!({
        "profile": profile,
        "kind": kind,
        "id": id,
        "removed": removed,
    });
    let mut bytes = serde_json::to_vec_pretty(&backup_manifest)?;
    bytes.push(b'\n');
    atomic_write(&backup.join("manifest.json"), &bytes, 0o600)?;

    if let Some(item_kind) = kind.item_kind() {
        let mut profile_value = core.profile(profile)?;
        let mut changed = false;
        if profile_value.disabled.is_disabled(item_kind, id) {
            profile_value.disabled.set(item_kind, id, false);
            changed = true;
        }
        if item_kind == ItemKind::Plugin {
            let overlay_path = overlay_entry_path(&dir, kind, id);
            profile_value
                .disabled
                .plugins
                .remove(&overlay_path.display().to_string());
            profile_value.disabled.plugins.remove(id);
            let before = profile_value.plugins.len();
            profile_value
                .plugins
                .retain(|pin| pin.name != id && pin.spec != id);
            changed |= before != profile_value.plugins.len();
        }
        if changed {
            core.save_profile(profile, &profile_value)?;
        }
    }

    Ok(OverlayRemovalReport {
        profile: profile.to_string(),
        kind,
        id: id.to_string(),
        backup,
        removed,
        manifest: store.manifest_path(profile),
        warnings,
    })
}

pub fn update(
    core: &Core,
    profile: &str,
    kind_filter: Option<OverlayKind>,
    id_filter: Option<&str>,
) -> Result<Vec<OverlayOperationReport>> {
    core.profile(profile)?;
    let store = OverlayStore::new(core.roots().overlay_root());
    let manifest = store.load(profile)?;
    let mut updated = Vec::new();
    for entry in manifest.entries {
        if kind_filter.is_some_and(|kind| kind != entry.kind) {
            continue;
        }
        if id_filter.is_some_and(|wanted| wanted != entry.id) {
            continue;
        }
        let report = match entry.source {
            OverlayOrigin::Local => {
                if entry.kind == OverlayKind::Mcp {
                    install_mcp(core, profile, &entry.id, &entry.spec, true)?
                } else {
                    continue;
                }
            }
            OverlayOrigin::Catalog => {
                let source = if entry.spec.is_empty() {
                    entry.id.clone()
                } else {
                    entry.spec.clone()
                };
                install_overlay_with_kind(
                    core,
                    profile,
                    entry.kind,
                    &source,
                    Some(&entry.id),
                    true,
                    true,
                )?
            }
            OverlayOrigin::Path => {
                if entry.kind == OverlayKind::Mcp {
                    install_mcp(core, profile, &entry.id, &entry.spec, true)?
                } else {
                    install_overlay_with_kind(
                        core,
                        profile,
                        entry.kind,
                        &entry.spec,
                        Some(&entry.id),
                        true,
                        false,
                    )?
                }
            }
            OverlayOrigin::Git | OverlayOrigin::Npm => install_overlay_with_kind(
                core,
                profile,
                entry.kind,
                &entry.spec,
                Some(&entry.id),
                true,
                false,
            )?,
        };
        updated.push(report);
    }
    Ok(updated)
}

fn install_overlay_with_kind(
    core: &Core,
    profile: &str,
    kind: OverlayKind,
    source: &str,
    name: Option<&str>,
    replace: bool,
    from_catalog: bool,
) -> Result<OverlayOperationReport> {
    // Config patches need their filename passed as the name; all other kinds
    // follow the generic installer.
    if kind == OverlayKind::Config {
        let name = name.ok_or_else(|| {
            Error::InvalidInput("config overlay entry has no filename".to_string())
        })?;
        return install(
            core,
            profile,
            kind,
            source,
            Some(name),
            replace,
            from_catalog,
        );
    }
    install(core, profile, kind, source, name, replace, from_catalog)
}

fn catalog_item_path(core: &Core, kind: ItemKind, source: &str) -> Result<(String, PathBuf)> {
    let inventory = core.inventory()?;
    let item = inventory
        .items
        .iter()
        .find(|item| item.kind == kind && (item.id == source || item.name == source))
        .ok_or_else(|| {
            Error::InvalidInput(format!("catalog has no {} {:?}", kind.singular(), source))
        })?;
    let path = item.path.clone().ok_or_else(|| {
        Error::InvalidInput(format!(
            "catalog {} {} is built-in or has no source file to copy",
            kind.singular(),
            item.id
        ))
    })?;
    if !path.exists() {
        return Err(Error::InvalidInput(format!(
            "catalog {} {} points at missing {}",
            kind.singular(),
            item.id,
            path.display()
        )));
    }
    Ok((item.id.clone(), path))
}

fn catalog_has(core: &Core, kind: OverlayKind, id: &str) -> Result<bool> {
    match kind {
        OverlayKind::Instructions => {
            Ok(core.roots().opencode_config_dir.join("AGENTS.md").is_file())
        }
        OverlayKind::Config => Ok(core.roots().opencode_config_dir.join(id).is_file()),
        _ => {
            let Some(item_kind) = kind.item_kind() else {
                return Ok(false);
            };
            let inventory = core.inventory()?;
            Ok(inventory.find(item_kind, id).is_some())
        }
    }
}

fn copy_asset(source: &Path, target: &Path, kind: OverlayKind) -> Result<()> {
    match kind {
        OverlayKind::Plugin => {
            if source.is_dir() {
                copy_dir_all(source, target)?;
            } else if source.is_file() {
                fs::create_dir_all(target)
                    .map_err(|err| Error::io(format!("create {}", target.display()), err))?;
                let ext = source
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .filter(|ext| matches!(*ext, "js" | "mjs" | "ts" | "tsx"))
                    .unwrap_or("js");
                fs::copy(source, target.join(format!("index.{ext}")))
                    .map_err(|err| Error::io(format!("copy {}", source.display()), err))?;
            }
        }
        OverlayKind::Skill => {
            if source.is_dir() {
                copy_dir_all(source, target)?;
            } else {
                fs::create_dir_all(target)
                    .map_err(|err| Error::io(format!("create {}", target.display()), err))?;
                fs::copy(source, target.join("SKILL.md"))
                    .map_err(|err| Error::io(format!("copy {}", source.display()), err))?;
            }
        }
        OverlayKind::Agent
        | OverlayKind::Command
        | OverlayKind::Instructions
        | OverlayKind::Config => {
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent)
                    .map_err(|err| Error::io(format!("create {}", parent.display()), err))?;
            }
            fs::copy(source, target)
                .map_err(|err| Error::io(format!("copy {}", source.display()), err))?;
        }
        OverlayKind::Mcp => {}
    }
    Ok(())
}

pub fn looks_like_plugin_spec(source: &str) -> bool {
    source.starts_with("github:")
        || source.starts_with("git+")
        || source.starts_with("http://")
        || source.starts_with("https://")
        || source.starts_with("ssh://")
        || source.starts_with("git@")
        || source.starts_with('@')
        || source.contains("@git+")
        || !source.contains('/')
}

fn valid_asset_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 120
        && id.split('/').all(|segment| {
            !segment.is_empty()
                && segment != "."
                && segment != ".."
                && !segment.starts_with('.')
                && segment
                    .chars()
                    .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.'))
        })
}

fn extract_mcp_definition(value: Value, name: &str) -> Result<Value> {
    if let Some(servers) = value.get("servers").and_then(Value::as_object) {
        if let Some(definition) = servers.get(name) {
            return Ok(definition.clone());
        }
    }
    if let Some(object) = value.as_object() {
        if object.len() == 1 && object.contains_key(name) {
            if let Some(definition) = object.get(name) {
                return Ok(definition.clone());
            }
        }
    }
    Ok(value)
}

fn load_mcp_servers(path: &Path) -> Result<Map<String, Value>> {
    if !path.is_file() {
        return Ok(Map::new());
    }
    let value = harnesser_core::jsonc::read_jsonc(path)?;
    let Value::Object(object) = value else {
        return Err(Error::InvalidInput(format!(
            "{} must contain a JSON object",
            path.display()
        )));
    };
    if let Some(Value::Object(servers)) = object.get("servers") {
        return Ok(servers.clone());
    }
    Ok(object)
}

fn write_mcp_servers(path: &Path, servers: &Map<String, Value>) -> Result<()> {
    let mut bytes = serde_json::to_vec_pretty(&Value::Object(servers.clone()))?;
    bytes.push(b'\n');
    atomic_write(path, &bytes, 0o644)
}

fn fresh_backup_dir(
    roots: &harnesser_core::Roots,
    profile: &str,
    kind: OverlayKind,
    id: &str,
) -> Result<PathBuf> {
    let slug = id
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' {
                ch
            } else {
                '_'
            }
        })
        .take(48)
        .collect::<String>();
    let root = roots.state_dir.join("removed");
    fs::create_dir_all(&root)
        .map_err(|err| Error::io(format!("create {}", root.display()), err))?;
    let base = format!(
        "{}-profile-{}-{}-{slug}",
        harnesser_core::util::now_unix(),
        profile,
        kind.key()
    );
    let mut backup = root.join(&base);
    let mut suffix = 1;
    while backup.exists() {
        backup = root.join(format!("{base}-{suffix}"));
        suffix += 1;
    }
    fs::create_dir_all(&backup)
        .map_err(|err| Error::io(format!("create {}", backup.display()), err))?;
    fs::set_permissions(&backup, fs::Permissions::from_mode(0o700))
        .map_err(|err| Error::io(format!("chmod {}", backup.display()), err))?;
    Ok(backup)
}

#[cfg(test)]
mod tests {
    use super::*;
    use harnesser_core::domain::{Inventory, Item, Profile, Source};
    use harnesser_core::ports::*;
    use harnesser_core::Roots;
    use std::sync::Arc;

    struct TestHarness;

    impl Harness for TestHarness {
        fn id(&self) -> &'static str {
            "opencode"
        }
        fn scan(&self, ctx: &ScanContext) -> Result<Inventory> {
            let mut items = vec![Item {
                id: "coder".into(),
                kind: ItemKind::Agent,
                name: "coder".into(),
                description: String::new(),
                source: Source::Global,
                path: Some(ctx.config_dir.join("agents/coder.md")),
                policy: None,
                detail: None,
                shadows_catalog: false,
            }];
            items.sort_by(|a, b| a.kind.cmp(&b.kind).then_with(|| a.id.cmp(&b.id)));
            Ok(Inventory {
                harness: "opencode".into(),
                source_dir: ctx.config_dir.clone(),
                items,
                warnings: vec![],
            })
        }
        fn plan(
            &self,
            _profile: &Profile,
            _inventory: &Inventory,
            dest: &Path,
            _overlay: Option<&Path>,
        ) -> Result<Plan> {
            Ok(Plan {
                profile_id: String::new(),
                harness: "opencode".into(),
                dest: dest.to_path_buf(),
                links: vec![],
                files: vec![],
                managed_dirs: vec![],
                overrides: serde_json::json!({}),
                warnings: vec![],
            })
        }
        fn apply(&self, _plan: &Plan, _mode: ApplyMode) -> Result<ApplyReport> {
            Ok(ApplyReport {
                changed: vec![],
                warnings: vec![],
                reload: ReloadHint::None,
            })
        }
        fn launch_spec(&self, _plan: &Plan, _request: &LaunchRequest) -> Result<LaunchSpec> {
            Ok(LaunchSpec {
                program: "true".into(),
                args: vec![],
                env: Default::default(),
                cwd: None,
            })
        }
        fn remove(
            &self,
            _config_dir: &Path,
            item: &Item,
            backup: &Path,
        ) -> Result<harnesser_core::domain::RemovalReport> {
            Ok(harnesser_core::domain::RemovalReport {
                kind: item.kind,
                id: item.id.clone(),
                backup: backup.to_path_buf(),
                removed: vec![],
                config_files: vec![],
                warnings: vec![],
            })
        }
    }

    fn temp_core() -> (Core, PathBuf) {
        let stamp = harnesser_core::util::now_unix();
        let base = std::env::temp_dir().join(format!(
            "harnesser-overlay-test-{}-{stamp}-{}",
            std::process::id(),
            Arc::new(()).as_ref() as *const () as usize
        ));
        let _ = fs::remove_dir_all(&base);
        let roots = Roots::for_home(&base);
        fs::create_dir_all(&roots.opencode_config_dir).unwrap();
        fs::write(
            roots.opencode_config_dir.join("AGENTS.md"),
            "catalog instructions\n",
        )
        .unwrap();
        fs::create_dir_all(roots.opencode_config_dir.join("agents")).unwrap();
        fs::write(
            roots.opencode_config_dir.join("agents/coder.md"),
            "catalog coder\n",
        )
        .unwrap();
        fs::create_dir_all(roots.profiles_dir.clone()).unwrap();
        fs::write(roots.profiles_dir.join("minimal.json"), "{}\n").unwrap();
        (Core::new(roots, Box::new(TestHarness)), base)
    }

    #[test]
    fn installs_instructions_and_config_into_only_one_profile() {
        let (core, base) = temp_core();
        let source = base.join("my-agents.md");
        fs::write(&source, "my instructions\n").unwrap();
        let report = install(
            &core,
            "minimal",
            OverlayKind::Instructions,
            source.to_str().unwrap(),
            None,
            false,
            false,
        )
        .unwrap();
        assert_eq!(report.id, "AGENTS.md");
        assert!(report.shadows_catalog);
        let overlay = core.roots().overlay_dir("minimal");
        assert_eq!(
            fs::read_to_string(overlay.join("AGENTS.md")).unwrap(),
            "my instructions\n"
        );
        // Another profile sees no overlay.
        assert!(!core.roots().overlay_dir("lean").exists());
        let listing = list(&core, "minimal").unwrap();
        assert_eq!(listing.len(), 1);
        assert!(listing[0].exists);

        let config = base.join("patch.json");
        fs::write(&config, r#"{"update":"disable"}"#).unwrap();
        let report = install(
            &core,
            "minimal",
            OverlayKind::Config,
            config.to_str().unwrap(),
            Some("opencode.jsonc"),
            false,
            false,
        )
        .unwrap();
        assert_eq!(report.id, "opencode.jsonc");
        assert!(overlay.join("opencode.jsonc").is_file());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn forks_catalog_agent_without_replace_and_requires_replace_to_overwrite() {
        let (core, base) = temp_core();
        let report = install(
            &core,
            "minimal",
            OverlayKind::Agent,
            "coder",
            None,
            false,
            true,
        )
        .unwrap();
        assert_eq!(report.id, "coder");
        assert_eq!(report.source, OverlayOrigin::Catalog);
        assert!(report.shadows_catalog);
        let overlay = core.roots().overlay_dir("minimal");
        assert_eq!(
            fs::read_to_string(overlay.join("agents/coder.md")).unwrap(),
            "catalog coder\n"
        );
        // Overwriting the overlay needs --replace.
        let err = install(
            &core,
            "minimal",
            OverlayKind::Agent,
            "coder",
            None,
            false,
            true,
        )
        .unwrap_err();
        assert!(err.to_string().contains("--replace"), "{err}");
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn mcp_remove_and_update_roundtrip_manifest() {
        let (core, base) = temp_core();
        let mcp = base.join("server.json");
        fs::write(&mcp, r#"{"type":"local","command":["node","server.js"]}"#).unwrap();
        let report = install_mcp(&core, "minimal", "demo", mcp.to_str().unwrap(), false).unwrap();
        assert_eq!(report.kind, OverlayKind::Mcp);
        let overlay = core.roots().overlay_dir("minimal");
        let servers: Value =
            serde_json::from_slice(&fs::read(overlay.join("mcp.json")).unwrap()).unwrap();
        assert_eq!(servers["demo"]["type"], "local");
        let report = remove(&core, "minimal", OverlayKind::Mcp, "demo").unwrap();
        assert!(report.backup.join("config/mcp.json").is_file());
        assert!(!overlay.join("mcp.json").exists());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn profile_lifecycle_carries_the_overlay_directory() {
        let (core, base) = temp_core();
        let source = base.join("rules.md");
        fs::write(&source, "rules\n").unwrap();
        install(
            &core,
            "minimal",
            OverlayKind::Instructions,
            source.to_str().unwrap(),
            None,
            false,
            false,
        )
        .unwrap();
        let overlay = core.roots().overlay_dir("minimal");
        assert!(overlay.join("AGENTS.md").is_file());
        core.clone_profile("minimal", "copy").unwrap();
        let copied = core.roots().overlay_dir("copy");
        assert!(copied.join("AGENTS.md").is_file());
        assert!(copied.join("manifest.json").is_file());

        core.rename_profile("copy", "renamed").unwrap();
        assert!(!copied.exists());
        let renamed = core.roots().overlay_dir("renamed");
        assert!(renamed.join("AGENTS.md").is_file());
        core.delete_profile("renamed").unwrap();
        assert!(!renamed.exists());
        let backup_dir = core.roots().state_dir.join("removed/profiles");
        let has_overlay_backup = fs::read_dir(&backup_dir)
            .unwrap()
            .flatten()
            .any(|entry| entry.file_name().to_string_lossy().ends_with(".overlay"));
        assert!(has_overlay_backup, "overlay backup missing");
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn doctor_reports_broken_overlay_entries_and_invalid_patches() {
        let (core, base) = temp_core();
        let source = base.join("rules.md");
        fs::write(&source, "rules\n").unwrap();
        install(
            &core,
            "minimal",
            OverlayKind::Instructions,
            source.to_str().unwrap(),
            None,
            false,
            false,
        )
        .unwrap();
        let report = core.doctor(Some("minimal")).unwrap();
        assert!(report.ok, "{:?}", report.issues);
        assert!(
            !report.issues.iter().any(|issue| issue.severity == "error"),
            "{:?}",
            report.issues
        );

        let overlay = core.roots().overlay_dir("minimal");
        let store = core.overlay_store();
        let mut manifest = store.load("minimal").unwrap();
        manifest.upsert(OverlayEntry {
            kind: OverlayKind::Skill,
            id: "ghost".into(),
            source: OverlayOrigin::Path,
            spec: "/tmp/ghost".into(),
            version: "local".into(),
            hash: String::new(),
            installed_at: 1,
            shadows_catalog: false,
        });
        store.save("minimal", &manifest).unwrap();
        fs::write(overlay.join("opencode.json"), "{not json").unwrap();
        fs::create_dir_all(overlay.join("agents")).unwrap();
        fs::write(overlay.join("agents/unrecorded.md"), "agent").unwrap();
        let report = core.doctor(Some("minimal")).unwrap();
        assert!(!report.ok);
        let codes: Vec<&str> = report
            .issues
            .iter()
            .map(|issue| issue.code.as_str())
            .collect();
        assert!(codes.contains(&"overlay_missing_asset"), "{codes:?}");
        assert!(codes.contains(&"overlay_config_invalid"), "{codes:?}");
        assert!(codes.contains(&"overlay_unrecorded_asset"), "{codes:?}");
        let _ = fs::remove_dir_all(&base);
    }
}
