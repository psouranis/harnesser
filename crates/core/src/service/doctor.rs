use crate::domain::{DoctorIssue, DoctorReport, Inventory, ItemKind, ProfileSummary};
use crate::overlay::{overlay_entry_path, OverlayKind, OverlayManifest, OverlayStore};
use crate::Core;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

pub fn run(core: &Core, only: Option<&str>) -> DoctorReport {
    let mut issues = Vec::new();
    let profiles = match profiles_for(core, only, &mut issues) {
        Ok(profiles) => profiles,
        Err(message) => {
            issues.push(DoctorIssue::error("profile_list", message));
            return DoctorReport { ok: false, issues };
        }
    };

    for summary in &profiles {
        let profile = match core.profile(&summary.id) {
            Ok(profile) => profile,
            Err(err) => {
                issues.push(
                    DoctorIssue::error("invalid_profile", err.to_string())
                        .with_profile(summary.id.clone()),
                );
                continue;
            }
        };
        let inventory = match core.inventory_for(&summary.id) {
            Ok(inventory) => inventory,
            Err(err) => {
                issues.push(
                    DoctorIssue::error("profile_inventory", err.to_string())
                        .with_profile(summary.id.clone()),
                );
                continue;
            }
        };
        check_unknown(&summary.id, &profile, &inventory, &mut issues);
        check_overlay(core, &summary.id, &mut issues);
        if !core.has_harness(&profile.harness) {
            issues.push(
                DoctorIssue::error(
                    "harness_not_found",
                    format!(
                        "profile targets unknown harness {} (available: {})",
                        profile.harness,
                        core.harness_ids().join(", ")
                    ),
                )
                .with_profile(summary.id.clone()),
            );
        }
    }

    if let Ok(inventory) = core.inventory() {
        for warning in &inventory.warnings {
            issues.push(DoctorIssue::warning(&warning.code, &warning.message));
        }
    }

    match core.running_states() {
        Ok(states) => {
            for running in states {
                if !crate::util::pid_alive(running.pid) {
                    issues.push(
                        DoctorIssue::warning(
                            "stale_running_state",
                            format!(
                                "profile {} has a stale state file (pid {})",
                                running.profile, running.pid
                            ),
                        )
                        .with_profile(running.profile),
                    );
                }
            }
        }
        Err(err) => issues.push(DoctorIssue::error("state_list", err.to_string())),
    }

    let ok = !issues.iter().any(|issue| issue.severity == "error");
    DoctorReport { ok, issues }
}

fn profiles_for(
    core: &Core,
    only: Option<&str>,
    issues: &mut Vec<DoctorIssue>,
) -> std::result::Result<Vec<ProfileSummary>, String> {
    if let Some(id) = only {
        let profile = core.profile(id).map_err(|err| err.to_string())?;
        return Ok(vec![ProfileSummary {
            id: id.to_string(),
            description: profile.description,
            harness: profile.harness,
            disabled: profile.disabled.count(),
        }]);
    }
    match core.profiles() {
        Ok(profiles) => Ok(profiles),
        Err(err) => {
            issues.push(DoctorIssue::error("profile_list", err.to_string()));
            Err(err.to_string())
        }
    }
}

fn check_unknown(
    profile_id: &str,
    profile: &crate::domain::Profile,
    inventory: &Inventory,
    issues: &mut Vec<DoctorIssue>,
) {
    for kind in ItemKind::ALL {
        let available: BTreeSet<&str> = inventory
            .of_kind(kind)
            .map(|item| item.id.as_str())
            .collect();
        let paths: BTreeSet<String> = inventory
            .of_kind(kind)
            .filter_map(|item| item.path.as_ref())
            .map(|path| path.display().to_string())
            .collect();
        for id in profile.disabled.get(kind) {
            let legacy_path = kind == ItemKind::Plugin
                && (paths.contains(id)
                    || Path::new(id)
                        .exists()
                        .then(|| {
                            fs::canonicalize(id)
                                .map(|path| path.display().to_string())
                                .ok()
                        })
                        .flatten()
                        .is_some_and(|canonical| paths.contains(&canonical)));
            if !available.contains(id.as_str()) && !legacy_path {
                issues.push(
                    DoctorIssue::warning(
                        "unknown_disabled_id",
                        format!(
                            "{} {:?} is disabled but not in the current inventory",
                            kind.singular(),
                            id
                        ),
                    )
                    .with_profile(profile_id.to_string()),
                );
            }
        }
    }
}

