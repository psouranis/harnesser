//! Captures the exact system prompt and tool definitions OpenCode assembles
//! for one agent in a profile. A temporary probe plugin snapshots the context
//! hook and aborts the request before any provider is called.

use harnesser_core::ports::Plan;
use harnesser_core::{Core, Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fs;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

const PROBE: &str = r#"import fs from 'node:fs'
export default {
  id: 'harnesser-agent-preview',
  async setup(ctx) {
    await ctx.session.hook('context', (event) => {
      try {
        fs.writeFileSync(process.env.HARNESSER_PREVIEW_OUT, JSON.stringify({
          agent: event.agent,
          model: event.model,
          system: event.system,
          tools: event.tools,
        }))
      } catch {}
      throw new Error('harnesser preview stop')
    })
  },
}
"#;

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct AgentPrompt {
    pub profile: String,
    pub agent: String,
    #[serde(default)]
    pub model_id: Option<String>,
    pub system: Vec<String>,
    #[serde(default)]
    pub tools: Value,
}

impl AgentPrompt {
    pub fn tool_count(&self) -> usize {
        self.tools.as_object().map(|tools| tools.len()).unwrap_or(0)
    }

    pub fn render(&self, raw: bool) -> String {
        if raw {
            return self.system.join("\n");
        }
        let mut out = String::new();
        out.push_str(&format!(
            "profile {} · agent {}{}\n",
            self.profile,
            self.agent,
            self.model_id
                .as_ref()
                .map(|model| format!(" · model {model}"))
                .unwrap_or_default()
        ));
        out.push_str(&format!(
            "system parts: {} · tools: {}\n\n",
            self.system.len(),
            self.tool_count()
        ));
        for (index, text) in self.system.iter().enumerate() {
            let chars = text.chars().count();
            out.push_str(&format!(
                "===== system[{index}] · {chars} chars · ~{} tokens =====\n",
                chars / 4
            ));
            out.push_str(text);
            if !text.ends_with('\n') {
                out.push('\n');
            }
            out.push('\n');
        }
        if self.tool_count() > 0 {
            let tools = serde_json::to_string_pretty(&self.tools)
                .unwrap_or_else(|_| self.tools.to_string());
            let chars = tools.chars().count();
            out.push_str(&format!(
                "===== tools · {} definitions · {chars} chars · ~{} tokens =====\n",
                self.tool_count(),
                chars / 4
            ));
            out.push_str(&tools);
            out.push('\n');
        }
        out
    }
}

fn model_label(value: &Value) -> Option<String> {
    let provider = value.get("providerID").and_then(Value::as_str)?;
    let id = value.get("id").and_then(Value::as_str).unwrap_or_default();
    let variant = value.get("variant").and_then(Value::as_str);
    if id.is_empty() {
        Some(provider.to_string())
    } else if let Some(variant) = variant {
        Some(format!("{provider}/{id}#{variant}"))
    } else {
        Some(format!("{provider}/{id}"))
    }
}

fn materialize(plan: &Plan, dest: &Path) -> Result<()> {
    fs::create_dir_all(dest).map_err(|err| Error::io(format!("create {}", dest.display()), err))?;
    for dir in &plan.managed_dirs {
        if let Ok(relative) = dir.strip_prefix(&plan.dest) {
            let path = dest.join(relative);
            fs::create_dir_all(&path)
                .map_err(|err| Error::io(format!("create {}", path.display()), err))?;
        }
    }
    for file in &plan.files {
        let Ok(relative) = file.path.strip_prefix(&plan.dest) else {
            continue;
        };
        let path = dest.join(relative);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .map_err(|err| Error::io(format!("create {}", parent.display()), err))?;
        }
        fs::write(&path, &file.contents)
            .map_err(|err| Error::io(format!("write {}", path.display()), err))?;
    }
    let mut overrides = serde_json::to_vec_pretty(&plan.overrides)?;
    overrides.push(b'\n');
    fs::write(dest.join("overrides.json"), overrides).map_err(|err| {
        Error::io(
            format!("write {}", dest.join("overrides.json").display()),
            err,
        )
    })?;
    Ok(())
}

