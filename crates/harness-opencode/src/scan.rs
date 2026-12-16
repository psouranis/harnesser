use crate::config;
use crate::frontmatter;
use harnesser_core::domain::{Inventory, Item, ItemKind, Source, Warning};
use harnesser_core::ports::ScanContext;
use harnesser_core::Result;
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

const MAX_DEPTH: usize = 6;

pub fn package_name(raw: &str) -> String {
    // "github:owner/repo#ref" or "name@git+https://…" or "@scope/name@1.0"
    let without_ref = raw.split('#').next().unwrap_or(raw);
    let without_version = without_ref.split('@').next().unwrap_or(without_ref);
    let without_github = without_version
        .strip_prefix("github:")
        .unwrap_or(without_version);
    without_github
        .rsplit('/')
        .next()
        .unwrap_or(without_github)
        .to_string()
}

pub fn scan(ctx: &ScanContext) -> Result<Inventory> {
    let cfg = config::load(&ctx.config_dir);
    let mut inventory = Inventory {
        harness: "opencode".to_string(),
        source_dir: ctx.config_dir.clone(),
        items: Vec::new(),
        warnings: cfg.warnings.clone(),
    };

    scan_agents(&ctx.config_dir, &mut inventory);
    scan_commands(&ctx.config_dir, &mut inventory);
    let mut seen_skills = BTreeSet::new();
    scan_skills(
        &ctx.config_dir.join("skills"),
        Source::Global,
        &mut inventory,
        &mut seen_skills,
    );
    scan_skills(
        &ctx.home.join(".agents/skills"),
        Source::Compatibility,
        &mut inventory,
        &mut seen_skills,
    );
    scan_skills(
        &ctx.home.join(".claude/skills"),
        Source::Compatibility,
        &mut inventory,
        &mut seen_skills,
    );
    scan_plugins(&ctx.config_dir, &cfg, &mut inventory);
    scan_mcps(&cfg, &mut inventory);
    scan_tools(&mut inventory);

    if let Some(overlay_dir) = &ctx.overlay_dir {
        if overlay_dir.is_dir() {
            merge_overlay(overlay_dir, &mut inventory);
        }
    }

    inventory.items.sort_by(|left, right| {
        left.kind
            .cmp(&right.kind)
            .then_with(|| left.id.cmp(&right.id))
    });
    Ok(inventory)
}

fn merge_overlay(overlay_dir: &Path, inventory: &mut Inventory) {
    let mut files = Vec::new();
    if let Err(err) = walk_markdown(
        &overlay_dir.join("agents"),
        0,
        &mut files,
        &mut inventory.warnings,
    ) {
        inventory
            .warnings
            .push(Warning::new("scan_overlay_agents", err.to_string()));
    }
    for (id, path) in files {
        if let Some(item) = markdown_item(&path, ItemKind::Agent, &id, Source::Profile, inventory) {
            insert_overlay_item(inventory, item);
        }
    }

    let mut files = Vec::new();
    for dir in ["commands", "command"] {
        if let Err(err) = walk_markdown(
            &overlay_dir.join(dir),
            0,
            &mut files,
            &mut inventory.warnings,
        ) {
            inventory
                .warnings
                .push(Warning::new("scan_overlay_commands", err.to_string()));
        }
    }
    files.sort();
    files.dedup_by(|left, right| left.0 == right.0);
    for (id, path) in files {
        if let Some(item) = markdown_item(&path, ItemKind::Command, &id, Source::Profile, inventory)
        {
            insert_overlay_item(inventory, item);
        }
    }

    let mut found = Vec::new();
    if let Err(err) = walk_skills(
        &overlay_dir.join("skills"),
        0,
        &mut found,
        &mut inventory.warnings,
    ) {
        inventory
            .warnings
            .push(Warning::new("scan_overlay_skills", err.to_string()));
    }
    found.sort();
    for (id, path) in found {
        let content_path = if path.is_dir() {
            path.join("SKILL.md")
        } else {
            path.clone()
        };
        let metadata = frontmatter::parse(&read_text(&content_path, inventory));
        insert_overlay_item(
            inventory,
            Item {
                id: id.clone(),
                kind: ItemKind::Skill,
                name: metadata.name.clone().unwrap_or_else(|| id.clone()),
                description: metadata.description.unwrap_or_default(),
                source: Source::Profile,
                path: Some(path),
                policy: Some(id),
                detail: Some("profile overlay".to_string()),
                shadows_catalog: false,
            },
        );
    }

    let plugins_dir = overlay_dir.join("plugins");
    if let Ok(entries) = fs::read_dir(&plugins_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().to_string();
            if name.starts_with('.') || name.contains(".before-") {
                continue;
            }
            let is_plugin = path.is_dir()
                || matches!(
                    path.extension().and_then(|ext| ext.to_str()),
                    Some("js" | "ts" | "tsx")
                );
            if !is_plugin {
                continue;
            }
            insert_overlay_item(
                inventory,
                Item {
                    id: name.clone(),
                    kind: ItemKind::Plugin,
                    name,
                    description: String::new(),
                    source: Source::Profile,
                    path: Some(path),
                    policy: None,
                    detail: Some("profile plugin".to_string()),
                    shadows_catalog: false,
                },
            );
        }
    }

    let mcp_path = overlay_dir.join("mcp.json");
    if mcp_path.is_file() {
        match crate::jsonc::read_jsonc(&mcp_path) {
            Ok(serde_json::Value::Object(object)) => {
                let servers = object
                    .get("servers")
                    .and_then(serde_json::Value::as_object)
                    .unwrap_or(&object);
                for name in servers.keys() {
                    if name == "timeout" {
                        continue;
                    }
                    insert_overlay_item(
                        inventory,
                        Item {
                            id: name.clone(),
                            kind: ItemKind::Mcp,
                            name: name.clone(),
                            description: String::new(),
                            source: Source::Profile,
                            path: Some(mcp_path.clone()),
                            policy: Some(name.clone()),
                            detail: Some("profile MCP server".to_string()),
                            shadows_catalog: false,
                        },
                    );
                }
            }
            Ok(_) => inventory.warnings.push(Warning::new(
                "overlay_mcp_invalid",
                format!("{} must contain a JSON object", mcp_path.display()),
            )),
            Err(err) => inventory.warnings.push(Warning::new(
                "overlay_mcp_invalid",
                format!("{}: {err}", mcp_path.display()),
            )),
        }
    }
}