fn check_overlay(core: &Core, profile_id: &str, issues: &mut Vec<DoctorIssue>) {
    let store = OverlayStore::new(core.roots().overlay_root());
    let dir = store.dir(profile_id);
    if !dir.is_dir() {
        return;
    }
    let manifest_path = store.manifest_path(profile_id);
    let manifest = if !manifest_path.is_file() {
        issues.push(
            DoctorIssue::warning(
                "overlay_manifest_missing",
                format!(
                    "profile overlay {} has no manifest.json; assets are used but not tracked",
                    dir.display()
                ),
            )
            .with_profile(profile_id.to_string()),
        );
        OverlayManifest::default()
    } else {
        match store.load(profile_id) {
            Ok(manifest) => manifest,
            Err(err) => {
                issues.push(
                    DoctorIssue::error(
                        "overlay_manifest_invalid",
                        format!("cannot read overlay manifest: {err}"),
                    )
                    .with_profile(profile_id.to_string()),
                );
                OverlayManifest::default()
            }
        }
    };

    let mut seen = BTreeSet::new();
    for entry in &manifest.entries {
        if !seen.insert((entry.kind, entry.id.clone())) {
            issues.push(
                DoctorIssue::warning(
                    "overlay_duplicate_entry",
                    format!(
                        "{} {} is listed more than once in manifest.json",
                        entry.kind.singular(),
                        entry.id
                    ),
                )
                .with_profile(profile_id.to_string()),
            );
        }
        let path = overlay_entry_path(&dir, entry.kind, &entry.id);
        match entry.kind {
            OverlayKind::Mcp => {
                if !path.is_file() {
                    issues.push(
                        DoctorIssue::error(
                            "overlay_missing_asset",
                            format!(
                                "MCP server {} points at missing {}",
                                entry.id,
                                path.display()
                            ),
                        )
                        .with_profile(profile_id.to_string()),
                    );
                }
            }
            _ if !path.exists() => {
                issues.push(
                    DoctorIssue::error(
                        "overlay_missing_asset",
                        format!(
                            "{} {} points at missing {}",
                            entry.kind.singular(),
                            entry.id,
                            path.display()
                        ),
                    )
                    .with_profile(profile_id.to_string()),
                );
            }
            _ => {}
        }
    }

    // Validate JSON config patches and JSON/package manifests.
    for name in ["opencode.json", "opencode.jsonc", "cli.json", "tui.json"] {
        let path = dir.join(name);
        if !path.is_file() {
            continue;
        }
        match crate::jsonc::read_jsonc(&path) {
            Ok(serde_json::Value::Object(_)) => {}
            Ok(_) => issues.push(
                DoctorIssue::error(
                    "overlay_config_invalid",
                    format!("{name} must contain a JSON object"),
                )
                .with_profile(profile_id.to_string()),
            ),
            Err(err) => issues.push(
                DoctorIssue::error("overlay_config_invalid", format!("{name}: {err}"))
                    .with_profile(profile_id.to_string()),
            ),
        }
    }
    let mcp_path = dir.join("mcp.json");
    let mut mcp_names = BTreeSet::new();
    if mcp_path.is_file() {
        match crate::jsonc::read_jsonc(&mcp_path) {
            Ok(serde_json::Value::Object(object)) => {
                let servers = object
                    .get("servers")
                    .and_then(serde_json::Value::as_object)
                    .unwrap_or(&object);
                for (name, value) in servers {
                    if name == "timeout" {
                        continue;
                    }
                    mcp_names.insert(name.clone());
                    if !value.is_object() {
                        issues.push(
                            DoctorIssue::error(
                                "overlay_mcp_invalid",
                                format!("MCP server {name} must be a JSON object"),
                            )
                            .with_profile(profile_id.to_string()),
                        );
                    }
                }
            }
            Ok(_) => issues.push(
                DoctorIssue::error(
                    "overlay_mcp_invalid",
                    "mcp.json must contain a JSON object".to_string(),
                )
                .with_profile(profile_id.to_string()),
            ),
            Err(err) => issues.push(
                DoctorIssue::error("overlay_mcp_invalid", format!("mcp.json: {err}"))
                    .with_profile(profile_id.to_string()),
            ),
        }
        for entry in manifest
            .entries
            .iter()
            .filter(|entry| entry.kind == OverlayKind::Mcp)
        {
            if !mcp_names.contains(&entry.id) && mcp_path.is_file() {
                issues.push(
                    DoctorIssue::error(
                        "overlay_missing_asset",
                        format!("MCP server {} is not in mcp.json", entry.id),
                    )
                    .with_profile(profile_id.to_string()),
                );
            }
        }
    }
    let plugins_dir = dir.join("plugins");
    if let Ok(entries) = fs::read_dir(&plugins_dir) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if name.starts_with('.') || name.contains(".before-") {
                continue;
            }
            let path = entry.path();
            let package = path.join("package.json");
            if package.is_file() {
                if let Err(err) = crate::jsonc::read_jsonc(&package) {
                    issues.push(
                        DoctorIssue::error(
                            "overlay_plugin_invalid",
                            format!("plugin {name}: {err}"),
                        )
                        .with_profile(profile_id.to_string()),
                    );
                }
            }
            if !path.is_dir()
                && !matches!(
                    path.extension().and_then(|ext| ext.to_str()),
                    Some("js" | "ts" | "tsx")
                )
            {
                issues.push(
                    DoctorIssue::error(
                        "overlay_plugin_invalid",
                        format!("plugin {name} is not a directory or script"),
                    )
                    .with_profile(profile_id.to_string()),
                );
            }
        }
    }
    let instructions = dir.join("AGENTS.md");
    if instructions.is_file() && fs::read_to_string(&instructions).is_err() {
        issues.push(
            DoctorIssue::error(
                "overlay_instructions_invalid",
                format!("{} is not valid UTF-8 text", instructions.display()),
            )
            .with_profile(profile_id.to_string()),
        );
    }

    // Assets present in the overlay directory but absent from the manifest.
    let recorded: BTreeSet<(OverlayKind, String)> = manifest
        .entries
        .iter()
        .map(|entry| (entry.kind, entry.id.clone()))
        .collect();
    for (kind, id) in overlay_assets(&dir) {
        if !recorded.contains(&(kind, id.clone())) {
            issues.push(
                DoctorIssue::warning(
                    "overlay_unrecorded_asset",
                    format!(
                        "{} {} exists in the profile overlay but is not in manifest.json",
                        kind.singular(),
                        id
                    ),
                )
                .with_profile(profile_id.to_string()),
            );
        }
    }
}

