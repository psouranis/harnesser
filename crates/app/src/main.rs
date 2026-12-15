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

use std::io::{IsTerminal, Read, Write};
use std::path::PathBuf;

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
  harn permissions <id> [--json]    show profile permission rules
  harn permissions <id> set <action> <allow|ask|deny> [resource]
  harn permissions <id> reset [action [resource]]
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