fn insert_overlay_item(inventory: &mut Inventory, mut item: Item) {
    let shadowed = inventory
        .items
        .iter()
        .any(|existing| existing.kind == item.kind && existing.id == item.id);
    if shadowed {
        inventory
            .items
            .retain(|existing| !(existing.kind == item.kind && existing.id == item.id));
        item.shadows_catalog = true;
    }
    inventory.items.push(item);
}

fn scan_agents(config_dir: &Path, inventory: &mut Inventory) {
    let mut files = Vec::new();
    if let Err(err) = walk_markdown(
        &config_dir.join("agents"),
        0,
        &mut files,
        &mut inventory.warnings,
    ) {
        inventory
            .warnings
            .push(Warning::new("scan_agents", err.to_string()));
    }
    let custom: BTreeSet<String> = files.iter().map(|(id, _)| id.clone()).collect();
    for (id, path) in files {
        if let Some(item) = markdown_item(&path, ItemKind::Agent, &id, Source::Global, inventory) {
            inventory.items.push(item);
        }
    }
    for (id, name, description) in builtin_agents() {
        if !custom.contains(id) {
            inventory.items.push(Item {
                id: id.to_string(),
                kind: ItemKind::Agent,
                name: name.to_string(),
                description: description.to_string(),
                source: Source::Builtin,
                path: None,
                policy: None,
                detail: Some("built-in".to_string()),
                shadows_catalog: false,
            });
        }
    }
}

fn scan_commands(config_dir: &Path, inventory: &mut Inventory) {
    let mut files = Vec::new();
    for dir in ["commands", "command"] {
        if let Err(err) = walk_markdown(
            &config_dir.join(dir),
            0,
            &mut files,
            &mut inventory.warnings,
        ) {
            inventory
                .warnings
                .push(Warning::new("scan_commands", err.to_string()));
        }
    }
    files.sort();
    files.dedup_by(|left, right| left.0 == right.0);
    for (id, path) in files {
        if let Some(item) = markdown_item(&path, ItemKind::Command, &id, Source::Global, inventory)
        {
            inventory.items.push(item);
        }
    }
}

fn scan_skills(
    root: &Path,
    source: Source,
    inventory: &mut Inventory,
    seen: &mut BTreeSet<String>,
) {
    if !root.is_dir() {
        return;
    }
    let mut found = Vec::new();
    if let Err(err) = walk_skills(root, 0, &mut found, &mut inventory.warnings) {
        inventory
            .warnings
            .push(Warning::new("scan_skills", err.to_string()));
    }
    found.sort();
    for (id, path) in found {
        if !seen.insert(id.clone()) {
            inventory.warnings.push(Warning::new(
                "duplicate_skill",
                format!("skill {id} at {} is shadowed", path.display()),
            ));
            continue;
        }
        let content_path = if path.is_dir() {
            path.join("SKILL.md")
        } else {
            path.clone()
        };
        let metadata = frontmatter::parse(&read_text(&content_path, inventory));
        inventory.items.push(Item {
            id: id.clone(),
            kind: ItemKind::Skill,
            name: metadata.name.clone().unwrap_or_else(|| id.clone()),
            description: metadata.description.unwrap_or_default(),
            source,
            path: Some(path),
            policy: Some(id),
            detail: None,
            shadows_catalog: false,
        });
    }
}

