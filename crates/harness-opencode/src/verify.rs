//! Opt-in verification: one real session through a profile with a temporary
//! probe plugin, returning the final system parts OpenCode actually sent to
//! the model. Used to check the reconstructed "full assembly" view.

use harnesser_core::ports::ApplyMode;
use harnesser_core::{Core, Error, Result};
use serde_json::Value;
use std::fs;
use std::process::Command;

const PROBE: &str = r#"import fs from 'node:fs'
function snap(system) {
  try { fs.writeFileSync(process.env.HARNESSER_PROBE_OUT, JSON.stringify(system)) } catch (e) {}
}
export default {
  id: 'harnesser-verify',
  async setup(ctx) {
    try {
      await ctx.session.hook('context', (event) => {
        snap(event.system)
        setTimeout(() => snap(event.system), 0)
        setTimeout(() => snap(event.system), 60)
      })
    } catch (e) {}
  },
  async server() {
    return {
      'experimental.chat.system.transform': async (_input, output) => {
        snap(output.system)
        setTimeout(() => snap(output.system), 0)
        setTimeout(() => snap(output.system), 60)
      },
    }
  },
}
"#;

pub fn capture(core: &Core, profile: &str) -> Result<Vec<String>> {
    let dest = core.roots().generated_dir(core.harness_id(), profile);
    core.apply(profile, None, ApplyMode::Full)?;
    let plugins = dest.join("plugins");
    fs::create_dir_all(&plugins).map_err(|err| Error::io("create plugins dir", err))?;
    let probe = plugins.join("zz-harnesser-verify.ts");
    fs::write(&probe, PROBE).map_err(|err| Error::io("write probe", err))?;
    let work = std::env::temp_dir().join(format!("harnesser-verify-{profile}"));
    let _ = fs::remove_dir_all(&work);
    fs::create_dir_all(&work).map_err(|err| Error::io("create work dir", err))?;
    let out = work.join("system.json");
    let stdout = work.join("stdout.jsonl");
    let stderr = work.join("stderr.log");
    let program = std::env::var("HARNESSER_OPENCODE_BIN").unwrap_or_else(|_| "opencode".into());
    let mut command = Command::new(&program);
    command.current_dir(&work);
    command.args(["run", "--standalone", "--format", "json", "--archived"]);
    command.arg("Reply with exactly: OK");
    command.env("OPENCODE_CONFIG_DIR", &dest);
    command.env("OPENCODE_CONFIG", dest.join("overrides.json"));
    command.env("HARNESSER_PROFILE", profile);
    command.env("HARNESSER_PROBE_OUT", &out);
    command.env_remove("OPENCODE_CONFIG_CONTENT");
    command.env_remove("OPENCODE_CLI_CONFIG_CONTENT");
    command.stdout(std::fs::File::create(&stdout).map_err(|err| Error::io("stdout", err))?);
    command.stderr(std::fs::File::create(&stderr).map_err(|err| Error::io("stderr", err))?);
    let status = command
        .status()
        .map_err(|err| Error::io("run opencode", err))?;
    let _ = fs::remove_file(&probe);
    if !status.success() {
        return Err(Error::InvalidInput(format!(
            "opencode exited with {status}; see {}",
            stderr.display()
        )));
    }
    let bytes = fs::read(&out)
        .map_err(|err| Error::io(format!("probe wrote nothing ({})", out.display()), err))?;
    let value: Value = serde_json::from_slice(&bytes)?;
    let mut parts = Vec::new();
    if let Some(list) = value.as_array() {
        for part in list {
            let text = part
                .get("text")
                .and_then(Value::as_str)
                .or_else(|| part.as_str())
                .unwrap_or_default();
            if !text.is_empty() {
                parts.push(text.to_string());
            }
        }
    }
    Ok(parts)
}

/// An MCP server's name can appear in ordinary instructions (AGENTS.md), so
/// check for the server block and tool namespace OpenCode emits instead.
fn mcp_present(prompt: &str, id: &str) -> bool {
    prompt.contains(&format!("<server name=\"{id}\">"))
        || prompt.contains(&format!("tools[\"{id}\"]"))
}

pub fn path_hint() -> &'static str {
    "verification writes a temporary probe plugin, runs one real turn, removes it"
}

