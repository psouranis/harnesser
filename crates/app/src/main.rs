use harnesser_core::domain::{Disabled, ItemKind, PermissionEffect, Profile, Warning};
use harnesser_core::ports::{ApplyMode, LaunchRequest};
use harnesser_core::protocol;
use harnesser_core::{Core, Error, Result, Roots};
use harnesser_opencode::OpenCodeHarness;
use serde::Serialize;
use serde_json::Value;
mod context;
mod eval;
mod prompt;

use std::fs;
use std::io::{IsTerminal, Read, Write};
use std::path::{Path, PathBuf};

fn self_profile() -> String {
    "default".to_string()
}

fn main() {
    let raw: Vec<String> = std::env::args().skip(1).collect();
    let wants_json = raw.iter().any(|arg| arg == "--json");
    match run(raw) {
        Ok(code) => std::process::exit(code),
        Err(err) => {
            if wants_json {
                let _ = serde_json::to_writer_pretty(std::io::stdout(), &protocol::err(&err));
                println!();
            } else {
                let _ = writeln!(std::io::stderr(), "harn: {err}");
            }
            std::process::exit(1);
        }
    }
}

fn run(raw: Vec<String>) -> Result<i32> {
    let core = Core::new(Roots::from_env(), Box::new(OpenCodeHarness));
    let Some(command) = raw.first().map(String::as_str) else {
        if std::io::stdout().is_terminal() {
            return harnesser_tui::run(&core).map(|_| 0);
        }
        print_help();
        return Ok(0);
    };
    let json = raw.iter().any(|arg| arg == "--json");
    let rest: Vec<String> = raw[1..].to_vec();

    match command {
        "tui" => harnesser_tui::run(&core).map(|_| 0),
        "help" | "--help" | "-h" => {
            print_help();
            Ok(0)
        }
        "version" | "--version" | "-V" => {
            println!("harn {}", env!("CARGO_PKG_VERSION"));
            Ok(0)
        }
        "protocol" => {
            if json {
                print_json(
                    &serde_json::json!({ "protocol": protocol::PROTOCOL_VERSION }),
                    vec![],
                )?;
            } else {
                println!("{}", protocol::PROTOCOL_VERSION);
            }
            Ok(0)
        }
        "list" => {
            let profiles = core.profiles()?;
            if json {
                print_json(&serde_json::json!({ "profiles": profiles }), vec![])?;
            } else if profiles.is_empty() {
                println!("no profiles in {}", core.roots().profiles_dir.display());
            } else {
                for profile in profiles {
                    println!(
                        "{:<16} {:<9} {:>3} disabled  {}",
                        profile.id, profile.harness, profile.disabled, profile.description
                    );
                }
            }
            Ok(0)
        }
        "inventory" => {
            let inventory = core.inventory()?;
            if json {
                print_json(&inventory, inventory.warnings.clone())?;
            } else {
                for kind in ItemKind::ALL {
                    println!("{:<10} {}", kind.label(), inventory.count(kind));
                }
                for warning in &inventory.warnings {
                    println!("warning {}: {}", warning.code, warning.message);
                }
                println!("source {}", inventory.source_dir.display());
            }
            Ok(0)
        }
        "show" => {
            let id = positional(&rest, 0, "profile id")?;
            let profile = core.profile(&id)?;
            let running = core.running_for(&id)?;
            if json {
                print_json(
                    &serde_json::json!({ "profile": profile, "running": running }),
                    vec![],
                )?;
            } else {
                println!("profile {id} ({})", profile.harness);
                if !profile.description.is_empty() {
                    println!("{}", profile.description);
                }
                for kind in ItemKind::ALL {
                    let values: Vec<&str> = profile
                        .disabled
                        .get(kind)
                        .iter()
                        .map(String::as_str)
                        .collect();
                    if !values.is_empty() {
                        println!("disabled {:<9} {}", kind.key(), values.join(", "));
                    }
                }
                for rule in &profile.permissions {
                    println!(
                        "permission {:<5} {} {}",
                        rule.effect.label(),
                        rule.action,
                        rule.resource
                    );
                }
                if let Some(running) = running {
                    println!(
                        "running pid {} since {}",
                        running.pid, running.started_at_unix
                    );
                }
            }
            Ok(0)
        }
        "plan" => {
            let id = positional(&rest, 0, "profile id")?;
            let plan = core.plan(&id, None)?;
            if json {
                print_json(&plan, plan.warnings.clone())?;
            } else {
                println!("profile {id} -> {}", plan.dest.display());
                for link in &plan.links {
                    println!("  {} -> {}", link.path.display(), link.target.display());
                }
                for file in &plan.files {
                    println!("  {} ({} bytes)", file.path.display(), file.contents.len());
                }
                for warning in &plan.warnings {
                    println!("warning {}: {}", warning.code, warning.message);
                }
            }
            Ok(0)
        }
        "apply" => {
            let id = positional(&rest, 0, "profile id")?;
            let live = rest.iter().any(|arg| arg == "--live");
            let stdin_json = rest.iter().any(|arg| arg == "--stdin-json");
            let disabled = if stdin_json {
                let mut input = String::new();
                std::io::stdin()
                    .read_to_string(&mut input)
                    .map_err(|err| Error::io("read stdin", err))?;
                if input.trim().is_empty() {
                    None
                } else {
                    Some(parse_disabled(&input)?)
                }
            } else {
                None
            };
            let mode = if live {
                ApplyMode::Live
            } else {
                ApplyMode::Full
            };
            let report = core.apply(&id, disabled, mode)?;
            if json {
                print_json(&report, report.warnings.clone())?;
            } else {
                println!("applied {id} ({mode:?}); {} changes", report.changed.len());
                for change in &report.changed {
                    println!("  {:?} {}", change.action, change.path.display());
                }
                for warning in &report.warnings {
                    println!("warning {}: {}", warning.code, warning.message);
                }
            }
            Ok(0)
        }
        "prompt" => {
            let explicit = rest
                .first()
                .filter(|value| !value.starts_with("--"))
                .map(String::as_str);
            let session = prompt::resolve(explicit)?;
            let data = prompt::fetch(&session)?;
            if json {
                print_json(&data, vec![])?;
            } else {
                prompt::print(
                    &data,
                    rest.iter().any(|arg| arg == "--raw"),
                    rest.iter().any(|arg| arg == "--base"),
                );
            }
            Ok(0)
        }
        "verify" => {
            let id = positional(&rest, 0, "profile id").unwrap_or_else(|_| self_profile());
            let report = harnesser_opencode::verify::report(&core, &id)?;
            print!("{report}");
            Ok(if report.contains("FAIL") { 1 } else { 0 })
        }
        "context" => {
            let id = positional(&rest, 0, "profile id").unwrap_or_else(|_| self_profile());
            let measurement = context::measure(&core, &id)?;
            context::save(&core, &measurement);
            if json {
                print_json(&measurement, vec![])?;
            } else {
                context::print(&measurement);
            }
            Ok(0)
        }
        "eval" if rest.first().map(String::as_str) == Some("compare") => {
            eval::compare(&rest[1..])?;
            Ok(0)
        }
        "eval" => {
            let report = eval::run(&core, &rest)?;
            if json {
                print_json(&report, vec![])?;
            } else {
                eval::print_report(&report);
            }
            Ok(if report.failed > 0 { 1 } else { 0 })
        }
        "remove" => {
            let kind = match positional(&rest, 0, "kind")?.as_str() {
                "plugin" | "plugins" => ItemKind::Plugin,
                "mcp" | "mcps" => ItemKind::Mcp,
                other => {
                    return Err(Error::InvalidInput(format!(
                        "remove supports plugin and mcp, not {other:?}"
                    )))
                }
            };
            let id = positional(&rest, 1, "id")?;
            if !rest.iter().any(|arg| arg == "--yes") {
                return Err(Error::InvalidInput(
                    "refusing to remove without --yes; a backup is written first".to_string(),
                ));
            }
            let report = core.remove(kind, &id)?;
            if json {
                print_json(&report, report.warnings.clone())?;
            } else {
                println!("removed {} {id}", kind.singular());
                println!("backup {}", report.backup.display());
                for path in &report.removed {
                    println!("  moved {}", path.display());
                }
                for path in &report.config_files {
                    println!("  edited {}", path.display());
                }
                for warning in &report.warnings {
                    println!("warning {}: {}", warning.code, warning.message);
                }
            }
            Ok(0)
        }
        "launch" => {
            let id = positional(&rest, 0, "profile id")?;
            let mut before = Vec::new();
            let mut after = Vec::new();
            let mut in_after = false;
            for arg in &rest[1..] {
                if arg == "--" {
                    in_after = true;
                } else if in_after {
                    after.push(arg.clone());
                } else if !arg.starts_with("--") {
                    before.push(arg.clone());
                }
            }
            let directory = before.first().map(PathBuf::from);
            core.launch(
                &id,
                LaunchRequest {
                    directory,
                    args: after,
                },
            )
        }
        "panel" => {
            let id = positional(&rest, 0, "profile id")?;
            let data = core.panel(&id)?;
            if json {
                print_json(
                    &serde_json::json!({
                        "profile": data.profile,
                        "inventory": data.inventory,
                        "running": data.running,
                    }),
                    vec![],
                )?;
            } else {
                println!("profile {id} ({})", data.profile.harness);
                for kind in ItemKind::ALL {
                    println!("{:<10} {}", kind.label(), data.inventory.count(kind));
                }
                if let Some(running) = data.running {
                    println!(
                        "running pid {} since {}",
                        running.pid, running.started_at_unix
                    );
                }
            }
            Ok(0)
        }
        "catalog" => {
            let catalog = core.roots().opencode_config_dir.clone();
            let sub = positional(&rest, 0, "import|add|update|path").ok();
            match sub.as_deref() {
                None | Some("path") => {
                    if json {
                        print_json(&serde_json::json!({ "catalog": catalog }), vec![])?;
                    } else {
                        println!("{}", catalog.display());
                    }
                    Ok(0)
                }
                Some("import") => {
                    let source = positional(&rest, 1, "source dir").unwrap_or_else(|_| {
                        std::env::var_os("HOME")
                            .map(PathBuf::from)
                            .unwrap_or_default()
                            .join(".config/opencode")
                            .display()
                            .to_string()
                    });
                    let count = catalog_import(Path::new(&source), &catalog)?;
                    if json {
                        print_json(
                            &serde_json::json!({ "catalog": catalog, "files": count }),
                            vec![],
                        )?;
                    } else {
                        println!(
                            "imported {count} files from {source} into {}",
                            catalog.display()
                        );
                    }
                    Ok(0)
                }
                Some("add") => {
                    let kind = positional(&rest, 1, "kind")?;
                    if kind != "plugin" {
                        return Err(Error::InvalidInput(
                            "catalog add supports only `plugin`".to_string(),
                        ));
                    }
                    let source = positional(&rest, 2, "plugin source")?;
                    let name = catalog_add_plugin(&catalog, &source)?;
                    if json {
                        print_json(
                            &serde_json::json!({ "plugin": name, "catalog": catalog }),
                            vec![],
                        )?;
                    } else {
                        println!(
                            "added plugin {name} to {}",
                            catalog.join("plugins").display()
                        );
                    }
                    Ok(0)
                }
                Some("update") => {
                    let only = positional(&rest, 1, "plugin name").ok();
                    let updated = catalog_update(&catalog, only.as_deref())?;
                    if json {
                        print_json(
                            &serde_json::json!({ "updated": updated, "catalog": catalog }),
                            vec![],
                        )?;
                    } else if updated.is_empty() {
                        println!("no catalog plugins with a recorded source");
                    } else {
                        for name in updated {
                            println!("updated {name}");
                        }
                    }
                    Ok(0)
                }
                Some(other) => Err(Error::InvalidInput(format!(
                    "catalog expects import, add, update or path, not {other:?}"
                ))),
            }
        }
        "permissions" => {
            let id = positional(&rest, 0, "profile id")?;
            let sub = positional(&rest, 1, "action or set/reset").ok();
            let mut profile = core.profile(&id)?;
            match sub.as_deref() {
                None => {
                    if json {
                        print_json(
                            &serde_json::json!({
                                "profile": id,
                                "permissions": profile.permissions,
                            }),
                            vec![],
                        )?;
                    } else if profile.permissions.is_empty() {
                        println!("no profile permissions; shared config decides");
                    } else {
                        for rule in &profile.permissions {
                            println!(
                                "{:<32} {:<24} {}",
                                rule.action,
                                rule.resource,
                                rule.effect.label()
                            );
                        }
                    }
                    return Ok(0);
                }
                Some(sub) => mutate_permissions(&mut profile, sub, &rest)?,
            }
            let mode = if core.running_for(&id)?.is_some() {
                ApplyMode::Live
            } else {
                ApplyMode::Full
            };
            let report = core.apply_profile(&id, &profile, mode)?;
            if json {
                print_json(
                    &serde_json::json!({
                        "profile": id,
                        "permissions": profile.permissions,
                        "apply": report,
                    }),
                    report.warnings.clone(),
                )?;
            } else {
                if profile.permissions.is_empty() {
                    println!("{id}: no profile permissions; shared config decides");
                } else {
                    for rule in &profile.permissions {
                        println!(
                            "{:<32} {:<24} {}",
                            rule.action,
                            rule.resource,
                            rule.effect.label()
                        );
                    }
                }
                println!("applied {id}; {} changes", report.changed.len());
                for warning in &report.warnings {
                    println!("warning {}: {}", warning.code, warning.message);
                }
            }
            Ok(0)
        }
        "settings" => {
            let id = positional(&rest, 0, "profile id")?;
            let sub = positional(&rest, 1, "set or reset").ok();
            let mut profile = core.profile(&id)?;
            match sub.as_deref() {
                None => {
                    if json {
                        print_json(
                            &serde_json::json!({
                                "profile": id,
                                "settings": profile.settings,
                            }),
                            vec![],
                        )?;
                    } else {
                        println!(
                            "{}",
                            serde_json::to_string_pretty(&Value::Object(profile.settings))?
                        );
                    }
                    return Ok(0);
                }
                Some(sub) => mutate_settings(&mut profile, sub, &rest)?,
            }
            let mode = if core.running_for(&id)?.is_some() {
                ApplyMode::Live
            } else {
                ApplyMode::Full
            };
            let report = core.apply_profile(&id, &profile, mode)?;
            if json {
                print_json(
                    &serde_json::json!({
                        "profile": id,
                        "settings": profile.settings,
                        "apply": report,
                    }),
                    report.warnings.clone(),
                )?;
            } else {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&Value::Object(profile.settings))?
                );
                println!("applied {id}; {} changes", report.changed.len());
                for warning in &report.warnings {
                    println!("warning {}: {}", warning.code, warning.message);
                }
            }
            Ok(0)
        }
        "agents" => {
            let id = positional(&rest, 0, "profile id")?;
            let sub = positional(&rest, 1, "set or reset").ok();
            let mut profile = core.profile(&id)?;
            match sub.as_deref() {
                None => {
                    if json {
                        print_json(
                            &serde_json::json!({
                                "profile": id,
                                "agents": profile.agents,
                                "disabled": profile.disabled.agents,
                            }),
                            vec![],
                        )?;
                    } else {
                        println!(
                            "{}",
                            serde_json::to_string_pretty(&Value::Object(profile.agents))?
                        );
                    }
                    return Ok(0);
                }
                Some(sub) => mutate_agents(&mut profile, sub, &rest)?,
            }
            let mode = if core.running_for(&id)?.is_some() {
                ApplyMode::Live
            } else {
                ApplyMode::Full
            };
            let report = core.apply_profile(&id, &profile, mode)?;
            if json {
                print_json(
                    &serde_json::json!({
                        "profile": id,
                        "agents": profile.agents,
                        "apply": report,
                    }),
                    report.warnings.clone(),
                )?;
            } else {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&Value::Object(profile.agents))?
                );
                println!("applied {id}; {} changes", report.changed.len());
                for warning in &report.warnings {
                    println!("warning {}: {}", warning.code, warning.message);
                }
            }
            Ok(0)
        }
        "agent-prompt" => {
            let profile = positional(&rest, 0, "profile id")?;
            let agent = positional(&rest, 1, "agent id")?;
            let captured = harnesser_opencode::preview::capture(&core, &profile, &agent)?;
            if json {
                print_json(&captured, vec![])?;
            } else {
                print!("{}", captured.render(rest.iter().any(|arg| arg == "--raw")));
            }
            Ok(0)
        }
        "doctor" => {
            let id = rest.iter().find(|arg| !arg.starts_with("--")).cloned();
            let report = core.doctor(id.as_deref())?;
            if json {
                print_json(&report, vec![])?;
            } else if report.ok {
                println!("ok; {} warnings", report.issues.len());
                for issue in &report.issues {
                    println!("{} {}: {}", issue.severity, issue.code, issue.message);
                }
            } else {
                for issue in &report.issues {
                    println!("{} {}: {}", issue.severity, issue.code, issue.message);
                }
            }
            Ok(0)
        }
        other => Err(Error::InvalidInput(format!(
            "unknown command {other:?}; run `harn help`"
        ))),
    }
}

