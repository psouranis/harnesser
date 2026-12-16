use harnesser_core::domain::{Inventory, ItemKind, Profile, Warning};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;

pub fn build(profile: &Profile, inventory: &Inventory) -> (Value, Vec<Warning>) {
    let mut warnings = Vec::new();
    let disabled = &profile.disabled;
    let mut agents = Map::new();
    let mut policies: BTreeMap<(String, String), Value> = BTreeMap::new();

    if let Some(Value::Object(map)) = profile.settings.get("agents") {
        agents.extend(map.clone());
    }
    for (id, value) in &profile.agents {
        let entry = agents
            .entry(id.clone())
            .or_insert_with(|| Value::Object(Map::new()));
        match (entry, value) {
            (Value::Object(current), Value::Object(extra)) => {
                current.extend(extra.clone());
            }
            (current, value) => *current = value.clone(),
        }
    }
    if let Some(Value::Array(list)) = profile.settings.get("policies") {
        for policy in list {
            if let (Some(action), Some(resource)) = (
                policy.get("action").and_then(Value::as_str),
                policy.get("resource").and_then(Value::as_str),
            ) {
                policies.insert((action.to_string(), resource.to_string()), policy.clone());
            }
        }
    }

    for id in &disabled.agents {
        let entry = agents
            .entry(id.clone())
            .or_insert_with(|| Value::Object(Map::new()));
        if let Value::Object(object) = entry {
            object.insert("disabled".to_string(), Value::Bool(true));
        } else {
            *entry = json!({ "disabled": true });
        }
        if inventory.find(ItemKind::Agent, id).is_none() {
            warnings.push(unknown(ItemKind::Agent, id));
        }
    }

    for id in &disabled.commands {
        if inventory.find(ItemKind::Command, id).is_none() {
            warnings.push(unknown(ItemKind::Command, id));
        }
    }

    for id in &disabled.skills {
        if inventory.find(ItemKind::Skill, id).is_none() {
            warnings.push(unknown(ItemKind::Skill, id));
        }
        add_policy(&mut policies, "skill.use", id);
    }

    for id in &disabled.plugins {
        let item = find_plugin_item(inventory, id);
        if item.is_none() {
            warnings.push(unknown(ItemKind::Plugin, id));
        }
        let mut resources = plugin_resources(id);
        if let Some(item) = item {
            if item.id != *id {
                resources.extend(plugin_resources(&item.id));
            }
            if let Some(raw) = item.detail.as_deref() {
                if let Some(raw) = raw.strip_prefix("package plugin: ") {
                    resources.extend(plugin_resources_from_spec(raw));
                }
            }
        }
        resources.sort();
        resources.dedup();
        for resource in resources {
            add_policy(&mut policies, "plugin.use", &resource);
        }
    }

    for id in &disabled.mcps {
        if inventory.find(ItemKind::Mcp, id).is_none() {
            warnings.push(unknown(ItemKind::Mcp, id));
        }
        add_policy(&mut policies, "mcp.use", id);
    }

    for id in &disabled.tools {
        let Some(item) = inventory.find(ItemKind::Tool, id) else {
            warnings.push(unknown(ItemKind::Tool, id));
            continue;
        };
        let resource = item.policy.clone().unwrap_or_else(|| format!("{id}:*"));
        add_policy(&mut policies, "tool.use", &resource);
    }

    let mut root = Map::new();
    root.insert(
        "$schema".to_string(),
        json!("https://opencode.ai/config.json"),
    );
    for (key, value) in &profile.settings {
        if matches!(
            key.as_str(),
            "$schema" | "agents" | "policies" | "permissions"
        ) {
            continue;
        }
        root.insert(key.clone(), value.clone());
    }
    if !agents.is_empty() {
        root.insert("agents".to_string(), Value::Object(agents));
    }
    if !policies.is_empty() {
        root.insert(
            "policies".to_string(),
            Value::Array(policies.into_values().collect()),
        );
    }
    let mut permissions: Vec<Value> = profile
        .settings
        .get("permissions")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    for rule in &profile.permissions {
        permissions.push(json!({
            "action": rule.action,
            "resource": rule.resource,
            "effect": rule.effect.label(),
        }));
    }
    if !permissions.is_empty() {
        root.insert("permissions".to_string(), Value::Array(permissions));
    }
    (Value::Object(root), warnings)
}

