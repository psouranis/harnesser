//! Pi adapter: scans the shared Harnesser catalog and materializes a Pi agent
//! directory (`PI_CODING_AGENT_DIR`) for a profile.

use harnesser_core::domain::{Inventory, Item, ItemKind, Profile, RemovalReport, Source, Warning};
use harnesser_core::ports::{
    ApplyMode, ApplyReport, Change, ChangeAction, FilePlan, Harness, LaunchRequest, LaunchSpec,
    Plan, ReloadHint, ScanContext,
};
use harnesser_core::util::atomic_write;
use harnesser_core::{Error, Result};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

pub struct PiHarness;

impl Harness for PiHarness {
    fn id(&self) -> &'static str {
        "pi"
    }

    fn scan(&self, ctx: &ScanContext) -> Result<Inventory> {
        scan(ctx)
    }

    fn plan(
        &self,
        profile: &Profile,
        inventory: &Inventory,
        dest: &Path,
        overlay_dir: Option<&Path>,
    ) -> Result<Plan> {
        plan(profile, inventory, dest, overlay_dir)
    }

    fn apply(&self, plan: &Plan, mode: ApplyMode) -> Result<ApplyReport> {
        apply(plan, mode)
    }

    fn launch_spec(&self, plan: &Plan, request: &LaunchRequest) -> Result<LaunchSpec> {
        let program = std::env::var("HARNESSER_PI_BIN").unwrap_or_else(|_| "pi".to_string());
        let mut env = BTreeMap::new();
        env.insert(
            "PI_CODING_AGENT_DIR".to_string(),
            plan.dest.display().to_string(),
        );
        env.insert("HARNESSER_PROFILE".to_string(), plan.profile_id.clone());
        Ok(LaunchSpec {
            program,
            args: request.args.clone(),
            env,
            cwd: request.directory.clone(),
            unset_env: vec![],
            config_dir: Some(plan.dest.clone()),
        })
    }

    fn remove(&self, _config_dir: &Path, item: &Item, backup_dir: &Path) -> Result<RemovalReport> {
        Err(Error::InvalidInput(format!(
            "Pi inventory is read-only; remove catalog {} {} by hand (backup would be {})",
            item.kind.singular(),
            item.id,
            backup_dir.display()
        )))
    }
}

fn scan(ctx: &ScanContext) -> Result<Inventory> {
    let mut inventory = Inventory {
        harness: "pi".to_string(),
        source_dir: ctx.config_dir.clone(),
        items: Vec::new(),
        warnings: Vec::new(),
    };
    scan_dir(&ctx.config_dir, Source::Global, &mut inventory);
    if let Some(overlay) = &ctx.overlay_dir {
        if overlay.is_dir() {
            scan_dir(overlay, Source::Profile, &mut inventory);
        }
    }
    inventory.items.sort_by(|left, right| {
        left.kind
            .cmp(&right.kind)
            .then_with(|| left.id.cmp(&right.id))
    });
    Ok(inventory)
}

fn scan_dir(dir: &Path, source: Source, inventory: &mut Inventory) {
    collect_markdown(&dir.join("agents"), ItemKind::Agent, source, inventory);
    collect_markdown(&dir.join("commands"), ItemKind::Command, source, inventory);
    collect_skills(&dir.join("skills"), source, inventory);
}

fn collect_markdown(dir: &Path, kind: ItemKind, source: Source, inventory: &mut Inventory) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().and_then(|ext| ext.to_str()) == Some("md"))
        .collect();
    files.sort();
    for path in files {
        let Some(id) = path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .map(str::to_string)
        else {
            continue;
        };
        let Ok(text) = fs::read_to_string(&path) else {
            continue;
        };
        let parsed = parse_frontmatter(&text);
        let item = Item {
            id: id.clone(),
            kind,
            name: parsed.name.unwrap_or_else(|| id.clone()),
            description: parsed.description.unwrap_or_default(),
            source,
            path: Some(path),
            policy: Some(id),
            detail: Some(if kind == ItemKind::Command {
                "prompt template".to_string()
            } else {
                "agent definition".to_string()
            }),
            shadows_catalog: false,
        };
        upsert(inventory, item, source);
    }
}

