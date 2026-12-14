use harnesser_core::{Error, Result};
use serde_json::Value;
use std::process::Command;

pub fn resolve(explicit: Option<&str>) -> Result<String> {
    if let Some(session) = explicit {
        return Ok(session.to_string());
    }
    if let Ok(session) = std::env::var("OPENCODE_SESSION_ID") {
        if !session.trim().is_empty() {
            return Ok(session);
        }
    }
    latest()
}

pub fn latest() -> Result<String> {
    let output = Command::new("opencode")
        .args(["api", "get", "/api/session"])
        .output()
        .map_err(|err| Error::io("start opencode api", err))?;
    if !output.status.success() {
        return Err(Error::InvalidInput(format!(
            "opencode api failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    let value: Value = serde_json::from_slice(&output.stdout)?;
    let data = value.get("data").unwrap_or(&value);
    data.as_array()
        .and_then(|sessions| {
            sessions.iter().max_by_key(|session| {
                session
                    .get("time")
                    .and_then(|time| time.get("updated"))
                    .and_then(Value::as_u64)
            })
        })
        .and_then(|session| session.get("id"))
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| Error::InvalidInput("no sessions; run opencode once first".into()))
}

pub fn fetch(session: &str) -> Result<Value> {
    let path = format!("/api/experimental/session/{session}/context/raw?includePrompt=true");
    let output = Command::new("opencode")
        .args(["api", "get", &path])
        .output()
        .map_err(|err| Error::io("start opencode api", err))?;
    if !output.status.success() {
        return Err(Error::InvalidInput(format!(
            "opencode api failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    let value: Value = serde_json::from_slice(&output.stdout)?;
    let data = value.get("data").cloned().unwrap_or(value);
    if data.get("parts").is_none() {
        return Err(Error::InvalidInput(format!(
            "unexpected context response for {session}"
        )));
    }
    Ok(data)
}

pub fn base(data: &Value) -> Option<&str> {
    data.get("parts")?
        .as_array()?
        .first()?
        .get("text")?
        .as_str()
}

/// The selected builtin tool's schema, extracted from the tool-definitions
/// slice of the assembled prompt.
pub fn tool_schema(data: &Value, id: &str) -> Option<String> {
    let text = data
        .get("parts")?
        .as_array()?
        .iter()
        .find(|part| {
            part.get("title")
                .and_then(|title| title.as_str())
                .map(|title| title.contains("Tool definitions"))
                .unwrap_or(false)
        })
        .and_then(|part| part.get("text"))
        .and_then(|text| text.as_str())?;
    let defs: Vec<Value> = serde_json::from_str(text).ok()?;
    let def = defs.iter().find(|def| {
        def.get("name")
            .and_then(|name| name.as_str())
            .map(|name| name.eq_ignore_ascii_case(id))
            .unwrap_or(false)
    })?;
    let mut out = String::new();
    if let Some(name) = def.get("name").and_then(|name| name.as_str()) {
        out.push_str(name);
        out.push('\n');
    }
    if let Some(description) = def.get("description").and_then(|value| value.as_str()) {
        out.push_str(description);
        out.push('\n');
    }
    if let Some(schema) = def.get("inputSchema") {
        out.push_str("\nparameters");
        if let Some(kind) = schema.get("type").and_then(|value| value.as_str()) {
            out.push_str(&format!(" ({kind})"));
        }
        out.push('\n');
        if let Some(properties) = schema.get("properties").and_then(|value| value.as_object()) {
            for (key, property) in properties {
                let kind = property
                    .get("type")
                    .and_then(|value| value.as_str())
                    .unwrap_or("-");
                out.push_str(&format!("  {key}: {kind}"));
                if let Some(description) =
                    property.get("description").and_then(|value| value.as_str())
                {
                    out.push_str(&format!(" — {description}"));
                }
                out.push('\n');
            }
        }
        if let Some(required) = schema.get("required").and_then(|value| value.as_array()) {
            let names: Vec<&str> = required.iter().filter_map(|value| value.as_str()).collect();
            if !names.is_empty() {
                out.push_str(&format!("\nrequired: {}\n", names.join(", ")));
            }
        }
    }
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

/// The full definition of one tool from the tool-definitions slice.
pub fn tool_def(data: &Value, id: &str) -> Option<Value> {
    data.get("parts")?
        .as_array()?
        .iter()
        .find(|part| {
            part.get("title")
                .and_then(|title| title.as_str())
                .map(|title| title.contains("Tool definitions"))
                .unwrap_or(false)
        })
        .and_then(|part| part.get("text"))
        .and_then(|text| text.as_str())
        .and_then(|text| serde_json::from_str::<Vec<Value>>(text).ok())
        .and_then(|defs| {
            defs.into_iter().find(|def| {
                def.get("name")
                    .and_then(|name| name.as_str())
                    .map(|name| name.eq_ignore_ascii_case(id))
                    .unwrap_or(false)
            })
        })
}

/// Names of the tools in this session's tool-definitions slice.
pub fn tool_names(data: &Value) -> Vec<String> {
    data.get("parts")
        .and_then(|parts| parts.as_array())
        .and_then(|parts| {
            parts
                .iter()
                .find(|part| {
                    part.get("title")
                        .and_then(|title| title.as_str())
                        .map(|title| title.contains("Tool definitions"))
                        .unwrap_or(false)
                })
                .and_then(|part| part.get("text"))
                .and_then(|text| text.as_str())
        })
        .and_then(|text| serde_json::from_str::<Vec<Value>>(text).ok())
        .map(|defs| {
            defs.iter()
                .filter_map(|def| {
                    def.get("name")
                        .and_then(|name| name.as_str())
                        .map(str::to_string)
                })
                .collect()
        })
        .unwrap_or_default()
}

pub fn full(data: &Value) -> String {
    let mut out = String::new();
    if let Some(parts) = data.get("parts").and_then(Value::as_array) {
        for part in parts {
            let Some(text) = part.get("text").and_then(Value::as_str) else {
                continue;
            };
            if text.is_empty() {
                continue;
            }
            let title = part.get("title").and_then(Value::as_str).unwrap_or("part");
            let tokens = part.get("tokens").and_then(Value::as_u64).unwrap_or(0);
            let source = part
                .get("ref")
                .and_then(|reference| reference.get("source"))
                .and_then(Value::as_str)
                .unwrap_or("-");
            out.push_str(&format!(
                "===== {title} · {tokens} tokens · from {source} =====\n"
            ));
            out.push_str(text);
            out.push_str("\n\n");
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tool_schema_extracts_one_tool() {
        let data: Value = serde_json::json!({
            "parts": [{
                "title": "Tool definitions (2)",
                "text": "[{\"name\":\"shell\",\"description\":\"Run commands\",\"inputSchema\":{\"type\":\"object\",\"properties\":{\"command\":{\"type\":\"string\",\"description\":\"Shell command\"}},\"required\":[\"command\"]}}]"
            }]
        });
        let text = tool_schema(&data, "shell").unwrap();
        assert!(text.starts_with("shell"));
        assert!(text.contains("Run commands"));
        assert!(text.contains("command: string — Shell command"));
        assert!(text.contains("required: command"));
        assert!(tool_schema(&data, "missing").is_none());
        assert_eq!(tool_names(&data), vec!["shell".to_string()]);
    }
}
