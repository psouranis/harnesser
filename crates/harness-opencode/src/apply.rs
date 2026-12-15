use harnesser_core::ports::{ApplyMode, ApplyReport, Change, ChangeAction, Plan, ReloadHint};
use harnesser_core::util::{atomic_write, is_symlink_to, remove_any};
use harnesser_core::Result;
use std::collections::BTreeSet;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};

pub fn apply(plan: &Plan, mode: ApplyMode) -> Result<ApplyReport> {
    match mode {
        ApplyMode::Full => full(plan),
        ApplyMode::Live if plan.dest.exists() => live(plan),
        ApplyMode::Live => full(plan),
    }
}

fn full(plan: &Plan) -> Result<ApplyReport> {
    remove_any(&plan.dest)?;
    fs::create_dir_all(&plan.dest)
        .map_err(|err| harnesser_core::Error::io(format!("create {}", plan.dest.display()), err))?;
    for dir in &plan.managed_dirs {
        fs::create_dir_all(dir)
            .map_err(|err| harnesser_core::Error::io(format!("create {}", dir.display()), err))?;
    }

    let mut changed = Vec::new();
    let mut warnings = plan.warnings.clone();
    for link in &plan.links {
        if let Some(action) = create_link(&link.path, &link.target, &mut warnings)? {
            changed.push(Change {
                action,
                path: link.path.clone(),
            });
        }
    }
    write_overrides(plan, &mut changed)?;
    write_files(plan, &mut changed)?;
    Ok(ApplyReport {
        changed,
        warnings,
        reload: ReloadHint::None,
    })
}

fn write_files(plan: &Plan, changed: &mut Vec<Change>) -> Result<()> {
    for file in &plan.files {
        let metadata = fs::symlink_metadata(&file.path).ok();
        let is_regular = metadata
            .as_ref()
            .map(|meta| meta.file_type().is_file())
            .unwrap_or(false);
        let existing = if is_regular {
            fs::read(&file.path).ok()
        } else {
            None
        };
        if existing.as_deref() == Some(file.contents.as_slice()) {
            continue;
        }
        if let Some(meta) = metadata {
            if !meta.file_type().is_file() {
                remove_any(&file.path)?;
            }
        }
        harnesser_core::util::atomic_write(&file.path, &file.contents, 0o644)?;
        changed.push(Change {
            action: if existing.is_some() {
                ChangeAction::Update
            } else {
                ChangeAction::Create
            },
            path: file.path.clone(),
        });
    }
    Ok(())
}

fn live(plan: &Plan) -> Result<ApplyReport> {
    let mut changed = Vec::new();
    let mut warnings = plan.warnings.clone();
    for dir in &plan.managed_dirs {
        fs::create_dir_all(dir)
            .map_err(|err| harnesser_core::Error::io(format!("create {}", dir.display()), err))?;
        prune(dir, plan, &mut changed)?;
    }

    let desired: BTreeSet<PathBuf> = plan
        .links
        .iter()
        .map(|link| link.path.clone())
        .chain(plan.files.iter().map(|file| file.path.clone()))
        .collect();
    if let Ok(entries) = fs::read_dir(&plan.dest) {
        for entry in entries.flatten() {
            let path = entry.path();
            let managed = plan.managed_dirs.contains(&path);
            if managed
                || desired.contains(&path)
                || path.file_name() == Some("overrides.json".as_ref())
            {
                continue;
            }
            let removable = fs::symlink_metadata(&path)
                .map(|meta| meta.file_type().is_symlink() || !meta.is_dir())
                .unwrap_or(false);
            if removable {
                remove_any(&path)?;
                changed.push(Change {
                    action: ChangeAction::Remove,
                    path,
                });
            }
        }
    }

    for link in &plan.links {
        if let Some(action) = create_link(&link.path, &link.target, &mut warnings)? {
            changed.push(Change {
                action,
                path: link.path.clone(),
            });
        }
    }
    write_overrides(plan, &mut changed)?;
    write_files(plan, &mut changed)?;
    warnings.push(harnesser_core::domain::Warning::new(
        "live_reload",
        "OpenCode applies config changes at the next model step; command changes may need /reload",
    ));
    changed.sort_by(|left, right| left.path.cmp(&right.path));
    Ok(ApplyReport {
        changed,
        warnings,
        reload: ReloadHint::Live,
    })
}

fn create_link(
    path: &Path,
    target: &Path,
    warnings: &mut Vec<harnesser_core::domain::Warning>,
) -> Result<Option<ChangeAction>> {
    if !target.exists() {
        warnings.push(harnesser_core::domain::Warning::new(
            "missing_target",
            format!("{} is missing; link skipped", target.display()),
        ));
        return Ok(None);
    }
    if is_symlink_to(path, target) {
        return Ok(None);
    }
    let action = if fs::symlink_metadata(path).is_ok() {
        remove_any(path)?;
        ChangeAction::Update
    } else {
        ChangeAction::Create
    };
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|err| {
            harnesser_core::Error::io(format!("create {}", parent.display()), err)
        })?;
    }
    symlink(target, path).map_err(|err| {
        harnesser_core::Error::io(
            format!("link {} -> {}", path.display(), target.display()),
            err,
        )
    })?;
    Ok(Some(action))
}

fn write_overrides(plan: &Plan, changed: &mut Vec<Change>) -> Result<()> {
    let path = plan.dest.join("overrides.json");
    let mut bytes = serde_json::to_vec_pretty(&plan.overrides)?;
    bytes.push(b'\n');
    let current = fs::read(&path).ok();
    if current.as_deref() == Some(bytes.as_slice()) {
        return Ok(());
    }
    atomic_write(&path, &bytes, 0o644)?;
    changed.push(Change {
        action: if current.is_some() {
            ChangeAction::Update
        } else {
            ChangeAction::Create
        },
        path,
    });
    Ok(())
}

