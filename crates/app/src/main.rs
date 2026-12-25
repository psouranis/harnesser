use harnesser_core::domain::{Disabled, ItemKind, PermissionEffect, Profile, Warning};
use harnesser_core::folders;
use harnesser_core::gate::parse_sites;
use harnesser_core::ports::{ApplyMode, Capability, LaunchRequest};
use harnesser_core::protocol;
use harnesser_core::{AgentBox, Core, Error, OverlayKind, Result, Roots};
use harnesser_opencode::{context, prune, usage, OpenCodeHarness};
use harnesser_pi::PiHarness;
use serde::Serialize;
use serde_json::Value;
mod board;
mod board_data;
mod eval;
mod openai;
mod prompt;
mod sync;
mod upgrade;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{IsTerminal, Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;

fn self_profile() -> String {
    "default".to_string()
}

fn require_capability(core: &Core, profile: &str, capability: Capability) -> Result<()> {
    let profile = core.profile(profile)?;
    let harness = core.harness_for(&profile.harness)?;
    if !harness.supports(capability) {
        return Err(Error::InvalidInput(format!(
            "{} is not supported by the {} harness",
            capability.label(),
            profile.harness
        )));
    }
    Ok(())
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
    let core = Core::with_harnesses(
        Roots::from_env(),
        vec![Box::new(OpenCodeHarness), Box::new(PiHarness)],
    )?;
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
        "board" => handle_board(&core, &rest),
        "gateway" | "serve-gateway" => handle_openai(&core, &rest),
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
            let inventory = match flag_value(&rest, "--profile")? {
                Some(profile) => core.inventory_for(&profile)?,
                None => core.inventory()?,
            };
            if json {
                print_json(&inventory, inventory.warnings.clone())?;
            } else {
                for kind in ItemKind::ALL {
                    println!("{:<10} {}", kind.label(), inventory.count(kind));
                }
                for item in &inventory.items {
                    let scope = match item.source {
                        harnesser_core::Source::Profile => {
                            if item.shadows_catalog {
                                "profile, shadows catalog"
                            } else {
                                "profile"
                            }
                        }
                        harnesser_core::Source::Builtin => "builtin",
                        harnesser_core::Source::Package => "package",
                        _ => "catalog",
                    };
                    println!(
                        "  {:<9} {:<28} {:<24} {}",
                        item.kind.singular(),
                        item.id,
                        scope,
                        item.path
                            .as_ref()
                            .map(|path| path.display().to_string())
                            .unwrap_or_default()
                    );
                }
                for warning in &inventory.warnings {
                    println!("warning {}: {}", warning.code, warning.message);
                }
                let source = if let Some(profile) = flag_value(&rest, "--profile")? {
                    format!("{} (profile {profile})", inventory.source_dir.display())
                } else {
                    inventory.source_dir.display().to_string()
                };
                println!("source {source}");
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
            require_capability(&core, &id, Capability::Verify)?;
            let report = harnesser_opencode::verify::report(&core, &id)?;
            print!("{report}");
            Ok(if report.contains("FAIL") { 1 } else { 0 })
        }
        "context" => {
            let id = positional(&rest, 0, "profile id").unwrap_or_else(|_| self_profile());
            require_capability(&core, &id, Capability::Context)?;
            let measurement = context::measure(&core, &id)?;
            context::save(&core, &measurement)?;
            if json {
                print_json(&measurement, vec![])?;
            } else {
                println!(
                    "{} · measured prompt: {} tokens",
                    measurement.profile, measurement.measured_prompt
                );
                for (title, tokens) in &measurement.parts {
                    println!("  {tokens:>6}  {title}");
                }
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
            let profile = flag_value(&rest, "--profile")?;
            let positional = positional_args(&rest);
            let kind_text = positional
                .first()
                .ok_or_else(|| Error::InvalidInput("missing kind".to_string()))?;
            if !rest.iter().any(|arg| arg == "--yes") {
                return Err(Error::InvalidInput(
                    "refusing to remove without --yes; a backup is written first".to_string(),
                ));
            }
            if let Some(profile) = profile {
                let kind = OverlayKind::parse(kind_text).ok_or_else(|| {
                    Error::InvalidInput(format!(
                        "remove supports plugin, agent, command, skill, mcp, instructions, config; not {kind_text:?}"
                    ))
                })?;
                let id = match kind {
                    OverlayKind::Instructions => "AGENTS.md".to_string(),
                    _ => positional.get(1).cloned().ok_or_else(|| {
                        Error::InvalidInput(format!("missing {} id or filename", kind.singular()))
                    })?,
                };
                require_capability(&core, &profile, Capability::Overlay)?;
                let report = harnesser_opencode::overlay::remove(&core, &profile, kind, &id)?;
                if json {
                    print_json(&report, report.warnings.clone())?;
                } else {
                    println!(
                        "removed overlay {} {id} from profile {profile}",
                        kind.singular()
                    );
                    println!("backup {}", report.backup.display());
                    for path in &report.removed {
                        println!("  moved {}", path.display());
                    }
                    for warning in &report.warnings {
                        println!("warning {}: {}", warning.code, warning.message);
                    }
                }
                return Ok(0);
            }
            let kind = match kind_text.as_str() {
                "plugin" | "plugins" => ItemKind::Plugin,
                "mcp" | "mcps" => ItemKind::Mcp,
                other => {
                    return Err(Error::InvalidInput(format!(
                        "remove supports plugin and mcp without --profile, not {other:?}"
                    )))
                }
            };
            let id = positional
                .get(1)
                .cloned()
                .ok_or_else(|| Error::InvalidInput("missing id".to_string()))?;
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
        "install" => handle_install(&core, &rest, json),
        "overlay" => handle_overlay(&core, &rest, json),
        "update" => handle_update(&core, &rest, json),
        "upgrade" => {
            let report = upgrade::run(&rest)?;
            if json {
                print_json(&report, vec![])?;
            } else {
                println!("{}", report.message);
            }
            Ok(0)
        }
        "launch" => {
            let LaunchArgs {
                before,
                after,
                box_name,
                allow,
            } = launch_args(&rest)?;
            // `launch <id> [dir]`, or `launch [dir]` with a linked profile. A
            // plain word is always a profile, so a typo cannot pick a folder.
            let named = before
                .first()
                .is_some_and(|first| !first.starts_with('.') && !first.contains('/'));
            // Absolute, because OpenCode starts inside this folder and would
            // look for a relative path there again.
            let directory = before
                .get(usize::from(named))
                .map(|raw| fs::canonicalize(raw).unwrap_or_else(|_| PathBuf::from(raw)));
            let id = if named {
                before[0].clone()
            } else {
                linked_profile(&core, directory.as_deref())?
            };
            // A nudge only: an error here must never stop a launch.
            if let Ok(Some(alert)) = prune::alert_for(&core, &id, harnesser_core::util::now_unix())
            {
                if alert.fires() {
                    eprintln!(
                        "harn: {} of {id}'s prompt goes to things not used in {}. Open harn and press U.",
                        alert.percent(),
                        plural_days(alert.days)
                    );
                }
            }
            if let Some(name) = box_name {
                let from = here(directory.as_deref())?;
                let dir = directory.as_deref();
                return launch_box(&core, &id, &from, dir, &name, allow.as_deref(), after);
            }
            core.launch(
                &id,
                LaunchRequest {
                    directory,
                    args: after,
                },
            )
        }
        "box" => handle_box(&core, &rest, json),
        "service" => sync::run(&core, &rest, json),
        "use" => handle_use(&core, &rest, json),
        "usage" => handle_usage(&core, &rest, json),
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
            let catalog = core.roots().catalog_dir.clone();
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
            require_capability(&core, &profile, Capability::Preview)?;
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

fn flag_value(args: &[String], flag: &str) -> Result<Option<String>> {
    let prefix = format!("{flag}=");
    let mut index = 0;
    while index < args.len() {
        if args[index] == flag {
            let Some(value) = args.get(index + 1) else {
                return Err(Error::InvalidInput(format!("{flag} requires a value")));
            };
            if value.starts_with("--") {
                return Err(Error::InvalidInput(format!("{flag} requires a value")));
            }
            return Ok(Some(value.clone()));
        }
        if let Some(value) = args[index].strip_prefix(&prefix) {
            return Ok(Some(value.to_string()));
        }
        index += 1;
    }
    Ok(None)
}

fn flag_present(args: &[String], flag: &str) -> bool {
    args.iter().any(|arg| arg == flag)
}

fn positional_args(args: &[String]) -> Vec<String> {
    const VALUE_FLAGS: &[&str] = &["--profile", "--name", "--from", "--days", "--alert"];
    let mut out = Vec::new();
    let mut index = 0;
    while index < args.len() {
        let arg = &args[index];
        if arg == "--" {
            break;
        }
        if VALUE_FLAGS.contains(&arg.as_str()) {
            index += 2;
            continue;
        }
        if VALUE_FLAGS
            .iter()
            .any(|flag| arg.starts_with(&format!("{flag}=")))
        {
            index += 1;
            continue;
        }
        if arg.starts_with("--") {
            index += 1;
            continue;
        }
        out.push(arg.clone());
        index += 1;
    }
    out
}

fn handle_install(core: &Core, rest: &[String], json: bool) -> Result<i32> {
    let profile = flag_value(rest, "--profile")?
        .ok_or_else(|| Error::InvalidInput("install requires --profile <id>".to_string()))?;
    require_capability(core, &profile, Capability::Overlay)?;
    let from_catalog = flag_present(rest, "--from-catalog");
    let replace = flag_present(rest, "--replace");
    let name_flag = flag_value(rest, "--name")?;
    let positional = positional_args(rest);
    let kind_text = positional
        .first()
        .ok_or_else(|| Error::InvalidInput("missing kind to install".to_string()))?;
    let kind = OverlayKind::parse(kind_text).ok_or_else(|| {
        Error::InvalidInput(format!(
            "install supports plugin, agent, command, skill, mcp, instructions, config; not {kind_text:?}"
        ))
    })?;
    let report = match kind {
        OverlayKind::Config => {
            let config_name = name_flag
                .clone()
                .or_else(|| positional.get(1).cloned())
                .ok_or_else(|| {
                    Error::InvalidInput(
                        "install config needs one of opencode.json, opencode.jsonc, cli.json, tui.json"
                            .to_string(),
                    )
                })?;
            let source = if from_catalog {
                config_name.clone()
            } else {
                positional.get(2).cloned().ok_or_else(|| {
                    Error::InvalidInput(format!("install config {config_name} needs a source file"))
                })?
            };
            harnesser_opencode::overlay::install(
                core,
                &profile,
                kind,
                &source,
                Some(&config_name),
                replace,
                from_catalog,
            )?
        }
        OverlayKind::Mcp => {
            let id = name_flag
                .clone()
                .or_else(|| positional.get(1).cloned())
                .ok_or_else(|| {
                    Error::InvalidInput("install mcp needs a server name".to_string())
                })?;
            let source = flag_value(rest, "--from")?
                .or_else(|| positional.get(2).cloned())
                .ok_or_else(|| {
                    Error::InvalidInput(
                        "install mcp needs --from <json-file> or inline JSON".to_string(),
                    )
                })?;
            harnesser_opencode::overlay::install_mcp(core, &profile, &id, &source, replace)?
        }
        OverlayKind::Instructions => {
            let source = if from_catalog {
                String::new()
            } else {
                positional.get(1).cloned().ok_or_else(|| {
                    Error::InvalidInput("install instructions needs a source file".to_string())
                })?
            };
            harnesser_opencode::overlay::install(
                core,
                &profile,
                kind,
                &source,
                None,
                replace,
                from_catalog,
            )?
        }
        _ => {
            let source = positional.get(1).cloned().ok_or_else(|| {
                Error::InvalidInput(format!("install {} needs a source", kind.singular()))
            })?;
            harnesser_opencode::overlay::install(
                core,
                &profile,
                kind,
                &source,
                name_flag.as_deref(),
                replace,
                from_catalog,
            )?
        }
    };
    if json {
        print_json(&report, report.warnings.clone())?;
    } else {
        println!(
            "installed overlay {} {} in profile {profile}",
            report.kind.singular(),
            report.id
        );
        println!("source {} {}", report.source.label(), report.spec);
        if report.shadows_catalog {
            println!("scope profile (shadows catalog)");
        } else {
            println!("scope profile");
        }
        println!("path {}", report.path.display());
        for warning in &report.warnings {
            println!("warning {}: {}", warning.code, warning.message);
        }
    }
    Ok(0)
}

fn handle_overlay(core: &Core, rest: &[String], json: bool) -> Result<i32> {
    let positional = positional_args(rest);
    let sub = positional.first().map(String::as_str).unwrap_or("list");
    let profile = flag_value(rest, "--profile")?
        .ok_or_else(|| Error::InvalidInput("overlay requires --profile <id>".to_string()))?;
    require_capability(core, &profile, Capability::Overlay)?;
    let overlay_dir = core.roots().overlay_dir(&profile);
    let manifest = core.overlay_store().manifest_path(&profile);
    match sub {
        "list" => {
            let entries = harnesser_opencode::overlay::list(core, &profile)?;
            if json {
                print_json(
                    &serde_json::json!({
                        "profile": profile,
                        "overlay_dir": overlay_dir,
                        "manifest": manifest,
                        "entries": entries,
                    }),
                    vec![],
                )?;
            } else if entries.is_empty() {
                println!("no overlay entries for profile {profile}");
                println!("overlay dir {}", overlay_dir.display());
            } else {
                for item in &entries {
                    let entry = &item.entry;
                    let shadow = if entry.shadows_catalog {
                        " shadows catalog"
                    } else {
                        ""
                    };
                    let missing = if item.exists { "" } else { " [missing]" };
                    println!(
                        "{:<12} {:<24} {:<8} {}{}{}",
                        entry.kind.singular(),
                        entry.id,
                        entry.source.label(),
                        entry.spec,
                        shadow,
                        missing
                    );
                }
            }
            Ok(0)
        }
        "path" => {
            if json {
                print_json(
                    &serde_json::json!({ "profile": profile, "overlay_dir": overlay_dir }),
                    vec![],
                )?;
            } else {
                println!("{}", overlay_dir.display());
            }
            Ok(0)
        }
        other => Err(Error::InvalidInput(format!(
            "overlay expects list or path, not {other:?}"
        ))),
    }
}

fn handle_update(core: &Core, rest: &[String], json: bool) -> Result<i32> {
    let profile = flag_value(rest, "--profile")?.ok_or_else(|| {
        Error::InvalidInput(
            "update requires --profile <id>; use `harn catalog update` for catalog plugins"
                .to_string(),
        )
    })?;
    require_capability(core, &profile, Capability::Overlay)?;
    let positional = positional_args(rest);
    if positional.len() > 2 {
        return Err(Error::InvalidInput(
            "update accepts [kind] [id] after --profile".to_string(),
        ));
    }
    let kind = match positional.first() {
        Some(raw) => Some(OverlayKind::parse(raw).ok_or_else(|| {
            Error::InvalidInput(format!(
                "unknown overlay kind {raw:?}; use plugin, agent, command, skill, mcp, instructions, config"
            ))
        })?),
        None => None,
    };
    let id = positional.get(1).map(String::as_str);
    let updated = harnesser_opencode::overlay::update(core, &profile, kind, id)?;
    if json {
        print_json(
            &serde_json::json!({ "profile": profile, "updated": updated }),
            vec![],
        )?;
    } else if updated.is_empty() {
        println!("no matching overlay entries to update in profile {profile}");
    } else {
        for report in &updated {
            println!(
                "updated {} {} in profile {profile} ({})",
                report.kind.singular(),
                report.id,
                report.version
            );
        }
    }
    Ok(0)
}

fn parse_disabled(input: &str) -> Result<Disabled> {
    let value: Value = serde_json::from_str(input)?;
    let disabled = value.get("disabled").cloned().unwrap_or(value);
    serde_json::from_value(disabled).map_err(Error::from)
}

fn here(directory: Option<&Path>) -> Result<PathBuf> {
    match directory {
        Some(directory) if directory.is_dir() => Ok(directory.to_path_buf()),
        Some(directory) => Err(Error::InvalidInput(format!(
            "no such folder: {}",
            directory.display()
        ))),
        None => std::env::current_dir().map_err(|err| Error::io("read current folder", err)),
    }
}

#[derive(Debug, Default, Eq, PartialEq)]
struct LaunchArgs {
    before: Vec<String>,
    after: Vec<String>,
    box_name: Option<String>,
    allow: Option<String>,
}

/// Unknown options are errors: a mistyped `--box` must never start an agent
/// outside one.
fn launch_args(args: &[String]) -> Result<LaunchArgs> {
    let split = args.iter().position(|arg| arg == "--");
    let (own, after) = match split {
        Some(at) => (&args[..at], args[at + 1..].to_vec()),
        None => (args, vec![]),
    };
    let mut parsed = LaunchArgs {
        after,
        box_name: flag_value(own, "--box")?,
        allow: flag_value(own, "--allow")?,
        ..LaunchArgs::default()
    };
    if parsed.allow.is_some() && parsed.box_name.is_none() {
        return Err(Error::InvalidInput("--allow needs --box".into()));
    }
    let mut skip = false;
    for arg in own {
        let joined = arg.starts_with("--box=") || arg.starts_with("--allow=");
        if std::mem::take(&mut skip) || arg == "--json" || joined {
            continue;
        }
        if arg == "--box" || arg == "--allow" {
            skip = true;
        } else if arg.starts_with('-') {
            return Err(Error::InvalidInput(format!(
                "unknown option {arg}; put OpenCode's own options after --"
            )));
        } else {
            parsed.before.push(arg.clone());
        }
    }
    Ok(parsed)
}

fn launch_box(
    core: &Core,
    id: &str,
    from: &Path,
    directory: Option<&Path>,
    name: &str,
    allow: Option<&str>,
    args: Vec<String>,
) -> Result<i32> {
    // Before the box is made, so that a typo leaves nothing behind.
    let allow = match allow {
        Some("none") => Some(BTreeSet::new()),
        Some(sites) => Some(parse_sites(sites)?),
        None => None,
    };
    let agent_box = core.open_box(from, name)?;
    let sites = match allow {
        None => agent_box.sites()?,
        Some(allow) => agent_box.change_sites(|sites| {
            if allow.is_empty() {
                sites.clear();
            }
            sites.extend(allow);
        })?,
    };
    let worktree = agent_box.worktree.display();
    eprintln!("harn: box {name}: only {worktree} can be changed");
    if sites.is_empty() {
        eprintln!("harn: it can reach your models, and no sites (allow some with --allow)");
    } else {
        let sites: Vec<String> = sites.into_iter().collect();
        eprintln!("harn: it can reach your models, and {}", sites.join(", "));
    }
    if !harnesser_core::sandbox::limits_available() {
        eprintln!("harn: no systemd user session, so this box has no memory or process limit");
    }
    let request = LaunchRequest {
        directory: Some(agent_box.worktree.clone()),
        args,
    };
    let notify = |note: &str| eprintln!("harn: {note}");
    let (code, blocked) = core.launch_box(id, &agent_box, &request, &notify, run_to_end)?;
    report_blocked(&blocked);
    warn_planted(&agent_box);
    let place = match directory {
        Some(directory) => format!(" {}", directory.display()),
        None => String::new(),
    };
    eprintln!("harn: review with: harn box diff {name}{place}");
    Ok(code)
}

fn run_to_end(mut command: Command) -> Result<i32> {
    let status = command
        .status()
        .map_err(|err| Error::io("start the box", err))?;
    Ok(status.code().unwrap_or(1))
}

fn report_blocked(blocked: &BTreeMap<String, u32>) {
    if let Some(first) = blocked.keys().next() {
        let sites: Vec<&str> = blocked.keys().map(String::as_str).collect();
        eprintln!("harn: blocked sites: {}", sites.join(", "));
        eprintln!("harn: to allow one from now on, launch with: --allow {first}");
    }
}

fn warn_planted(agent_box: &AgentBox) {
    let planted = agent_box.planted_repositories();
    if planted.is_empty() {
        return;
    }
    eprintln!("harn: WARNING: there are Git repositories inside the worktree. Git runs commands");
    eprintln!("harn: named in their config, so check or delete them before you go there:");
    // Quoted: the agent picked these names, and your terminal obeys some.
    for path in planted.iter().take(5) {
        eprintln!("harn:   {path:?}");
    }
    if planted.len() > 5 {
        eprintln!("harn:   and {} more", planted.len() - 5);
    }
}

/// `harn box`: what the agents in boxes did, and cleaning up after them.
fn handle_box(core: &Core, rest: &[String], json: bool) -> Result<i32> {
    let split = rest.iter().position(|arg| arg == "--");
    let (own, after) = match split {
        Some(at) => (&rest[..at], &rest[at + 1..]),
        None => (rest, &[][..]),
    };
    if let Some(flag) = own
        .iter()
        .find(|arg| arg.starts_with('-') && *arg != "--json")
    {
        return Err(Error::InvalidInput(format!("unknown option {flag}")));
    }
    let words: Vec<&str> = own
        .iter()
        .map(String::as_str)
        .filter(|arg| *arg != "--json")
        .collect();
    let (action, name, directory) = match words[..] {
        [] | ["list"] if after.is_empty() => return list_boxes(core, json),
        [action @ ("diff" | "run" | "rm"), name] => (action, name, None),
        [action @ ("diff" | "run" | "rm"), name, directory] => {
            (action, name, Some(Path::new(directory)))
        }
        _ => {
            return Err(Error::InvalidInput(
                "box takes list, diff <name>, run <name> -- <command>, or rm <name>".into(),
            ))
        }
    };
    let agent_box = core.find_box(&here(directory)?, name)?;
    match (action, after) {
        ("diff", options) => {
            let code = agent_box.diff(options)?;
            warn_planted(&agent_box);
            Ok(code)
        }
        ("run", [program, args @ ..]) => {
            let (code, blocked) = core.run_in_box(&agent_box, program, args, run_to_end)?;
            report_blocked(&blocked);
            Ok(code)
        }
        ("rm", []) => {
            agent_box.remove()?;
            println!("removed box {name}; its branch is still there");
            Ok(0)
        }
        ("run", []) => Err(Error::InvalidInput(
            "say what to run: harn box run <name> -- <command>".into(),
        )),
        _ => Err(Error::InvalidInput(format!(
            "box {action} takes nothing after --"
        ))),
    }
}

fn list_boxes(core: &Core, json: bool) -> Result<i32> {
    let boxes = core.boxes()?;
    let now = harnesser_core::util::now_unix();
    let mut rows = Vec::new();
    let mut listed = Vec::new();
    for agent_box in &boxes {
        let running = agent_box.is_running();
        let changes = if agent_box.worktree.exists() {
            agent_box.changes().ok()
        } else {
            None
        };
        let last = agent_box.launches().pop();
        let state = match (running, changes) {
            (true, Some(count)) => format!("running, {count} changed"),
            (true, None) => "running".to_string(),
            (false, Some(0)) => "no changes".to_string(),
            (false, Some(count)) => format!("{count} changed"),
            (false, None) => "no worktree".to_string(),
        };
        let used = match &last {
            Some(last) => format!("{}, {}", last.profile, ago(last.at, now)),
            None => "not started yet".to_string(),
        };
        rows.push([agent_box.name.clone(), state, used, agent_box.repository()]);
        listed.push(serde_json::json!({
            "name": agent_box.name,
            "repository": agent_box.repository(),
            "worktree": agent_box.worktree,
            "running": running,
            "changes": changes,
            "last": last,
        }));
    }
    if json {
        print_json(&listed, vec![])?;
        return Ok(0);
    }
    if rows.is_empty() {
        println!("no boxes; make one with: harn launch <profile> --box <name>");
        return Ok(0);
    }
    let width = |column: usize| rows.iter().map(|row| row[column].chars().count()).max();
    let widths = [0, 1, 2].map(|column| width(column).unwrap_or(0));
    let mut out = String::new();
    for [name, state, used, repository] in &rows {
        out += &format!(
            "{name:<a$}  {state:<b$}  {used:<c$}  {repository}\n",
            a = widths[0],
            b = widths[1],
            c = widths[2]
        );
    }
    show(&out);
    Ok(0)
}

fn linked_profile(core: &Core, directory: Option<&Path>) -> Result<String> {
    let folder = here(directory)?;
    folders::find(&core.roots().config_dir, &folder)?
        .map(|(_, id)| id)
        .ok_or_else(|| {
            Error::InvalidInput(format!(
                "no profile for {}; link one with `harn use <id>` or run `harn launch <id>`",
                folder.display()
            ))
        })
}

/// `harn use`: shows, sets, or clears the profile of a folder.
fn handle_use(core: &Core, rest: &[String], json: bool) -> Result<i32> {
    let config = &core.roots().config_dir;
    let args = positional_args(rest);
    let folder = if flag_present(rest, "--clear") {
        let folder = here(args.first().map(Path::new))?;
        folders::set(config, &folder, None)?;
        folder
    } else if let Some(id) = args.first() {
        core.profile(id)?;
        let folder = here(args.get(1).map(Path::new))?;
        folders::set(config, &folder, Some(id))?;
        folder
    } else {
        here(None)?
    };
    let folder = fs::canonicalize(&folder).unwrap_or(folder);
    let found = folders::find(config, &folder)?;
    let links = folders::all(config)?;
    if json {
        print_json(
            &serde_json::json!({
                "folder": folder,
                "profile": found.as_ref().map(|(_, id)| id),
                "linked_at": found.as_ref().map(|(at, _)| at),
                "folders": links,
            }),
            vec![],
        )?;
        return Ok(0);
    }
    match found {
        Some((at, id)) => println!(
            "{} uses {id} (linked at {})",
            folder.display(),
            at.display()
        ),
        None => println!("{} has no linked profile", folder.display()),
    }
    for (folder, id) in links {
        println!("  {id:<16} {folder}");
    }
    Ok(0)
}

fn ago(then: u64, now: u64) -> String {
    match now.saturating_sub(then) / 3600 {
        0 => "this hour".to_string(),
        hours @ 1..=47 => format!("{hours}h ago"),
        hours => format!("{}d ago", hours / 24),
    }
}

/// Prints without failing when the reader stops early, as `head` does.
fn show(text: &str) {
    let _ = std::io::stdout().write_all(text.as_bytes());
}

fn plural_days(days: u64) -> String {
    match days {
        1 => "1 day".to_string(),
        days => format!("{days} days"),
    }
}

fn handle_board(core: &Core, rest: &[String]) -> Result<i32> {
    if flag_present(rest, "--json") {
        return Err(Error::InvalidInput("board has no --json output".into()));
    }
    let port: u16 = match flag_value(rest, "--port")? {
        Some(raw) => raw
            .parse()
            .map_err(|_| Error::InvalidInput("--port takes 0 to 65535".into()))?,
        None => 3000,
    };
    board::serve(core, port)?;
    Ok(0)
}

fn handle_openai(core: &Core, rest: &[String]) -> Result<i32> {
    if flag_present(rest, "--json") {
        return Err(Error::InvalidInput("openai has no --json output".into()));
    }
    let config = openai::Config::from_args(rest)?;
    openai::serve(core, config)?;
    Ok(0)
}

/// `harn usage`: what agents used, or the latest calls of one thing.
fn handle_usage(core: &Core, rest: &[String], json: bool) -> Result<i32> {
    use std::fmt::Write as _;
    let databases = usage::databases(core.roots());
    let now = harnesser_core::util::now_unix();
    let days = match flag_value(rest, "--days")? {
        Some(days) => days
            .parse()
            .ok()
            .filter(|days| (1..=3650).contains(days))
            .ok_or_else(|| Error::InvalidInput("--days takes 1 to 3650".into()))?,
        None => 30,
    };
    let profile = flag_value(rest, "--profile")?;
    if let Some(id) = &profile {
        require_capability(core, id, Capability::Usage)?;
        let mut saved = core.profile(id)?;
        if let Some(raw) = flag_value(rest, "--alert")? {
            let percent: u8 = raw
                .parse()
                .ok()
                .filter(|percent| *percent <= 100)
                .ok_or_else(|| Error::InvalidInput("--alert takes 0 to 100".into()))?;
            saved.usage.alert_percent = Some(percent);
            core.save_profile(id, &saved)?;
            match percent {
                0 => println!("{id}: pruning alert off"),
                percent => println!("{id}: warns above {percent}% unused"),
            }
            return Ok(0);
        }
    } else if flag_present(rest, "--alert") {
        return Err(Error::InvalidInput("--alert needs --profile <id>".into()));
    }
    let tags = harnesser_opencode::tags::load(&core.roots().state_dir);
    let owned = usage::read_owned(&databases, days, now, &tags)?;
    let found = match &profile {
        Some(id) => owned
            .profiles
            .get(id)
            .map(|own| own.usage.clone())
            .unwrap_or_default(),
        None => owned.all.clone(),
    };
    let scope_profile = profile.as_deref();
    let agent_ids = usage::inventory_ids(core, scope_profile, ItemKind::Agent)?;
    let mut agent_counts: std::collections::BTreeMap<String, usage::Count> = agent_ids
        .into_iter()
        .map(|id| (id, usage::Count::default()))
        .collect();
    for (id, count) in &found.agents {
        agent_counts.insert(id.clone(), count.clone());
    }
    let mcp_ids = usage::inventory_ids(core, scope_profile, ItemKind::Mcp)?;
    let mcp_counts = found.mcps(&mcp_ids);
    if let Some(name) = positional_args(rest).first() {
        let (kind, target) = if found.tools.contains_key(name) {
            (usage::Kind::Tool, name.clone())
        } else if found.code_mode.contains_key(name) {
            (usage::Kind::CodeMode, name.clone())
        } else if found.skills.contains_key(name) {
            (usage::Kind::Skill, name.clone())
        } else if found.agents.contains_key(name) {
            (usage::Kind::Agent, name.clone())
        } else if let Some((id, _)) = mcp_counts
            .iter()
            .find(|(id, _)| id.eq_ignore_ascii_case(name))
        {
            (usage::Kind::Mcp, id.clone())
        } else {
            return Err(Error::InvalidInput(format!(
                "{name} was not used in {} days",
                found.days
            )));
        };
        let calls = usage::recent(&databases, kind, &target, 50)?;
        if json {
            print_json(&calls, vec![])?;
        } else {
            let mut out = String::new();
            for call in calls {
                let _ = writeln!(
                    out,
                    "{:>10}  {:<9}  {}",
                    ago(call.at, now),
                    call.status,
                    call.input
                );
            }
            show(&out);
        }
        return Ok(0);
    }
    let alert = match &profile {
        Some(id) => prune::alert_for(core, id, now)?,
        None => None,
    };
    if json {
        let alert = alert.as_ref().map(|alert| {
            serde_json::json!({
                "threshold": alert.threshold,
                "share": alert.share,
                "tokens": alert.tokens,
                "days": alert.days,
                "ready": alert.ready,
                "fires": alert.fires(),
                "unused": alert.items.iter().map(|(item, tokens)| {
                    serde_json::json!({ "id": item.id, "kind": item.kind, "tokens": tokens })
                }).collect::<Vec<_>>(),
            })
        });
        print_json(
            &serde_json::json!({
                "usage": found,
                "agent_usage": agent_counts,
                "mcps": mcp_counts,
                "alert": alert,
            }),
            vec![],
        )?;
        return Ok(0);
    }
    let mut out = String::new();
    let whose = match &profile {
        Some(id) => format!(" in {id}"),
        None => String::new(),
    };
    let _ = writeln!(
        out,
        "{} tool calls in {} sessions{whose}, last {}",
        found.calls,
        found.sessions,
        plural_days(found.days)
    );
    if let (Some(id), None) = (&profile, &alert) {
        let _ = writeln!(
            out,
            "No alert: {id} has no tagged sessions yet or was never measured."
        );
    }
    if let Some(alert) = &alert {
        if !alert.ready {
            let _ = writeln!(
                out,
                "Collecting, {} of {} days. The alert waits for {} days and {} sessions.",
                alert.collected_days.min(prune::READY_DAYS),
                prune::READY_DAYS,
                prune::READY_DAYS,
                prune::READY_SESSIONS
            );
        }
        let _ = writeln!(
            out,
            "{} of the prompt (~{} tokens) goes to things not used in {}; alert above {}%.",
            alert.percent(),
            alert.tokens,
            plural_days(alert.days),
            alert.threshold
        );
        for (item, tokens) in &alert.items {
            let _ = writeln!(
                out,
                "  {:<32} {:>7}  {}",
                item.id,
                tokens,
                item.kind.singular()
            );
        }
    }
    for (title, group) in [
        ("tools", &found.tools),
        ("mcp servers", &mcp_counts),
        ("agents (subagent launches)", &agent_counts),
        ("from Code Mode", &found.code_mode),
        ("skills loaded by agents", &found.skills),
    ] {
        if group.is_empty() {
            continue;
        }
        let _ = writeln!(out, "\n{title}");
        let mut rows: Vec<_> = group.iter().collect();
        rows.sort_by_key(|(name, count)| (std::cmp::Reverse(count.calls), name.to_string()));
        for (name, count) in rows {
            let failed = match count.failed {
                0 => String::new(),
                failed => format!("{failed} failed"),
            };
            let last = if count.last == 0 {
                "never".to_string()
            } else {
                ago(count.last, now)
            };
            let _ = writeln!(
                out,
                "  {name:<32} {:>7}  {:<12} {}",
                count.calls, failed, last
            );
        }
    }
    show(&out);
    Ok(0)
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
    let (name, fetched) = harnesser_opencode::sources::fetch_plugin(source)?;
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
  harn board [--port <n>]           open the local browser dashboard
  harn gateway [--host host] [--port 8091] [--api-key key | --api-key-file file] [--workspace dir]
               [--timeout seconds] [--model-filter prefixes] [--label-prefix text] [--banner text]
                                    OpenAI-compatible /v1 endpoint over profiles;
                                    model = harness/profile/agent/model preset
  harn list                         list profiles
  harn inventory [--profile <id>]   list catalog or merged profile inventory
  harn show <id>                    show a profile
  harn plan <id>                    show the generated files
  harn apply <id> [--live] [--stdin-json]
  harn catalog [path]               show the OpenCode source catalog
  harn catalog import [dir]         copy a config dir (default ~/.config/opencode) into the catalog
  harn catalog add plugin <path|spec>   vendor a local, git or npm plugin into the catalog
  harn catalog update [name]        re-fetch recorded catalog plugins
  harn install <kind> <source> --profile <id> [--name <name>] [--replace] [--from-catalog]
                                    install plugin, agent, command, skill, instructions or config
                                    into one profile's overlay (mcp: <name> --from <json-file>)
  harn overlay list --profile <id>  list profile overlay entries and sources
  harn overlay path --profile <id>  print the profile overlay directory
  harn update --profile <id> [kind] [id]
                                    refresh path/git/npm/catalog overlay entries
  harn upgrade [--check] [--version <tag>] [--force]
                                    update harn from the latest GitHub Release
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
  harn launch [id] [dir] [-- args]  launch a profile, by default the folder's own
  harn launch [id] [dir] --box <name> [--allow <sites>] [-- args]
                                    the same, confined to its own Git worktree;
                                    sites: names, go, node, python, rust, or none
  harn box                          list the boxes and what changed in them
  harn box diff <name> [dir] [-- git diff options]
                                    what differs from the last commit, new files too
  harn box run <name> [dir] -- <command>
                                    run its tests, or anything else, inside the box
  harn box rm <name> [dir]          remove the worktree and the box's own home
  harn use [id] [dir] [--clear]     link a folder to a profile, or show its link
  harn service bind <name> <profile> [--listen host:port] [--show-token]
                                    bind a profile to a service on this machine
  harn service link <name> <url> --token <t> | --token-file <file>
                                    link this harn manager to a remote service
  harn service list | show <name> [--show-token] | unlink <name>
  harn service serve <name>         receive authenticated profile snapshots
  harn service push <name>          send the catalog/profiles to a remote service
  harn service watch <name> [--interval seconds]
                                    push to a remote service whenever they change
  harn usage [name] [--days <n>] [--profile <id>]
                                    what agents used, or the latest calls of one tool
  harn usage --profile <id> --alert <percent>
                                    warn when unused things pass this share (0: off)
  harn prompt [session] [--base|--raw]   show assembled prompt (default: latest session)
  harn verify [profile]            run one real turn and check the profile's prompt
  harn context [profile]             measure the assembled context tokens
  harn eval run <suite> [--profile id] [--model model] [--repeat n] [--auto] [--sandbox]
  harn eval compare <run-dir>...   compare report.json files
  harn remove <plugin|mcp> <id> --yes
  harn remove <kind> <id> --profile <id> --yes   remove a profile overlay entry
  harn doctor [id]                  check profiles, overlays, and state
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
    fn launch_reads_the_box_name_and_rejects_unknown_options() {
        let parse = |args: &[&str]| {
            launch_args(&args.iter().map(|arg| arg.to_string()).collect::<Vec<_>>())
        };
        let both = parse(&["lean", "--box", "fix", "./api", "--", "--continue", "--box"]).unwrap();
        assert_eq!(both.before, ["lean", "./api"]);
        assert_eq!(both.after, ["--continue", "--box"]);
        assert_eq!(both.box_name.as_deref(), Some("fix"));
        assert_eq!(
            parse(&["--box=fix"]).unwrap().box_name.as_deref(),
            Some("fix")
        );
        assert_eq!(parse(&["lean"]).unwrap().box_name, None);
        let sites = parse(&["lean", "--allow", "rust", "--box", "fix", "./api"]).unwrap();
        assert_eq!(sites.allow.as_deref(), Some("rust"));
        assert_eq!(sites.before, ["lean", "./api"]);
        for bad in [
            &["lean", "--bx", "fix"][..],
            &["lean", "--boxed"],
            &["lean", "-box", "fix"],
            &["lean", "--box"],
            &["lean", "--box", "--"],
            &["lean", "--allow", "rust"],
            &["lean", "--box", "fix", "--allow"],
        ] {
            assert!(parse(bad).is_err(), "{bad:?}");
        }
    }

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