fn parse_disabled(input: &str) -> Result<Disabled> {
    let value: Value = serde_json::from_str(input)?;
    let disabled = value.get("disabled").cloned().unwrap_or(value);
    serde_json::from_value(disabled).map_err(Error::from)
}

fn positional(rest: &[String], index: usize, name: &str) -> Result<String> {
    rest.iter()
        .filter(|arg| !arg.starts_with("--"))
        .nth(index)
        .cloned()
        .ok_or_else(|| Error::InvalidInput(format!("missing {name}")))
}

fn catalog_import(source: &Path, catalog: &Path) -> Result<usize> {
    if !source.is_dir() {
        return Err(Error::InvalidInput(format!(
            "source config dir does not exist: {}",
            source.display()
        )));
    }
    fs::create_dir_all(catalog)
        .map_err(|err| Error::io(format!("create {}", catalog.display()), err))?;
    let mut count = 0;
    let entries =
        fs::read_dir(source).map_err(|err| Error::io(format!("read {}", source.display()), err))?;
    for entry in entries {
        let entry = entry.map_err(|err| Error::io(format!("read {}", source.display()), err))?;
        let name = entry.file_name().to_string_lossy().to_string();
        if skip_catalog_entry(&name) {
            continue;
        }
        let path = entry.path();
        copy_catalog_path(&path, &catalog.join(&name), &mut count)?;
    }
    Ok(count)
}