fn collect_skills(dir: &Path, source: Source, inventory: &mut Inventory) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
    paths.sort();
    for path in paths {
        let (id, skill_file) = if path.is_dir() {
            let file = path.join("SKILL.md");
            if !file.is_file() {
                continue;
            }
            let Some(id) = path.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            (id.to_string(), file)
        } else if path.extension().and_then(|ext| ext.to_str()) == Some("md") {
            let Some(id) = path.file_stem().and_then(|stem| stem.to_str()) else {
                continue;
            };
            (id.to_string(), path.clone())
        } else {
            continue;
        };
        let Ok(text) = fs::read_to_string(&skill_file) else {
            continue;
        };
        let parsed = parse_frontmatter(&text);
        upsert(
            inventory,
            Item {
                id: id.clone(),
                kind: ItemKind::Skill,
                name: parsed.name.unwrap_or_else(|| id.clone()),
                description: parsed.description.unwrap_or_default(),
                source,
                path: Some(path),
                policy: Some(id.clone()),
                detail: Some("skill".to_string()),
                shadows_catalog: false,
            },
            source,
        );
    }
}

fn upsert(inventory: &mut Inventory, item: Item, source: Source) {
    let shadows_catalog = source == Source::Profile
        && inventory
            .items
            .iter()
            .any(|existing| existing.kind == item.kind && existing.id == item.id);
    if shadows_catalog {
        inventory
            .items
            .retain(|existing| !(existing.kind == item.kind && existing.id == item.id));
    }
    inventory.items.push(Item {
        shadows_catalog,
        ..item
    });
}

fn plan(
    profile: &Profile,
    inventory: &Inventory,
    dest: &Path,
    overlay_dir: Option<&Path>,
) -> Result<Plan> {
    let mut files: Vec<FilePlan> = Vec::new();
    let mut warnings = inventory.warnings.clone();

    if let Some(agents) = instructions_file(inventory, overlay_dir) {
        files.push(FilePlan {
            path: dest.join("AGENTS.md"),
            contents: agents,
        });
    }

    let mut skipped_agents = 0usize;
    let mut skipped_plugins = 0usize;
    for item in &inventory.items {
        if profile.disabled.is_disabled(item.kind, &item.id) {
            continue;
        }
        match item.kind {
            ItemKind::Command => {
                if let Some(path) = &item.path {
                    let text = fs::read_to_string(path)
                        .map_err(|err| Error::io(format!("read {}", path.display()), err))?;
                    files.push(FilePlan {
                        path: dest.join("prompts").join(format!("{}.md", item.id)),
                        contents: pi_prompt(&text).into_bytes(),
                    });
                }
            }
            ItemKind::Skill => {
                if let Some(path) = &item.path {
                    let skill_dest = dest.join("skills").join(&item.id);
                    collect_skill_files(path, &skill_dest, &mut files)?;
                }
            }
            ItemKind::Agent => skipped_agents += 1,
            ItemKind::Plugin => skipped_plugins += 1,
            ItemKind::Mcp | ItemKind::Tool => {}
        }
    }

    if skipped_agents > 0 {
        warnings.push(Warning::new(
            "pi_agents_unsupported",
            format!(
                "{skipped_agents} harn agent definition(s) are not rendered for Pi; Pi runs its own agent loop"
            ),
        ));
    }
    if skipped_plugins > 0 {
        warnings.push(Warning::new(
            "pi_plugins_unsupported",
            format!("{skipped_plugins} OpenCode plugin(s) are not rendered for Pi"),
        ));
    }
    if !profile.permissions.is_empty() {
        warnings.push(Warning::new(
            "pi_permissions_unsupported",
            "profile permission rules are not rendered for Pi; use Pi settings/extensions for gating"
                .to_string(),
        ));
    }
    if !profile.settings.is_empty() {
        let mut settings = serde_json::Map::new();
        for (key, value) in &profile.settings {
            settings.insert(key.clone(), value.clone());
        }
        let mut bytes = serde_json::to_vec_pretty(&serde_json::Value::Object(settings))?;
        bytes.push(b'\n');
        files.push(FilePlan {
            path: dest.join("settings.json"),
            contents: bytes,
        });
    }

    Ok(Plan {
        profile_id: String::new(),
        harness: "pi".to_string(),
        dest: dest.to_path_buf(),
        links: Vec::new(),
        files,
        managed_dirs: vec![dest.join("prompts"), dest.join("skills")],
        overrides: serde_json::json!({}),
        warnings,
    })
}