/// Captures the real prompt for a profile and checks it against the profile's
/// disabled items and enabled plugin injections.
pub fn report(core: &Core, profile: &str) -> Result<String> {
    let profile_value = core.profile(profile)?;
    let inventory = core.inventory()?;
    let parts = capture(core, profile)?;
    let joined = parts.join("\n");
    let mut report = String::new();
    report.push_str(&format!(
        "profile {profile} · one real turn through the profile's config\n({})\n\n",
        path_hint()
    ));
    report.push_str(&format!(
        "captured {} system parts · {} chars\n\n",
        parts.len(),
        joined.chars().count()
    ));
    let mut failures = 0;
    for item in inventory
        .items
        .iter()
        .filter(|item| item.kind == harnesser_core::domain::ItemKind::Skill)
    {
        if profile_value
            .disabled
            .is_disabled(harnesser_core::domain::ItemKind::Skill, &item.id)
        {
            let ok = !joined.contains(&format!("<id>{}</id>", item.id))
                && !joined.contains(&format!("- {}:", item.id));
            if !ok {
                failures += 1;
            }
            report.push_str(&format!(
                "{} disabled skill {} absent\n",
                if ok { "PASS" } else { "FAIL" },
                item.id
            ));
        }
    }
    for item in inventory
        .items
        .iter()
        .filter(|item| item.kind == harnesser_core::domain::ItemKind::Tool)
    {
        if profile_value
            .disabled
            .is_disabled(harnesser_core::domain::ItemKind::Tool, &item.id)
        {
            let compact = format!("\"name\":\"{}\"", item.id);
            let spaced = format!("\"name\": \"{}\"", item.id);
            let ok = !joined.contains(&compact) && !joined.contains(&spaced);
            if !ok {
                failures += 1;
            }
            report.push_str(&format!(
                "{} disabled tool {} absent\n",
                if ok { "PASS" } else { "FAIL" },
                item.id
            ));
        }
    }
    for item in inventory
        .items
        .iter()
        .filter(|item| item.kind == harnesser_core::domain::ItemKind::Mcp)
    {
        if profile_value
            .disabled
            .is_disabled(harnesser_core::domain::ItemKind::Mcp, &item.id)
        {
            let ok = !mcp_present(&joined, &item.id);
            if !ok {
                failures += 1;
            }
            report.push_str(&format!(
                "{} disabled mcp {} absent\n",
                if ok { "PASS" } else { "FAIL" },
                item.id
            ));
        }
    }
    for item in inventory
        .items
        .iter()
        .filter(|item| item.kind == harnesser_core::domain::ItemKind::Plugin)
    {
        if profile_value
            .disabled
            .is_disabled(harnesser_core::domain::ItemKind::Plugin, &item.id)
        {
            continue;
        }
        let pin = profile_value
            .plugins
            .iter()
            .find(|pin| pin.name == item.name)
            .cloned();
        let dir = pin
            .as_ref()
            .map(|pin| pin.dir.clone())
            .or_else(|| item.path.clone())
            .or_else(|| crate::packages::find(&item.name).map(|package| package.dir));
        let preview = pin
            .as_ref()
            .and_then(|pin| {
                let mode = crate::packages::current_mode(&pin.name);
                match mode {
                    Some(mode) if mode != "off" => {
                        crate::packages::preview_mode(&pin.dir, &pin.name, &mode)
                    }
                    Some(_) => None,
                    None => crate::packages::preview(&pin.dir, &pin.name).map(|(text, _)| text),
                }
            })
            .or_else(|| {
                dir.as_ref().and_then(|dir| {
                    crate::adapters::offline(core, profile, &item.name, dir).map(|(text, _)| text)
                })
            })
            .or_else(|| {
                dir.as_ref()
                    .and_then(|dir| crate::packages::skill_catalog(dir))
            });
        if let Some(text) = preview {
            let marker = text
                .lines()
                .find(|line| !line.trim().is_empty())
                .unwrap_or("")
                .trim()
                .to_string();
            if marker.is_empty() {
                continue;
            }
            let ok = joined.contains(&marker) || joined.contains(&item.name);
            if !ok {
                failures += 1;
            }
            report.push_str(&format!(
                "{} plugin {} injected text present\n",
                if ok { "PASS" } else { "FAIL" },
                item.name
            ));
        }
    }
    report.push_str(&format!(
        "\n{} check(s) failed. This run is ground truth from OpenCode itself.",
        failures
    ));
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::mcp_present;

    #[test]
    fn mcp_marker_ignores_plain_mentions() {
        let mention = "load the owner's standing rules from claude-mem";
        assert!(!mcp_present(mention, "claude-mem"));
        assert!(mcp_present("<server name=\"claude-mem\">", "claude-mem"));
        assert!(mcp_present("tools[\"claude-mem\"].search", "claude-mem"));
    }
}