fn find_plugin_item<'a>(
    inventory: &'a Inventory,
    disabled_id: &str,
) -> Option<&'a harnesser_core::domain::Item> {
    if let Some(item) = inventory.find(ItemKind::Plugin, disabled_id) {
        return Some(item);
    }
    inventory.of_kind(ItemKind::Plugin).find(|item| {
        item.path.as_ref().is_some_and(|path| {
            path.display().to_string() == disabled_id
                || std::fs::canonicalize(path)
                    .map(|canonical| canonical.display().to_string() == disabled_id)
                    .unwrap_or(false)
        })
    })
}

fn add_policy(policies: &mut BTreeMap<(String, String), Value>, action: &str, resource: &str) {
    policies.insert(
        (action.to_string(), resource.to_string()),
        json!({ "action": action, "resource": resource, "effect": "deny" }),
    );
}

fn plugin_resources_from_spec(spec: &str) -> Vec<String> {
    let mut out = vec![spec.to_string()];
    if let Some((_, source)) = spec.split_once('@') {
        if source.starts_with("git+")
            || source.starts_with("https://")
            || source.starts_with("http://")
            || source.starts_with("github:")
        {
            out.extend(plugin_resources(source));
        }
    }
    out
}

fn plugin_resources(id: &str) -> Vec<String> {
    let mut out = vec![id.to_string()];
    if let Some((base, _branch)) = id.split_once('#') {
        out.push(base.to_string());
    }
    if let Some(path) = id.strip_prefix("github:") {
        let path = path.split('#').next().unwrap_or(path);
        out.push(format!("git+https://github.com/{path}.git"));
    }
    if let Some(path) = id.strip_prefix("git+https://github.com/") {
        if let Some(path) = path.strip_suffix(".git") {
            out.push(format!("github:{path}"));
        }
    }
    out.sort();
    out.dedup();
    out
}