fn skip_catalog_entry(name: &str) -> bool {
    name == "node_modules"
        || name == "package.json"
        || name == "package-lock.json"
        || name == "service.json"
        || name == "local-llm.key"
        || name == ".git"
        || name == ".gitignore"
        || name == "claude-mem.js.disabled"
        || name.starts_with(".caveman")
        || name.ends_with(".before-llm-install")
        || name.contains(".before-")
        || name.contains(".bak")
}

fn skip_nested_catalog_entry(name: &str) -> bool {
    name == "node_modules" || name == ".git" || name == ".DS_Store"
}

fn copy_catalog_path(source: &Path, dest: &Path, count: &mut usize) -> Result<()> {
    if source.is_dir() {
        fs::create_dir_all(dest)
            .map_err(|err| Error::io(format!("create {}", dest.display()), err))?;
        let entries = fs::read_dir(source)
            .map_err(|err| Error::io(format!("read {}", source.display()), err))?;
        for entry in entries {
            let entry =
                entry.map_err(|err| Error::io(format!("read {}", source.display()), err))?;
            let name = entry.file_name().to_string_lossy().to_string();
            if skip_nested_catalog_entry(&name) {
                continue;
            }
            copy_catalog_path(&entry.path(), &dest.join(&name), count)?;
        }
    } else if source.is_file() {
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)
                .map_err(|err| Error::io(format!("create {}", parent.display()), err))?;
        }
        fs::copy(source, dest).map_err(|err| {
            Error::io(
                format!("copy {} to {}", source.display(), dest.display()),
                err,
            )
        })?;
        *count += 1;
    }
    Ok(())
}

