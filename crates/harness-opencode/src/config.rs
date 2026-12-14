use crate::jsonc;
use harnesser_core::domain::Warning;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Default)]
pub struct OpenCodeConfig {
    pub mcp_servers: BTreeMap<String, Option<PathBuf>>,
    pub package_plugins: BTreeMap<String, String>,
    pub local_plugins: BTreeSet<PathBuf>,
    pub warnings: Vec<Warning>,
}

pub fn load(config_dir: &Path) -> OpenCodeConfig {
    let mut config = OpenCodeConfig::default();
    for name in ["opencode.json", "opencode.jsonc"] {
        let path = config_dir.join(name);
        if !path.is_file() {
            continue;
        }
        match jsonc::read_jsonc(&path) {
            Ok(value) => parse_document(&value, config_dir, &mut config),
            Err(err) => config.warnings.push(Warning::new(
                "config_parse",
                format!("{}; ignored for inventory", err),
            )),
        }
    }
    config
}

fn parse_document(value: &Value, config_dir: &Path, config: &mut OpenCodeConfig) {
    if let Some(mcp) = value.get("mcp").and_then(Value::as_object) {
        if let Some(servers) = mcp.get("servers").and_then(Value::as_object) {
            for (name, server) in servers {
                config
                    .mcp_servers
                    .insert(name.clone(), mcp_source_path(server, config_dir));
            }
        } else {
            let keys: Vec<String> = mcp
                .keys()
                .filter(|key| key.as_str() != "timeout")
                .cloned()
                .collect();
            if !keys.is_empty() {
                config.warnings.push(Warning::new(
                    "legacy_mcp",
                    "top-level MCP names are V1; V2 uses mcp.servers",
                ));
            }
            for key in keys {
                if let Some(server) = mcp.get(&key) {
                    config
                        .mcp_servers
                        .insert(key, mcp_source_path(server, config_dir));
                }
            }
        }
    }

    if let Some(plugins) = value.get("plugins").and_then(Value::as_array) {
        for entry in plugins {
            match entry {
                Value::String(spec) => add_plugin(spec, config_dir, config, false),
                Value::Object(object) => {
                    if let Some(spec) = object.get("package").and_then(Value::as_str) {
                        add_plugin(spec, config_dir, config, false);
                    }
                }
                _ => {}
            }
        }
    }

    if let Some(plugins) = value.get("plugin").and_then(Value::as_array) {
        if !plugins.is_empty() {
            config.warnings.push(Warning::new(
                "legacy_plugin",
                "the `plugin` array is V1; V2 uses `plugins`",
            ));
        }
        for entry in plugins {
            if let Some(spec) = entry.as_str() {
                add_plugin(spec, config_dir, config, true);
            }
        }
    }
}

fn mcp_source_path(server: &Value, config_dir: &Path) -> Option<PathBuf> {
    let command = server.get("command")?.as_array()?;
    for arg in command {
        let Some(arg) = arg.as_str() else { continue };
        if arg.contains('{') || arg.contains('$') {
            continue;
        }
        let candidate = if arg.starts_with('/') || arg.starts_with("~/") {
            let expanded = if let Some(rest) = arg.strip_prefix("~/") {
                std::env::var_os("HOME")
                    .map(PathBuf::from)
                    .unwrap_or_else(|| PathBuf::from("."))
                    .join(rest)
            } else {
                PathBuf::from(arg)
            };
            expanded
        } else {
            let local = config_dir.join(arg);
            if local.is_file() {
                local
            } else {
                std::env::current_dir().ok()?.join(arg)
            }
        };
        if candidate.is_file() && is_source_file(&candidate) {
            return fs::canonicalize(&candidate).ok().or(Some(candidate));
        }
    }
    None
}

fn is_source_file(path: &Path) -> bool {
    matches!(
        path.extension().and_then(|ext| ext.to_str()),
        Some("js" | "mjs" | "cjs" | "ts" | "tsx" | "py" | "sh" | "rs")
    )
}

fn add_plugin(spec: &str, config_dir: &Path, config: &mut OpenCodeConfig, legacy: bool) {
    let spec = spec.trim();
    if spec.is_empty() || spec == "*" || spec.starts_with('-') {
        return;
    }
    if is_local_spec(spec) {
        let path = resolve_local(spec, config_dir);
        if path.exists() {
            config.local_plugins.insert(path);
        } else {
            config.warnings.push(Warning::new(
                "missing_plugin",
                format!("local plugin does not exist: {spec}"),
            ));
        }
        return;
    }
    if legacy && spec.starts_with('.') {
        config.warnings.push(Warning::new(
            "legacy_plugin_path",
            format!("relative plugin path is V1: {spec}"),
        ));
    }
    config
        .package_plugins
        .insert(package_id(spec), spec.to_string());
}

pub fn is_local_spec(spec: &str) -> bool {
    spec.starts_with("./")
        || spec.starts_with("../")
        || spec.starts_with('/')
        || spec.starts_with("file:")
        || spec.starts_with("~/")
}

pub fn resolve_local(spec: &str, config_dir: &Path) -> PathBuf {
    let raw = spec.strip_prefix("file://").unwrap_or(spec);
    let raw = raw.strip_prefix("file:").unwrap_or(raw);
    let expanded = if let Some(rest) = raw.strip_prefix("~/") {
        std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."))
            .join(rest)
    } else if raw.starts_with('/') {
        PathBuf::from(raw)
    } else {
        config_dir.join(raw)
    };
    fs::canonicalize(&expanded).unwrap_or(expanded)
}

pub fn package_id(spec: &str) -> String {
    let spec = spec.trim();
    if spec.starts_with("github:")
        || spec.starts_with("git+")
        || spec.starts_with("http://")
        || spec.starts_with("https://")
        || spec.starts_with("ssh://")
        || spec.starts_with("git@")
    {
        return spec.to_string();
    }
    let scoped = spec.starts_with('@');
    let search_from = if scoped { 1 } else { 0 };
    match spec[search_from..].rfind('@') {
        Some(offset) if spec.len() > search_from + offset + 1 => {
            spec[..search_from + offset].to_string()
        }
        _ => spec.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_local_mcp_script() {
        let temp = std::env::temp_dir().join(format!("harnesser-mcp-path-{}", std::process::id()));
        let _ = fs::remove_dir_all(&temp);
        fs::create_dir_all(&temp).unwrap();
        let script = temp.join("server.js");
        fs::write(&script, "console.log('x')\n").unwrap();
        fs::write(
            temp.join("opencode.jsonc"),
            format!(
                "{{\"mcp\":{{\"servers\":{{\"local\":{{\"type\":\"local\",\"command\":[\"node\",\"{}\"]}}}}}}}}",
                script.display()
            ),
        )
        .unwrap();
        let config = load(&temp);
        assert_eq!(config.mcp_servers.get("local"), Some(&Some(script)));
        let _ = fs::remove_dir_all(&temp);
    }

    #[test]
    fn package_ids_strip_versions() {
        assert_eq!(package_id("opencode-acme@1.2.3"), "opencode-acme");
        assert_eq!(package_id("@acme/plugin@1.2.3"), "@acme/plugin");
        assert_eq!(
            package_id("github:acme/plugin#main"),
            "github:acme/plugin#main"
        );
        assert_eq!(package_id("opencode-acme"), "opencode-acme");
    }
}