fn scan_plugins(config_dir: &Path, cfg: &config::OpenCodeConfig, inventory: &mut Inventory) {
    let mut seen = BTreeSet::new();
    for (id, raw) in &cfg.package_plugins {
        if !seen.insert(id.clone()) {
            continue;
        }
        inventory.items.push(Item {
            id: id.clone(),
            kind: ItemKind::Plugin,
            name: package_name(raw),
            description: String::new(),
            source: Source::Package,
            path: None,
            policy: None,
            detail: Some(format!("package plugin: {raw}")),
            shadows_catalog: false,
        });
    }
    for path in &cfg.local_plugins {
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("plugin")
            .to_string();
        let id = name.clone();
        if !seen.insert(id.clone()) {
            continue;
        }
        inventory.items.push(Item {
            id,
            kind: ItemKind::Plugin,
            name,
            description: String::new(),
            source: Source::Global,
            path: Some(path.clone()),
            policy: None,
            detail: Some("local plugin".to_string()),
            shadows_catalog: false,
        });
    }

    let plugins_dir = config_dir.join("plugins");
    let Ok(entries) = fs::read_dir(&plugins_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with('.') || name.contains(".before-") {
            continue;
        }
        let is_plugin = path.is_dir()
            || matches!(
                path.extension().and_then(|ext| ext.to_str()),
                Some("js" | "ts" | "tsx")
            );
        if !is_plugin {
            continue;
        }
        if !seen.insert(name.clone()) {
            continue;
        }
        inventory.items.push(Item {
            id: name.clone(),
            kind: ItemKind::Plugin,
            name,
            description: String::new(),
            source: Source::Global,
            path: Some(path),
            policy: None,
            detail: Some("discovered plugin".to_string()),
            shadows_catalog: false,
        });
    }
}

fn scan_mcps(cfg: &config::OpenCodeConfig, inventory: &mut Inventory) {
    for (name, source_path) in &cfg.mcp_servers {
        inventory.items.push(Item {
            id: name.clone(),
            kind: ItemKind::Mcp,
            name: name.clone(),
            description: String::new(),
            source: Source::Global,
            path: source_path.clone(),
            policy: Some(name.clone()),
            detail: Some("configured server".to_string()),
            shadows_catalog: false,
        });
    }
}

fn scan_tools(inventory: &mut Inventory) {
    for (id, name, description, policy) in [
        ("read", "Read", "Read files and directories", "read:*"),
        ("glob", "Glob", "Find paths by pattern", "glob:*"),
        ("grep", "Grep", "Search file contents", "grep:*"),
        (
            "edit",
            "Edit / Write / Patch",
            "Change files on disk",
            "edit:*",
        ),
        ("shell", "Shell", "Run commands", "shell:*"),
        ("webfetch", "Webfetch", "Fetch one URL", "webfetch:*"),
        ("websearch", "Websearch", "Search the web", "websearch:*"),
        (
            "question",
            "Question",
            "Ask the user a question",
            "question:*",
        ),
        ("skill", "Skill", "Load a skill", "skill:*"),
        ("subagent", "Subagent", "Launch a child agent", "subagent:*"),
        (
            "execute",
            "Code Mode",
            "Run JavaScript that calls tools",
            "execute:*",
        ),
        (
            "generate_image",
            "Image generate",
            "Generate or edit images",
            "generate_image:*",
        ),
        (
            "browser",
            "Browser",
            "Control the attached browser",
            "browser:*",
        ),
        (
            "list_mcp_resources",
            "List MCP resources",
            "List resources from MCP servers",
            "opencode_list_mcp_resources:*",
        ),
        (
            "read_mcp_resource",
            "Read MCP resource",
            "Read a resource from an MCP server",
            "opencode_read_mcp_resource:*",
        ),
    ] {
        inventory.items.push(Item {
            id: id.to_string(),
            kind: ItemKind::Tool,
            name: name.to_string(),
            description: description.to_string(),
            source: Source::Builtin,
            path: None,
            policy: Some(policy.to_string()),
            detail: None,
            shadows_catalog: false,
        });
    }
}