fn instructions_file(inventory: &Inventory, overlay_dir: Option<&Path>) -> Option<Vec<u8>> {
    let overlay = overlay_dir.map(|dir| dir.join("AGENTS.md"));
    if let Some(path) = overlay.filter(|path| path.is_file()) {
        return fs::read(&path).ok();
    }
    fs::read(inventory.source_dir.join("AGENTS.md")).ok()
}

fn collect_skill_files(src: &Path, dest: &Path, files: &mut Vec<FilePlan>) -> Result<()> {
    if src.is_file() {
        let contents =
            fs::read(src).map_err(|err| Error::io(format!("read {}", src.display()), err))?;
        files.push(FilePlan {
            path: dest.join(src.file_name().unwrap_or_default()),
            contents,
        });
        return Ok(());
    }
    let entries =
        fs::read_dir(src).map_err(|err| Error::io(format!("read {}", src.display()), err))?;
    let mut paths: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
    paths.sort();
    for path in paths {
        let name = path.file_name().unwrap_or_default();
        if name == "node_modules" || name == ".git" {
            continue;
        }
        let target = dest.join(name);
        if path.is_dir() {
            collect_skill_files(&path, &target, files)?;
        } else {
            let contents = fs::read(&path)
                .map_err(|err| Error::io(format!("read {}", path.display()), err))?;
            files.push(FilePlan {
                path: target,
                contents,
            });
        }
    }
    Ok(())
}

fn pi_prompt(text: &str) -> String {
    let parsed = parse_frontmatter(text);
    let description = parsed
        .description
        .unwrap_or_else(|| "Prompt template".to_string());
    let body = parsed.body;
    format!(
        "---\ndescription: {}\n---\n{}\n",
        serde_json::to_string(&description).unwrap_or_else(|_| "\"Prompt template\"".to_string()),
        body
    )
}

struct Parsed {
    name: Option<String>,
    description: Option<String>,
    body: String,
}

fn parse_frontmatter(text: &str) -> Parsed {
    let stripped = text
        .strip_prefix("---\r\n")
        .or_else(|| text.strip_prefix("---\n"));
    let Some(rest) = stripped else {
        return Parsed {
            name: None,
            description: None,
            body: text.to_string(),
        };
    };
    let Some(end) = rest.find("\n---") else {
        return Parsed {
            name: None,
            description: None,
            body: text.to_string(),
        };
    };
    let header = &rest[..end];
    let body = rest[end + 4..].trim_start_matches(['\r', '\n']).to_string();
    let mut name = None;
    let mut description = None;
    let mut lines = header.lines().peekable();
    while let Some(line) = lines.next() {
        if let Some(value) = line.strip_prefix("name:") {
            name = nonempty(value.trim().trim_matches('"'));
        } else if let Some(value) = line.strip_prefix("description:") {
            let value = value.trim();
            if matches!(value, ">" | "|" | ">-" | "|-") {
                let mut parts = Vec::new();
                while let Some(next) = lines.peek() {
                    if next.starts_with(' ') || next.starts_with('\t') {
                        parts.push(next.trim().to_string());
                        lines.next();
                    } else {
                        break;
                    }
                }
                description = nonempty(parts.join(" ").trim_matches('"'));
            } else {
                description = nonempty(value.trim_matches('"'));
            }
        }
    }
    Parsed {
        name,
        description,
        body,
    }
}