fn overlay_assets(dir: &Path) -> Vec<(OverlayKind, String)> {
    let mut out = Vec::new();
    for (kind, subdirs) in [
        (OverlayKind::Agent, &["agents"][..]),
        (OverlayKind::Command, &["commands", "command"][..]),
    ] {
        let mut files = Vec::new();
        for sub in subdirs {
            walk_markdown(&dir.join(sub), &dir.join(sub), 0, &mut files);
        }
        for (id, _) in files {
            out.push((kind, id));
        }
    }
    let mut skill_dirs = Vec::new();
    let skills = dir.join("skills");
    if let Ok(entries) = fs::read_dir(&skills) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() && path.join("SKILL.md").is_file() {
                skill_dirs.push(entry.file_name().to_string_lossy().to_string());
            } else if path.is_file() && path.extension().and_then(|ext| ext.to_str()) == Some("md")
            {
                if let Some(stem) = path.file_stem().and_then(|stem| stem.to_str()) {
                    skill_dirs.push(stem.to_string());
                }
            }
        }
    }
    for id in skill_dirs {
        out.push((OverlayKind::Skill, id));
    }
    if let Ok(entries) = fs::read_dir(dir.join("plugins")) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if !name.starts_with('.') && !name.contains(".before-") {
                out.push((OverlayKind::Plugin, name));
            }
        }
    }
    if dir.join("AGENTS.md").is_file() {
        out.push((OverlayKind::Instructions, "AGENTS.md".to_string()));
    }
    for name in ["opencode.json", "opencode.jsonc", "cli.json", "tui.json"] {
        if dir.join(name).is_file() {
            out.push((OverlayKind::Config, name.to_string()));
        }
    }
    if let Ok(value) = crate::jsonc::read_jsonc(&dir.join("mcp.json")) {
        if let Some(object) = value.as_object() {
            let servers: BTreeMap<_, _> = object
                .get("servers")
                .and_then(serde_json::Value::as_object)
                .unwrap_or(object)
                .iter()
                .filter(|(name, _)| name.as_str() != "timeout")
                .map(|(name, value)| (name.clone(), value.clone()))
                .collect();
            for name in servers.keys() {
                out.push((OverlayKind::Mcp, name.clone()));
            }
        }
    }
    out
}

fn walk_markdown(
    base: &Path,
    dir: &Path,
    depth: usize,
    out: &mut Vec<(String, std::path::PathBuf)>,
) {
    if depth > 6 || !dir.is_dir() {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with('.') || name == "node_modules" {
            continue;
        }
        if path.is_dir() {
            walk_markdown(base, &path, depth + 1, out);
        } else if path.extension().and_then(|ext| ext.to_str()) == Some("md") {
            let relative = path.strip_prefix(base).unwrap_or(&path);
            let id = relative
                .with_extension("")
                .to_string_lossy()
                .replace(std::path::MAIN_SEPARATOR, "/");
            out.push((id, path));
        }
    }
}