fn markdown_item(
    path: &Path,
    kind: ItemKind,
    id: &str,
    source: Source,
    inventory: &mut Inventory,
) -> Option<Item> {
    let text = read_text(path, inventory);
    let metadata = frontmatter::parse(&text);
    let name = metadata
        .name
        .unwrap_or_else(|| id.rsplit('/').next().unwrap_or(id).to_string());
    let mut details = Vec::new();
    if let Some(mode) = metadata.mode {
        details.push(format!("mode {mode}"));
    }
    if let Some(model) = metadata.model {
        details.push(format!("model {model}"));
    }
    Some(Item {
        id: id.to_string(),
        kind,
        name,
        description: metadata.description.unwrap_or_default(),
        source,
        path: Some(path.to_path_buf()),
        policy: None,
        detail: if details.is_empty() {
            None
        } else {
            Some(details.join(" · "))
        },
        shadows_catalog: false,
    })
}

fn read_text(path: &Path, inventory: &mut Inventory) -> String {
    match fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) => {
            inventory.warnings.push(Warning::new(
                "read_error",
                format!("{}: {err}", path.display()),
            ));
            String::new()
        }
    }
}

fn walk_markdown(
    root: &Path,
    depth: usize,
    out: &mut Vec<(String, PathBuf)>,
    warnings: &mut Vec<Warning>,
) -> std::io::Result<()> {
    walk_markdown_inner(root, root, depth, out, warnings)
}

fn walk_markdown_inner(
    base: &Path,
    dir: &Path,
    depth: usize,
    out: &mut Vec<(String, PathBuf)>,
    warnings: &mut Vec<Warning>,
) -> std::io::Result<()> {
    if depth > MAX_DEPTH || !dir.is_dir() {
        return Ok(());
    }
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with('.') || name == "node_modules" {
            continue;
        }
        let metadata = match fs::metadata(&path) {
            Ok(metadata) => metadata,
            Err(err) => {
                warnings.push(Warning::new(
                    "stat_error",
                    format!("{}: {err}", path.display()),
                ));
                continue;
            }
        };
        if metadata.is_dir() {
            walk_markdown_inner(base, &path, depth + 1, out, warnings)?;
        } else if path.extension().and_then(|ext| ext.to_str()) == Some("md") {
            let relative = path.strip_prefix(base).unwrap_or(&path);
            let id = relative
                .with_extension("")
                .to_string_lossy()
                .replace(std::path::MAIN_SEPARATOR, "/");
            out.push((id, path));
        }
    }
    Ok(())
}

fn walk_skills(
    root: &Path,
    depth: usize,
    out: &mut Vec<(String, PathBuf)>,
    warnings: &mut Vec<Warning>,
) -> std::io::Result<()> {
    if depth > MAX_DEPTH || !root.is_dir() {
        return Ok(());
    }
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with('.') || name == "node_modules" {
            continue;
        }
        let metadata = match fs::metadata(&path) {
            Ok(metadata) => metadata,
            Err(err) => {
                warnings.push(Warning::new(
                    "stat_error",
                    format!("{}: {err}", path.display()),
                ));
                continue;
            }
        };
        if metadata.is_dir() {
            if path.join("SKILL.md").is_file() {
                let id = name;
                out.push((id, path));
            } else {
                walk_skills(&path, depth + 1, out, warnings)?;
            }
        } else if path.extension().and_then(|ext| ext.to_str()) == Some("md") {
            if let Some(id) = path.file_stem().and_then(|stem| stem.to_str()) {
                out.push((id.to_string(), path));
            }
        }
    }
    Ok(())
}