fn catalog_add_plugin(catalog: &Path, source: &str) -> Result<String> {
    let plugins = catalog.join("plugins");
    fs::create_dir_all(&plugins)
        .map_err(|err| Error::io(format!("create {}", plugins.display()), err))?;
    let path = Path::new(source);
    if path.exists() {
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| Error::InvalidInput(format!("bad plugin path: {source}")))?
            .to_string();
        let dest = plugins.join(&name);
        if dest.exists() {
            remove_path(&dest)?;
        }
        let mut count = 0;
        copy_catalog_path(path, &dest, &mut count)?;
        write_catalog_manifest(catalog, &name, source)?;
        return Ok(name);
    }
    let (name, fetched) = fetch_plugin(source)?;
    let dest = plugins.join(&name);
    if dest.exists() {
        remove_path(&dest)?;
    }
    let mut count = 0;
    copy_catalog_path(&fetched, &dest, &mut count)?;
    let _ = fs::remove_dir_all(&fetched);
    write_catalog_manifest(catalog, &name, source)?;
    Ok(name)
}

fn fetch_plugin(source: &str) -> Result<(String, PathBuf)> {
    let stamp = harnesser_core::util::now_unix();
    let temp = std::env::temp_dir().join(format!("harn-catalog-{}-{stamp}", std::process::id()));
    let _ = fs::remove_dir_all(&temp);
    if let Some(spec) = git_spec(source) {
        let dest = temp.join(&spec.name);
        fs::create_dir_all(&temp)
            .map_err(|err| Error::io(format!("create {}", temp.display()), err))?;
        let mut cmd = std::process::Command::new("git");
        cmd.arg("clone").arg("--quiet").arg("--depth").arg("1");
        if let Some(branch) = &spec.branch {
            cmd.arg("--branch").arg(branch);
        }
        cmd.arg(&spec.url).arg(&dest);
        let output = cmd
            .output()
            .map_err(|err| Error::io("run git clone", err))?;
        if !output.status.success() {
            let _ = fs::remove_dir_all(&dest);
            let mut retry = std::process::Command::new("git");
            retry.arg("clone").arg("--quiet").arg(&spec.url).arg(&dest);
            let out = retry
                .output()
                .map_err(|err| Error::io("run git clone", err))?;
            if !out.status.success() {
                return Err(Error::InvalidInput(format!(
                    "git clone failed: {}",
                    String::from_utf8_lossy(&out.stderr).trim()
                )));
            }
            if let Some(branch) = &spec.branch {
                let checkout = std::process::Command::new("git")
                    .args(["-C", &dest.to_string_lossy(), "checkout", branch])
                    .output()
                    .map_err(|err| Error::io("run git checkout", err))?;
                if !checkout.status.success() {
                    return Err(Error::InvalidInput(format!(
                        "git checkout failed: {}",
                        String::from_utf8_lossy(&checkout.stderr).trim()
                    )));
                }
            }
        }
        let _ = fs::remove_dir_all(dest.join(".git"));
        return Ok((spec.name, dest));
    }
    let package = source.split('@').next().unwrap_or(source);
    let name = if let Some(rest) = source.strip_prefix('@') {
        format!("@{}", rest.split('@').next().unwrap_or(rest))
    } else {
        package.to_string()
    };
    fs::create_dir_all(&temp)
        .map_err(|err| Error::io(format!("create {}", temp.display()), err))?;
    let output = std::process::Command::new("npm")
        .args(["pack", "--silent", "--pack-destination"])
        .arg(&temp)
        .arg(source)
        .output()
        .map_err(|err| Error::io("run npm pack", err))?;
    if !output.status.success() {
        return Err(Error::InvalidInput(format!(
            "npm pack failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    let tgz = fs::read_dir(&temp)
        .map_err(|err| Error::io(format!("read {}", temp.display()), err))?
        .flatten()
        .map(|entry| entry.path())
        .find(|path| path.extension().and_then(|ext| ext.to_str()) == Some("tgz"))
        .ok_or_else(|| Error::InvalidInput("npm pack produced no tarball".to_string()))?;
    let output = std::process::Command::new("tar")
        .args(["-xzf"])
        .arg(&tgz)
        .arg("-C")
        .arg(&temp)
        .output()
        .map_err(|err| Error::io("run tar", err))?;
    if !output.status.success() {
        return Err(Error::InvalidInput(format!(
            "tar failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    let extracted = temp.join("package");
    if !extracted.is_dir() {
        return Err(Error::InvalidInput(
            "npm package had no package/ directory".to_string(),
        ));
    }
    let dir_name = name.rsplit('/').next().unwrap_or("plugin").to_string();
    let renamed = temp.join(&dir_name);
    if renamed != extracted {
        fs::rename(&extracted, &renamed)
            .map_err(|err| Error::io("rename unpacked package", err))?;
    }
    Ok((dir_name, renamed))
}

struct GitPluginSpec {
    name: String,
    url: String,
    branch: Option<String>,
}

fn git_spec(source: &str) -> Option<GitPluginSpec> {
    let (prefix_name, rest) = if let Some((name, rest)) = source.split_once("@git+") {
        (Some(name.to_string()), format!("git+{rest}"))
    } else {
        (None, source.to_string())
    };
    let (clean, branch) = match rest.split_once('#') {
        Some((left, right)) => (left.to_string(), Some(right.to_string())),
        None => (rest.clone(), None),
    };
    if let Some(repo) = clean.strip_prefix("github:") {
        let name = repo
            .rsplit('/')
            .next()
            .unwrap_or(repo)
            .trim_end_matches(".git")
            .to_string();
        return Some(GitPluginSpec {
            name: prefix_name.unwrap_or(name),
            url: format!("https://github.com/{repo}.git"),
            branch,
        });
    }
    let url = clean.strip_prefix("git+").unwrap_or(&clean).to_string();
    if url.starts_with("http://")
        || url.starts_with("https://")
        || url.starts_with("git@")
        || url.starts_with("ssh://")
    {
        let name = url
            .trim_end_matches('/')
            .rsplit('/')
            .next()
            .unwrap_or("plugin")
            .trim_end_matches(".git")
            .to_string();
        return Some(GitPluginSpec {
            name: prefix_name.unwrap_or(name),
            url,
            branch,
        });
    }
    None
}

fn write_catalog_manifest(catalog: &Path, name: &str, source: &str) -> Result<()> {
    let path = catalog.join("manifest.json");
    let mut manifest: Value = fs::read(&path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_else(|| serde_json::json!({ "plugins": {} }));
    if let Some(plugins) = manifest.get_mut("plugins").and_then(Value::as_object_mut) {
        plugins.insert(name.to_string(), serde_json::json!({ "source": source }));
    }
    let mut bytes = serde_json::to_vec_pretty(&manifest)?;
    bytes.push(b'\n');
    harnesser_core::util::atomic_write(&path, &bytes, 0o644)?;
    Ok(())
}

fn catalog_update(catalog: &Path, only: Option<&str>) -> Result<Vec<String>> {
    let manifest: Value = fs::read(catalog.join("manifest.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_else(|| serde_json::json!({ "plugins": {} }));
    let plugins = manifest
        .get("plugins")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let mut updated = Vec::new();
    for (name, entry) in plugins {
        if only.is_some_and(|wanted| wanted != name) {
            continue;
        }
        let Some(source) = entry.get("source").and_then(Value::as_str) else {
            continue;
        };
        let source = if Path::new(source).exists() {
            Path::new(source).display().to_string()
        } else {
            source.to_string()
        };
        catalog_add_plugin(catalog, &source)?;
        updated.push(name);
    }
    Ok(updated)
}

fn remove_path(path: &Path) -> Result<()> {
    harnesser_core::util::remove_any(path)
}

fn parse_permission_effect(raw: &str) -> Result<PermissionEffect> {
    match raw {
        "allow" => Ok(PermissionEffect::Allow),
        "ask" => Ok(PermissionEffect::Ask),
        "deny" => Ok(PermissionEffect::Deny),
        other => Err(Error::InvalidInput(format!(
            "effect must be allow, ask, or deny, not {other:?}"
        ))),
    }
}

fn mutate_permissions(profile: &mut Profile, sub: &str, rest: &[String]) -> Result<()> {
    match sub {
        "set" => {
            let action = positional(rest, 2, "action")?;
            let effect = parse_permission_effect(&positional(rest, 3, "effect")?)?;
            let resource = positional(rest, 4, "resource").unwrap_or_else(|_| "*".to_string());
            profile.set_permission(&action, &resource, Some(effect));
            Ok(())
        }
        "reset" => {
            let action = positional(rest, 2, "action");
            let resource = positional(rest, 3, "resource");
            match (action, resource) {
                (Ok(action), Ok(resource)) => profile.set_permission(&action, &resource, None),
                (Ok(action), Err(_)) => profile.clear_permission_action(&action),
                (Err(_), _) => profile.reset_permissions(),
            }
            Ok(())
        }
        other => Err(Error::InvalidInput(format!(
            "permissions expects set or reset, not {other:?}"
        ))),
    }
}

fn parse_setting_value(raw: &str) -> Result<Value> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(Error::InvalidInput("value cannot be empty".to_string()));
    }
    match serde_json::from_str(trimmed) {
        Ok(value) => Ok(value),
        Err(_) => Ok(Value::String(raw.to_string())),
    }
}

fn set_nested_path(
    map: &mut serde_json::Map<String, Value>,
    parts: &[&str],
    value: Value,
) -> Result<()> {
    let Some((head, rest)) = parts.split_first() else {
        return Err(Error::InvalidInput(
            "setting key cannot be empty".to_string(),
        ));
    };
    if rest.is_empty() {
        map.insert((*head).to_string(), value);
        return Ok(());
    }
    let entry = map
        .entry((*head).to_string())
        .or_insert_with(|| Value::Object(serde_json::Map::new()));
    let Value::Object(child) = entry else {
        return Err(Error::InvalidInput(format!(
            "setting {head} is not an object; cannot set a nested key"
        )));
    };
    set_nested_path(child, rest, value)
}

fn remove_nested_path(map: &mut serde_json::Map<String, Value>, parts: &[&str]) -> bool {
    let Some((head, rest)) = parts.split_first() else {
        return false;
    };
    if rest.is_empty() {
        return map.remove(*head).is_some();
    }
    let Some(Value::Object(child)) = map.get_mut(*head) else {
        return false;
    };
    let removed = remove_nested_path(child, rest);
    if removed && child.is_empty() {
        map.remove(*head);
    }
    removed
}

fn split_key(key: &str) -> Result<Vec<&str>> {
    let parts: Vec<&str> = key.split('.').filter(|part| !part.is_empty()).collect();
    if parts.is_empty() {
        return Err(Error::InvalidInput("key cannot be empty".to_string()));
    }
    Ok(parts)
}

fn mutate_settings(profile: &mut Profile, sub: &str, rest: &[String]) -> Result<()> {
    match sub {
        "set" => {
            let key = positional(rest, 2, "key")?;
            let value = parse_setting_value(&positional(rest, 3, "value")?)?;
            set_nested_path(&mut profile.settings, &split_key(&key)?, value)?;
            Ok(())
        }
        "reset" => {
            if rest.iter().any(|arg| arg == "--all") {
                profile.settings.clear();
                return Ok(());
            }
            let key = positional(rest, 2, "key")?;
            if !remove_nested_path(&mut profile.settings, &split_key(&key)?) {
                return Err(Error::InvalidInput(format!("setting {key} is not set")));
            }
            Ok(())
        }
        other => Err(Error::InvalidInput(format!(
            "settings expects set or reset, not {other:?}"
        ))),
    }
}

fn mutate_agents(profile: &mut Profile, sub: &str, rest: &[String]) -> Result<()> {
    match sub {
        "set" => {
            let agent = positional(rest, 2, "agent id")?;
            let key = positional(rest, 3, "key")?;
            let value = parse_setting_value(&positional(rest, 4, "value")?)?;
            let entry = profile
                .agents
                .entry(agent.clone())
                .or_insert_with(|| Value::Object(serde_json::Map::new()));
            let Value::Object(map) = entry else {
                return Err(Error::InvalidInput(format!(
                    "agent {agent} override is not an object"
                )));
            };
            set_nested_path(map, &split_key(&key)?, value)?;
            Ok(())
        }
        "reset" => {
            let agent = positional(rest, 2, "agent id")?;
            let key = positional(rest, 3, "key").ok();
            match key {
                Some(key) => {
                    let Some(Value::Object(map)) = profile.agents.get_mut(&agent) else {
                        return Err(Error::InvalidInput(format!(
                            "agent {agent} has no profile overrides"
                        )));
                    };
                    if !remove_nested_path(map, &split_key(&key)?) {
                        return Err(Error::InvalidInput(format!(
                            "agent {agent} field {key} is not set"
                        )));
                    }
                    if map.is_empty() {
                        profile.agents.remove(&agent);
                    }
                }
                None => {
                    if profile.agents.remove(&agent).is_none() {
                        return Err(Error::InvalidInput(format!(
                            "agent {agent} has no profile overrides"
                        )));
                    }
                }
            }
            Ok(())
        }
        other => Err(Error::InvalidInput(format!(
            "agents expects set or reset, not {other:?}"
        ))),
    }
}

fn print_json<T: Serialize>(data: &T, warnings: Vec<Warning>) -> Result<()> {
    let envelope = protocol::ok(data, warnings);
    let mut stdout = std::io::stdout();
    if let Err(err) = serde_json::to_writer_pretty(&mut stdout, &envelope) {
        if err.io_error_kind() == Some(std::io::ErrorKind::BrokenPipe) {
            return Ok(());
        }
        return Err(Error::json("write stdout", err));
    }
    if let Err(err) = stdout.write_all(b"\n") {
        if err.kind() != std::io::ErrorKind::BrokenPipe {
            return Err(Error::io("write stdout", err));
        }
    }
    Ok(())
}

fn print_help() {
    println!(
        "\
harn {version}

usage:
  harn                              open the TUI
  harn tui                          open the TUI
  harn list                         list profiles
  harn inventory                    list agents, commands, skills, plugins, MCP, tools
  harn show <id>                    show a profile
  harn plan <id>                    show the generated links
  harn apply <id> [--live] [--stdin-json]
  harn catalog [path]               show the OpenCode source catalog
  harn catalog import [dir]         copy a config dir (default ~/.config/opencode) into the catalog
  harn catalog add plugin <path|spec>   vendor a local, git or npm plugin into the catalog
  harn catalog update [name]        re-fetch recorded catalog plugins
  harn permissions <id> [--json]    show profile permission rules
  harn permissions <id> set <action> <allow|ask|deny> [resource]
  harn permissions <id> reset [action [resource]]
  harn settings <id> [--json]       show profile config overrides
  harn settings <id> set <key> <value>   set a config override (dot paths)
  harn settings <id> reset <key>|--all   remove overrides
  harn agents <id> [--json]         show profile agent config overrides
  harn agents <id> set <agent> <key> <value>
  harn agents <id> reset <agent> [key]
  harn agent-prompt <profile> <agent> [--raw] [--json]
                                    exact assembled prompt for one agent
  harn launch <id> [dir] [-- args]
  harn prompt [session] [--base|--raw]   show assembled prompt (default: latest session)
  harn verify [profile]            run one real turn and check the profile's prompt
  harn context [profile]             measure the assembled context tokens
  harn eval run <suite> [--profile id] [--model model] [--repeat n] [--auto] [--sandbox]
  harn eval compare <run-dir>...   compare report.json files
  harn remove <plugin|mcp> <id> --yes
  harn doctor [id]                  check profiles and state
  harn protocol                     print the protocol version
  harn version

profiles: {profiles}
",
        version = env!("CARGO_PKG_VERSION"),
        profiles = Roots::from_env().profiles_dir.display()
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn permission_cli_mutates_default_and_specific_resources() {
        let mut profile = Profile::default();
        let rest = vec![
            "default".to_string(),
            "set".to_string(),
            "shell".to_string(),
            "ask".to_string(),
        ];
        mutate_permissions(&mut profile, "set", &rest).unwrap();
        assert_eq!(
            profile.permission_wildcard("shell"),
            Some(PermissionEffect::Ask)
        );

        let rest = vec![
            "default".to_string(),
            "set".to_string(),
            "shell".to_string(),
            "allow".to_string(),
            "git status *".to_string(),
        ];
        mutate_permissions(&mut profile, "set", &rest).unwrap();
        assert_eq!(profile.permissions.len(), 2);
        assert_eq!(profile.permissions[0].resource, "*");
        assert_eq!(profile.permissions[1].resource, "git status *");

        profile.set_permission("shell", "git *", Some(PermissionEffect::Allow));
        profile.set_permission("edit", "*", Some(PermissionEffect::Deny));
        let rest = vec![
            "default".to_string(),
            "reset".to_string(),
            "shell".to_string(),
            "git *".to_string(),
        ];
        mutate_permissions(&mut profile, "reset", &rest).unwrap();
        assert!(profile.permission_rule("shell", "git *").is_none());
        assert!(profile.permission_wildcard("shell").is_some());
        assert!(profile.permission_wildcard("edit").is_some());

        let rest = vec![
            "default".to_string(),
            "reset".to_string(),
            "shell".to_string(),
        ];
        mutate_permissions(&mut profile, "reset", &rest).unwrap();
        assert!(profile
            .permissions
            .iter()
            .all(|rule| rule.action != "shell"));
        assert_eq!(profile.permissions.len(), 1);
    }

    #[test]
    fn catalog_copy_keeps_nested_manifests_but_skips_root_junk_and_node_modules() {
        let base = std::env::temp_dir().join(format!(
            "harn-catalog-test-{}-{}",
            std::process::id(),
            harnesser_core::util::now_unix()
        ));
        let source = base.join("src");
        let catalog = base.join("catalog");
        fs::create_dir_all(source.join("plugins/caveman/node_modules/pkg")).unwrap();
        fs::create_dir_all(source.join("plugins/caveman/.git")).unwrap();
        fs::create_dir_all(source.join("skills/demo/node_modules/x")).unwrap();
        fs::write(source.join("package.json"), "{}").unwrap();
        fs::write(source.join("service.json"), "{}").unwrap();
        fs::write(
            source.join("plugins/caveman/package.json"),
            "{\"main\":\"plugin.js\"}",
        )
        .unwrap();
        fs::write(
            source.join("plugins/caveman/plugin.js"),
            "export default {}\n",
        )
        .unwrap();
        fs::write(
            source.join("plugins/caveman/node_modules/pkg/index.js"),
            "bad",
        )
        .unwrap();
        fs::write(source.join("plugins/caveman/.git/HEAD"), "ref").unwrap();
        fs::write(
            source.join("skills/demo/package.json"),
            "{\"name\":\"demo\"}",
        )
        .unwrap();
        fs::write(source.join("skills/demo/node_modules/x/index.js"), "bad").unwrap();

        let count = catalog_import(&source, &catalog).unwrap();
        assert_eq!(count, 3);
        assert!(!catalog.join("package.json").exists());
        assert!(!catalog.join("service.json").exists());
        assert!(catalog.join("plugins/caveman/package.json").exists());
        assert!(catalog.join("plugins/caveman/plugin.js").exists());
        assert!(!catalog.join("plugins/caveman/node_modules").exists());
        assert!(!catalog.join("plugins/caveman/.git").exists());
        assert!(catalog.join("skills/demo/package.json").exists());
        assert!(!catalog.join("skills/demo/node_modules").exists());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn settings_cli_sets_nested_and_resets_overrides() {
        let mut profile = Profile::default();
        let rest = vec![
            "default".to_string(),
            "set".to_string(),
            "model".to_string(),
            "local/qwen4".to_string(),
        ];
        mutate_settings(&mut profile, "set", &rest).unwrap();
        assert_eq!(profile.settings["model"], serde_json::json!("local/qwen4"));

        let rest = vec![
            "default".to_string(),
            "set".to_string(),
            "tool_output.max_lines".to_string(),
            "1200".to_string(),
        ];
        mutate_settings(&mut profile, "set", &rest).unwrap();
        assert_eq!(profile.settings["tool_output"]["max_lines"], 1200);

        let rest = vec![
            "default".to_string(),
            "reset".to_string(),
            "tool_output.max_lines".to_string(),
        ];
        mutate_settings(&mut profile, "reset", &rest).unwrap();
        assert!(profile.settings.get("tool_output").is_none());

        let rest = vec![
            "default".to_string(),
            "set".to_string(),
            "automations".to_string(),
            "false".to_string(),
        ];
        mutate_settings(&mut profile, "set", &rest).unwrap();
        assert_eq!(profile.settings["automations"], false);
        let rest = vec![
            "default".to_string(),
            "reset".to_string(),
            "--all".to_string(),
        ];
        mutate_settings(&mut profile, "reset", &rest).unwrap();
        assert!(profile.settings.is_empty());
    }

    #[test]
    fn agents_cli_sets_fields_and_resets_them() {
        let mut profile = Profile::default();
        let rest = vec![
            "default".to_string(),
            "set".to_string(),
            "coder".to_string(),
            "steps".to_string(),
            "12".to_string(),
        ];
        mutate_agents(&mut profile, "set", &rest).unwrap();
        let rest = vec![
            "default".to_string(),
            "set".to_string(),
            "coder".to_string(),
            "model".to_string(),
            "local/qwen4#think".to_string(),
        ];
        mutate_agents(&mut profile, "set", &rest).unwrap();
        assert_eq!(profile.agents["coder"]["steps"], 12);
        assert_eq!(profile.agents["coder"]["model"], "local/qwen4#think");

        let rest = vec![
            "default".to_string(),
            "reset".to_string(),
            "coder".to_string(),
            "steps".to_string(),
        ];
        mutate_agents(&mut profile, "reset", &rest).unwrap();
        assert!(profile.agents["coder"].get("steps").is_none());
        let rest = vec![
            "default".to_string(),
            "reset".to_string(),
            "coder".to_string(),
        ];
        mutate_agents(&mut profile, "reset", &rest).unwrap();
        assert!(profile.agents.is_empty());
    }

    #[test]
    fn permission_cli_resets_all_and_rejects_bad_effects() {
        let mut profile = Profile::default();
        profile.set_permission("shell", "*", Some(PermissionEffect::Ask));
        profile.set_permission("edit", "*", Some(PermissionEffect::Deny));
        let rest = vec!["default".to_string(), "reset".to_string()];
        mutate_permissions(&mut profile, "reset", &rest).unwrap();
        assert!(profile.permissions.is_empty());

        let rest = vec![
            "default".to_string(),
            "set".to_string(),
            "shell".to_string(),
            "prompt".to_string(),
        ];
        assert!(matches!(
            mutate_permissions(&mut profile, "set", &rest),
            Err(Error::InvalidInput(_))
        ));
    }
}