pub fn capture(core: &Core, profile: &str, agent: &str) -> Result<AgentPrompt> {
    let profile_value = core.profile(profile)?;
    if profile_value
        .disabled
        .is_disabled(harnesser_core::domain::ItemKind::Agent, agent)
    {
        return Err(Error::InvalidInput(format!(
            "agent {agent} is disabled in profile {profile}"
        )));
    }
    let plan = core.plan(profile, None)?;
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or_default();
    let root =
        std::env::temp_dir().join(format!("harn-agent-preview-{}-{stamp}", std::process::id()));
    let config_dir = root.join("config");
    let work_dir = root.join("work");
    let out_path = root.join("capture.json");
    let result = (|| -> Result<AgentPrompt> {
        materialize(&plan, &config_dir)?;
        fs::create_dir_all(&work_dir)
            .map_err(|err| Error::io(format!("create {}", work_dir.display()), err))?;
        let plugins = config_dir.join("plugins");
        fs::create_dir_all(&plugins)
            .map_err(|err| Error::io(format!("create {}", plugins.display()), err))?;
        let probe = plugins.join("zz-harnesser-preview.ts");
        fs::write(&probe, PROBE).map_err(|err| Error::io("write preview probe", err))?;
        let program =
            std::env::var("HARNESSER_OPENCODE_BIN").unwrap_or_else(|_| "opencode".to_string());
        let mut command = Command::new("timeout");
        command
            .arg("30")
            .arg(&program)
            .args([
                "run",
                "--standalone",
                "--format",
                "json",
                "--archived",
                "--agent",
                agent,
                "Reply with exactly: OK",
            ])
            .current_dir(&work_dir)
            .env("OPENCODE_CONFIG_DIR", &config_dir)
            .env("OPENCODE_CONFIG", config_dir.join("overrides.json"))
            .env("HARNESSER_PROFILE", profile)
            .env(crate::tags::NO_TAG, "1")
            .env("HARNESSER_PREVIEW_OUT", &out_path)
            .env_remove("OPENCODE_CONFIG_CONTENT")
            .env_remove("OPENCODE_CLI_CONFIG_CONTENT")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        let output = command
            .output()
            .map_err(|err| Error::io(format!("start {program}"), err))?;
        let bytes = match fs::read(&out_path) {
            Ok(bytes) => bytes,
            Err(err) => {
                let stderr = String::from_utf8_lossy(&output.stderr);
                return Err(Error::InvalidInput(format!(
                    "agent preview wrote nothing ({err}); {}",
                    stderr.lines().last().unwrap_or("opencode failed")
                )));
            }
        };
        let raw: Value = serde_json::from_slice(&bytes)?;
        let mut system = Vec::new();
        if let Some(parts) = raw.get("system").and_then(Value::as_array) {
            for part in parts {
                if let Some(text) = part
                    .get("text")
                    .and_then(Value::as_str)
                    .or_else(|| part.as_str())
                {
                    if !text.is_empty() {
                        system.push(text.to_string());
                    }
                }
            }
        }
        if system.is_empty() {
            return Err(Error::InvalidInput(format!(
                "agent preview captured no system parts for {agent}"
            )));
        }
        Ok(AgentPrompt {
            profile: profile.to_string(),
            agent: raw
                .get("agent")
                .and_then(Value::as_str)
                .unwrap_or(agent)
                .to_string(),
            model_id: raw.get("model").and_then(model_label),
            system,
            tools: raw.get("tools").cloned().unwrap_or(Value::Null),
        })
    })();
    let _ = fs::remove_dir_all(&root);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn render_labels_system_and_tools() {
        let prompt = AgentPrompt {
            profile: "lean".into(),
            agent: "coder".into(),
            model_id: Some("local/qwen4".into()),
            system: vec!["alpha".into(), "beta".into()],
            tools: serde_json::json!({"read": {"description": "read"}}),
        };
        let text = prompt.render(false);
        assert!(text.contains("profile lean · agent coder · model local/qwen4"));
        assert!(text.contains("===== system[0]"));
        assert!(text.contains("===== tools · 1 definitions"));
        assert_eq!(prompt.render(true), "alpha\nbeta");
    }

    #[test]
    fn model_label_formats_provider_and_id() {
        assert_eq!(
            model_label(&serde_json::json!({"providerID":"local","id":"qwen4"})),
            Some("local/qwen4".into())
        );
        assert_eq!(
            model_label(&serde_json::json!({"providerID":"local","id":"qwen4","variant":"think"})),
            Some("local/qwen4#think".into())
        );
        assert_eq!(model_label(&serde_json::json!({})), None);
    }
}