fn builtin_agents() -> Vec<(&'static str, &'static str, &'static str)> {
    vec![
        ("build", "Build", "Default coding agent"),
        (
            "plan",
            "Plan",
            "Explore and plan without editing project files",
        ),
        ("general", "General", "Research and multi-step work"),
        ("explore", "Explore", "Search and read code without editing"),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn ctx(home: &Path) -> ScanContext {
        ScanContext {
            home: home.to_path_buf(),
            config_dir: home.join(".config/opencode"),
            overlay_dir: None,
        }
    }

    #[test]
    fn scans_agents_commands_and_skills() {
        let temp = std::env::temp_dir().join(format!("harnesser-scan-{}", std::process::id()));
        let _ = fs::remove_dir_all(&temp);
        let config = temp.join(".config/opencode");
        fs::create_dir_all(config.join("agents")).unwrap();
        fs::create_dir_all(config.join("commands/team")).unwrap();
        fs::create_dir_all(config.join("skills/one")).unwrap();
        fs::write(
            config.join("agents/reviewer.md"),
            "---\nname: Reviewer\ndescription: Reviews\n---\nbody",
        )
        .unwrap();
        fs::write(config.join("commands/team/check.md"), "Do it\n").unwrap();
        fs::write(
            config.join("skills/one/SKILL.md"),
            "---\nname: One\ndescription: Skill one\n---\nbody",
        )
        .unwrap();
        fs::write(
            config.join("opencode.json"),
            r#"{"plugins":["acme@1.0.0","./plugins/local"],"mcp":{"servers":{"ctx":{"type":"remote"}}}}"#,
        )
        .unwrap();
        fs::create_dir_all(config.join("plugins/local")).unwrap();

        let inventory = scan(&ctx(&temp)).unwrap();
        assert!(inventory
            .items
            .iter()
            .any(|item| item.kind == ItemKind::Agent && item.id == "reviewer"));
        assert!(inventory
            .items
            .iter()
            .any(|item| item.kind == ItemKind::Command && item.id == "team/check"));
        assert!(inventory
            .items
            .iter()
            .any(|item| item.kind == ItemKind::Skill && item.id == "one"));
        assert!(inventory
            .items
            .iter()
            .any(|item| item.kind == ItemKind::Mcp && item.id == "ctx"));
        assert!(inventory
            .items
            .iter()
            .any(|item| item.kind == ItemKind::Plugin && item.id == "acme"));
        assert!(inventory
            .items
            .iter()
            .any(|item| item.kind == ItemKind::Agent && item.id == "build"));
        let _ = fs::remove_dir_all(&temp);
    }

    #[test]
    fn overlay_scans_shadowed_and_profile_only_assets() {
        let temp = std::env::temp_dir().join(format!(
            "harnesser-scan-overlay-{}-{}",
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
        fs::write(
            config.join("opencode.json"),
            r#"{"mcp":{"servers":{"shared":{"type":"remote"}}}}"#,
        )
        .unwrap();
        fs::create_dir_all(overlay.join("agents")).unwrap();
        fs::create_dir_all(overlay.join("commands")).unwrap();
        fs::create_dir_all(overlay.join("skills/private")).unwrap();
        fs::create_dir_all(overlay.join("plugins/caveman")).unwrap();
        fs::create_dir_all(overlay.join("plugins/extra")).unwrap();
        fs::write(overlay.join("agents/coder.md"), "profile coder").unwrap();
        fs::write(overlay.join("agents/reviewer.md"), "profile reviewer").unwrap();
        fs::write(overlay.join("commands/check.md"), "check").unwrap();
        fs::write(
            overlay.join("skills/private/SKILL.md"),
            "---\nname: Private\ndescription: private skill\n---\nbody",
        )
        .unwrap();
        fs::write(overlay.join("plugins/caveman/index.js"), "profile plugin").unwrap();
        fs::write(overlay.join("plugins/extra/index.js"), "extra plugin").unwrap();
        fs::write(
            overlay.join("mcp.json"),
            r#"{"shared":{"type":"local"},"extra":{"type":"local"}}"#,
        )
        .unwrap();
        let inventory = scan(&ScanContext {
            home: temp.clone(),
            config_dir: config,
            overlay_dir: Some(overlay),
        })
        .unwrap();
        let coder = inventory.find(ItemKind::Agent, "coder").unwrap();
        assert_eq!(coder.source, Source::Profile);
        assert!(coder.shadows_catalog);
        assert!(coder.path.as_ref().unwrap().ends_with("agents/coder.md"));
        let reviewer = inventory.find(ItemKind::Agent, "reviewer").unwrap();
        assert_eq!(reviewer.source, Source::Profile);
        assert!(!reviewer.shadows_catalog);
        assert!(inventory
            .find(ItemKind::Command, "check")
            .is_some_and(|item| item.source == Source::Profile));
        assert!(inventory
            .find(ItemKind::Skill, "private")
            .is_some_and(|item| item.source == Source::Profile));
        let caveman = inventory.find(ItemKind::Plugin, "caveman").unwrap();
        assert_eq!(caveman.source, Source::Profile);
        assert!(caveman.shadows_catalog);
        assert!(inventory
            .find(ItemKind::Plugin, "extra")
            .is_some_and(|item| item.source == Source::Profile && !item.shadows_catalog));
        let shared = inventory.find(ItemKind::Mcp, "shared").unwrap();
        assert_eq!(shared.source, Source::Profile);
        assert!(shared.shadows_catalog);
        assert!(inventory
            .find(ItemKind::Mcp, "extra")
            .is_some_and(|item| item.source == Source::Profile));
        let _ = fs::remove_dir_all(&temp);
    }
}