fn unknown(kind: ItemKind, id: &str) -> Warning {
    Warning::new(
        "unknown_disabled_id",
        format!(
            "{} {:?} is disabled but not in the current inventory",
            kind.singular(),
            id
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use harnesser_core::domain::{Disabled, Item, Source};

    fn inventory() -> Inventory {
        Inventory {
            harness: "opencode".to_string(),
            source_dir: "/tmp".into(),
            items: vec![
                Item {
                    id: "coder".into(),
                    kind: ItemKind::Agent,
                    name: "coder".into(),
                    description: String::new(),
                    source: Source::Global,
                    path: None,
                    policy: None,
                    detail: None,
                    shadows_catalog: false,
                },
                Item {
                    id: "shell".into(),
                    kind: ItemKind::Tool,
                    name: "Shell".into(),
                    description: String::new(),
                    source: Source::Builtin,
                    path: None,
                    policy: Some("shell:*".into()),
                    detail: None,
                    shadows_catalog: false,
                },
            ],
            warnings: vec![],
        }
    }

    #[test]
    fn builds_deny_only_overrides() {
        let mut disabled = Disabled::default();
        disabled.set(ItemKind::Agent, "coder", true);
        disabled.set(ItemKind::Tool, "shell", true);
        let profile = Profile {
            description: String::new(),
            harness: "opencode".into(),
            disabled,
            ..Default::default()
        };
        let (value, warnings) = build(&profile, &inventory());
        assert!(warnings.is_empty());
        assert_eq!(value["agents"]["coder"]["disabled"], true);
        assert_eq!(value["policies"][0]["effect"], "deny");
        assert_eq!(value["policies"][0]["resource"], "shell:*");
    }

    #[test]
    fn emits_permissions_in_profile_order() {
        use harnesser_core::domain::{PermissionEffect, PermissionRule};
        let profile = Profile {
            permissions: vec![
                PermissionRule {
                    action: "shell".into(),
                    resource: "*".into(),
                    effect: PermissionEffect::Ask,
                },
                PermissionRule {
                    action: "shell".into(),
                    resource: "git status *".into(),
                    effect: PermissionEffect::Allow,
                },
                PermissionRule {
                    action: "edit".into(),
                    resource: "*".into(),
                    effect: PermissionEffect::Deny,
                },
            ],
            ..Default::default()
        };
        let (value, warnings) = build(&profile, &inventory());
        assert!(warnings.is_empty());
        assert_eq!(value["permissions"][0]["action"], "shell");
        assert_eq!(value["permissions"][0]["effect"], "ask");
        assert_eq!(value["permissions"][1]["resource"], "git status *");
        assert_eq!(value["permissions"][1]["effect"], "allow");
        assert_eq!(value["permissions"][2]["action"], "edit");
        assert_eq!(value["permissions"][2]["effect"], "deny");
        assert!(value.get("policies").is_none());
    }

    #[test]
    fn emits_permissions_alongside_deny_policies() {
        use harnesser_core::domain::{Disabled, PermissionEffect, PermissionRule};
        let mut disabled = Disabled::default();
        disabled.set(ItemKind::Tool, "shell", true);
        let profile = Profile {
            disabled,
            permissions: vec![PermissionRule {
                action: "edit".into(),
                resource: "*".into(),
                effect: PermissionEffect::Ask,
            }],
            ..Default::default()
        };
        let (value, warnings) = build(&profile, &inventory());
        assert!(warnings.is_empty());
        assert_eq!(value["permissions"][0]["action"], "edit");
        assert_eq!(value["permissions"][0]["effect"], "ask");
        assert_eq!(value["policies"][0]["action"], "tool.use");
        assert_eq!(value["policies"][0]["resource"], "shell:*");
        assert_eq!(value["policies"][0]["effect"], "deny");
    }

    #[test]
    fn omits_permissions_when_empty() {
        let profile = Profile::default();
        let (value, _) = build(&profile, &inventory());
        assert!(value.get("permissions").is_none());
    }

    #[test]
    fn merges_profile_settings_and_agent_overrides() {
        let mut profile = Profile::default();
        profile
            .settings
            .insert("model".into(), json!("local/qwen4"));
        profile.settings.insert(
            "tool_output".into(),
            json!({"max_lines": 1200, "max_bytes": 40000}),
        );
        profile.settings.insert(
            "policies".into(),
            json!([{"action": "provider.use", "resource": "local", "effect": "allow"}]),
        );
        profile.settings.insert(
            "agents".into(),
            json!({"coder": {"model": "local/qwen4", "hidden": true}}),
        );
        profile.agents.insert("coder".into(), json!({"steps": 12}));
        profile
            .agents
            .insert("title".into(), json!({"model": "local/qwen4"}));
        let mut disabled = Disabled::default();
        disabled.set(ItemKind::Agent, "coder", true);
        profile.disabled = disabled;
        let (value, warnings) = build(&profile, &inventory());
        assert!(warnings.is_empty());
        assert_eq!(value["model"], "local/qwen4");
        assert_eq!(value["tool_output"]["max_lines"], 1200);
        assert_eq!(value["agents"]["coder"]["model"], "local/qwen4");
        assert_eq!(value["agents"]["coder"]["hidden"], true);
        assert_eq!(value["agents"]["coder"]["steps"], 12);
        assert_eq!(value["agents"]["coder"]["disabled"], true);
        assert_eq!(value["agents"]["title"]["model"], "local/qwen4");
        assert_eq!(value["policies"][0]["resource"], "local");
        assert_eq!(value["policies"][0]["effect"], "allow");
    }

    #[test]
    fn warns_for_unknown_tool() {
        let mut disabled = Disabled::default();
        disabled.set(ItemKind::Tool, "nope", true);
        let profile = Profile {
            description: String::new(),
            harness: "opencode".into(),
            disabled,
            ..Default::default()
        };
        let (_, warnings) = build(&profile, &inventory());
        assert_eq!(warnings.len(), 1);
        assert_eq!(warnings[0].code, "unknown_disabled_id");
    }
}