fn nonempty(value: &str) -> Option<String> {
    (!value.is_empty()).then(|| value.to_string())
}

fn apply(plan: &Plan, mode: ApplyMode) -> Result<ApplyReport> {
    match mode {
        ApplyMode::Full => full(plan),
        ApplyMode::Live if plan.dest.exists() => live(plan),
        ApplyMode::Live => full(plan),
    }
}

fn full(plan: &Plan) -> Result<ApplyReport> {
    if plan.dest.exists() {
        fs::remove_dir_all(&plan.dest)
            .map_err(|err| Error::io(format!("remove {}", plan.dest.display()), err))?;
    }
    fs::create_dir_all(&plan.dest)
        .map_err(|err| Error::io(format!("create {}", plan.dest.display()), err))?;
    for dir in &plan.managed_dirs {
        fs::create_dir_all(dir)
            .map_err(|err| Error::io(format!("create {}", dir.display()), err))?;
    }
    let mut changed = Vec::new();
    for file in &plan.files {
        write_file(file, None, &mut changed)?;
    }
    changed.sort_by(|left, right| left.path.cmp(&right.path));
    Ok(ApplyReport {
        changed,
        warnings: plan.warnings.clone(),
        reload: ReloadHint::None,
    })
}

fn live(plan: &Plan) -> Result<ApplyReport> {
    let mut changed = Vec::new();
    for dir in &plan.managed_dirs {
        fs::create_dir_all(dir)
            .map_err(|err| Error::io(format!("create {}", dir.display()), err))?;
    }
    let desired: BTreeSet<PathBuf> = plan.files.iter().map(|file| file.path.clone()).collect();
    for dir in &plan.managed_dirs {
        prune_dir(dir, &desired, &mut changed)?;
    }
    for file in &plan.files {
        let existing = fs::read(&file.path).ok();
        if existing.as_deref() == Some(file.contents.as_slice()) {
            continue;
        }
        let action = if existing.is_some() {
            ChangeAction::Update
        } else {
            ChangeAction::Create
        };
        write_file(file, Some(action), &mut changed)?;
    }
    changed.sort_by(|left, right| left.path.cmp(&right.path));
    Ok(ApplyReport {
        changed,
        warnings: plan.warnings.clone(),
        reload: ReloadHint::Manual,
    })
}

fn write_file(
    file: &FilePlan,
    action: Option<ChangeAction>,
    changed: &mut Vec<Change>,
) -> Result<()> {
    if let Some(parent) = file.path.parent() {
        fs::create_dir_all(parent)
            .map_err(|err| Error::io(format!("create {}", parent.display()), err))?;
    }
    let executable = file
        .path
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext == "sh" || ext == "py");
    atomic_write(
        &file.path,
        &file.contents,
        if executable { 0o755 } else { 0o644 },
    )?;
    changed.push(Change {
        action: action.unwrap_or(ChangeAction::Create),
        path: file.path.clone(),
    });
    Ok(())
}