fn prune(dir: &Path, plan: &Plan, changed: &mut Vec<Change>) -> Result<()> {
    let mut desired_files = BTreeSet::new();
    let mut desired_dirs = BTreeSet::new();
    for path in plan
        .links
        .iter()
        .map(|link| &link.path)
        .chain(plan.files.iter().map(|file| &file.path))
    {
        if path.starts_with(dir) {
            desired_files.insert(path.clone());
            let mut current = path.parent();
            while let Some(parent) = current {
                if !parent.starts_with(dir) {
                    break;
                }
                desired_dirs.insert(parent.to_path_buf());
                current = parent.parent();
            }
        }
    }
    prune_dir(dir, &desired_dirs, &desired_files, changed)
}

fn prune_dir(
    dir: &Path,
    desired_dirs: &BTreeSet<PathBuf>,
    desired_files: &BTreeSet<PathBuf>,
    changed: &mut Vec<Change>,
) -> Result<()> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(err) => {
            return Err(harnesser_core::Error::io(
                format!("read {}", dir.display()),
                err,
            ))
        }
    };
    for entry in entries {
        let entry = entry
            .map_err(|err| harnesser_core::Error::io(format!("read {}", dir.display()), err))?;
        let path = entry.path();
        let is_dir = fs::symlink_metadata(&path)
            .map(|meta| meta.is_dir() && !meta.file_type().is_symlink())
            .unwrap_or(false);
        if is_dir && desired_dirs.contains(&path) {
            prune_dir(&path, desired_dirs, desired_files, changed)?;
            continue;
        }
        if !desired_files.contains(&path) {
            remove_any(&path)?;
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
    use harnesser_core::domain::Warning;
    use harnesser_core::ports::LinkPlan;
    use serde_json::json;
    use std::fs;

    fn plan(temp: &Path) -> Plan {
        let dest = temp.join("generated");
        let target = temp.join("source.md");
        fs::write(&target, "one").unwrap();
        Plan {
            profile_id: "test".into(),
            harness: "opencode".into(),
            dest: dest.clone(),
            links: vec![LinkPlan {
                path: dest.join("commands/one.md"),
                target,
            }],
            files: vec![],
            managed_dirs: vec![dest.join("commands")],
            overrides: json!({"policies": []}),
            warnings: vec![Warning::new("test", "warning")],
        }
    }

    #[test]
    fn full_and_live_are_idempotent_and_prune() {
        let temp = std::env::temp_dir().join(format!("harnesser-apply-{}", std::process::id()));
        let _ = fs::remove_dir_all(&temp);
        fs::create_dir_all(&temp).unwrap();
        let plan = plan(&temp);
        let first = apply(&plan, ApplyMode::Full).unwrap();
        assert!(!first.changed.is_empty());
        assert!(plan.dest.join("commands/one.md").is_symlink());
        let second = apply(&plan, ApplyMode::Live).unwrap();
        assert!(second.changed.is_empty());
        fs::remove_file(&plan.links[0].target).unwrap();
        let mut without = plan.clone();
        without.links.clear();
        let third = apply(&without, ApplyMode::Live).unwrap();
        assert!(third
            .changed
            .iter()
            .any(|change| change.action == ChangeAction::Remove));
        assert!(!plan.dest.join("commands/one.md").exists());
        let _ = fs::remove_dir_all(&temp);
    }

    #[test]
    fn live_apply_replaces_old_symlinks_with_copied_files() {
        let temp =
            std::env::temp_dir().join(format!("harnesser-apply-copy-{}", std::process::id()));
        let _ = fs::remove_dir_all(&temp);
        let source = temp.join("source/plugins/foo");
        fs::create_dir_all(&source).unwrap();
        fs::write(source.join("index.ts"), "shared").unwrap();
        let shared_config = temp.join("source/opencode.json");
        fs::write(&shared_config, "{\"shared\":true}").unwrap();
        let dest = temp.join("generated");
        fs::create_dir_all(dest.join("plugins")).unwrap();
        std::os::unix::fs::symlink(&source, dest.join("plugins/foo")).unwrap();
        std::os::unix::fs::symlink(&shared_config, dest.join("opencode.json")).unwrap();
        let plan = Plan {
            profile_id: "test".into(),
            harness: "opencode".into(),
            dest: dest.clone(),
            links: vec![],
            files: vec![
                harnesser_core::ports::FilePlan {
                    path: dest.join("plugins/foo/index.ts"),
                    contents: b"copied".to_vec(),
                },
                harnesser_core::ports::FilePlan {
                    path: dest.join("opencode.json"),
                    contents: b"{}\n".to_vec(),
                },
            ],
            managed_dirs: vec![dest.join("plugins")],
            overrides: json!({}),
            warnings: vec![],
        };
        apply(&plan, ApplyMode::Live).unwrap();
        assert!(dest.join("plugins/foo").is_dir());
        assert!(!dest.join("plugins/foo").is_symlink());
        assert_eq!(
            fs::read_to_string(dest.join("plugins/foo/index.ts")).unwrap(),
            "copied"
        );
        assert_eq!(
            fs::read_to_string(source.join("index.ts")).unwrap(),
            "shared"
        );
        assert!(!dest.join("opencode.json").is_symlink());
        assert_eq!(
            fs::read_to_string(dest.join("opencode.json")).unwrap(),
            "{}\n"
        );
        assert_eq!(
            fs::read_to_string(&shared_config).unwrap(),
            "{\"shared\":true}"
        );
        let _ = fs::remove_dir_all(&temp);
    }
}