fn prune_dir(dir: &Path, desired: &BTreeSet<PathBuf>, changed: &mut Vec<Change>) -> Result<()> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Ok(());
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            prune_dir(&path, desired, changed)?;
            if fs::read_dir(&path)
                .map(|mut it| it.next().is_none())
                .unwrap_or(false)
            {
                let _ = fs::remove_dir(&path);
            }
        } else if !desired.contains(&path) {
            fs::remove_file(&path)
                .map_err(|err| Error::io(format!("remove {}", path.display()), err))?;
            changed.push(Change {
                action: ChangeAction::Remove,
                path,
            });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use harnesser_core::domain::{Disabled, Profile};
    use harnesser_core::{Core, Roots};

    fn temp(name: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "harnesser-pi-{name}-{}-{}",
            std::process::id(),
            harnesser_core::util::now_unix()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        path
    }

    fn fixture(root: &Path) {
        let catalog = root.join("catalog");
        fs::create_dir_all(catalog.join("agents")).unwrap();
        fs::create_dir_all(catalog.join("commands")).unwrap();
        fs::create_dir_all(catalog.join("skills/demo/scripts")).unwrap();
        fs::write(catalog.join("AGENTS.md"), "Catalogue instructions\n").unwrap();
        fs::write(
            catalog.join("agents/coder.md"),
            "---\nname: coder\ndescription: >\n  Coder agent\n---\nbody\n",
        )
        .unwrap();
        fs::write(
            catalog.join("commands/handoff.md"),
            "---\ndescription: Hand off\nagent: build\n---\nWrite HANDOFF.md\n",
        )
        .unwrap();
        fs::write(
            catalog.join("skills/demo/SKILL.md"),
            "---\nname: demo\ndescription: Demo skill\n---\nDo it\n",
        )
        .unwrap();
        fs::write(catalog.join("skills/demo/scripts/run.py"), "print('ok')\n").unwrap();
    }

    fn roots(root: &Path) -> Roots {
        let mut roots = Roots::for_home(root);
        roots.catalog_dir = root.join("catalog");
        roots.profiles_dir = root.join("profiles");
        fs::create_dir_all(&roots.profiles_dir).unwrap();
        roots
    }

    #[test]
    fn scans_and_renders_portable_assets() {
        let root = temp("render");
        fixture(&root);
        let roots = roots(&root);
        let harness = PiHarness;
        let inventory = harness
            .scan(&ScanContext {
                home: root.clone(),
                config_dir: roots.catalog_dir.clone(),
                overlay_dir: None,
            })
            .unwrap();
        assert_eq!(inventory.harness, "pi");
        assert_eq!(inventory.count(ItemKind::Agent), 1);
        assert_eq!(inventory.count(ItemKind::Command), 1);
        assert_eq!(inventory.count(ItemKind::Skill), 1);
        let profile = Profile {
            harness: "pi".into(),
            disabled: Disabled {
                agents: BTreeSet::new(),
                commands: BTreeSet::new(),
                skills: BTreeSet::from(["demo".to_string()]),
                plugins: BTreeSet::new(),
                mcps: BTreeSet::new(),
                tools: BTreeSet::new(),
            },
            ..Profile::default()
        };
        let dest = root.join("pi/minimal");
        let plan = harness.plan(&profile, &inventory, &dest, None).unwrap();
        assert!(plan
            .warnings
            .iter()
            .any(|warning| warning.code == "pi_agents_unsupported"));
        let report = harness.apply(&plan, ApplyMode::Full).unwrap();
        assert!(report
            .changed
            .iter()
            .any(|change| change.path.ends_with("AGENTS.md")));
        assert!(dest.join("prompts/handoff.md").is_file());
        assert!(!dest.join("skills/demo").exists());
        let prompt = fs::read_to_string(dest.join("prompts/handoff.md")).unwrap();
        assert!(prompt.contains("description: \"Hand off\""));
        assert!(prompt.contains("Write HANDOFF.md"));
        assert!(!prompt.contains("agent: build"));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn core_dispatches_pi_profile_and_launches_with_agent_dir() {
        let root = temp("core");
        fixture(&root);
        let roots = roots(&root);
        let core = Core::with_harnesses(roots, vec![Box::new(crate::PiHarness)]).unwrap();
        let profile = Profile {
            harness: "pi".into(),
            ..Profile::default()
        };
        core.save_profile("work", &profile).unwrap();
        let plan = core.plan("work", None).unwrap();
        assert_eq!(plan.harness, "pi");
        assert!(plan.dest.ends_with("pi/work"));
        let harness = core.harness_for("pi").unwrap();
        let spec = harness
            .launch_spec(&plan, &LaunchRequest::default())
            .unwrap();
        assert_eq!(spec.program, "pi");
        assert_eq!(
            spec.env.get("PI_CODING_AGENT_DIR").map(String::as_str),
            Some(plan.dest.display().to_string().as_str())
        );
        let _ = fs::remove_dir_all(&root);
    }
}
