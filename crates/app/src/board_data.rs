//! Data behind the local `harn board` dashboard: real profile, usage and
//! policy data, and the two small profile edits the browser can make.

use harnesser_core::domain::{
    Inventory, Item, ItemKind, PermissionEffect, PermissionRule, Profile, Source,
    KNOWN_PERMISSION_ACTIONS,
};
use harnesser_core::ports::{ApplyMode, ApplyReport};
use harnesser_core::OverlayKind;
use harnesser_core::{
    folders, util, validate_id, Core, Error, LockGuard, OverlayEntry, OverlayOrigin, Result,
};
use harnesser_opencode::{
    activity, context, estimate, overlay, packages, preview, prompt, prune, sources, tags, usage,
    verify,
};
use harnesser_store as activity_store;
use serde::Deserialize;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

pub const MAX_RULES: usize = 256;
pub const MAX_RESOURCE: usize = 256;
pub const MAX_ACTION: usize = 64;
pub const MAX_EDITOR_BYTES: usize = 256 * 1024;
pub const MAX_INSTALL_SOURCE: usize = 64 * 1024;
const SHELL_COMMAND_LIMIT: usize = 5_000;
const SHELL_CLUSTER_LIMIT: usize = 6;
const MAX_COMMAND_DESCRIPTION: usize = 200;

/// Replace filesystem path prefixes that could expose the local home layout,
/// and redact absolute path tokens in warning/doctor text.
fn safe_path_text(home: &Path, path: &Path) -> String {
    match path.strip_prefix(home) {
        Ok(rest) if rest.as_os_str().is_empty() => "~".to_string(),
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "<path>".to_string()),
    }
}

fn redact_paths(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    while at < text.len() {
        let ch = text[at..].chars().next().unwrap_or_default();
        if ch == '/' && path_boundary(text, at) {
            let mut end = at;
            while end < text.len() {
                let next = text[end..].chars().next().unwrap_or_default();
                if next.is_whitespace()
                    || matches!(next, '"' | '\'' | ')' | '(' | ',' | ';' | ']' | '}')
                {
                    break;
                }
                end += next.len_utf8();
            }
            let token = &text[at..end];
            let name = token
                .trim_end_matches('/')
                .rsplit('/')
                .next()
                .unwrap_or_default();
            if token.len() > 1 && !name.is_empty() {
                out.push_str("…/");
                out.push_str(name);
                at = end;
                continue;
            }
        }
        out.push(ch);
        at += ch.len_utf8();
    }
    out
}

fn path_boundary(text: &str, at: usize) -> bool {
    if at == 0 {
        return true;
    }
    let prev = text[..at].chars().next_back().unwrap_or_default();
    if !matches!(
        prev,
        ' ' | '\n' | '\t' | '(' | '[' | '{' | ':' | '=' | '>' | '"' | '\''
    ) {
        return false;
    }
    if prev == ':' && text[at..].starts_with("//") {
        return false;
    }
    let next = text[at + 1..].chars().next();
    !matches!(next, None | Some('/') | Some(' ') | Some('\t') | Some('\n'))
}

/// Profile list with the revision needed for optimistic edits.
pub fn profiles(core: &Core, folder: &Path) -> Result<Value> {
    let mut list = Vec::new();
    for summary in core.profiles()? {
        list.push(json!({
            "id": summary.id,
            "description": summary.description,
            "harness": summary.harness,
            "disabled": summary.disabled,
            "revision": core.profile_revision(&summary.id)?,
        }));
    }
    let linked = folders::find(&core.roots().config_dir, folder)?
        .map(|(_, id)| id)
        .filter(|id| core.profile(id).is_ok());
    Ok(json!({
        "default": linked,
        "folder": safe_path_text(&core.roots().home, folder),
        "profiles": list,
    }))
}

fn rules_json(profile: &Profile) -> Vec<Value> {
    profile
        .permissions
        .iter()
        .map(|rule| {
            json!({
                "action": rule.action,
                "resource": rule.resource,
                "effect": rule.effect.label(),
            })
        })
        .collect()
}

fn available_actions(profile: &Profile) -> Vec<Value> {
    let mut out: Vec<Value> = KNOWN_PERMISSION_ACTIONS
        .iter()
        .map(|known| json!({ "id": known.action, "label": known.label }))
        .collect();
    let mut custom: Vec<&str> = profile
        .permissions
        .iter()
        .map(|rule| rule.action.as_str())
        .filter(|action| {
            !KNOWN_PERMISSION_ACTIONS
                .iter()
                .any(|known| known.action == *action)
        })
        .collect();
    custom.sort_unstable();
    custom.dedup();
    for action in custom {
        out.push(json!({ "id": action, "label": action }));
    }
    out
}

fn warning_messages(report: &ApplyReport) -> Vec<String> {
    report
        .warnings
        .iter()
        .map(|warning| redact_paths(&warning.message))
        .collect()
}

fn counts_json(map: &BTreeMap<String, usage::Count>) -> Vec<Value> {
    let mut rows: Vec<(&String, &usage::Count)> = map.iter().collect();
    rows.sort_by(|(left_name, left), (right_name, right)| {
        right
            .calls
            .cmp(&left.calls)
            .then_with(|| left_name.cmp(right_name))
    });
    rows.into_iter()
        .map(|(name, count)| {
            json!({
                "name": name,
                "calls": count.calls,
                "failed": count.failed,
                "sessions": count.sessions,
                "typical_ms": count.typical_ms,
                "last": count.last,
            })
        })
        .collect()
}

fn merge_usage(
    ids: Vec<String>,
    observed: &BTreeMap<String, usage::Count>,
) -> BTreeMap<String, usage::Count> {
    let mut map = BTreeMap::new();
    for id in ids {
        map.insert(id, usage::Count::default());
    }
    for (id, count) in observed {
        map.insert(id.clone(), count.clone());
    }
    map
}

fn daily_totals(usage: &usage::Usage) -> Vec<u32> {
    let mut days = vec![0u32; usage.days as usize];
    for count in usage.tools.values() {
        for (index, calls) in count.days.iter().enumerate() {
            if let Some(day) = days.get_mut(index) {
                *day = day.saturating_add(*calls);
            }
        }
    }
    days
}

fn to_usage(counts: activity_store::Usage) -> usage::Usage {
    fn map_counts(map: BTreeMap<String, activity_store::Count>) -> BTreeMap<String, usage::Count> {
        map.into_iter()
            .map(|(name, count)| {
                (
                    name,
                    usage::Count {
                        calls: count.calls,
                        failed: count.failed,
                        sessions: count.sessions,
                        last: count.last,
                        days: count.days,
                        typical_ms: count.typical_ms,
                    },
                )
            })
            .collect()
    }
    usage::Usage {
        days: counts.days,
        calls: counts.calls,
        sessions: counts.sessions,
        tools: map_counts(counts.tools),
        code_mode: map_counts(counts.code_mode),
        skills: map_counts(counts.skills),
        agents: map_counts(counts.agents),
    }
}

struct ActivityView {
    counts: usage::Usage,
    own: Option<usage::ProfileUsage>,
    activity: Value,
    live: Value,
}

fn load_activity(
    core: &Core,
    id: &str,
    days: u64,
    now: u64,
    tags: &tags::Tags,
) -> (Option<ActivityView>, Option<String>) {
    let load = || -> Result<ActivityView> {
        let state_dir = &core.roots().state_dir;
        let mut store = activity_store::Store::open(&activity_store::path(state_dir))?;
        let database = usage::database(&core.roots().home);
        activity::sync_to_store(state_dir, &database, &mut store, now)?;
        let requested = days.clamp(1, 365);
        let asked_start = now.saturating_sub(requested * 86_400);
        let oldest = store.oldest_at(activity::HARNESS)?.unwrap_or(asked_start);
        let start = asked_start.max(oldest);
        let days_actual = now
            .saturating_sub(start)
            .div_ceil(86_400)
            .clamp(1, requested);
        let window_start = now.saturating_sub(days_actual * 86_400);
        let (counts, own) = if let Some(first) = tags.first(id) {
            let from = window_start.max(first);
            let own_days = now
                .saturating_sub(from)
                .div_ceil(86_400)
                .clamp(1, days_actual);
            let own_start = now.saturating_sub(own_days * 86_400);
            let mut counts =
                to_usage(store.usage(activity::HARNESS, id, own_start, own_days, now)?);
            counts.days = own_days;
            let parents = store.parent_map(activity::HARNESS)?;
            let sessions = tags
                .0
                .iter()
                .filter(|(session, list)| {
                    !parents.contains_key(*session)
                        && list
                            .iter()
                            .any(|(at, profile)| profile == id && *at >= from)
                })
                .count() as u64;
            let own = usage::ProfileUsage {
                usage: counts.clone(),
                first_tag: first,
                sessions,
            };
            (counts, Some(own))
        } else {
            (
                usage::Usage {
                    days: days_actual,
                    ..Default::default()
                },
                None,
            )
        };
        let since = now.saturating_sub(requested * 86_400);
        let activity =
            serde_json::to_value(store.latest_calls(activity::HARNESS, id, since, 100)?)?;
        let live = serde_json::to_value(store.live_calls(activity::HARNESS, id, 20)?)?;
        Ok(ActivityView {
            counts,
            own,
            activity,
            live,
        })
    };
    match load() {
        Ok(view) => (Some(view), None),
        Err(err) => (None, Some(redact_paths(&err.to_string()))),
    }
}

struct PromptMeasure {
    measured: context::Measurement,
    weight: estimate::Weight,
    skills: estimate::PluginSkills,
    mcp: Option<u64>,
}

fn prompt_measure(
    core: &Core,
    id: &str,
    profile: &Profile,
    inventory: &harnesser_core::domain::Inventory,
) -> Option<PromptMeasure> {
    let measured = context::load(core, id)?;
    let profiles = core.profiles().ok()?;
    let mut runs = Vec::new();
    for summary in profiles {
        let Some(other) = context::load(core, &summary.id) else {
            continue;
        };
        let Some(off) = other
            .disabled
            .clone()
            .or_else(|| core.profile(&summary.id).ok().map(|saved| saved.disabled))
        else {
            continue;
        };
        if let Ok(inv) = core.inventory_for(&summary.id) {
            runs.push((other, off, inv));
        }
    }
    let mcp = estimate::mcp_weight(runs.iter().map(|(m, off, inv)| (m, off, inv)));
    let skills = estimate::plugin_skills(profile, inventory);
    let before = measured
        .disabled
        .clone()
        .unwrap_or_else(|| profile.disabled.clone());
    let weight = estimate::weigh(&measured, &before, profile, inventory, &skills, mcp);
    Some(PromptMeasure {
        measured,
        weight,
        skills,
        mcp,
    })
}

fn prompt_and_alert(
    core: &Core,
    id: &str,
    profile: &Profile,
    inventory: &harnesser_core::domain::Inventory,
    own: Option<&usage::ProfileUsage>,
    now: u64,
) -> (Option<Value>, Option<prune::Prune>) {
    let Some(found) = prompt_measure(core, id, profile, inventory) else {
        return (None, None);
    };
    let prompt = Some(json!({
        "segments": found.weight.segments,
        "total": found.weight.total(),
        "estimated": found.weight.estimated,
        "change": found.weight.change,
        "measured_at": found.measured.measured_at,
    }));
    let alert = own.map(|own| {
        prune::prune(
            profile,
            inventory,
            &found.skills,
            found.mcp,
            found.weight.total(),
            own,
            now,
        )
    });
    (prompt, alert)
}

/// Everything the Overview, Agents and Activity views show for one profile.
pub fn snapshot(core: &Core, id: &str, days: u64, now: u64) -> Result<Value> {
    let days = days.clamp(1, 365);
    let (profile, revision) = core.profile_with_revision(id)?;
    let inventory = core.inventory_for(id)?;
    let tags = tags::load(&core.roots().state_dir);
    let (view, activity_error) = load_activity(core, id, days, now, &tags);
    let own_profile = view.as_ref().and_then(|view| view.own.clone());
    let (usage_json, activity, live) = match view {
        Some(view) => {
            let failed: u64 = view.counts.tools.values().map(|count| count.failed).sum();
            let agent_ids: Vec<String> = inventory
                .of_kind(ItemKind::Agent)
                .map(|item| item.id.clone())
                .collect();
            let agent_usage = merge_usage(agent_ids, &view.counts.agents);
            let mcp_ids: Vec<String> = inventory
                .of_kind(ItemKind::Mcp)
                .map(|item| item.id.clone())
                .collect();
            let mcps = view.counts.mcps(&mcp_ids);
            let usage_json = json!({
                "available": true,
                "days": view.counts.days,
                "calls": view.counts.calls,
                "sessions": view.counts.sessions,
                "failed": failed,
                "daily": daily_totals(&view.counts),
                "tools": counts_json(&view.counts.tools),
                "code_mode": counts_json(&view.counts.code_mode),
                "skills": counts_json(&view.counts.skills),
                "agents": counts_json(&view.counts.agents),
                "agent_usage": counts_json(&agent_usage),
                "mcps": counts_json(&mcps),
            });
            (usage_json, view.activity, view.live)
        }
        None => (
            json!({
                "available": false,
                "error": activity_error,
                "days": days,
                "calls": 0,
                "sessions": 0,
                "failed": 0,
                "daily": [],
                "tools": [],
                "code_mode": [],
                "skills": [],
                "agents": [],
                "agent_usage": [],
                "mcps": [],
            }),
            json!([]),
            json!([]),
        ),
    };

    let launch_counts = usage_json
        .get("agents")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let agents: Vec<Value> = inventory
        .of_kind(ItemKind::Agent)
        .map(|item| {
            let (mode, model) = harnesser_tui::agent_facts(item);
            let launches = launch_counts
                .iter()
                .find(|row| row.get("name").and_then(Value::as_str) == Some(item.id.as_str()));
            json!({
                "id": item.id,
                "description": item.description,
                "mode": mode,
                "source": item.source,
                "model": model,
                "enabled": !profile.item_disabled(item),
                "launches": launches.and_then(|row| row.get("calls")).and_then(Value::as_u64).unwrap_or(0),
                "failed_launches": launches.and_then(|row| row.get("failed")).and_then(Value::as_u64).unwrap_or(0),
            })
        })
        .collect();

    let (prompt, found_alert) =
        prompt_and_alert(core, id, &profile, &inventory, own_profile.as_ref(), now);
    let alert = found_alert.map(|found| {
        json!({
            "threshold": found.threshold,
            "share": found.share,
            "percent": found.percent(),
            "tokens": found.tokens,
            "days": found.days,
            "ready": found.ready,
            "fires": found.fires(),
            "collected_days": found.collected_days,
            "sessions": found.sessions,
            "items": found.items.iter().map(|(item, tokens)| {
                json!({ "id": item.id, "kind": item.kind, "tokens": tokens })
            }).collect::<Vec<_>>(),
        })
    });

    Ok(json!({
        "revision": revision,
        "profile": {
            "id": id,
            "description": profile.description,
            "harness": profile.harness,
        },
        "days": days,
        "prompt": prompt,
        "alert": alert,
        "usage": usage_json,
        "activity": activity,
        "live": live,
        "agents": agents,
        "rules": rules_json(&profile),
        "actions": available_actions(&profile),
    }))
}

/// Toggle one agent in the profile and apply it, rejecting stale revisions.
pub fn toggle_agent(
    core: &Core,
    profile: &str,
    revision: u64,
    agent: &str,
    disabled: bool,
) -> Result<Value> {
    let inventory = core.inventory_for(profile)?;
    let item = inventory
        .find(ItemKind::Agent, agent)
        .cloned()
        .ok_or_else(|| Error::InvalidInput(format!("unknown agent: {agent}")))?;
    let report = core.edit_profile(profile, revision, |saved| {
        saved.set_item_disabled(&item, disabled);
        Ok(())
    })?;
    let running = core.running_for(profile)?.is_some();
    let revision = core.profile_with_revision(profile)?.1;
    Ok(json!({
        "revision": revision,
        "enabled": !disabled,
        "applied": if running { "live" } else { "full" },
        "warnings": warning_messages(&report),
    }))
}

pub fn permissions(core: &Core, profile: &str) -> Result<Value> {
    let (saved, revision) = core.profile_with_revision(profile)?;
    let overlay_config = harnesser_tui::read_configs(&core.roots().overlay_dir(profile));
    let catalog_config = harnesser_tui::read_configs(&core.roots().opencode_config_dir);
    let actions = available_actions(&saved);
    let matrix: Vec<Value> = actions
        .iter()
        .map(|action| {
            let id = action["id"].as_str().unwrap_or_default();
            let label = action["label"].as_str().unwrap_or(id);
            let own = saved.permission_wildcard(id).map(|effect| effect.label());
            let inherited = harnesser_tui::inherited_effect(&overlay_config, &catalog_config, id);
            let effective = own.or(inherited.map(|(_, effect)| effect.label()));
            json!({
                "action": id,
                "label": label,
                "own": own,
                "inherited": inherited.map(|(layer, effect)| json!({
                    "layer": layer,
                    "effect": effect.label(),
                })),
                "effective": effective,
            })
        })
        .collect();
    Ok(json!({
        "profile": profile,
        "revision": revision,
        "rules": rules_json(&saved),
        "actions": actions,
        "matrix": matrix,
        "limits": { "max_rules": MAX_RULES, "max_resource": MAX_RESOURCE },
        "running": core.running_for(profile)?.is_some(),
    }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuleKey {
    pub action: String,
    pub resource: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuleSet {
    pub action: String,
    pub resource: String,
    pub effect: PermissionEffect,
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "lowercase", deny_unknown_fields)]
pub enum RuleEdit {
    Set {
        profile: String,
        revision: u64,
        #[serde(default)]
        original: Option<RuleKey>,
        rule: RuleSet,
    },
    Delete {
        profile: String,
        revision: u64,
        rule: RuleKey,
    },
}

fn clean_action(raw: &str) -> Result<String> {
    let action = raw.trim();
    if action.is_empty() || action.chars().count() > MAX_ACTION {
        return Err(Error::InvalidInput(format!(
            "action must be 1 to {MAX_ACTION} characters"
        )));
    }
    Ok(action.to_string())
}

fn clean_resource(raw: &str) -> Result<String> {
    let resource = raw.trim();
    if resource.is_empty() || resource.chars().count() > MAX_RESOURCE {
        return Err(Error::InvalidInput(format!(
            "resource must be 1 to {MAX_RESOURCE} characters"
        )));
    }
    if resource.chars().any(char::is_control) {
        return Err(Error::InvalidInput(
            "resource cannot contain control characters".into(),
        ));
    }
    Ok(resource.to_string())
}

fn known_or_existing(profile: &Profile, action: &str) -> bool {
    KNOWN_PERMISSION_ACTIONS
        .iter()
        .any(|known| known.action == action)
        || profile.permissions.iter().any(|rule| rule.action == action)
}

fn exists(profile: &Profile, action: &str, resource: &str) -> bool {
    profile
        .permissions
        .iter()
        .any(|rule| rule.action == action && rule.resource == resource)
}

/// Add, edit, move or delete one profile-wide permission rule, protected by
/// the profile revision and the existing profile lock.
pub fn apply_rule_edit(core: &Core, edit: RuleEdit) -> Result<Value> {
    let (profile_id, revision) = match &edit {
        RuleEdit::Set {
            profile, revision, ..
        }
        | RuleEdit::Delete {
            profile, revision, ..
        } => (profile.clone(), *revision),
    };
    let report = core.edit_profile(&profile_id, revision, |saved| match &edit {
        RuleEdit::Set { original, rule, .. } => {
            let action = clean_action(&rule.action)?;
            let resource = clean_resource(&rule.resource)?;
            if !known_or_existing(saved, &action) {
                return Err(Error::InvalidInput(format!("unknown action: {action}")));
            }
            if let Some(original) = original {
                let old_action = clean_action(&original.action)?;
                let old_resource = clean_resource(&original.resource)?;
                if !exists(saved, &old_action, &old_resource) {
                    return Err(Error::Conflict(
                        "the rule being edited no longer exists".into(),
                    ));
                }
                let target_changed = old_action != action || old_resource != resource;
                if target_changed {
                    if exists(saved, &action, &resource) {
                        return Err(Error::Conflict(
                            "a rule with that action and resource already exists".into(),
                        ));
                    }
                    let index = saved
                        .permissions
                        .iter()
                        .position(|stored| {
                            stored.action == old_action && stored.resource == old_resource
                        })
                        .ok_or_else(|| {
                            Error::Conflict("the rule being edited no longer exists".into())
                        })?;
                    saved.permissions.remove(index);
                    let moved = PermissionRule {
                        action: action.clone(),
                        resource: resource.clone(),
                        effect: rule.effect,
                    };
                    saved
                        .permissions
                        .insert(index.min(saved.permissions.len()), moved);
                } else {
                    saved.set_permission(&action, &resource, Some(rule.effect));
                }
            } else {
                saved.set_permission(&action, &resource, Some(rule.effect));
            }
            if saved.permissions.len() > MAX_RULES {
                return Err(Error::InvalidInput(format!(
                    "too many permission rules (max {MAX_RULES})"
                )));
            }
            Ok(())
        }
        RuleEdit::Delete { rule, .. } => {
            let action = clean_action(&rule.action)?;
            let resource = clean_resource(&rule.resource)?;
            if !exists(saved, &action, &resource) {
                return Err(Error::Conflict(
                    "the rule being deleted no longer exists".into(),
                ));
            }
            saved.set_permission(&action, &resource, None);
            Ok(())
        }
    })?;
    let (saved, revision) = core.profile_with_revision(&profile_id)?;
    let running = core.running_for(&profile_id)?.is_some();
    Ok(json!({
        "revision": revision,
        "rules": rules_json(&saved),
        "applied": if running { "live" } else { "full" },
        "warnings": warning_messages(&report),
    }))
}

// ---------------------------------------------------------------------------
// Phase 1: TUI controls in the browser
// ---------------------------------------------------------------------------

fn parse_item_kind(raw: &str) -> Result<ItemKind> {
    match raw {
        "agent" | "agents" => Ok(ItemKind::Agent),
        "command" | "commands" => Ok(ItemKind::Command),
        "skill" | "skills" => Ok(ItemKind::Skill),
        "plugin" | "plugins" => Ok(ItemKind::Plugin),
        "mcp" | "mcps" | "mcp-server" | "mcp-servers" => Ok(ItemKind::Mcp),
        "tool" | "tools" => Ok(ItemKind::Tool),
        _ => Err(Error::InvalidInput(format!("unknown item kind: {raw}"))),
    }
}

fn overlay_for_item(kind: ItemKind) -> Option<OverlayKind> {
    match kind {
        ItemKind::Agent => Some(OverlayKind::Agent),
        ItemKind::Command => Some(OverlayKind::Command),
        ItemKind::Skill => Some(OverlayKind::Skill),
        ItemKind::Plugin => Some(OverlayKind::Plugin),
        ItemKind::Mcp => Some(OverlayKind::Mcp),
        ItemKind::Tool => None,
    }
}

fn pick_text_file(path: &Path) -> Option<PathBuf> {
    if path.is_file() {
        return Some(path.to_path_buf());
    }
    for name in [
        "SKILL.md",
        "plugin.js",
        "index.js",
        "index.ts",
        "index.mjs",
        "server.js",
        "AGENTS.md",
    ] {
        let candidate = path.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn allowed_roots(core: &Core, profile: &str) -> Vec<PathBuf> {
    let roots = core.roots();
    [
        roots.opencode_config_dir.clone(),
        roots.overlay_dir(profile),
        core.inventory_for(profile)
            .map(|inventory| inventory.source_dir)
            .unwrap_or_else(|_| roots.opencode_config_dir.clone()),
    ]
    .into_iter()
    .filter_map(|root| fs::canonicalize(root).ok())
    .collect()
}

fn allowed_file(core: &Core, profile: &str, file: &Path) -> Option<PathBuf> {
    let canonical = fs::canonicalize(file).ok()?;
    let roots = allowed_roots(core, profile);
    roots
        .iter()
        .any(|root| canonical.starts_with(root))
        .then_some(canonical)
}

fn item_edit_target(
    core: &Core,
    profile: &str,
    item: &Item,
    inventory: &Inventory,
) -> Option<PathBuf> {
    // Overlay MCP entries all share <overlay>/mcp.json, so editing one row
    // would rewrite the whole shared file. Keep it in the terminal editor.
    if item.kind == ItemKind::Mcp && item.source == Source::Profile {
        return None;
    }
    let path = item.path.clone().or_else(|| {
        (item.kind == ItemKind::Plugin)
            .then(|| estimate::plugin_dir(item))
            .flatten()
    })?;
    let _ = inventory;
    let file = pick_text_file(&path)?;
    allowed_file(core, profile, &file)
}

fn overlay_edit_target(core: &Core, profile: &str, kind: OverlayKind, id: &str) -> Option<PathBuf> {
    // Every overlay MCP server shares mcp.json; edit it in the terminal.
    if kind == OverlayKind::Mcp {
        return None;
    }
    let entry = overlay::list(core, profile)
        .ok()?
        .into_iter()
        .find(|item| item.entry.kind == kind && item.entry.id == id)?;
    let file = pick_text_file(&entry.path)?;
    allowed_file(core, profile, &file)
}

fn secret_text(text: &str) -> bool {
    if text.contains("-----BEGIN") && text.contains("PRIVATE KEY-----") {
        return true;
    }
    const PREFIXES: &[&str] = &[
        "sk-",
        "ghp_",
        "gho_",
        "ghs_",
        "github_pat_",
        "glpat-",
        "xoxb-",
        "xoxp-",
        "AKIA",
        "AIza",
        "hf_",
        "eyJ",
    ];
    if text
        .split(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '-' || ch == '_'))
        .any(|token| PREFIXES.iter().any(|prefix| token.starts_with(prefix)))
    {
        return true;
    }
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Some(at) = trimmed.find(['=', ':']) else {
            continue;
        };
        let key = trimmed[..at]
            .trim_matches(|ch: char| !ch.is_ascii_alphanumeric() && !matches!(ch, '_' | '-' | '.'));
        let value = trimmed[at + 1..].trim();
        if key.is_empty() || value.is_empty() {
            continue;
        }
        let lower = key.to_ascii_lowercase();
        if lower.ends_with("tokens") && value.parse::<f64>().is_ok() {
            continue;
        }
        if harnesser_core::redact::is_secret(key)
            && !value.eq_ignore_ascii_case("false")
            && !value.eq_ignore_ascii_case("true")
        {
            return true;
        }
    }
    false
}

fn read_limited(path: &Path, context: &str, too_large: &str) -> Result<Vec<u8>> {
    use std::io::Read;
    let file = fs::File::open(path).map_err(|err| Error::io(context, err))?;
    let mut bytes = Vec::new();
    file.take(MAX_EDITOR_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|err| Error::io(context, err))?;
    if bytes.len() > MAX_EDITOR_BYTES {
        return Err(Error::InvalidInput(too_large.into()));
    }
    Ok(bytes)
}

fn value_has_secret(key: &str, value: &Value) -> bool {
    if harnesser_tui::holds_secret(key, value) {
        return true;
    }
    match value {
        Value::Object(map) => map.iter().any(|(key, value)| value_has_secret(key, value)),
        Value::Array(list) => list.iter().any(|value| value_has_secret(key, value)),
        Value::String(text) => secret_text(text),
        _ => false,
    }
}

fn text_has_secret(path: &Path, content: &str) -> bool {
    if secret_text(content) {
        return true;
    }
    let extension = path.extension().and_then(|ext| ext.to_str());
    if matches!(extension, Some("json" | "jsonc")) {
        if let Ok(value) = serde_json::from_str::<Value>(content) {
            return value_has_secret("", &value);
        }
        if let Ok(value) = serde_json::from_str::<Value>(&harnesser_core::jsonc::strip(content)) {
            return value_has_secret("", &value);
        }
    }
    false
}

fn hash_hex(bytes: &[u8]) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

fn apply_mode(core: &Core, profile: &str) -> Result<&'static str> {
    Ok(if core.running_for(profile)?.is_some() {
        "live"
    } else {
        "full"
    })
}

/// All inventory items with enable state, usage and whether their source can
/// be opened in the browser editor.
pub fn inventory_view(core: &Core, profile: &str) -> Result<Value> {
    let (saved, revision) = core.profile_with_revision(profile)?;
    let inventory = core.inventory_for(profile)?;
    let tags = tags::load(&core.roots().state_dir);
    let now = util::now_unix();
    let (view, _) = load_activity(core, profile, 30, now, &tags);
    let skills = estimate::plugin_skills(&saved, &inventory);
    let pins: BTreeSet<String> = saved.plugins.iter().map(|pin| pin.name.clone()).collect();
    let mut sections: BTreeMap<&'static str, Value> = BTreeMap::new();
    for kind in ItemKind::ALL {
        let count = inventory.of_kind(kind).count();
        let on = inventory
            .of_kind(kind)
            .filter(|item| !saved.item_disabled(item))
            .count();
        sections.insert(
            kind.key(),
            json!({
                "label": kind.label(),
                "singular": kind.singular(),
                "on": on,
                "total": count,
            }),
        );
    }
    let items: Vec<Value> = inventory
        .items
        .iter()
        .map(|item| {
            let used = view
                .as_ref()
                .and_then(|view| estimate::calls(item, &view.counts, &inventory, &skills))
                .map(|count| count.calls);
            json!({
                "id": item.id,
                "kind": item.kind.key(),
                "name": item.name,
                "description": item.description,
                "source": item.source,
                "enabled": !saved.item_disabled(item),
                "pinned": pins.contains(&item.name),
                "used": used,
                "editable": item_edit_target(core, profile, item, &inventory).is_some(),
            })
        })
        .collect();
    Ok(json!({
        "profile": profile,
        "revision": revision,
        "running": core.running_for(profile)?.is_some(),
        "sections": sections,
        "items": items,
    }))
}

fn inventory_item(core: &Core, profile: &str, kind: ItemKind, id: &str) -> Result<Item> {
    core.inventory_for(profile)?
        .find(kind, id)
        .cloned()
        .ok_or_else(|| Error::InvalidInput(format!("unknown {}: {id}", kind.singular())))
}

/// Turn any inventory item on or off in one profile.
pub fn toggle_item(
    core: &Core,
    profile: &str,
    revision: u64,
    kind: &str,
    id: &str,
    disabled: bool,
) -> Result<Value> {
    let kind = parse_item_kind(kind)?;
    validate_item_id(id)?;
    let inventory = core.inventory_for(profile)?;
    let item = inventory.find(kind, id).cloned();
    if item.is_none() && disabled {
        return Err(Error::InvalidInput(format!(
            "unknown {}: {id}",
            kind.singular()
        )));
    }
    let report = core.edit_profile(profile, revision, |saved| {
        if let Some(item) = &item {
            saved.set_item_disabled(item, disabled);
        } else if saved.disabled.get(kind).contains(id) {
            saved.disabled.set(kind, id, false);
        } else {
            return Err(Error::Conflict(format!(
                "{} {id} is not disabled",
                kind.singular()
            )));
        }
        Ok(())
    })?;
    Ok(json!({
        "revision": core.profile_with_revision(profile)?.1,
        "enabled": !disabled,
        "applied": apply_mode(core, profile)?,
        "warnings": warning_messages(&report),
    }))
}

fn validate_item_id(id: &str) -> Result<()> {
    if id.is_empty()
        || id == "."
        || id == ".."
        || id.len() > 200
        || id
            .chars()
            .any(|ch| ch.is_control() || ch == '/' || ch == '\\')
    {
        return Err(Error::InvalidInput("invalid item id".into()));
    }
    Ok(())
}

pub fn pin_plugin(
    core: &Core,
    profile: &str,
    revision: u64,
    plugin: &str,
    pin: bool,
) -> Result<Value> {
    validate_item_id(plugin)?;
    let inventory = core.inventory_for(profile)?;
    let item = inventory
        .find(ItemKind::Plugin, plugin)
        .cloned()
        .ok_or_else(|| Error::InvalidInput(format!("unknown plugin: {plugin}")))?;
    let (messages, report) = if pin {
        packages::pin_profile_checked(core, profile, revision, Some(&item.name))?
    } else {
        let mut messages = Vec::new();
        let report = core.edit_profile(profile, revision, |saved| {
            let before = saved.plugins.len();
            saved.plugins.retain(|one| one.name != item.name);
            messages.push(if saved.plugins.len() != before {
                format!("{} follows the installed version again", item.name)
            } else {
                format!("{} is not pinned", item.name)
            });
            Ok(())
        })?;
        (messages, report)
    };
    Ok(json!({
        "revision": core.profile_with_revision(profile)?.1,
        "applied": apply_mode(core, profile)?,
        "messages": messages,
        "warnings": warning_messages(&report),
    }))
}

pub fn remove_asset(
    core: &Core,
    profile: &str,
    revision: u64,
    kind: &str,
    id: &str,
) -> Result<Value> {
    let kind = parse_item_kind(kind)?;
    validate_item_id(id)?;
    let warnings: Vec<String> = {
        let _lock = LockGuard::acquire(&core.roots().lock_dir(), profile)?;
        let (_, current) = core.profile_with_revision(profile)?;
        if current != revision {
            return Err(Error::Conflict(format!(
                "profile {profile} changed since it was read"
            )));
        }
        let item = inventory_item(core, profile, kind, id)?;
        let warnings: Vec<String> = if item.source == Source::Profile {
            let overlay_kind = overlay_for_item(kind).ok_or_else(|| {
                Error::InvalidInput(format!(
                    "{} cannot be removed as an overlay",
                    kind.singular()
                ))
            })?;
            let report = overlay::remove(core, profile, overlay_kind, id)?;
            report
                .warnings
                .iter()
                .map(|w| redact_paths(&w.message))
                .collect()
        } else if matches!(kind, ItemKind::Plugin | ItemKind::Mcp) {
            let report = core.remove(kind, id)?;
            report
                .warnings
                .iter()
                .map(|w| redact_paths(&w.message))
                .collect()
        } else {
            return Err(Error::InvalidInput(format!(
                "only plugins, MCP servers or profile overlay assets can be removed; turn {} off instead",
                kind.singular()
            )));
        };
        drop(_lock);
        warnings
    };
    let applied = apply_mode(core, profile)?;
    core.apply(
        profile,
        None,
        if applied == "live" {
            ApplyMode::Live
        } else {
            ApplyMode::Full
        },
    )?;
    Ok(json!({
        "revision": core.profile_with_revision(profile)?.1,
        "applied": applied,
        "removed": id,
        "warnings": warnings,
    }))
}

fn setting_group(defs: &[harnesser_tui::SettingDef], key: &str) -> String {
    defs.iter()
        .find(|def| def.key == key)
        .map_or("Other".to_string(), |def| def.group.to_string())
}

fn safe_setting_value(key: &str, value: Option<&Value>) -> (Value, bool) {
    match value {
        Some(value) if value_has_secret(key, value) => (Value::Null, true),
        Some(value) => (value.clone(), false),
        None => (Value::Null, false),
    }
}

/// Settings with effective values and provenance. Values that look like
/// secrets are withheld from the browser.
pub fn settings_view(core: &Core, profile: &str, agent: Option<&str>) -> Result<Value> {
    let (saved, revision) = core.profile_with_revision(profile)?;
    let inventory = core.inventory_for(profile)?;
    let overlay_config = harnesser_tui::read_configs(&core.roots().overlay_dir(profile));
    let catalog_config = harnesser_tui::read_configs(&core.roots().opencode_config_dir);
    let (rows, defs, agent_name) = match agent {
        Some(agent) => {
            inventory
                .find(ItemKind::Agent, agent)
                .ok_or_else(|| Error::InvalidInput(format!("unknown agent: {agent}")))?;
            (
                harnesser_tui::agent_settings_for(
                    &saved,
                    &inventory,
                    &overlay_config,
                    &catalog_config,
                    agent,
                ),
                harnesser_tui::AGENT_SETTINGS,
                Some(agent.to_string()),
            )
        }
        None => (
            harnesser_tui::settings_for(&saved, &overlay_config, &catalog_config),
            harnesser_tui::SETTINGS,
            None,
        ),
    };
    let rows: Vec<Value> = rows
        .iter()
        .map(|row| {
            let (kind, choices) = match row.values {
                harnesser_tui::Values::Bool(_) => ("bool", json!([])),
                harnesser_tui::Values::Choice(values) => ("choice", json!(values)),
                harnesser_tui::Values::Free => ("free", json!([])),
            };
            let (own, own_hidden) = safe_setting_value(&row.key, row.own.as_ref());
            let (inherited, inherited_hidden) =
                safe_setting_value(&row.key, row.inherited.as_ref().map(|(_, value)| value));
            json!({
                "key": row.key,
                "label": row.label,
                "about": row.about,
                "group": setting_group(defs, &row.key),
                "kind": kind,
                "choices": choices,
                "own": own,
                "own_set": row.own.is_some(),
                "own_hidden": own_hidden,
                "inherited": inherited,
                "inherited_hidden": inherited_hidden,
                "inherited_layer": row.inherited.as_ref().map(|(layer, _)| *layer),
            })
        })
        .collect();
    Ok(json!({
        "profile": profile,
        "revision": revision,
        "agent": agent_name,
        "rows": rows,
    }))
}

fn map_put(map: &mut Map<String, Value>, parts: &[&str], value: Value) -> Result<()> {
    if parts.len() == 1 {
        map.insert(parts[0].to_string(), value);
        return Ok(());
    }
    let entry = map
        .entry(parts[0].to_string())
        .or_insert_with(|| Value::Object(Map::new()));
    let Value::Object(next) = entry else {
        return Err(Error::InvalidInput(format!(
            "{} is not an object",
            parts[0]
        )));
    };
    map_put(next, &parts[1..], value)
}

fn map_remove(map: &mut Map<String, Value>, parts: &[&str]) -> bool {
    if parts.len() == 1 {
        return map.remove(parts[0]).is_some();
    }
    let Some(Value::Object(next)) = map.get_mut(parts[0]) else {
        return false;
    };
    let removed = map_remove(next, &parts[1..]);
    if removed && next.is_empty() {
        map.remove(parts[0]);
    }
    removed
}

pub fn set_setting(
    core: &Core,
    profile: &str,
    revision: u64,
    agent: Option<&str>,
    key: &str,
    raw: Option<&str>,
    remove: bool,
) -> Result<Value> {
    let key = key.trim();
    let parts: Vec<&str> = key.split('.').collect();
    if key.is_empty()
        || key.len() > 128
        || parts
            .iter()
            .any(|part| part.is_empty() || part.chars().any(char::is_control))
    {
        return Err(Error::InvalidInput("invalid setting key".into()));
    }
    let value = if remove {
        None
    } else {
        let raw = raw.ok_or_else(|| Error::InvalidInput("missing setting value".into()))?;
        let value = harnesser_tui::typed_value(parts.last().copied().unwrap_or(key), raw);
        if value_has_secret(parts.last().copied().unwrap_or(key), &value) {
            return Err(Error::InvalidInput(
                "secret-looking settings cannot be set from the browser".into(),
            ));
        }
        Some(value)
    };
    if let Some(agent) = agent {
        inventory_item(core, profile, ItemKind::Agent, agent)?;
    }
    let report = core.edit_profile(profile, revision, |saved| match agent {
        None => match value {
            Some(value) => map_put(&mut saved.settings, &parts, value),
            None => {
                if !map_remove(&mut saved.settings, &parts) {
                    return Err(Error::Conflict(format!(
                        "setting {key} is not set in profile {profile}"
                    )));
                }
                Ok(())
            }
        },
        Some(agent) => {
            if remove {
                let removed = match saved.agents.get_mut(agent) {
                    Some(Value::Object(map)) => {
                        let removed = map_remove(map, &parts);
                        if map.is_empty() {
                            saved.agents.remove(agent);
                        }
                        removed
                    }
                    Some(_) => {
                        return Err(Error::InvalidInput(format!(
                            "the {agent} override is not an object"
                        )))
                    }
                    None => false,
                };
                if !removed {
                    return Err(Error::Conflict(format!(
                        "setting {key} is not set for agent {agent}"
                    )));
                }
                return Ok(());
            }
            let entry = saved
                .agents
                .entry(agent.to_string())
                .or_insert_with(|| Value::Object(Map::new()));
            let Value::Object(map) = entry else {
                return Err(Error::InvalidInput(format!(
                    "the {agent} override is not an object"
                )));
            };
            map_put(map, &parts, value.unwrap_or(Value::Null))
        }
    })?;
    Ok(json!({
        "revision": core.profile_with_revision(profile)?.1,
        "applied": apply_mode(core, profile)?,
        "warnings": warning_messages(&report),
    }))
}

fn editor_target(
    core: &Core,
    profile: &str,
    target: &str,
    kind: Option<&str>,
    id: Option<&str>,
) -> Result<(PathBuf, String, u64)> {
    match target {
        "profile" => {
            let (_, revision) = core.profile_with_revision(profile)?;
            let path = core.roots().profiles_dir.join(format!("{profile}.json"));
            Ok((path, format!("profiles/{profile}.json"), revision))
        }
        "overlay" => {
            let (_, revision) = core.profile_with_revision(profile)?;
            let kind = kind.ok_or_else(|| Error::InvalidInput("missing overlay kind".into()))?;
            let id = id.ok_or_else(|| Error::InvalidInput("missing overlay id".into()))?;
            let overlay_kind = OverlayKind::parse(kind)
                .ok_or_else(|| Error::InvalidInput(format!("unknown overlay kind: {kind}")))?;
            validate_item_id(id)?;
            let path = overlay_edit_target(core, profile, overlay_kind, id).ok_or_else(|| {
                Error::InvalidInput("no editable file for that overlay asset".into())
            })?;
            Ok((path, format!("{kind}/{id}"), revision))
        }
        "asset" => {
            let (_, revision) = core.profile_with_revision(profile)?;
            let kind = kind.ok_or_else(|| Error::InvalidInput("missing asset kind".into()))?;
            let id = id.ok_or_else(|| Error::InvalidInput("missing asset id".into()))?;
            let kind = parse_item_kind(kind)?;
            validate_item_id(id)?;
            let inventory = core.inventory_for(profile)?;
            let item = inventory
                .find(kind, id)
                .cloned()
                .ok_or_else(|| Error::InvalidInput(format!("unknown {}: {id}", kind.singular())))?;
            let path = item_edit_target(core, profile, &item, &inventory)
                .ok_or_else(|| Error::InvalidInput("no editable source for this item".into()))?;
            Ok((path, format!("{}: {}", kind.singular(), item.id), revision))
        }
        "prompt" => {
            let (_, revision) = core.profile_with_revision(profile)?;
            let key = id.ok_or_else(|| Error::InvalidInput("missing prompt file key".into()))?;
            let file = prompt_file_by_key(core, profile, key)
                .ok_or_else(|| Error::InvalidInput("unknown prompt file".into()))?;
            if prompt_file_edit_target(core, profile, &file) != Some("prompt") {
                return Err(Error::InvalidInput(
                    "this prompt file is read-only here".into(),
                ));
            }
            let path = fs::canonicalize(&file.path)
                .map_err(|err| Error::io("read prompt file path", err))?;
            Ok((path, format!("{} · {}", file.name, file.note), revision))
        }
        _ => Err(Error::InvalidInput("unknown editor target".into())),
    }
}

/// Read an allowed text file into the browser editor.
pub fn editor_read(
    core: &Core,
    profile: &str,
    target: &str,
    kind: Option<&str>,
    id: Option<&str>,
) -> Result<Value> {
    let (path, label, revision) = editor_target(core, profile, target, kind, id)?;
    let bytes = read_limited(
        &path,
        "read editor file",
        "file is too large for the browser editor",
    )?;
    if bytes.contains(&0) {
        return Err(Error::InvalidInput(
            "binary files cannot be edited here".into(),
        ));
    }
    let content = String::from_utf8(bytes.clone())
        .map_err(|_| Error::InvalidInput("file is not text".into()))?;
    if text_has_secret(&path, &content) {
        return Err(Error::InvalidInput(
            "this file may contain a secret; edit it in your terminal editor".into(),
        ));
    }
    Ok(json!({
        "profile": profile,
        "revision": revision,
        "target": target,
        "kind": kind,
        "id": id,
        "label": label,
        "hash": hash_hex(&bytes),
        "content": content,
    }))
}

#[allow(clippy::too_many_arguments)]
pub fn editor_save(
    core: &Core,
    profile: &str,
    revision: u64,
    target: &str,
    kind: Option<&str>,
    id: Option<&str>,
    hash: &str,
    content: &str,
) -> Result<Value> {
    if content.len() > MAX_EDITOR_BYTES {
        return Err(Error::InvalidInput(
            "file is too large for the browser editor".into(),
        ));
    }
    if content.as_bytes().contains(&0) {
        return Err(Error::InvalidInput(
            "binary files cannot be edited here".into(),
        ));
    }
    let report = match target {
        "profile" => {
            let current = core.profile_with_revision(profile)?;
            if current.1 != revision {
                return Err(Error::Conflict(format!(
                    "profile {profile} changed since it was read"
                )));
            }
            let value: Value = serde_json::from_str(content)
                .map_err(|err| Error::InvalidInput(format!("invalid profile JSON: {err}")))?;
            if value_has_secret("", &value) {
                return Err(Error::InvalidInput(
                    "this profile may contain a secret; edit it in your terminal editor".into(),
                ));
            }
            let edited: Profile = serde_json::from_str(content)
                .map_err(|err| Error::InvalidInput(format!("invalid profile: {err}")))?;
            let path = core.roots().profiles_dir.join(format!("{profile}.json"));
            core.edit_profile(profile, revision, |saved| {
                let bytes = fs::read(&path).map_err(|err| Error::io("read profile file", err))?;
                if hash_hex(&bytes) != hash {
                    return Err(Error::Conflict("the profile file changed on disk".into()));
                }
                let pins = saved.plugins.clone();
                let mut next = edited.clone();
                next.plugins = pins;
                *saved = next;
                Ok(())
            })?
        }
        "overlay" | "asset" | "prompt" => {
            let report = {
                let _lock = LockGuard::acquire(&core.roots().lock_dir(), profile)?;
                let (_, current) = core.profile_with_revision(profile)?;
                if current != revision {
                    return Err(Error::Conflict(format!(
                        "profile {profile} changed since it was read"
                    )));
                }
                let (path, _label, _) = editor_target(core, profile, target, kind, id)?;
                if text_has_secret(&path, content) {
                    return Err(Error::InvalidInput(
                        "this file may contain a secret; edit it in your terminal editor".into(),
                    ));
                }
                let bytes = fs::read(&path).map_err(|err| Error::io("read editor file", err))?;
                if hash_hex(&bytes) != hash {
                    return Err(Error::Conflict("the file changed on disk".into()));
                }
                let mode = fs::metadata(&path)
                    .map(|meta| {
                        #[cfg(unix)]
                        {
                            use std::os::unix::fs::PermissionsExt;
                            meta.permissions().mode() & 0o777
                        }
                        #[cfg(not(unix))]
                        {
                            let _ = meta;
                            0o644
                        }
                    })
                    .unwrap_or(0o644);
                util::atomic_write(&path, content.as_bytes(), mode)?;
                drop(_lock);
                let mode = if core.running_for(profile)?.is_some() {
                    ApplyMode::Live
                } else {
                    ApplyMode::Full
                };
                core.apply(profile, None, mode)?
            };
            report
        }
        _ => return Err(Error::InvalidInput("unknown editor target".into())),
    };
    Ok(json!({
        "revision": core.profile_with_revision(profile)?.1,
        "applied": apply_mode(core, profile)?,
        "warnings": warning_messages(&report),
    }))
}

/// Current profile customizations relative to defaults and the catalog.
pub fn changes_view(core: &Core, profile: &str) -> Result<Value> {
    let (saved, revision) = core.profile_with_revision(profile)?;
    let inventory = core.inventory_for(profile)?;
    let overlay_config = harnesser_tui::read_configs(&core.roots().overlay_dir(profile));
    let catalog_config = harnesser_tui::read_configs(&core.roots().opencode_config_dir);

    let mut disabled = Vec::new();
    for kind in ItemKind::ALL {
        for id in saved.disabled.get(kind) {
            let item = inventory.find(kind, id);
            disabled.push(json!({
                "kind": kind.key(),
                "kind_label": kind.label(),
                "id": id,
                "name": item.map(|item| item.name.clone()).unwrap_or_else(|| id.clone()),
                "description": item.map(|item| item.description.clone()).unwrap_or_default(),
            }));
        }
    }

    let setting_kind = |values: harnesser_tui::Values| match values {
        harnesser_tui::Values::Bool(_) => "bool",
        harnesser_tui::Values::Choice(_) => "choice",
        harnesser_tui::Values::Free => "free",
    };
    let mut settings = Vec::new();
    for row in harnesser_tui::settings_for(&saved, &overlay_config, &catalog_config) {
        if row.own.is_none() {
            continue;
        }
        let (own, hidden) = safe_setting_value(&row.key, row.own.as_ref());
        settings.push(json!({
            "scope": "profile",
            "agent": null,
            "key": row.key,
            "label": row.label,
            "about": row.about,
            "group": setting_group(harnesser_tui::SETTINGS, &row.key),
            "kind": setting_kind(row.values),
            "value": own,
            "hidden": hidden,
        }));
    }
    for agent in saved.agents.keys() {
        for row in harnesser_tui::agent_settings_for(
            &saved,
            &inventory,
            &overlay_config,
            &catalog_config,
            agent,
        ) {
            if row.own.is_none() {
                continue;
            }
            let (own, hidden) = safe_setting_value(&row.key, row.own.as_ref());
            settings.push(json!({
                "scope": "agent",
                "agent": agent,
                "key": row.key,
                "label": row.label,
                "about": row.about,
                "group": setting_group(harnesser_tui::AGENT_SETTINGS, &row.key),
                "kind": setting_kind(row.values),
                "value": own,
                "hidden": hidden,
            }));
        }
    }

    let permissions: Vec<Value> = saved
        .permissions
        .iter()
        .map(|rule| {
            json!({
                "action": rule.action,
                "action_label": harnesser_tui::action_label(&rule.action),
                "resource": rule.resource,
                "effect": rule.effect.label(),
            })
        })
        .collect();
    let keep: Vec<&String> = saved.usage.keep.iter().collect();
    let overlay_items: Vec<Value> = overlay::list(core, profile)?
        .into_iter()
        .map(|item| {
            json!({
                "kind": item.entry.kind.key(),
                "kind_label": item.entry.kind.label(),
                "id": item.entry.id,
                "origin": item.entry.source.label(),
                "version": item.entry.version,
                "exists": item.exists,
            })
        })
        .collect();
    let pins: Vec<Value> = saved
        .plugins
        .iter()
        .map(|pin| {
            json!({
                "name": pin.name,
                "spec": pin.spec,
                "version": pin.version,
            })
        })
        .collect();
    let here = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let folder_linked = folders::find(&core.roots().config_dir, &here)?
        .map(|(_, id)| id == profile)
        .unwrap_or(false);
    let total = disabled.len()
        + settings.len()
        + permissions.len()
        + keep.len()
        + usize::from(saved.usage.alert_percent.is_some())
        + overlay_items.len()
        + pins.len()
        + usize::from(folder_linked);
    Ok(json!({
        "profile": profile,
        "revision": revision,
        "disabled": disabled,
        "settings": settings,
        "permissions": permissions,
        "keep": keep,
        "alert_percent": saved.usage.alert_percent,
        "default_alert_percent": harnesser_core::UsagePrefs::DEFAULT_PERCENT,
        "overlay": overlay_items,
        "pins": pins,
        "folder_linked": folder_linked,
        "total": total,
    }))
}

pub fn overlay_view(core: &Core, profile: &str) -> Result<Value> {
    let (_, revision) = core.profile_with_revision(profile)?;
    let items: Vec<Value> = overlay::list(core, profile)?
        .into_iter()
        .map(|item| {
            let editable =
                overlay_edit_target(core, profile, item.entry.kind, &item.entry.id).is_some();
            json!({
                "kind": item.entry.kind.key(),
                "kind_label": item.entry.kind.label(),
                "id": item.entry.id,
                "origin": item.entry.source.label(),
                "version": item.entry.version,
                "exists": item.exists,
                "editable": editable,
            })
        })
        .collect();
    Ok(json!({ "profile": profile, "revision": revision, "items": items }))
}

pub fn overlay_remove(
    core: &Core,
    profile: &str,
    revision: u64,
    kind: &str,
    id: &str,
) -> Result<Value> {
    let overlay_kind = OverlayKind::parse(kind)
        .ok_or_else(|| Error::InvalidInput(format!("unknown overlay kind: {kind}")))?;
    validate_item_id(id)?;
    let warnings = {
        let _lock = LockGuard::acquire(&core.roots().lock_dir(), profile)?;
        let (_, current) = core.profile_with_revision(profile)?;
        if current != revision {
            return Err(Error::Conflict(format!(
                "profile {profile} changed since it was read"
            )));
        }
        let report = overlay::remove(core, profile, overlay_kind, id)?;
        let warnings: Vec<String> = report
            .warnings
            .iter()
            .map(|w| redact_paths(&w.message))
            .collect();
        drop(_lock);
        warnings
    };
    let applied = apply_mode(core, profile)?;
    core.apply(
        profile,
        None,
        if applied == "live" {
            ApplyMode::Live
        } else {
            ApplyMode::Full
        },
    )?;
    Ok(json!({
        "revision": core.profile_with_revision(profile)?.1,
        "applied": applied,
        "removed": id,
        "warnings": warnings,
    }))
}

pub fn doctor_view(core: &Core, profile: &str) -> Result<Value> {
    core.profile(profile)?;
    let mut report = core.doctor(Some(profile))?;
    for issue in &mut report.issues {
        issue.message = redact_paths(&issue.message);
    }
    Ok(json!({ "profile": profile, "ok": report.ok, "issues": report.issues }))
}

pub fn clone_profile_action(
    core: &Core,
    source: &str,
    revision: u64,
    new_id: &str,
) -> Result<Value> {
    core.clone_profile_checked(source, revision, new_id)?;
    Ok(json!({ "profile": new_id, "revision": core.profile_with_revision(new_id)?.1 }))
}

pub fn rename_profile_action(core: &Core, old: &str, revision: u64, new_id: &str) -> Result<Value> {
    core.rename_profile_checked(old, revision, new_id)?;
    Ok(json!({ "profile": new_id, "revision": core.profile_with_revision(new_id)?.1 }))
}

pub fn delete_profile_action(core: &Core, profile: &str, revision: u64) -> Result<Value> {
    core.delete_profile_checked(profile, revision)?;
    Ok(json!({ "deleted": profile }))
}

pub fn folder_link_action(
    core: &Core,
    profile: &str,
    action: &str,
    folder: &Path,
) -> Result<Value> {
    validate_id(profile)?;
    core.profile(profile)?;
    let here = fs::canonicalize(folder).unwrap_or_else(|_| folder.to_path_buf());
    match action {
        "link" => folders::set(&core.roots().config_dir, &here, Some(profile))?,
        "unlink" => folders::set(&core.roots().config_dir, &here, None)?,
        _ => return Err(Error::InvalidInput("action must be link or unlink".into())),
    }
    let linked = folders::find(&core.roots().config_dir, &here)?
        .map(|(_, id)| id)
        .filter(|id| core.profile(id).is_ok());
    Ok(json!({
        "folder": safe_path_text(&core.roots().home, &here),
        "linked": linked,
    }))
}

fn finish_shell_token(token: &mut String, has: &mut bool, tokens: &mut Vec<String>) {
    if *has {
        tokens.push(std::mem::take(token));
        *has = false;
    }
}

fn finish_shell_segment(tokens: &mut Vec<String>, segments: &mut Vec<Vec<String>>) {
    if !tokens.is_empty() {
        segments.push(std::mem::take(tokens));
    }
}

/// Split a shell command into simple word segments. This is only for
/// grouping recorded commands, never executed.
fn shell_segments(input: &str) -> Vec<Vec<String>> {
    let mut segments = Vec::new();
    let mut tokens = Vec::new();
    let mut token = String::new();
    let mut has = false;
    let mut quote: Option<char> = None;
    let mut escape = false;
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        if escape {
            token.push(ch);
            has = true;
            escape = false;
            continue;
        }
        if quote == Some('\'') {
            if ch == '\'' {
                quote = None;
            } else {
                token.push(ch);
            }
            has = true;
            continue;
        }
        if quote == Some('"') {
            if ch == '"' {
                quote = None;
            } else if ch == '\\' {
                escape = true;
            } else {
                token.push(ch);
            }
            has = true;
            continue;
        }
        match ch {
            '\\' => {
                escape = true;
                has = true;
            }
            '\'' | '"' => {
                quote = Some(ch);
                has = true;
            }
            ';' | '\n' | '\r' | '&' | '|' => {
                if matches!(ch, '&' | '|') && chars.peek() == Some(&ch) {
                    chars.next();
                }
                finish_shell_token(&mut token, &mut has, &mut tokens);
                finish_shell_segment(&mut tokens, &mut segments);
            }
            ch if ch.is_whitespace() => {
                finish_shell_token(&mut token, &mut has, &mut tokens);
            }
            _ => {
                token.push(ch);
                has = true;
            }
        }
    }
    finish_shell_token(&mut token, &mut has, &mut tokens);
    finish_shell_segment(&mut tokens, &mut segments);
    segments
}

fn is_env_assignment(token: &str) -> bool {
    let Some((key, _)) = token.split_once('=') else {
        return false;
    };
    let mut chars = key.chars();
    chars
        .next()
        .is_some_and(|ch| ch.is_ascii_alphabetic() || ch == '_')
        && chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
}

fn shell_command_words(input: &str) -> Vec<String> {
    let segments = shell_segments(input);
    let is_preamble = |token: &str| {
        matches!(
            token.rsplit('/').next().unwrap_or(token),
            "cd" | "pushd" | "popd" | "export" | "set" | "source" | "." | "ulimit" | "umask"
        )
    };
    let mut tokens = segments
        .iter()
        .find(|segment| segment.first().is_some_and(|token| !is_preamble(token)))
        .or_else(|| segments.first())
        .cloned()
        .unwrap_or_default();
    while tokens.first().is_some_and(|first| {
        is_env_assignment(first)
            || matches!(
                first.as_str(),
                "sudo" | "env" | "command" | "time" | "nohup" | "nice"
            )
    }) {
        tokens.remove(0);
    }
    tokens
}

fn shell_word(token: &str) -> bool {
    !token.is_empty()
        && !token.starts_with('-')
        && token
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.' | ':'))
}

/// Group heading for one shell command: executable plus a known subcommand.
fn shell_cluster_key(input: &str) -> String {
    let tokens = shell_command_words(input);
    let Some(first) = tokens.first() else {
        return String::new();
    };
    let executable = first.rsplit('/').next().unwrap_or(first);
    if executable.is_empty() {
        return String::new();
    }
    let mut words = vec![executable.to_string()];
    let second = tokens.get(1).filter(|token| shell_word(token));
    match executable {
        "cargo" | "git" | "rustup" | "kubectl" | "helm" | "terraform" | "go" | "gh" | "harn"
        | "nix" | "systemctl" | "just" | "make" | "opencode" => {
            if let Some(second) = second {
                words.push(second.clone());
            }
        }
        "docker" | "podman" => {
            if let Some(second) = second {
                words.push(second.clone());
                if second == "compose" {
                    if let Some(third) = tokens.get(2).filter(|token| shell_word(token)) {
                        words.push(third.clone());
                    }
                }
            }
        }
        "npm" | "pnpm" | "yarn" | "bun" => {
            if let Some(second) = second {
                words.push(second.clone());
                if matches!(second.as_str(), "run" | "exec" | "dlx") {
                    if let Some(third) = tokens.get(2).filter(|token| shell_word(token)) {
                        words.push(third.clone());
                    }
                }
            }
        }
        "uv" => {
            if let Some(second) = second {
                words.push(second.clone());
                if second == "run" {
                    if let Some(third) = tokens.get(2).filter(|token| shell_word(token)) {
                        words.push(third.clone());
                    }
                }
            }
        }
        _ => {}
    }
    words.join(" ")
}

fn collapse_command_text(input: &str) -> String {
    input.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn shell_commands_json(calls: &[activity_store::ShellCall]) -> Value {
    #[derive(Default)]
    struct Acc {
        runs: u64,
        failed: u64,
        last: u64,
        sessions: BTreeSet<String>,
        variants: BTreeMap<String, u64>,
    }
    let mut clusters: BTreeMap<String, Acc> = BTreeMap::new();
    for call in calls {
        let command = collapse_command_text(&call.input);
        if command.is_empty() {
            continue;
        }
        let key = shell_cluster_key(&command);
        if key.is_empty() {
            continue;
        }
        let acc = clusters.entry(key).or_default();
        acc.runs += 1;
        if call.status == "error" {
            acc.failed += 1;
        }
        acc.last = acc.last.max(call.at);
        if !call.session_id.is_empty() {
            acc.sessions.insert(call.session_id.clone());
        }
        *acc.variants.entry(command).or_insert(0) += 1;
    }
    let total = clusters.len();
    let mut ordered: Vec<(String, Acc)> = clusters.into_iter().collect();
    ordered.sort_by(|(key_a, a), (key_b, b)| {
        b.runs
            .cmp(&a.runs)
            .then_with(|| b.last.cmp(&a.last))
            .then_with(|| key_a.cmp(key_b))
    });
    let clusters: Vec<Value> = ordered
        .into_iter()
        .take(SHELL_CLUSTER_LIMIT)
        .map(|(key, acc)| {
            let sessions = acc.sessions.len();
            let failed = acc.failed;
            let runs = acc.runs;
            let last = acc.last;
            let variants = acc.variants.len();
            let mut exact: Vec<(String, u64)> = acc.variants.into_iter().collect();
            exact.sort_by(|(cmd_a, runs_a), (cmd_b, runs_b)| {
                runs_b.cmp(runs_a).then_with(|| cmd_a.cmp(cmd_b))
            });
            let top = exact
                .first()
                .map(|(command, _)| command.clone())
                .unwrap_or_else(|| key.clone());
            let samples: Vec<Value> = exact
                .into_iter()
                .take(3)
                .map(|(command, runs)| json!({"command": command, "runs": runs}))
                .collect();
            json!({
                "key": key,
                "runs": runs,
                "failed": failed,
                "sessions": sessions,
                "last": last,
                "variants": variants,
                "top": top,
                "samples": samples,
            })
        })
        .collect();
    json!({
        "analyzed": calls.len(),
        "truncated": calls.len() >= SHELL_COMMAND_LIMIT,
        "clusters_total": total,
        "clusters": clusters,
    })
}

fn validate_command_name(name: &str) -> Result<()> {
    let valid = !name.is_empty()
        && name.len() <= 64
        && name
            .chars()
            .next()
            .is_some_and(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit())
        && name
            .chars()
            .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || matches!(ch, '-' | '_'));
    if valid {
        Ok(())
    } else {
        Err(Error::InvalidInput(
            "command name must be 1 to 64 lowercase letters, digits, '-' or '_'".into(),
        ))
    }
}

/// Save a drafted OpenCode command as a new profile overlay asset.
pub fn create_command(
    core: &Core,
    profile: &str,
    revision: u64,
    name: &str,
    description: &str,
    body: &str,
) -> Result<Value> {
    validate_id(profile)?;
    core.profile(profile)?;
    let name = name.trim();
    validate_command_name(name)?;
    let description = description.trim();
    if description.is_empty()
        || description.len() > MAX_COMMAND_DESCRIPTION
        || description.chars().any(char::is_control)
    {
        return Err(Error::InvalidInput(format!(
            "command description must be 1 to {MAX_COMMAND_DESCRIPTION} characters on one line"
        )));
    }
    if body.len() > MAX_EDITOR_BYTES {
        return Err(Error::InvalidInput(
            "command body is too large for the browser editor".into(),
        ));
    }
    if body.as_bytes().contains(&0) {
        return Err(Error::InvalidInput(
            "binary commands cannot be saved here".into(),
        ));
    }
    let body = body.trim_end();
    if body.trim().is_empty() {
        return Err(Error::InvalidInput("command body is empty".into()));
    }
    let quoted_description = serde_json::to_string(description)
        .map_err(|err| Error::InvalidInput(format!("invalid description: {err}")))?;
    let content = format!("---\ndescription: {quoted_description}\n---\n{body}\n");
    if text_has_secret(Path::new("command.md"), &content) {
        return Err(Error::InvalidInput(
            "this command may contain a secret; edit it in your terminal editor".into(),
        ));
    }
    let inventory = core.inventory_for(profile)?;
    if inventory.find(ItemKind::Command, name).is_some() {
        return Err(Error::InvalidInput(format!(
            "command {name} already exists; choose another name"
        )));
    }
    let dir = core.roots().overlay_dir(profile);
    let target = dir.join("commands").join(format!("{name}.md"));
    {
        let _lock = LockGuard::acquire(&core.roots().lock_dir(), profile)?;
        let (_, current) = core.profile_with_revision(profile)?;
        if current != revision {
            return Err(Error::Conflict(format!(
                "profile {profile} changed since it was read"
            )));
        }
        if target.exists()
            || core
                .inventory_for(profile)?
                .find(ItemKind::Command, name)
                .is_some()
        {
            return Err(Error::Conflict(format!(
                "command {name} already exists; choose another name"
            )));
        }
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)
                .map_err(|err| Error::io(format!("create {}", parent.display()), err))?;
        }
        util::atomic_write(&target, content.as_bytes(), 0o644)?;
        let store = core.overlay_store();
        let mut manifest = store.load(profile)?;
        manifest.upsert(OverlayEntry {
            kind: OverlayKind::Command,
            id: name.to_string(),
            source: OverlayOrigin::Local,
            spec: String::new(),
            version: "local".to_string(),
            hash: hash_hex(content.as_bytes()),
            installed_at: util::now_unix(),
            shadows_catalog: false,
        });
        if let Err(err) = store.save(profile, &manifest) {
            let _ = fs::remove_file(&target);
            return Err(err);
        }
    }
    let applied = apply_mode(core, profile)?;
    let report = core.apply(
        profile,
        None,
        if applied == "live" {
            ApplyMode::Live
        } else {
            ApplyMode::Full
        },
    )?;
    let warnings: Vec<String> = report
        .warnings
        .iter()
        .map(|warning| redact_paths(&warning.message))
        .collect();
    Ok(json!({
        "revision": core.profile_with_revision(profile)?.1,
        "applied": applied,
        "warnings": warnings,
        "command": {
            "id": name,
            "description": description,
            "file": format!("commands/{name}.md"),
        },
    }))
}

/// Usage for a profile, all profiles, or sessions without a profile, plus
/// (for one profile) the trim list and alert.
pub fn usage_view(core: &Core, profile: &str, scope: &str, days: u64) -> Result<Value> {
    usage_view_at(core, profile, scope, days, util::now_unix())
}

#[allow(clippy::type_complexity)]
pub fn usage_view_at(
    core: &Core,
    profile: &str,
    scope: &str,
    days: u64,
    now: u64,
) -> Result<Value> {
    let days = days.clamp(1, 365);
    let (saved, revision) = core.profile_with_revision(profile)?;
    let tags = tags::load(&core.roots().state_dir);
    let state_dir = &core.roots().state_dir;
    let opened = (|| -> Result<(
        usage::Usage,
        Value,
        Vec<activity_store::ShellCall>,
        Option<(usage::ProfileUsage, prune::Prune)>,
    )> {
        let mut store = activity_store::Store::open(&activity_store::path(state_dir))?;
        let database = usage::database(&core.roots().home);
        activity::sync_to_store(state_dir, &database, &mut store, now)?;
        let scope_enum = match scope {
            "profile" => activity_store::Scope::Owner(profile),
            "all" => activity_store::Scope::All,
            "other" => activity_store::Scope::NoOwner,
            _ => return Err(Error::InvalidInput("scope must be profile, all or other".into())),
        };
        let asked_start = now.saturating_sub(days * 86_400);
        let oldest = store
            .oldest_at(activity::HARNESS)?
            .unwrap_or(asked_start);
        let start = asked_start.max(oldest);
        let days_actual = now.saturating_sub(start).div_ceil(86_400).clamp(1, days);
        let window_start = now.saturating_sub(days_actual * 86_400);
        let mut counts = to_usage(store.usage_scope(activity::HARNESS, scope_enum, window_start, days_actual, now)?);
        counts.days = days_actual;
        let since = now.saturating_sub(days * 86_400);
        let recent = serde_json::to_value(store.latest_calls_scope(
            activity::HARNESS,
            scope_enum,
            since,
            100,
        )?)?;
        let shell_calls = store.shell_calls_scope(
            activity::HARNESS,
            scope_enum,
            since,
            now,
            SHELL_COMMAND_LIMIT,
        )?;
        let trim = if scope == "profile" {
            let inventory = core.inventory_for(profile)?;
            if let Some(first) = tags.first(profile) {
                let from = window_start.max(first);
                let own_days = now.saturating_sub(from).div_ceil(86_400).clamp(1, days_actual);
                let own_start = now.saturating_sub(own_days * 86_400);
                let mut own_usage = to_usage(store.usage(
                    activity::HARNESS,
                    profile,
                    own_start,
                    own_days,
                    now,
                )?);
                own_usage.days = own_days;
                let parents = store.parent_map(activity::HARNESS)?;
                let sessions = tags
                    .0
                    .iter()
                    .filter(|(session, list)| {
                        !parents.contains_key(*session)
                            && list.iter().any(|(at, id)| id == profile && *at >= from)
                    })
                    .count() as u64;
                let own = usage::ProfileUsage {
                    usage: own_usage,
                    first_tag: first,
                    sessions,
                };
                let (_, alert) = prompt_and_alert(
                    core,
                    profile,
                    &saved,
                    &inventory,
                    Some(&own),
                    now,
                );
                alert.map(|alert| (own, alert))
            } else {
                None
            }
        } else {
            None
        };
        Ok((counts, recent, shell_calls, trim))
    })();
    let keep: Vec<&String> = saved.usage.keep.iter().collect();
    match opened {
        Ok((counts, recent, shell_calls, trim)) => {
            let failed: u64 = counts.tools.values().map(|count| count.failed).sum();
            let alert = trim.map(|(_, found)| {
                json!({
                    "threshold": found.threshold,
                    "share": found.share,
                    "percent": found.percent(),
                    "tokens": found.tokens,
                    "days": found.days,
                    "ready": found.ready,
                    "fires": found.fires(),
                    "collected_days": found.collected_days,
                    "sessions": found.sessions,
                    "items": found.items.iter().map(|(item, tokens)| {
                        json!({
                            "id": item.id,
                            "kind": item.kind.key(),
                            "tokens": tokens,
                            "keep": saved.usage.keep.contains(&item.id),
                        })
                    }).collect::<Vec<_>>(),
                })
            });
            let scope_profile = if scope == "profile" {
                Some(profile)
            } else {
                None
            };
            let agent_ids = usage::inventory_ids(core, scope_profile, ItemKind::Agent)?;
            let agent_usage = merge_usage(agent_ids, &counts.agents);
            let mcp_ids = usage::inventory_ids(core, scope_profile, ItemKind::Mcp)?;
            let mcps = counts.mcps(&mcp_ids);
            Ok(json!({
                "available": true,
                "scope": scope,
                "days": counts.days,
                "calls": counts.calls,
                "sessions": counts.sessions,
                "failed": failed,
                "daily": daily_totals(&counts),
                "tools": counts_json(&counts.tools),
                "code_mode": counts_json(&counts.code_mode),
                "skills": counts_json(&counts.skills),
                "agents": counts_json(&counts.agents),
                "agent_usage": counts_json(&agent_usage),
                "mcps": counts_json(&mcps),
                "recent": recent,
                "shell_commands": shell_commands_json(&shell_calls),
                "alert": alert,
                "keep": keep,
                "threshold": saved.usage.threshold(),
                "revision": revision,
            }))
        }
        Err(err) => Ok(json!({
            "available": false,
            "error": redact_paths(&err.to_string()),
            "scope": scope,
            "days": days,
            "calls": 0,
            "sessions": 0,
            "failed": 0,
            "daily": [],
            "tools": [],
            "code_mode": [],
            "skills": [],
            "agents": [],
            "agent_usage": [],
            "mcps": [],
            "recent": [],
            "shell_commands": {
                "analyzed": 0,
                "truncated": false,
                "clusters_total": 0,
                "clusters": [],
            },
            "alert": Value::Null,
            "keep": keep,
            "threshold": saved.usage.threshold(),
            "revision": revision,
        })),
    }
}

pub fn keep_skill(
    core: &Core,
    profile: &str,
    revision: u64,
    skill: &str,
    keep: bool,
) -> Result<Value> {
    let exists = core
        .inventory_for(profile)?
        .find(ItemKind::Skill, skill)
        .is_some();
    if keep && !exists {
        return Err(Error::InvalidInput(format!("unknown skill: {skill}")));
    }
    let report = core.edit_profile(profile, revision, |saved| {
        if keep {
            saved.usage.keep.insert(skill.to_string());
        } else if !saved.usage.keep.remove(skill) {
            return Err(Error::Conflict(format!("skill {skill} is not kept")));
        }
        Ok(())
    })?;
    Ok(json!({
        "revision": core.profile_with_revision(profile)?.1,
        "applied": apply_mode(core, profile)?,
        "warnings": warning_messages(&report),
    }))
}

pub fn set_alert(core: &Core, profile: &str, revision: u64, alert: Option<u8>) -> Result<Value> {
    if alert.is_some_and(|value| value > 100) {
        return Err(Error::InvalidInput("alert takes 0 to 100".into()));
    }
    let report = core.edit_profile(profile, revision, |saved| {
        saved.usage.alert_percent = alert;
        Ok(())
    })?;
    Ok(json!({
        "revision": core.profile_with_revision(profile)?.1,
        "threshold": core.profile(profile)?.usage.threshold(),
        "applied": apply_mode(core, profile)?,
        "warnings": warning_messages(&report),
    }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TrimItem {
    pub kind: String,
    pub id: String,
}

pub fn apply_trim(core: &Core, profile: &str, revision: u64, items: &[TrimItem]) -> Result<Value> {
    if items.len() > 256 {
        return Err(Error::InvalidInput("too many trim items".into()));
    }
    let inventory = core.inventory_for(profile)?;
    let mut to_disable = Vec::new();
    let mut seen = BTreeSet::new();
    for item in items {
        let kind = parse_item_kind(&item.kind)?;
        if !matches!(kind, ItemKind::Skill | ItemKind::Mcp | ItemKind::Plugin) {
            return Err(Error::InvalidInput(
                "trim only turns off skills, MCP servers and plugins".into(),
            ));
        }
        validate_item_id(&item.id)?;
        if !seen.insert((kind, item.id.clone())) {
            continue;
        }
        let found = inventory.find(kind, &item.id).cloned().ok_or_else(|| {
            Error::InvalidInput(format!("unknown {}: {}", kind.singular(), item.id))
        })?;
        to_disable.push(found);
    }
    if to_disable.is_empty() {
        return Err(Error::InvalidInput("no trim items".into()));
    }
    let mut disabled = 0u64;
    let report = core.edit_profile(profile, revision, |saved| {
        for item in &to_disable {
            if item.kind == ItemKind::Skill && saved.usage.keep.contains(&item.id) {
                return Err(Error::InvalidInput(format!(
                    "skill {} is kept; unkeep it before trimming",
                    item.id
                )));
            }
            if !saved.item_disabled(item) {
                saved.set_item_disabled(item, true);
                disabled += 1;
            }
        }
        Ok(())
    })?;
    Ok(json!({
        "revision": core.profile_with_revision(profile)?.1,
        "disabled": disabled,
        "applied": apply_mode(core, profile)?,
        "warnings": warning_messages(&report),
    }))
}

// ---------------------------------------------------------------------------
// Phase 2: prompt views and background jobs
// ---------------------------------------------------------------------------

fn prompt_row(raw_title: &str) -> (String, String) {
    if raw_title.starts_with('/') {
        let mut parts = raw_title.rsplit('/');
        let file = parts.next().unwrap_or(raw_title);
        let folder = parts.next().unwrap_or_default();
        let title = if folder.is_empty() {
            file.to_string()
        } else {
            format!("{folder}/{file}")
        };
        return (
            title,
            "Instructions OpenCode found here when this profile was measured.".to_string(),
        );
    }
    let (title, about) = harnesser_tui::prompt_part_text(raw_title);
    (redact_paths(&title), redact_paths(&about))
}

fn prompt_file_key(file: &harnesser_tui::FileRow) -> String {
    let mut bytes = file.name.as_bytes().to_vec();
    bytes.push(0);
    bytes.extend_from_slice(file.path.to_string_lossy().as_bytes());
    hash_hex(&bytes)
}

fn prompt_file_by_key(core: &Core, profile: &str, key: &str) -> Option<harnesser_tui::FileRow> {
    let catalog_config = harnesser_tui::read_configs(&core.roots().opencode_config_dir);
    harnesser_tui::prompt_files(core, profile, &catalog_config)
        .into_iter()
        .find(|file| prompt_file_key(file) == key)
}

fn prompt_file_edit_target(
    core: &Core,
    profile: &str,
    file: &harnesser_tui::FileRow,
) -> Option<&'static str> {
    let canonical = fs::canonicalize(&file.path).ok()?;
    let profile_path = core.roots().profiles_dir.join(format!("{profile}.json"));
    if let Ok(profile_canonical) = fs::canonicalize(&profile_path) {
        if canonical == profile_canonical {
            return Some("profile");
        }
    }
    if file.name == "overrides.json" || file.name == "mcp.json" {
        return None;
    }
    let generated = core.roots().generated_dir(core.harness_id(), profile);
    if fs::canonicalize(&generated)
        .ok()
        .is_some_and(|root| canonical.starts_with(root))
    {
        return None;
    }
    let extension = file
        .path
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or_default();
    let instruction = matches!(
        extension.to_ascii_lowercase().as_str(),
        "md" | "markdown" | "txt"
    ) || file.name.eq_ignore_ascii_case("AGENTS.md")
        || file.name.eq_ignore_ascii_case("CLAUDE.md");
    if !instruction {
        return None;
    }
    let catalog = fs::canonicalize(&core.roots().opencode_config_dir).ok()?;
    let overlay = fs::canonicalize(core.roots().overlay_dir(profile)).ok();
    let in_catalog = canonical.starts_with(&catalog);
    let in_overlay = overlay.is_some_and(|root| canonical.starts_with(root));
    (in_catalog || in_overlay).then_some("prompt")
}

fn match_prompt_file<'a>(
    files: &'a [harnesser_tui::FileRow],
    raw_title: &str,
) -> Option<&'a harnesser_tui::FileRow> {
    if let Ok(canonical) = fs::canonicalize(raw_title) {
        if let Some(found) = files.iter().find(|file| {
            fs::canonicalize(&file.path)
                .ok()
                .is_some_and(|path| path == canonical)
        }) {
            return Some(found);
        }
    }
    let trimmed = raw_title.trim_start_matches('/');
    let suffix: Vec<&harnesser_tui::FileRow> = files
        .iter()
        .filter(|file| {
            let path = file.path.to_string_lossy();
            path.ends_with(raw_title) || path.ends_with(trimmed)
        })
        .collect();
    if suffix.len() == 1 {
        return Some(suffix[0]);
    }
    let name = Path::new(raw_title)
        .file_name()
        .and_then(|name| name.to_str())?;
    let named: Vec<&harnesser_tui::FileRow> = files
        .iter()
        .filter(|file| file.path.file_name().and_then(|name| name.to_str()) == Some(name))
        .collect();
    if named.len() == 1 {
        Some(named[0])
    } else {
        None
    }
}

fn prompt_segment_items(
    inventory: &harnesser_core::domain::Inventory,
    profile: &Profile,
    segment: usize,
) -> Vec<Value> {
    let kinds: &[ItemKind] = match segment {
        estimate::MCP => &[ItemKind::Mcp],
        estimate::SKILLS => &[ItemKind::Skill],
        estimate::OTHER => &[ItemKind::Tool, ItemKind::Plugin],
        _ => &[],
    };
    let mut items = Vec::new();
    for &kind in kinds {
        for item in inventory.of_kind(kind) {
            if profile.item_disabled(item) {
                continue;
            }
            items.push(json!({
                "kind": item.kind.key(),
                "id": item.id,
                "name": item.name,
                "description": item.description,
            }));
        }
    }
    items
}

fn prompt_file_allowed(core: &Core, profile: &str, path: &Path) -> Option<PathBuf> {
    let canonical = fs::canonicalize(path).ok()?;
    if !canonical.is_file() {
        return None;
    }
    let roots = core.roots();
    let allowed_roots = [
        roots.opencode_config_dir.clone(),
        roots.overlay_dir(profile),
        roots.profiles_dir.clone(),
        roots.generated_dir(core.harness_id(), profile),
    ];
    if allowed_roots
        .iter()
        .filter_map(|root| fs::canonicalize(root).ok())
        .any(|root| canonical.starts_with(root))
    {
        return Some(canonical);
    }
    let fixed = [
        roots.home.join("AGENTS.md"),
        roots.home.join(".claude/AGENTS.md"),
        roots.home.join(".claude/CLAUDE.md"),
    ];
    if let Ok(home_root) = fs::canonicalize(&roots.home) {
        if fixed
            .iter()
            .filter_map(|path| fs::canonicalize(path).ok())
            .any(|path| path == canonical && canonical.starts_with(&home_root))
        {
            return Some(canonical);
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        for ancestor in cwd.ancestors() {
            let candidate = ancestor.join("AGENTS.md");
            let Ok(root) = fs::canonicalize(ancestor) else {
                continue;
            };
            if fs::canonicalize(&candidate).ok().as_ref() == Some(&canonical)
                && canonical.starts_with(&root)
            {
                return Some(canonical);
            }
        }
    }
    None
}

/// Measured prompt breakdown and the files that shape it.
pub fn prompt_view(core: &Core, profile: &str, _now: u64) -> Result<Value> {
    let (saved, revision) = core.profile_with_revision(profile)?;
    let inventory = core.inventory_for(profile)?;
    let roots = core.roots();
    let catalog_config = harnesser_tui::read_configs(&roots.opencode_config_dir);
    let prompt_files = harnesser_tui::prompt_files(core, profile, &catalog_config);
    let mut newest = harnesser_tui::newest_change(&roots.opencode_config_dir, 0)
        .max(harnesser_tui::newest_change(&roots.overlay_dir(profile), 0));
    let mut files = Vec::new();
    for file in &prompt_files {
        if let Some(mtime) = fs::metadata(&file.path)
            .ok()
            .and_then(|meta| meta.modified().ok())
            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|age| age.as_secs())
        {
            newest = newest.max(mtime);
        }
        let edit_target = prompt_file_edit_target(core, profile, file);
        files.push(json!({
            "key": prompt_file_key(file),
            "name": file.name,
            "note": file.note,
            "tokens": file.tokens,
            "viewable": prompt_file_allowed(core, profile, &file.path).is_some(),
            "editable": edit_target.is_some(),
            "edit_target": edit_target,
        }));
    }
    let found = prompt_measure(core, profile, &saved, &inventory);
    let mut rows = Vec::new();
    let (measured, total, segments, estimated, change, measured_at, stale) = match &found {
        Some(found) => {
            for (raw_title, tokens) in &found.measured.parts {
                let Some(segment) = estimate::segment_of(raw_title) else {
                    continue;
                };
                if !matches!(segment, estimate::HARNESS | estimate::INSTRUCTIONS) {
                    continue;
                }
                let (title, about) = prompt_row(raw_title);
                if segment == estimate::INSTRUCTIONS {
                    let matched = match_prompt_file(&prompt_files, raw_title);
                    let file_key = matched.map(prompt_file_key);
                    let id = file_key
                        .as_ref()
                        .map(|key| format!("instruction:{key}"))
                        .unwrap_or_else(|| {
                            format!("instruction:{}", hash_hex(raw_title.as_bytes()))
                        });
                    rows.push(json!({
                        "id": id,
                        "kind": "instruction",
                        "title": title,
                        "about": about,
                        "segment": segment,
                        "tokens": tokens,
                        "file_key": file_key,
                        "raw": redact_paths(raw_title),
                    }));
                } else {
                    rows.push(json!({
                        "id": format!("builtin:{}", hash_hex(raw_title.as_bytes())),
                        "kind": "builtin",
                        "title": title,
                        "about": about,
                        "segment": segment,
                        "tokens": tokens,
                    }));
                }
            }
            let segs = found.weight.segments;
            for (segment, key, title, about) in [
                (
                    estimate::MCP,
                    "mcp",
                    "MCP guidance",
                    "How to use each connected MCP server.",
                ),
                (
                    estimate::SKILLS,
                    "skills",
                    "Skill list",
                    "One entry per skill that is on. This is what the Skills section trims.",
                ),
                (
                    estimate::OTHER,
                    "other",
                    "Tools and other",
                    "Definitions of the tools the model can call, text added by plugins, and anything else OpenCode does not break out.",
                ),
            ] {
                let tokens = segs[segment].round() as u64;
                if tokens > 0 {
                    rows.push(json!({
                        "id": format!("segment:{key}"),
                        "kind": "segment",
                        "title": title,
                        "about": about,
                        "segment": segment,
                        "tokens": tokens,
                        "items": prompt_segment_items(&inventory, &saved, segment),
                    }));
                }
            }
            let measured_at = found.measured.measured_at;
            (
                true,
                found.weight.total(),
                found.weight.segments.to_vec(),
                found.weight.estimated,
                found.weight.change,
                measured_at,
                newest > measured_at,
            )
        }
        None => (false, 0, vec![0.0; 5], false, 0, 0, false),
    };
    Ok(json!({
        "profile": profile,
        "revision": revision,
        "measured": measured,
        "total": total,
        "segments": segments,
        "estimated": estimated,
        "change": change,
        "measured_at": measured_at,
        "stale": stale,
        "rows": rows,
        "files": files,
    }))
}

/// Read one file behind the profile's prompt, redacting or refusing secrets.
pub fn prompt_file_read(core: &Core, profile: &str, key: &str) -> Result<Value> {
    let file = prompt_file_by_key(core, profile, key)
        .ok_or_else(|| Error::InvalidInput("unknown prompt file".into()))?;
    let edit_target = prompt_file_edit_target(core, profile, &file);
    let path = prompt_file_allowed(core, profile, &file.path).ok_or_else(|| {
        Error::InvalidInput("this file is outside the browser-readable folders".into())
    })?;
    let bytes = read_limited(
        &path,
        "read prompt file",
        "file is too large for the browser reader",
    )?;
    if bytes.contains(&0) {
        return Err(Error::InvalidInput(
            "binary files cannot be shown here".into(),
        ));
    }
    let content =
        String::from_utf8(bytes).map_err(|_| Error::InvalidInput("file is not text".into()))?;
    let extension = path.extension().and_then(|ext| ext.to_str());
    let (text, masked) = if matches!(extension, Some("json" | "jsonc")) {
        let parsed = serde_json::from_str::<Value>(&content)
            .or_else(|_| serde_json::from_str::<Value>(&harnesser_core::jsonc::strip(&content)))
            .map_err(|_| Error::InvalidInput("file is not valid JSON".into()))?;
        let mut value = parsed;
        harnesser_core::redact::json(&mut value);
        if value_has_secret("", &value) {
            return Err(Error::InvalidInput(
                "this file may contain a secret; view it in your terminal".into(),
            ));
        }
        (
            serde_json::to_string_pretty(&value).unwrap_or_default(),
            true,
        )
    } else {
        if text_has_secret(&path, &content) {
            return Err(Error::InvalidInput(
                "this file may contain a secret; view it in your terminal".into(),
            ));
        }
        (content, false)
    };
    Ok(json!({
        "key": key,
        "label": file.name,
        "note": file.note,
        "text": text,
        "masked": masked,
        "editable": edit_target.is_some(),
        "edit_target": edit_target,
    }))
}

/// Read the latest session's assembled or base prompt, filtered for this profile.
pub fn latest_prompt_view(core: &Core, profile: &str, full: bool) -> Result<Value> {
    let saved = core.profile(profile)?;
    let inventory = core.inventory_for(profile)?;
    let session = prompt::resolve(None)?;
    let mut data = prompt::fetch(&session)?;
    let raw = if full {
        harnesser_tui::filter_assembly(&mut data, &saved, &inventory);
        let mut text = prompt::full(&data);
        let injected = harnesser_tui::injected_blocks(core, profile, &saved, &inventory);
        if !injected.is_empty() {
            text.push_str("\n\n===== plugin injections =====\n");
            text.push_str("(taken from each plugin's own code)\n");
            text.push_str(&injected);
        }
        ("Assembled prompt".to_string(), text)
    } else {
        let base = prompt::base(&data).ok_or_else(|| {
            Error::InvalidInput("That session has no assembled prompt yet".into())
        })?;
        ("Base system prompt".to_string(), base.to_string())
    };
    let (title, raw_text) = raw;
    let text = redact_paths(&raw_text);
    if text_has_secret(Path::new("prompt.txt"), &text) {
        return Err(Error::InvalidInput(
            "this prompt may contain a secret; read it with harn prompt in a terminal".into(),
        ));
    }
    Ok(json!({
        "session": session,
        "title": title,
        "note": format!("From session {session} · paths shortened"),
        "text": text,
    }))
}

#[derive(Clone, Debug)]
pub struct InstallArguments {
    pub kind: OverlayKind,
    pub source: String,
    pub name: Option<String>,
    pub replace: bool,
    pub from_catalog: bool,
}

#[derive(Clone, Debug)]
pub enum JobKind {
    Measure,
    Verify,
    AgentPrompt(String),
    PluginText(String),
    LatestPrompt(bool),
    OverlayInstall(InstallArguments),
    OverlayUpdate {
        kind: Option<OverlayKind>,
        id: Option<String>,
    },
}

fn check_name(kind: &str, value: &str) -> Result<()> {
    if value.is_empty() || value.len() > 200 || value.chars().any(char::is_control) {
        return Err(Error::InvalidInput(format!("invalid {kind}")));
    }
    Ok(())
}

fn local_plugin_source(source: &str) -> bool {
    let lower = source.to_ascii_lowercase();
    source.starts_with('/')
        || source.starts_with('~')
        || source == "."
        || source == ".."
        || source.starts_with("./")
        || source.starts_with("../")
        || lower.starts_with("file:")
        || lower.starts_with("git+file:")
        || Path::new(source).exists()
}

fn valid_npm_spec(source: &str) -> bool {
    let lower = source.to_ascii_lowercase();
    if lower.contains("://") || lower.starts_with("git+") || lower.starts_with("file:") {
        return false;
    }
    let scoped = source.starts_with('@');
    let (name, version) = if let Some(rest) = source.strip_prefix('@') {
        let Some((scope, rest)) = rest.split_once('/') else {
            return false;
        };
        if scope.is_empty() || rest.is_empty() || rest.contains('/') {
            return false;
        }
        let (package, version) = match rest.split_once('@') {
            Some((package, version)) => (package, Some(version)),
            None => (rest, None),
        };
        (format!("@{scope}/{package}"), version)
    } else {
        match source.split_once('@') {
            Some((name, version)) => (name.to_string(), Some(version)),
            None => (source.to_string(), None),
        }
    };
    let valid_part = |part: &str| {
        !part.is_empty()
            && !part.starts_with('.')
            && part
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.' | '@'))
    };
    let valid_name = if scoped {
        let body = name.trim_start_matches('@');
        body.split_once('/')
            .is_some_and(|(scope, package)| valid_part(scope) && valid_part(package))
    } else {
        !name.contains('/') && valid_part(&name)
    };
    let valid_version = version.map_or(true, |version| {
        !version.is_empty()
            && version
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.' | '+'))
    });
    valid_name && valid_version
}

/// Validate an overlay install request before it becomes a background job.
/// Local filesystem paths are refused; use catalog copies, remote plugin
/// specs, or inline JSON for an MCP server instead.
pub fn validate_install_arguments(
    core: &Core,
    profile: &str,
    args: &InstallArguments,
) -> Result<()> {
    core.profile(profile)?;
    let source = args.source.trim();
    if source.len() > MAX_INSTALL_SOURCE || source.contains('\0') {
        return Err(Error::InvalidInput("invalid install source".into()));
    }
    if let Some(name) = &args.name {
        if name.trim() != name.as_str() || name.chars().any(char::is_control) {
            return Err(Error::InvalidInput("invalid install name".into()));
        }
    }
    let name = args
        .name
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty());
    match args.kind {
        OverlayKind::Mcp => {
            if args.from_catalog {
                return Err(Error::InvalidInput(
                    "MCP installs use inline JSON, not catalog copies".into(),
                ));
            }
            if name.is_none() {
                return Err(Error::InvalidInput("MCP install needs a server name".into()));
            }
            if !source.starts_with('{') || Path::new(source).exists() {
                return Err(Error::InvalidInput(
                    "MCP install from the board needs an inline JSON object; local files are not allowed"
                        .into(),
                ));
            }
            Ok(())
        }
        OverlayKind::Config if args.from_catalog => {
            let name = name.ok_or_else(|| {
                Error::InvalidInput(
                    "install config needs one of opencode.json, opencode.jsonc, cli.json, tui.json"
                        .into(),
                )
            })?;
            if !matches!(
                name,
                "opencode.json" | "opencode.jsonc" | "cli.json" | "tui.json"
            ) {
                return Err(Error::InvalidInput(format!(
                    "config patch must be one of opencode.json, opencode.jsonc, cli.json, tui.json, not {name:?}"
                )));
            }
            Ok(())
        }
        _ if args.from_catalog => {
            if source.is_empty() && args.kind != OverlayKind::Instructions {
                return Err(Error::InvalidInput(
                    "installing from the catalog needs a catalog item name".into(),
                ));
            }
            Ok(())
        }
        OverlayKind::Plugin => {
            if source.is_empty() {
                return Err(Error::InvalidInput("plugin install needs a source".into()));
            }
            let remote_git = sources::git_spec(source).is_some_and(|spec| {
                spec.url.starts_with("https://")
                    || spec.url.starts_with("http://")
                    || spec.url.starts_with("ssh://")
                    || spec.url.starts_with("git@")
            });
            if source.starts_with('-')
                || source.chars().any(char::is_whitespace)
                || local_plugin_source(source)
                || (!remote_git && !valid_npm_spec(source))
            {
                return Err(Error::InvalidInput(
                    "plugin source must be a git or npm spec; local paths are not installed from the browser"
                        .into(),
                ));
            }
            Ok(())
        }
        other => Err(Error::InvalidInput(format!(
            "installing {} from the browser needs a catalog item; local paths are not installed from the browser",
            other.singular()
        ))),
    }
}

/// Validate a job request and return the label shown while it runs.
pub fn validate_job_request(core: &Core, profile: &str, job: &JobKind) -> Result<String> {
    match job {
        JobKind::Measure => {
            core.profile(profile)?;
            Ok(format!("Measuring {profile} with one live turn"))
        }
        JobKind::Verify => {
            core.profile(profile)?;
            Ok(format!("Checking {profile} with one live turn"))
        }
        JobKind::AgentPrompt(agent) => {
            check_name("agent id", agent)?;
            let saved = core.profile(profile)?;
            let inventory = core.inventory_for(profile)?;
            let item = inventory
                .find(ItemKind::Agent, agent)
                .ok_or_else(|| Error::InvalidInput(format!("unknown agent: {agent}")))?;
            if saved.item_disabled(item) {
                return Err(Error::InvalidInput(format!(
                    "agent {agent} is off in profile {profile}"
                )));
            }
            Ok(format!("Capturing the {agent} prompt"))
        }
        JobKind::PluginText(plugin) => {
            check_name("plugin id", plugin)?;
            let saved = core.profile(profile)?;
            let inventory = core.inventory_for(profile)?;
            let item = inventory
                .find(ItemKind::Plugin, plugin)
                .ok_or_else(|| Error::InvalidInput(format!("unknown plugin: {plugin}")))?;
            if saved.item_disabled(item) {
                return Err(Error::InvalidInput(format!(
                    "plugin {plugin} is off in profile {profile}"
                )));
            }
            if !harnesser_tui::plugin_injects(item) {
                return Err(Error::InvalidInput(format!(
                    "{plugin} does not add text to the prompt"
                )));
            }
            Ok(format!("Reading what {plugin} adds to the prompt"))
        }
        JobKind::LatestPrompt(_) => {
            core.profile(profile)?;
            Ok("Reading the latest prompt".into())
        }
        JobKind::OverlayInstall(args) => {
            validate_install_arguments(core, profile, args)?;
            Ok(format!(
                "Installing {} into {profile}",
                args.kind.singular()
            ))
        }
        JobKind::OverlayUpdate { kind, id } => {
            core.profile(profile)?;
            if let Some(id) = id {
                if id.is_empty()
                    || id.len() > 200
                    || id.chars().any(|ch| ch.is_control() || ch == '\0')
                {
                    return Err(Error::InvalidInput("invalid overlay id".into()));
                }
            }
            let _ = kind;
            Ok(format!("Updating overlay entries in {profile}"))
        }
    }
}

fn overlay_report(report: &harnesser_core::OverlayOperationReport) -> Value {
    json!({
        "kind": report.kind.key(),
        "kind_label": report.kind.label(),
        "id": report.id,
        "source": report.source.label(),
        "spec": harnesser_tui::safe_source(&report.spec),
        "version": report.version,
        "shadows_catalog": report.shadows_catalog,
        "warnings": report.warnings.iter().map(|w| redact_paths(&w.message)).collect::<Vec<_>>(),
    })
}

pub fn job_error_message(error: &Error) -> String {
    redact_paths(&error.to_string())
}

/// Run one slow job in a background thread. Returns browser-safe JSON.
pub fn run_job(core: &Core, profile: &str, job: &JobKind) -> Result<Value> {
    validate_job_request(core, profile, job)?;
    match job {
        JobKind::Measure => {
            let measured = context::measure(core, profile)?;
            context::save(core, &measured)?;
            let parts: Vec<Value> = measured
                .parts
                .iter()
                .map(|(title, tokens)| json!({"title": prompt_row(title).0, "tokens": tokens}))
                .collect();
            Ok(json!({
                "kind": "measure",
                "profile": profile,
                "measured_prompt": measured.measured_prompt,
                "measured_at": measured.measured_at,
                "parts": parts,
            }))
        }
        JobKind::Verify => {
            let text = redact_paths(&verify::report(core, profile)?);
            Ok(json!({
                "kind": "verify",
                "title": format!("What {profile} really sends"),
                "note": "Captured from one live turn",
                "text": text,
            }))
        }
        JobKind::AgentPrompt(agent) => {
            let captured = preview::capture(core, profile, agent)?;
            Ok(json!({
                "kind": "agent-prompt",
                "profile": profile,
                "agent": agent,
                "title": format!("Prompt for {agent}"),
                "note": format!("Exact system text and tools in {profile}. Nothing was sent to a model"),
                "text": captured.render(false),
            }))
        }
        JobKind::PluginText(plugin) => {
            let saved = core.profile(profile)?;
            let inventory = core.inventory_for(profile)?;
            let item = inventory
                .find(ItemKind::Plugin, plugin)
                .ok_or_else(|| Error::InvalidInput(format!("unknown plugin: {plugin}")))?;
            let text = harnesser_tui::plugin_text(core, profile, &saved, item)
                .ok_or_else(|| Error::InvalidInput(format!("{plugin} adds no prompt text")))?;
            Ok(json!({
                "kind": "plugin-text",
                "plugin": plugin,
                "title": format!("What {} adds to the prompt", item.name),
                "note": "Built by the plugin's own code, without a model",
                "text": text,
            }))
        }
        JobKind::LatestPrompt(full) => {
            let mut value = latest_prompt_view(core, profile, *full)?;
            if let Some(map) = value.as_object_mut() {
                map.insert("kind".into(), json!("prompt-latest"));
                map.insert("full".into(), json!(*full));
            }
            Ok(value)
        }
        JobKind::OverlayInstall(args) => {
            validate_install_arguments(core, profile, args)?;
            let source = args.source.trim();
            let name = args.name.as_deref().map(str::trim);
            let (report, _) = core.locked_operation(profile, || {
                let report = if args.kind == OverlayKind::Mcp {
                    overlay::install_mcp(
                        core,
                        profile,
                        name.unwrap_or_default(),
                        source,
                        args.replace,
                    )?
                } else {
                    overlay::install(
                        core,
                        profile,
                        args.kind,
                        source,
                        name.filter(|value| !value.is_empty()),
                        args.replace,
                        args.from_catalog,
                    )?
                };
                Ok((report, true))
            })?;
            let applied = apply_mode(core, profile)?;
            Ok(json!({
                "kind": "overlay-install",
                "profile": profile,
                "report": overlay_report(&report),
                "applied": applied,
            }))
        }
        JobKind::OverlayUpdate { kind, id } => {
            let (updated, _) = core.locked_operation(profile, || {
                let updated = overlay::update(core, profile, *kind, id.as_deref().map(str::trim))?;
                let apply = !updated.is_empty();
                Ok((updated, apply))
            })?;
            if updated.is_empty() {
                return Ok(json!({
                    "kind": "overlay-update",
                    "profile": profile,
                    "updated": [],
                    "applied": Value::Null,
                }));
            }
            let applied = apply_mode(core, profile)?;
            let reports: Vec<Value> = updated.iter().map(overlay_report).collect();
            Ok(json!({
                "kind": "overlay-update",
                "profile": profile,
                "updated": reports,
                "applied": applied,
            }))
        }
    }
}

fn source_key(source: Source) -> &'static str {
    match source {
        Source::Global => "catalog",
        Source::Compatibility => "compatibility",
        Source::Project => "project",
        Source::Package => "package",
        Source::Builtin => "builtin",
        Source::Profile => "profile overlay",
    }
}

fn query_terms(query: &str) -> Result<Vec<String>> {
    let query = query.trim();
    if query.is_empty() {
        return Ok(Vec::new());
    }
    if query.chars().count() > 100
        || query
            .chars()
            .any(|ch| ch.is_control() && !ch.is_whitespace())
    {
        return Err(Error::InvalidInput("search query is too long".into()));
    }
    Ok(query
        .to_lowercase()
        .split_whitespace()
        .map(str::to_string)
        .collect())
}

fn matches_terms(haystack: &str, terms: &[String]) -> bool {
    let lower = haystack.to_lowercase();
    terms.iter().all(|term| lower.contains(term))
}

fn push_result(results: &mut Vec<Value>, value: Value) {
    if results.len() < 80 {
        results.push(value);
    }
}

/// Search this profile's assets, settings, policies, overlay, prompt files
/// and profiles without exposing local paths or secret values.
pub fn search_view(core: &Core, profile: &str, query: &str) -> Result<Value> {
    let terms = query_terms(query)?;
    let mut results = Vec::new();
    let query = query.trim();
    if terms.is_empty() {
        return Ok(json!({ "query": query, "results": results }));
    }
    let saved = core.profile(profile)?;
    for summary in core.profiles()? {
        if matches_terms(&format!("{} {}", summary.id, summary.description), &terms) {
            push_result(
                &mut results,
                json!({
                    "type": "profile",
                    "id": summary.id,
                    "title": summary.id,
                    "subtitle": if summary.description.is_empty() {
                        "profile".to_string()
                    } else {
                        format!("profile · {}", summary.description)
                    },
                }),
            );
        }
    }
    let inventory = core.inventory_for(profile)?;
    for item in &inventory.items {
        let haystack = format!(
            "{} {} {} {} {} {:?}",
            item.id,
            item.name,
            item.kind.singular(),
            item.kind.label(),
            item.description,
            item.source
        );
        if matches_terms(&haystack, &terms) {
            push_result(
                &mut results,
                json!({
                    "type": "asset",
                    "kind": item.kind.key(),
                    "id": item.id,
                    "title": item.name,
                    "subtitle": format!(
                        "{} · {} · {}",
                        item.kind.singular(),
                        source_key(item.source),
                        if saved.item_disabled(item) { "off" } else { "enabled" }
                    ),
                }),
            );
        }
    }
    let roots = core.roots();
    let overlay_config = harnesser_tui::read_configs(&roots.overlay_dir(profile));
    let catalog_config = harnesser_tui::read_configs(&roots.opencode_config_dir);
    for row in harnesser_tui::settings_for(&saved, &overlay_config, &catalog_config) {
        if matches_terms(&format!("{} {} {}", row.key, row.label, row.about), &terms) {
            push_result(
                &mut results,
                json!({
                    "type": "setting",
                    "key": row.key,
                    "title": row.label,
                    "subtitle": format!("setting · {}", row.key),
                }),
            );
        }
    }
    for agent in saved.agents.keys() {
        if matches_terms(&format!("agent settings {} overrides", agent), &terms) {
            push_result(
                &mut results,
                json!({
                    "type": "agent-settings",
                    "agent": agent,
                    "title": format!("Agent settings: {agent}"),
                    "subtitle": "per-agent overrides",
                }),
            );
        }
    }
    let actions = available_actions(&saved);
    let mut seen_actions = BTreeSet::new();
    let mut labels: BTreeMap<String, String> = BTreeMap::new();
    for action in &actions {
        let id = action["id"].as_str().unwrap_or_default().to_string();
        let label = action["label"].as_str().unwrap_or(&id).to_string();
        labels.insert(id.clone(), label.clone());
        if matches_terms(&format!("policy permissions {} {}", id, label), &terms)
            && seen_actions.insert(id.clone())
        {
            push_result(
                &mut results,
                json!({
                    "type": "policy",
                    "action": id,
                    "title": label,
                    "subtitle": format!("policy action · {}", id),
                }),
            );
        }
    }
    for rule in &saved.permissions {
        let label = labels
            .get(&rule.action)
            .map(String::as_str)
            .unwrap_or(&rule.action);
        if matches_terms(
            &format!(
                "rule {} {} {} {}",
                rule.action,
                rule.resource,
                rule.effect.label(),
                label
            ),
            &terms,
        ) {
            push_result(
                &mut results,
                json!({
                    "type": "policy",
                    "action": rule.action,
                    "title": format!("Rule: {} → {}", rule.action, rule.resource),
                    "subtitle": format!("permission rule · {}", rule.effect.label()),
                }),
            );
        }
    }
    for item in overlay::list(core, profile)? {
        let spec = harnesser_tui::safe_source(&item.entry.spec);
        if matches_terms(
            &format!(
                "overlay {} {} {} {}",
                item.entry.kind.singular(),
                item.entry.kind.label(),
                item.entry.id,
                spec
            ),
            &terms,
        ) {
            push_result(
                &mut results,
                json!({
                    "type": "overlay",
                    "kind": item.entry.kind.key(),
                    "id": item.entry.id,
                    "title": item.entry.id,
                    "subtitle": format!(
                        "overlay {} · {}",
                        item.entry.kind.singular(),
                        item.entry.source.label()
                    ),
                }),
            );
        }
    }
    for file in harnesser_tui::prompt_files(core, profile, &catalog_config) {
        if matches_terms(&format!("prompt file {} {}", file.name, file.note), &terms) {
            let key = prompt_file_key(&file);
            let viewable = prompt_file_allowed(core, profile, &file.path).is_some();
            push_result(
                &mut results,
                json!({
                    "type": "prompt-file",
                    "key": key,
                    "title": file.name,
                    "subtitle": format!("prompt file · {}", file.note),
                    "viewable": viewable,
                }),
            );
        }
    }
    Ok(json!({ "query": query, "results": results }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use harnesser_core::domain::PermissionRule;
    use harnesser_core::domain::{Inventory, Item, ItemKind, RemovalReport, Source};
    use harnesser_core::ports::{
        ApplyMode, Harness, LaunchRequest, LaunchSpec, Plan, ReloadHint, ScanContext,
    };
    use harnesser_core::Roots;
    use std::path::PathBuf;

    struct Empty;

    impl Harness for Empty {
        fn id(&self) -> &'static str {
            "opencode"
        }
        fn scan(&self, ctx: &ScanContext) -> Result<Inventory> {
            let mut items = vec![
                Item {
                    id: "docs".into(),
                    kind: ItemKind::Skill,
                    name: "docs".into(),
                    description: "Docs skill".into(),
                    source: Source::Global,
                    path: ctx
                        .config_dir
                        .join("skills/docs")
                        .join("SKILL.md")
                        .is_file()
                        .then(|| ctx.config_dir.join("skills/docs")),
                    policy: None,
                    detail: None,
                    shadows_catalog: false,
                },
                Item {
                    id: "coder".into(),
                    kind: ItemKind::Agent,
                    name: "coder".into(),
                    description: "Coder agent".into(),
                    source: Source::Builtin,
                    path: None,
                    policy: None,
                    detail: None,
                    shadows_catalog: false,
                },
            ];
            if let Some(overlay) = &ctx.overlay_dir {
                let plugin = overlay.join("plugins/demo");
                if plugin.is_dir() {
                    items.push(Item {
                        id: "demo".into(),
                        kind: ItemKind::Plugin,
                        name: "demo".into(),
                        description: "Demo plugin".into(),
                        source: Source::Profile,
                        path: Some(plugin),
                        policy: None,
                        detail: None,
                        shadows_catalog: false,
                    });
                }
                let mcp = overlay.join("mcp.json");
                if mcp.is_file() {
                    items.push(Item {
                        id: "server".into(),
                        kind: ItemKind::Mcp,
                        name: "server".into(),
                        description: "Shared overlay MCP".into(),
                        source: Source::Profile,
                        path: Some(mcp),
                        policy: None,
                        detail: None,
                        shadows_catalog: false,
                    });
                }
            }
            Ok(Inventory {
                harness: "opencode".into(),
                source_dir: ctx.config_dir.clone(),
                items,
                warnings: vec![],
            })
        }
        fn plan(
            &self,
            _profile: &Profile,
            _inventory: &Inventory,
            dest: &Path,
            _overlay: Option<&Path>,
        ) -> Result<Plan> {
            Ok(Plan {
                profile_id: String::new(),
                harness: "opencode".into(),
                dest: dest.to_path_buf(),
                links: vec![],
                files: vec![],
                managed_dirs: vec![],
                overrides: json!({}),
                warnings: vec![],
            })
        }
        fn apply(&self, _plan: &Plan, _mode: ApplyMode) -> Result<ApplyReport> {
            Ok(ApplyReport {
                changed: vec![],
                warnings: vec![],
                reload: ReloadHint::None,
            })
        }
        fn launch_spec(&self, _plan: &Plan, _request: &LaunchRequest) -> Result<LaunchSpec> {
            unreachable!()
        }
        fn remove(&self, _: &Path, _: &Item, _: &Path) -> Result<RemovalReport> {
            unreachable!()
        }
    }

    fn temp_core(name: &str) -> (Core, PathBuf) {
        let home = std::env::temp_dir().join(format!(
            "harn-board-data-{name}-{}-{}",
            std::process::id(),
            harnesser_core::util::now_unix()
        ));
        let _ = std::fs::remove_dir_all(&home);
        (Core::new(Roots::for_home(&home), Box::new(Empty)), home)
    }

    fn count(calls: u64, failed: u64, days: Vec<u32>) -> usage::Count {
        usage::Count {
            calls,
            failed,
            sessions: 1,
            last: 100,
            days,
            typical_ms: 10,
        }
    }

    #[test]
    fn counts_are_sorted_by_calls_and_daily_adds_tool_buckets() {
        let mut tools = BTreeMap::new();
        tools.insert("shell".to_string(), count(5, 2, vec![1, 0, 4]));
        tools.insert("read".to_string(), count(9, 0, vec![2, 1, 0]));
        let mut usage = usage::Usage {
            days: 3,
            tools,
            ..Default::default()
        };
        usage
            .skills
            .insert("docs".into(), count(3, 0, vec![3, 3, 3]));
        let json = counts_json(&usage.tools);
        assert_eq!(json[0]["name"], "read");
        assert_eq!(json[1]["name"], "shell");
        assert_eq!(json[1]["failed"], 2);
        assert_eq!(daily_totals(&usage), vec![3, 1, 4]);
    }

    #[test]
    fn available_actions_lists_known_then_existing_custom_actions() {
        let mut profile = Profile::default();
        profile.set_permission("shell", "*", Some(PermissionEffect::Allow));
        profile.set_permission("deploy", "*", Some(PermissionEffect::Deny));
        profile.set_permission("deploy", "staging", Some(PermissionEffect::Ask));
        let actions = available_actions(&profile);
        let ids: Vec<&str> = actions
            .iter()
            .filter_map(|row| row.get("id").and_then(Value::as_str))
            .collect();
        assert!(ids.contains(&"shell"));
        assert_eq!(
            ids.iter().filter(|id| **id == "deploy").count(),
            1,
            "{ids:?}"
        );
        let custom = actions.iter().find(|row| row["id"] == "deploy").unwrap();
        assert_eq!(custom["label"], "deploy");
    }

    #[test]
    fn snapshot_reports_measurement_rules_and_honest_unavailable_usage() {
        let (core, home) = temp_core("snapshot");
        let mut profile = Profile {
            description: "Lean".into(),
            ..Default::default()
        };
        profile.set_permission("shell", "git status", Some(PermissionEffect::Allow));
        profile.set_permission("shell", "*", Some(PermissionEffect::Ask));
        core.save_profile("lean", &profile).unwrap();
        let context_dir = core.roots().state_dir.join("context");
        std::fs::create_dir_all(&context_dir).unwrap();
        let measured = json!({
            "profile": "lean",
            "measured_prompt": 1000,
            "parts": [
                ["Base harness prompt", 500],
                ["/AGENTS.md", 100],
                ["mcp-guidance", 50],
                ["skill-guidance", 100]
            ],
            "measured_at": 1234
        });
        std::fs::write(context_dir.join("lean.json"), measured.to_string()).unwrap();
        let snapshot = snapshot(&core, "lean", 30, 1_800_000_000).unwrap();
        assert_eq!(snapshot["profile"]["id"], "lean");
        assert_eq!(snapshot["revision"], core.profile_revision("lean").unwrap());
        assert_eq!(snapshot["prompt"]["total"], 1000);
        assert_eq!(snapshot["prompt"]["estimated"], false);
        assert_eq!(snapshot["prompt"]["measured_at"], 1234);
        assert_eq!(
            snapshot["prompt"]["segments"],
            json!([500.0, 100.0, 50.0, 100.0, 250.0])
        );
        assert_eq!(snapshot["usage"]["available"], false);
        assert_eq!(snapshot["usage"]["daily"], json!([]));
        assert!(snapshot["alert"].is_null());
        assert_eq!(snapshot["rules"][0]["resource"], "*");
        assert_eq!(snapshot["rules"][1]["resource"], "git status");
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn rule_edit_supports_existing_custom_actions_and_trims_resources() {
        let (core, home) = temp_core("ruleedit");
        let mut profile = Profile::default();
        profile.permissions.push(PermissionRule {
            action: "deploy".into(),
            resource: "*".into(),
            effect: PermissionEffect::Deny,
        });
        core.save_profile("lean", &profile).unwrap();
        let revision = core.profile_revision("lean").unwrap();
        let reply = apply_rule_edit(
            &core,
            RuleEdit::Set {
                profile: "lean".into(),
                revision,
                original: None,
                rule: RuleSet {
                    action: " deploy ".into(),
                    resource: " staging ".into(),
                    effect: PermissionEffect::Ask,
                },
            },
        )
        .unwrap();
        assert_eq!(reply["rules"][1]["resource"], "staging");
        let revision = reply["revision"].as_u64().unwrap();
        let err = apply_rule_edit(
            &core,
            RuleEdit::Set {
                profile: "lean".into(),
                revision,
                original: None,
                rule: RuleSet {
                    action: "never-seen".into(),
                    resource: "*".into(),
                    effect: PermissionEffect::Allow,
                },
            },
        )
        .unwrap_err();
        assert!(matches!(err, Error::InvalidInput(_)), "{err:?}");
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn snapshot_reads_activity_from_the_sqlite_store_and_refreshes_running_calls() {
        let (core, home) = temp_core("storeapi");
        core.save_profile("default", &Profile::default()).unwrap();
        let db = usage::database(&home);
        if !db.starts_with(&home) {
            return;
        }
        std::fs::create_dir_all(db.parent().unwrap()).unwrap();
        let now = 1_800_000_000u64;
        let open = rusqlite::Connection::open(&db).unwrap();
        open.execute_batch(
            "CREATE TABLE session_part (session_id TEXT, type TEXT, time_created INTEGER, data TEXT);
             CREATE TABLE session_v2 (id TEXT, title TEXT, parent_id TEXT);
             INSERT INTO session_v2 VALUES ('s1', 'Parent task', NULL);
             INSERT INTO session_v2 VALUES ('sc1', 'Child task', 's1');",
        )
        .unwrap();
        let add = |session: &str, at: u64, data: Value| {
            open.execute(
                "INSERT INTO session_part VALUES (?1, 'tool', ?2, ?3)",
                (session, (at * 1000) as i64, data.to_string()),
            )
            .unwrap();
        };
        let call = |name: &str, status: &str, input: Value| {
            let mut value = serde_json::json!({
                "name": name,
                "state": { "status": status, "input": input },
                "time": {"ran": 1000, "completed": 1250},
            });
            if status == "running" {
                value["time"] = serde_json::json!({});
            }
            value
        };
        add(
            "s1",
            now - 100,
            call(
                "shell",
                "completed",
                json!({"command": "deploy --token pw1"}),
            ),
        );
        add(
            "s1",
            now - 90,
            call("skill", "completed", json!({"id": "docs"})),
        );
        add(
            "s1",
            now - 80,
            call("subagent", "completed", json!({"agent": "coder"})),
        );
        let mut execute = call(
            "execute",
            "completed",
            json!({"code": "issues.search('bugs')"}),
        );
        execute["state"]["metadata"] = json!({"toolCalls": [
            {"tool": "issues.search", "status": "completed", "input": {"query": "bugs"}}
        ]});
        add("s1", now - 70, execute);
        add(
            "sc1",
            now - 60,
            call("read", "running", json!({"path": "src/lib.rs"})),
        );
        let sessions = core.roots().state_dir.join("sessions");
        std::fs::create_dir_all(&sessions).unwrap();
        std::fs::write(
            sessions.join("default.jsonl"),
            format!(
                "{}\n",
                json!({"session": "s1", "profile": "default", "at": now - 10 * 86_400})
            ),
        )
        .unwrap();

        let snap = snapshot(&core, "default", 30, now).unwrap();
        assert_eq!(snap["usage"]["available"], true);
        assert_eq!(snap["usage"]["calls"], 5);
        assert_eq!(snap["usage"]["sessions"], 2);
        assert!(snap["usage"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tool| tool["name"] == "shell" && tool["calls"] == 1));
        assert!(snap["usage"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tool| tool["name"] == "execute"));
        assert_eq!(snap["usage"]["code_mode"][0]["name"], "issues.search");
        let activity = snap["activity"].as_array().unwrap();
        let shell = activity
            .iter()
            .find(|call| call["name"] == "shell")
            .unwrap();
        assert_eq!(shell["input"], "deploy --token ***");
        assert_eq!(shell["session"], "Parent task");
        assert!(activity.iter().any(|call| call["name"] == "issues.search"));
        assert!(!activity.iter().any(|call| call["name"] == "execute"));
        let live = snap["live"].as_array().unwrap();
        assert_eq!(live.len(), 1);
        assert_eq!(live[0]["session"], "Child task");
        assert_eq!(live[0]["parent_session"], "s1");
        assert!(activity_store::path(&core.roots().state_dir).is_file());

        open.execute(
            "UPDATE session_part SET data = ?1 WHERE session_id = 'sc1'",
            [call("read", "completed", json!({"path": "src/lib.rs"})).to_string()],
        )
        .unwrap();
        let snap = snapshot(&core, "default", 30, now + 5).unwrap();
        assert_eq!(snap["live"].as_array().unwrap().len(), 0);
        let activity = snap["activity"].as_array().unwrap();
        let read = activity.iter().find(|call| call["name"] == "read").unwrap();
        assert_eq!(read["status"], "completed");
        assert_eq!(read["ms"], 250);

        let usage = usage_view_at(&core, "default", "profile", 30, now + 5).unwrap();
        assert_eq!(usage["available"], true);
        assert_eq!(usage["calls"], 5);
        let rev = usage["revision"].as_u64().unwrap();
        let kept = keep_skill(&core, "default", rev, "docs", true).unwrap();
        assert!(core.profile("default").unwrap().usage.keep.contains("docs"));
        let kept_twice = keep_skill(
            &core,
            "default",
            kept["revision"].as_u64().unwrap(),
            "docs",
            false,
        )
        .unwrap();
        assert!(!core.profile("default").unwrap().usage.keep.contains("docs"));
        let trimmed = apply_trim(
            &core,
            "default",
            kept_twice["revision"].as_u64().unwrap(),
            &[TrimItem {
                kind: "skills".into(),
                id: "docs".into(),
            }],
        )
        .unwrap();
        assert_eq!(trimmed["disabled"], 1);
        assert!(core
            .profile("default")
            .unwrap()
            .disabled
            .skills
            .contains("docs"));
        let all = usage_view_at(&core, "default", "all", 30, now + 5).unwrap();
        assert_eq!(all["available"], true);
        let other = usage_view_at(&core, "default", "other", 30, now + 5).unwrap();
        assert_eq!(other["available"], true);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn folder_link_toggles_the_given_folder_for_the_profile() {
        let (core, home) = temp_core("folder");
        core.save_profile("default", &Profile::default()).unwrap();
        let folder = home.join("project");
        std::fs::create_dir_all(&folder).unwrap();
        let linked = folder_link_action(&core, "default", "link", &folder).unwrap();
        assert_eq!(linked["linked"], "default");
        let found = harnesser_core::folders::find(&core.roots().config_dir, &folder).unwrap();
        assert_eq!(found.map(|(_, id)| id).as_deref(), Some("default"));
        let unlinked = folder_link_action(&core, "default", "unlink", &folder).unwrap();
        assert!(unlinked["linked"].is_null());
        let found = harnesser_core::folders::find(&core.roots().config_dir, &folder).unwrap();
        assert!(found.is_none());
        let _ = std::fs::remove_dir_all(&home);
    }

    fn overlay_entry(kind: harnesser_core::OverlayKind, id: &str) -> harnesser_core::OverlayEntry {
        harnesser_core::OverlayEntry {
            kind,
            id: id.into(),
            source: harnesser_core::OverlayOrigin::Path,
            spec: format!("/tmp/source/{id}"),
            version: "1".into(),
            hash: "h".into(),
            installed_at: 1,
            shadows_catalog: false,
        }
    }

    #[test]
    fn settings_mask_secrets_edit_dotted_keys_and_clean_agent_maps() {
        let (core, home) = temp_core("settings");
        let mut profile = Profile::default();
        profile
            .settings
            .insert("model".into(), json!("sk-supersecret-value"));
        profile.settings.insert("shell".into(), json!("/bin/zsh"));
        core.save_profile("default", &profile).unwrap();
        let view = settings_view(&core, "default", None).unwrap();
        let model = view["rows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["key"] == "model")
            .unwrap();
        assert_eq!(model["own_set"], true);
        assert_eq!(model["own_hidden"], true);
        assert!(model["own"].is_null());
        let shell = view["rows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["key"] == "shell")
            .unwrap();
        assert_eq!(shell["own"], "/bin/zsh");
        assert_eq!(shell["own_hidden"], false);

        let revision = view["revision"].as_u64().unwrap();
        let secret = set_setting(
            &core,
            "default",
            revision,
            None,
            "shell",
            Some("sk-abcdefghijklmnop"),
            false,
        );
        assert!(matches!(secret, Err(Error::InvalidInput(_))), "{secret:?}");

        let added = set_setting(
            &core,
            "default",
            revision,
            None,
            "tool_output.max_lines",
            Some("50"),
            false,
        )
        .unwrap();
        assert_eq!(
            core.profile("default").unwrap().settings["tool_output"]["max_lines"],
            50
        );
        let revision = added["revision"].as_u64().unwrap();
        let missing = set_setting(
            &core,
            "default",
            revision,
            None,
            "tool_output.missing",
            None,
            true,
        );
        assert!(matches!(missing, Err(Error::Conflict(_))), "{missing:?}");
        let removed = set_setting(
            &core,
            "default",
            revision,
            None,
            "tool_output.max_lines",
            None,
            true,
        )
        .unwrap();
        assert!(core
            .profile("default")
            .unwrap()
            .settings
            .get("tool_output")
            .is_none());
        let revision = removed["revision"].as_u64().unwrap();

        let agent_set = set_setting(
            &core,
            "default",
            revision,
            Some("coder"),
            "model",
            Some("local/coder"),
            false,
        )
        .unwrap();
        let revision = agent_set["revision"].as_u64().unwrap();
        let agent_view = settings_view(&core, "default", Some("coder")).unwrap();
        assert_eq!(agent_view["agent"], "coder");
        assert!(agent_view["rows"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["key"] == "model" && row["own"] == "local/coder"));
        let agent_removed = set_setting(
            &core,
            "default",
            revision,
            Some("coder"),
            "model",
            None,
            true,
        )
        .unwrap();
        assert!(core
            .profile("default")
            .unwrap()
            .agents
            .get("coder")
            .is_none());
        let revision = agent_removed["revision"].as_u64().unwrap();
        let no_agent = set_setting(
            &core,
            "default",
            revision,
            Some("coder"),
            "model",
            None,
            true,
        );
        assert!(matches!(no_agent, Err(Error::Conflict(_))), "{no_agent:?}");
        let mut broken = core.profile("default").unwrap();
        broken.agents.insert("coder".into(), json!("not-an-object"));
        core.save_profile("default", &broken).unwrap();
        let bad_agent = set_setting(
            &core,
            "default",
            core.profile_revision("default").unwrap(),
            Some("coder"),
            "model",
            None,
            true,
        );
        assert!(
            matches!(bad_agent, Err(Error::InvalidInput(_))),
            "{bad_agent:?}"
        );
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn editor_reads_and_saves_allowed_text_without_rewriting_the_profile() {
        let (core, home) = temp_core("editor");
        core.save_profile("default", &Profile::default()).unwrap();
        let skill = core
            .roots()
            .opencode_config_dir
            .join("skills/docs/SKILL.md");
        std::fs::create_dir_all(skill.parent().unwrap()).unwrap();
        std::fs::write(&skill, "---\ndescription: docs\n---\nbody\n").unwrap();
        let read = editor_read(&core, "default", "asset", Some("skills"), Some("docs")).unwrap();
        assert_eq!(read["label"], "skill: docs");
        let hash = read["hash"].as_str().unwrap();
        let revision = read["revision"].as_u64().unwrap();
        let profile_path = core.roots().profiles_dir.join("default.json");
        use std::os::unix::fs::MetadataExt;
        let before = std::fs::read(&profile_path).unwrap();
        let inode = std::fs::metadata(&profile_path).unwrap().ino();
        let saved = editor_save(
            &core,
            "default",
            revision,
            "asset",
            Some("skills"),
            Some("docs"),
            hash,
            "---\ndescription: docs\n---\nnew body\n",
        )
        .unwrap();
        assert_eq!(saved["revision"], revision);
        assert!(std::fs::read_to_string(&skill)
            .unwrap()
            .contains("new body"));
        assert_eq!(std::fs::read(&profile_path).unwrap(), before);
        assert_eq!(std::fs::metadata(&profile_path).unwrap().ino(), inode);
        let stale = editor_save(
            &core,
            "default",
            revision,
            "asset",
            Some("skills"),
            Some("docs"),
            hash,
            "stale\n",
        );
        assert!(matches!(stale, Err(Error::Conflict(_))), "{stale:?}");
        let current = editor_read(&core, "default", "asset", Some("skills"), Some("docs")).unwrap();
        let secret = editor_save(
            &core,
            "default",
            current["revision"].as_u64().unwrap(),
            "asset",
            Some("skills"),
            Some("docs"),
            current["hash"].as_str().unwrap(),
            "token sk-supersecret1234567890\n",
        );
        assert!(matches!(secret, Err(Error::InvalidInput(_))), "{secret:?}");
        let nul = editor_save(
            &core,
            "default",
            revision,
            "asset",
            Some("skills"),
            Some("docs"),
            hash,
            "text\0binary",
        );
        assert!(matches!(nul, Err(Error::InvalidInput(_))), "{nul:?}");
        let outside = home.join("outside.txt");
        std::fs::write(&outside, "outside\n").unwrap();
        std::fs::remove_file(&skill).unwrap();
        std::os::unix::fs::symlink(&outside, &skill).unwrap();
        let escaped = editor_read(&core, "default", "asset", Some("skills"), Some("docs"));
        assert!(
            matches!(escaped, Err(Error::InvalidInput(_))),
            "{escaped:?}"
        );
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn editor_blocks_shared_overlay_mcp_and_keeps_overlay_edits_working() {
        let (core, home) = temp_core("overlayedit");
        core.save_profile("default", &Profile::default()).unwrap();
        let dir = core.roots().overlay_dir("default");
        std::fs::create_dir_all(dir.join("agents")).unwrap();
        std::fs::create_dir_all(dir.join("skills/ghost")).unwrap();
        std::fs::write(dir.join("agents/helper.md"), "---\nname: helper\n---\n").unwrap();
        std::fs::write(
            dir.join("mcp.json"),
            "{\"server\":{\"command\":[\"echo\"]}}\n",
        )
        .unwrap();
        let store = harnesser_core::OverlayStore::new(core.roots().overlay_root());
        let mut manifest = harnesser_core::OverlayManifest::default();
        manifest.upsert(overlay_entry(harnesser_core::OverlayKind::Agent, "helper"));
        manifest.upsert(overlay_entry(harnesser_core::OverlayKind::Mcp, "server"));
        store.save("default", &manifest).unwrap();
        let view = overlay_view(&core, "default").unwrap();
        let items = view["items"].as_array().unwrap();
        let agent = items.iter().find(|item| item["kind"] == "agents").unwrap();
        assert_eq!(agent["editable"], true);
        let mcp = items.iter().find(|item| item["kind"] == "mcps").unwrap();
        assert_eq!(mcp["editable"], false);
        let read =
            editor_read(&core, "default", "overlay", Some("agents"), Some("helper")).unwrap();
        let saved = editor_save(
            &core,
            "default",
            read["revision"].as_u64().unwrap(),
            "overlay",
            Some("agents"),
            Some("helper"),
            read["hash"].as_str().unwrap(),
            "---\nname: helper\n---\nupdated\n",
        )
        .unwrap();
        assert_eq!(saved["revision"], read["revision"]);
        let mcp_read = editor_read(&core, "default", "overlay", Some("mcps"), Some("server"));
        assert!(
            matches!(mcp_read, Err(Error::InvalidInput(_))),
            "{mcp_read:?}"
        );
        let inv = inventory_view(&core, "default").unwrap();
        let mcp_item = inv["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["kind"] == "mcps")
            .unwrap();
        assert_eq!(mcp_item["editable"], false);
        let asset_mcp = editor_read(&core, "default", "asset", Some("mcps"), Some("server"));
        assert!(
            matches!(asset_mcp, Err(Error::InvalidInput(_))),
            "{asset_mcp:?}"
        );
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn shell_commands_group_by_head_with_counts_and_samples() {
        let call = |at: u64, session: &str, status: &str, input: &str| activity_store::ShellCall {
            at,
            session_id: session.into(),
            status: status.into(),
            ms: Some(10),
            input: input.into(),
        };
        let calls = vec![
            call(10, "s1", "completed", "cd /repo && cargo test -q parser"),
            call(11, "s1", "completed", "cargo test -q parser"),
            call(12, "s1", "completed", "cargo test -q parser"),
            call(13, "s2", "completed", "cargo test -q other"),
            call(14, "s2", "error", "cargo test"),
            call(15, "s1", "completed", "git status --short"),
            call(16, "s1", "completed", "git diff main...HEAD"),
            call(17, "s1", "completed", "npm run build"),
            call(18, "s1", "completed", "npm run test"),
            call(19, "s1", "completed", "rg TODO src"),
        ];
        let view = shell_commands_json(&calls);
        assert_eq!(view["analyzed"], 10);
        assert_eq!(view["truncated"], false);
        assert_eq!(view["clusters_total"], 6);
        let clusters = view["clusters"].as_array().unwrap();
        assert_eq!(clusters.len(), 6);
        let cargo = clusters.iter().find(|c| c["key"] == "cargo test").unwrap();
        assert_eq!(cargo["runs"], 5);
        assert_eq!(cargo["failed"], 1);
        assert_eq!(cargo["sessions"], 2);
        assert_eq!(cargo["variants"], 4);
        assert_eq!(cargo["top"], "cargo test -q parser");
        assert_eq!(cargo["samples"][0]["runs"], 2);
        assert!(clusters.iter().any(|c| c["key"] == "git status"));
        assert!(clusters.iter().any(|c| c["key"] == "git diff"));
        assert!(clusters.iter().any(|c| c["key"] == "npm run build"));
        assert!(clusters.iter().any(|c| c["key"] == "npm run test"));
        assert!(clusters.iter().any(|c| c["key"] == "rg"));
    }

    #[test]
    fn create_command_writes_overlay_markdown_and_guards() {
        let (core, home) = temp_core("create-command");
        core.save_profile("default", &Profile::default()).unwrap();
        let revision = core.profile_revision("default").unwrap();
        let bad = create_command(&core, "default", revision, "Bad Name", "desc", "body");
        assert!(matches!(bad, Err(Error::InvalidInput(_))), "{bad:?}");
        let secret = create_command(
            &core,
            "default",
            revision,
            "secret-cmd",
            "desc",
            "echo ghp_1234567890abcdefghijklmnop",
        );
        assert!(matches!(secret, Err(Error::InvalidInput(_))), "{secret:?}");
        let created = create_command(
            &core,
            "default",
            revision,
            "cargo-test",
            "Run cargo test",
            "Run the suite with `$ARGUMENTS`.\n",
        )
        .unwrap();
        assert_eq!(created["command"]["id"], "cargo-test");
        assert_eq!(created["command"]["file"], "commands/cargo-test.md");
        let path = core
            .roots()
            .overlay_dir("default")
            .join("commands/cargo-test.md");
        let text = fs::read_to_string(&path).unwrap();
        assert_eq!(
            text,
            "---\ndescription: \"Run cargo test\"\n---\nRun the suite with `$ARGUMENTS`.\n"
        );
        let manifest = core.overlay_store().load("default").unwrap();
        let entry = manifest.find(OverlayKind::Command, "cargo-test").unwrap();
        assert_eq!(entry.source, OverlayOrigin::Local);
        let duplicate = create_command(
            &core,
            "default",
            revision,
            "cargo-test",
            "Run it again",
            "body",
        );
        assert!(
            matches!(duplicate, Err(Error::Conflict(_))),
            "{duplicate:?}"
        );
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn changes_view_lists_current_profile_customizations() {
        let (core, home) = temp_core("changes");
        let mut profile = Profile::default();
        profile.disabled.set(ItemKind::Skill, "docs", true);
        profile
            .settings
            .insert("model".into(), json!("provider/model"));
        profile
            .agents
            .insert("coder".into(), json!({"model": "provider/coder"}));
        profile.permissions.push(harnesser_core::PermissionRule {
            action: "shell".into(),
            resource: "git *".into(),
            effect: harnesser_core::PermissionEffect::Allow,
        });
        profile.usage.keep.insert("docs".into());
        profile.usage.alert_percent = Some(8);
        core.save_profile("default", &profile).unwrap();
        let catalog = core.roots().opencode_config_dir.clone();
        std::fs::create_dir_all(&catalog).unwrap();
        std::fs::write(
            catalog.join("opencode.json"),
            json!({"skills": {"docs": {"description": "Docs"}}}).to_string(),
        )
        .unwrap();
        let overlay = core.roots().overlay_dir("default");
        std::fs::create_dir_all(&overlay).unwrap();
        std::fs::write(overlay.join("AGENTS.md"), "instructions").unwrap();
        harnesser_core::overlay::OverlayStore::new(core.roots().overlay_root())
            .save(
                "default",
                &harnesser_core::OverlayManifest {
                    version: 1,
                    entries: vec![harnesser_core::OverlayEntry {
                        kind: harnesser_core::OverlayKind::Instructions,
                        id: "AGENTS.md".into(),
                        source: harnesser_core::OverlayOrigin::Local,
                        spec: String::new(),
                        version: String::new(),
                        hash: String::new(),
                        installed_at: 1,
                        shadows_catalog: false,
                    }],
                },
            )
            .unwrap();
        let view = changes_view(&core, "default").unwrap();
        assert!(view["disabled"]
            .as_array()
            .unwrap()
            .iter()
            .any(|x| x["kind"] == "skills" && x["id"] == "docs"));
        assert!(view["settings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|x| x["scope"] == "profile" && x["key"] == "model"));
        assert!(view["settings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|x| x["scope"] == "agent" && x["agent"] == "coder" && x["key"] == "model"));
        assert_eq!(view["permissions"].as_array().unwrap().len(), 1);
        assert_eq!(view["keep"], json!(["docs"]));
        assert_eq!(view["alert_percent"], 8);
        assert_eq!(view["overlay"].as_array().unwrap().len(), 1);
        assert_eq!(view["total"].as_u64().unwrap(), 7);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn overlay_remove_redacts_paths_and_doctor_never_exposes_home_paths() {
        let (core, home) = temp_core("redact");
        core.save_profile("default", &Profile::default()).unwrap();
        let dir = core.roots().overlay_dir("default");
        std::fs::create_dir_all(&dir).unwrap();
        let store = harnesser_core::OverlayStore::new(core.roots().overlay_root());
        let mut manifest = harnesser_core::OverlayManifest::default();
        manifest.upsert(overlay_entry(harnesser_core::OverlayKind::Skill, "ghost"));
        store.save("default", &manifest).unwrap();
        let doctor = doctor_view(&core, "default").unwrap();
        let doctor_text = doctor["issues"].to_string();
        assert!(
            !doctor_text.contains(&home.display().to_string()),
            "{doctor_text}"
        );
        let revision = core.profile_revision("default").unwrap();
        let removed = overlay_remove(&core, "default", revision, "skills", "ghost").unwrap();
        let warnings = removed["warnings"].as_array().unwrap();
        assert_eq!(warnings.len(), 1);
        let warning = warnings[0].as_str().unwrap();
        assert!(!warning.contains(&home.display().to_string()), "{warning}");
        assert!(warning.contains("…/ghost"), "{warning}");
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn pin_plugin_checks_revisions_and_unpin_preserves_edits() {
        let (core, home) = temp_core("pin");
        core.save_profile("default", &Profile::default()).unwrap();
        let dir = core.roots().overlay_dir("default");
        let plugin = dir.join("plugins/demo");
        std::fs::create_dir_all(&plugin).unwrap();
        std::fs::write(plugin.join("index.js"), "export default {}\n").unwrap();
        let store = harnesser_core::OverlayStore::new(core.roots().overlay_root());
        let mut manifest = harnesser_core::OverlayManifest::default();
        manifest.upsert(overlay_entry(harnesser_core::OverlayKind::Plugin, "demo"));
        store.save("default", &manifest).unwrap();
        let revision = core.profile_revision("default").unwrap();
        let pinned = pin_plugin(&core, "default", revision, "demo", true).unwrap();
        assert_eq!(pinned["messages"][0], "demo local copy pinned");
        let saved = core.profile("default").unwrap();
        assert_eq!(saved.plugins.len(), 1);
        assert_eq!(saved.plugins[0].name, "demo");
        // Pins live in the sidecar, so a profile edit changes the revision.
        core.edit_profile("default", revision, |profile| {
            profile.description = "edited".into();
            Ok(())
        })
        .unwrap();
        let stale = pin_plugin(&core, "default", revision, "demo", true);
        assert!(matches!(stale, Err(Error::Conflict(_))), "{stale:?}");
        let saved = core.profile("default").unwrap();
        assert_eq!(saved.description, "edited");
        assert_eq!(saved.plugins.len(), 1);
        let revision = core.profile_revision("default").unwrap();
        let unpinned = pin_plugin(&core, "default", revision, "demo", false).unwrap();
        assert!(unpinned["messages"][0]
            .as_str()
            .unwrap()
            .contains("follows"));
        assert!(core.profile("default").unwrap().plugins.is_empty());
        core.edit_profile("default", revision, |profile| {
            profile.description = "edited again".into();
            Ok(())
        })
        .unwrap();
        let stale = pin_plugin(&core, "default", revision, "demo", false);
        assert!(matches!(stale, Err(Error::Conflict(_))), "{stale:?}");
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn remove_asset_and_trim_handle_guards_counts_and_kept_skills() {
        let (core, home) = temp_core("trim");
        let pin = harnesser_core::domain::PluginPin {
            name: "demo".into(),
            spec: "demo".into(),
            version: "1".into(),
            dir: home.join("store/demo"),
            hash: "h".into(),
            source: None,
        };
        core.save_profile(
            "default",
            &Profile {
                plugins: vec![pin],
                ..Default::default()
            },
        )
        .unwrap();
        let dir = core.roots().overlay_dir("default");
        let plugin = dir.join("plugins/demo");
        std::fs::create_dir_all(&plugin).unwrap();
        std::fs::write(plugin.join("index.js"), "export default {}\n").unwrap();
        let store = harnesser_core::OverlayStore::new(core.roots().overlay_root());
        let mut manifest = harnesser_core::OverlayManifest::default();
        manifest.upsert(overlay_entry(harnesser_core::OverlayKind::Plugin, "demo"));
        store.save("default", &manifest).unwrap();
        let revision = core.profile_revision("default").unwrap();
        let removed = remove_asset(&core, "default", revision, "plugins", "demo").unwrap();
        assert_eq!(removed["removed"], "demo");
        assert!(core.profile("default").unwrap().plugins.is_empty());
        assert!(
            harnesser_core::OverlayStore::new(core.roots().overlay_root())
                .load("default")
                .unwrap()
                .entries
                .is_empty()
        );
        let not_removable = remove_asset(
            &core,
            "default",
            core.profile_revision("default").unwrap(),
            "skills",
            "docs",
        );
        assert!(
            matches!(not_removable, Err(Error::InvalidInput(_))),
            "{not_removable:?}"
        );
        assert!(validate_item_id("..").is_err());
        assert!(validate_item_id(".").is_err());

        let duplicate = vec![
            TrimItem {
                kind: "skills".into(),
                id: "docs".into(),
            },
            TrimItem {
                kind: "skill".into(),
                id: "docs".into(),
            },
        ];
        let trimmed = apply_trim(
            &core,
            "default",
            core.profile_revision("default").unwrap(),
            &duplicate,
        )
        .unwrap();
        assert_eq!(trimmed["disabled"], 1);
        assert!(core
            .profile("default")
            .unwrap()
            .disabled
            .skills
            .contains("docs"));
        let invalid = apply_trim(
            &core,
            "default",
            core.profile_revision("default").unwrap(),
            &[TrimItem {
                kind: "agents".into(),
                id: "coder".into(),
            }],
        );
        assert!(
            matches!(invalid, Err(Error::InvalidInput(_))),
            "{invalid:?}"
        );
        let empty = apply_trim(
            &core,
            "default",
            core.profile_revision("default").unwrap(),
            &[],
        );
        assert!(matches!(empty, Err(Error::InvalidInput(_))), "{empty:?}");
        let mut profile = core.profile("default").unwrap();
        profile.disabled.set(ItemKind::Skill, "docs", false);
        profile.usage.keep.insert("docs".into());
        core.save_profile("default", &profile).unwrap();
        let kept = apply_trim(
            &core,
            "default",
            core.profile_revision("default").unwrap(),
            &[TrimItem {
                kind: "skills".into(),
                id: "docs".into(),
            }],
        );
        assert!(matches!(kept, Err(Error::InvalidInput(_))), "{kept:?}");
        assert!(!core
            .profile("default")
            .unwrap()
            .disabled
            .skills
            .contains("docs"));
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn clone_and_rename_never_replace_an_existing_destination() {
        let (core, home) = temp_core("dest");
        core.save_profile(
            "source",
            &Profile {
                description: "source".into(),
                ..Default::default()
            },
        )
        .unwrap();
        core.save_profile(
            "dest",
            &Profile {
                description: "keep".into(),
                ..Default::default()
            },
        )
        .unwrap();
        let destination = core.roots().profiles_dir.join("dest.json");
        let before = std::fs::read(&destination).unwrap();
        let revision = core.profile_revision("source").unwrap();
        let clone = core.clone_profile_checked("source", revision, "dest");
        assert!(matches!(clone, Err(Error::InvalidInput(_))), "{clone:?}");
        assert_eq!(std::fs::read(&destination).unwrap(), before);
        let rename = core.rename_profile_checked("source", revision, "dest");
        assert!(matches!(rename, Err(Error::InvalidInput(_))), "{rename:?}");
        assert_eq!(std::fs::read(&destination).unwrap(), before);
        assert_eq!(core.profile("source").unwrap().description, "source");
        let stale_clone = core.clone_profile_checked("source", revision - 1, "fresh");
        assert!(
            matches!(stale_clone, Err(Error::Conflict(_))),
            "{stale_clone:?}"
        );
        let stale_rename = core.rename_profile_checked("source", revision - 1, "fresh");
        assert!(
            matches!(stale_rename, Err(Error::Conflict(_))),
            "{stale_rename:?}"
        );
        core.clone_profile_checked("source", revision, "fresh")
            .unwrap();
        assert_eq!(core.profile("fresh").unwrap().description, "source");
        assert_eq!(profiles(&core, &home).unwrap()["folder"], "~");
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn prompt_view_lists_parts_and_files_and_redacts_file_views() {
        let (core, home) = temp_core("promptview");
        let mut profile = Profile {
            description: "Prompt test".into(),
            ..Default::default()
        };
        profile
            .settings
            .insert("api_key".into(), json!("sk-supersecretvalue"));
        core.save_profile("default", &profile).unwrap();
        let catalog = core.roots().opencode_config_dir.clone();
        std::fs::create_dir_all(&catalog).unwrap();
        let instructions = catalog.join("AGENTS.md");
        std::fs::write(&instructions, "hello from instructions\n").unwrap();
        let measurement = context::Measurement {
            profile: "default".into(),
            measured_prompt: 1000,
            parts: vec![
                ("Base harness prompt".into(), 400),
                ("/AGENTS.md".into(), 100),
                ("mcp-guidance".into(), 100),
                ("skill-guidance".into(), 100),
            ],
            measured_at: 123,
            disabled: Some(profile.disabled.clone()),
        };
        context::save(&core, &measurement).unwrap();

        let view = prompt_view(&core, "default", 0).unwrap();
        assert_eq!(view["measured"], true);
        assert_eq!(view["total"], 1000);
        let rows = view["rows"].as_array().unwrap();
        assert!(rows.iter().any(|row| row["title"] == "Base system prompt"));
        assert!(rows.iter().any(|row| row["title"]
            .as_str()
            .unwrap_or_default()
            .contains("AGENTS.md")));
        assert!(rows.iter().any(|row| row["title"] == "MCP guidance"));
        assert!(rows.iter().any(|row| row["title"] == "Skill list"));
        assert!(rows.iter().any(|row| row["title"] == "Tools and other"));
        let files = view["files"].as_array().unwrap();
        let profile_key = files
            .iter()
            .find(|file| file["name"] == "default.json")
            .unwrap()["key"]
            .as_str()
            .unwrap()
            .to_string();
        let instructions_key = files
            .iter()
            .find(|file| file["name"] == "AGENTS.md")
            .unwrap()["key"]
            .as_str()
            .unwrap()
            .to_string();

        let profile_file = prompt_file_read(&core, "default", &profile_key).unwrap();
        assert_eq!(profile_file["masked"], true);
        let text = profile_file["text"].as_str().unwrap();
        assert!(!text.contains("sk-supersecretvalue"), "{text}");
        assert!(text.contains("***"), "{text}");
        let read = prompt_file_read(&core, "default", &instructions_key).unwrap();
        assert_eq!(read["text"], "hello from instructions\n");
        assert_eq!(read["masked"], false);

        std::fs::write(&instructions, "token sk-abcdefghijklmnop\n").unwrap();
        let secret = prompt_file_read(&core, "default", &instructions_key);
        assert!(matches!(secret, Err(Error::InvalidInput(_))), "{secret:?}");
        std::fs::write(&instructions, b"text\0binary").unwrap();
        let binary = prompt_file_read(&core, "default", &instructions_key);
        assert!(matches!(binary, Err(Error::InvalidInput(_))), "{binary:?}");
        let unknown = prompt_file_read(&core, "default", "9999");
        assert!(
            matches!(unknown, Err(Error::InvalidInput(_))),
            "{unknown:?}"
        );

        // Catalog-listed files outside the allowed roots stay terminal-only;
        // symlinks escaping the roots are refused too.
        let outside = home.join("outside.md");
        std::fs::write(&outside, "outside text\n").unwrap();
        let escaped = core.roots().opencode_config_dir.join("escaped.md");
        std::os::unix::fs::symlink(&outside, &escaped).unwrap();
        std::fs::write(
            core.roots().opencode_config_dir.join("opencode.json"),
            json!({"instructions": [outside.display().to_string(), escaped.display().to_string()]})
                .to_string(),
        )
        .unwrap();
        let view = prompt_view(&core, "default", 0).unwrap();
        let listed: Vec<&Value> = view["files"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|file| file["note"] == "Listed under instructions in the catalog")
            .collect();
        assert_eq!(listed.len(), 2, "{view}");
        for file in listed {
            assert_eq!(file["viewable"], false, "{file}");
            let key = file["key"].as_str().unwrap();
            let read = prompt_file_read(&core, "default", key);
            assert!(matches!(read, Err(Error::InvalidInput(_))), "{read:?}");
        }
        let outside_home = home.with_file_name(format!(
            "{}-outside",
            home.file_name().unwrap().to_string_lossy()
        ));
        std::fs::write(&outside_home, "outside home\n").unwrap();
        let home_agents = core.roots().home.join("AGENTS.md");
        std::os::unix::fs::symlink(&outside_home, &home_agents).unwrap();
        let view = prompt_view(&core, "default", 0).unwrap();
        let home_file = view["files"]
            .as_array()
            .unwrap()
            .iter()
            .find(|file| file["note"] == "Instructions in your home folder")
            .unwrap();
        assert_eq!(home_file["viewable"], false, "{home_file}");
        let read = prompt_file_read(&core, "default", home_file["key"].as_str().unwrap());
        assert!(matches!(read, Err(Error::InvalidInput(_))), "{read:?}");
        let _ = std::fs::remove_file(&outside_home);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn prompt_parts_expose_sources_and_instruction_files_are_editable() {
        let (core, home) = temp_core("promptedit");
        let profile = Profile::default();
        core.save_profile("default", &profile).unwrap();
        let catalog = core.roots().opencode_config_dir.clone();
        std::fs::create_dir_all(&catalog).unwrap();
        let instructions = catalog.join("AGENTS.md");
        std::fs::write(&instructions, "old instructions\n").unwrap();
        let overlay = core.roots().overlay_dir("default");
        std::fs::create_dir_all(&overlay).unwrap();
        std::fs::write(overlay.join("mcp.json"), "{}").unwrap();
        let generated = core.roots().generated_dir(core.harness_id(), "default");
        std::fs::create_dir_all(&generated).unwrap();
        std::fs::write(generated.join("overrides.json"), "{}").unwrap();
        let measurement = context::Measurement {
            profile: "default".into(),
            measured_prompt: 1000,
            parts: vec![
                ("Base harness prompt".into(), 400),
                ("/AGENTS.md".into(), 100),
                ("mcp-guidance".into(), 100),
                ("skill-guidance".into(), 100),
            ],
            measured_at: 123,
            disabled: Some(profile.disabled.clone()),
        };
        context::save(&core, &measurement).unwrap();
        let view = prompt_view(&core, "default", 0).unwrap();
        let rows = view["rows"].as_array().unwrap();
        let instruction = rows
            .iter()
            .find(|row| row["kind"] == "instruction")
            .unwrap();
        let file_key = instruction["file_key"].as_str().unwrap().to_string();
        assert!(instruction["id"]
            .as_str()
            .unwrap()
            .starts_with("instruction:"));
        let builtin = rows
            .iter()
            .find(|row| row["title"] == "Base system prompt")
            .unwrap();
        assert_eq!(builtin["kind"], "builtin");
        let mcp = rows
            .iter()
            .find(|row| row["title"] == "MCP guidance")
            .unwrap();
        assert_eq!(mcp["kind"], "segment");
        assert!(mcp["items"].is_array());

        let files = view["files"].as_array().unwrap();
        let agents = files
            .iter()
            .find(|file| {
                file["name"] == "AGENTS.md"
                    && file["note"] == "Instructions shared by every profile"
            })
            .unwrap();
        assert_eq!(agents["key"], file_key.as_str());
        assert_eq!(agents["editable"], true);
        assert_eq!(agents["edit_target"], "prompt");
        let profile_file = files
            .iter()
            .find(|file| file["name"] == "default.json")
            .unwrap();
        assert_eq!(profile_file["edit_target"], "profile");
        let mcp_file = files
            .iter()
            .find(|file| file["name"] == "mcp.json")
            .unwrap();
        assert_eq!(mcp_file["editable"], false);
        assert!(mcp_file["edit_target"].is_null());
        let overrides_file = files
            .iter()
            .find(|file| file["name"] == "overrides.json")
            .unwrap();
        assert_eq!(overrides_file["editable"], false);

        let read = editor_read(&core, "default", "prompt", None, Some(&file_key)).unwrap();
        assert_eq!(read["content"], "old instructions\n");
        let rev = read["revision"].as_u64().unwrap();
        let hash = read["hash"].as_str().unwrap();
        let saved = editor_save(
            &core,
            "default",
            rev,
            "prompt",
            None,
            Some(&file_key),
            hash,
            "new instructions\n",
        )
        .unwrap();
        assert_eq!(saved["applied"], "full");
        assert_eq!(
            std::fs::read_to_string(&instructions).unwrap(),
            "new instructions\n"
        );
        let read_file = prompt_file_read(&core, "default", &file_key).unwrap();
        assert_eq!(read_file["editable"], true);
        assert_eq!(read_file["edit_target"], "prompt");
        assert_eq!(read_file["text"], "new instructions\n");

        let mcp_key = mcp_file["key"].as_str().unwrap();
        assert!(matches!(
            editor_read(&core, "default", "prompt", None, Some(mcp_key)),
            Err(Error::InvalidInput(_))
        ));
        let profile_key = profile_file["key"].as_str().unwrap();
        assert!(matches!(
            editor_read(&core, "default", "prompt", None, Some(profile_key)),
            Err(Error::InvalidInput(_))
        ));
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn install_validation_blocks_local_paths_and_keeps_remote_sources() {
        let (core, home) = temp_core("installcheck");
        core.save_profile("default", &Profile::default()).unwrap();
        let args = |kind, source: &str, name: Option<&str>, from_catalog: bool| InstallArguments {
            kind,
            source: source.into(),
            name: name.map(str::to_string),
            replace: false,
            from_catalog,
        };
        for source in [
            "/etc/passwd",
            "./plugin",
            "../plugin",
            "~/plugin",
            "file:plugin",
            "git+file:///tmp/repo",
            "git+/tmp/repo",
            "sub/file",
            "pkg@",
            "-evil-package",
            "package with space",
        ] {
            let bad = args(OverlayKind::Plugin, source, Some("demo"), false);
            assert!(
                validate_install_arguments(&core, "default", &bad).is_err(),
                "{source}"
            );
        }
        for source in [
            "github:owner/repo#main",
            "https://example.com/repo.git",
            "demo-package",
            "demo-package@1.2.3",
            "@scope/pkg@1.0",
        ] {
            let ok = args(OverlayKind::Plugin, source, None, false);
            assert!(
                validate_install_arguments(&core, "default", &ok).is_ok(),
                "{source}"
            );
        }
        let local_agent = args(OverlayKind::Agent, "/tmp/reviewer.md", None, false);
        assert!(validate_install_arguments(&core, "default", &local_agent).is_err());
        let catalog_agent = args(OverlayKind::Agent, "coder", None, true);
        assert!(validate_install_arguments(&core, "default", &catalog_agent).is_ok());
        let catalog_config = args(OverlayKind::Config, "", Some("opencode.json"), true);
        assert!(validate_install_arguments(&core, "default", &catalog_config).is_ok());
        let bad_config = args(OverlayKind::Config, "", Some("evil.json"), true);
        assert!(validate_install_arguments(&core, "default", &bad_config).is_err());
        let local_config = args(
            OverlayKind::Config,
            "/tmp/opencode.json",
            Some("opencode.jsonc"),
            false,
        );
        assert!(validate_install_arguments(&core, "default", &local_config).is_err());
        let missing_mcp_name = args(
            OverlayKind::Mcp,
            "{\"type\":\"local\",\"command\":[\"echo\"]}",
            None,
            false,
        );
        assert!(validate_install_arguments(&core, "default", &missing_mcp_name).is_err());
        let local_mcp = args(OverlayKind::Mcp, "/tmp/mcp.json", Some("demo"), false);
        assert!(validate_install_arguments(&core, "default", &local_mcp).is_err());
        let inline_mcp = args(
            OverlayKind::Mcp,
            "{\"type\":\"local\",\"command\":[\"echo\"]}",
            Some("demo"),
            false,
        );
        assert!(validate_install_arguments(&core, "default", &inline_mcp).is_ok());
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn overlay_mcp_install_and_update_jobs_return_safe_results() {
        let (core, home) = temp_core("jobmcp");
        core.save_profile("default", &Profile::default()).unwrap();
        let install = JobKind::OverlayInstall(InstallArguments {
            kind: OverlayKind::Mcp,
            source: r#"{"type":"local","command":["echo","hi"]}"#.into(),
            name: Some("demo".into()),
            replace: false,
            from_catalog: false,
        });
        let label = validate_job_request(&core, "default", &install).unwrap();
        assert!(label.to_lowercase().contains("mcp"));
        let result = run_job(&core, "default", &install).unwrap();
        assert_eq!(result["report"]["id"], "demo");
        assert_eq!(result["report"]["kind"], "mcps");
        assert_eq!(result["report"]["source"], "local");
        assert!(result["report"]["spec"]
            .as_str()
            .unwrap()
            .contains("inline config"));
        assert!(!result.to_string().contains(&home.display().to_string()));
        let mcp = core.roots().overlay_dir("default").join("mcp.json");
        assert!(mcp.is_file());
        let updated = run_job(
            &core,
            "default",
            &JobKind::OverlayUpdate {
                kind: Some(OverlayKind::Mcp),
                id: Some("demo".into()),
            },
        )
        .unwrap();
        assert_eq!(updated["updated"].as_array().unwrap().len(), 1);
        assert_eq!(updated["updated"][0]["id"], "demo");
        assert!(!updated.to_string().contains(&home.display().to_string()));
        let missing = run_job(
            &core,
            "default",
            &JobKind::OverlayUpdate {
                kind: Some(OverlayKind::Mcp),
                id: Some("absent".into()),
            },
        )
        .unwrap();
        assert_eq!(missing["updated"].as_array().unwrap().len(), 0);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn plugin_prompt_job_and_agent_validation_follow_the_profile() {
        let (core, home) = temp_core("jobplugin");
        core.save_profile("default", &Profile::default()).unwrap();
        let unknown = validate_job_request(
            &core,
            "default",
            &JobKind::AgentPrompt("missing-agent".into()),
        );
        assert!(
            matches!(unknown, Err(Error::InvalidInput(_))),
            "{unknown:?}"
        );
        let mut profile = core.profile("default").unwrap();
        profile.disabled.set(ItemKind::Agent, "coder", true);
        core.save_profile("default", &profile).unwrap();
        let disabled =
            validate_job_request(&core, "default", &JobKind::AgentPrompt("coder".into()));
        assert!(
            matches!(disabled, Err(Error::InvalidInput(_))),
            "{disabled:?}"
        );

        if std::process::Command::new("node")
            .arg("--version")
            .output()
            .is_err()
        {
            let _ = std::fs::remove_dir_all(&home);
            return;
        }
        let plugin = core.roots().overlay_dir("default").join("plugins/demo");
        let code = plugin.join(".opencode/plugins/sample.mjs");
        std::fs::create_dir_all(code.parent().unwrap()).unwrap();
        std::fs::write(
            &code,
            r#"export default {
  async server() {
    return {
      'experimental.chat.system.transform': async (_input, output) => {
        output.system[output.system.length - 1] += 'INJECTED SAMPLE TEXT'
      },
    }
  },
}
"#,
        )
        .unwrap();
        let job = JobKind::PluginText("demo".into());
        let label = validate_job_request(&core, "default", &job).unwrap();
        assert!(label.contains("demo"));
        let result = run_job(&core, "default", &job).unwrap();
        assert!(
            result["text"]
                .as_str()
                .unwrap()
                .contains("INJECTED SAMPLE TEXT"),
            "{result}"
        );
        let message = job_error_message(&Error::InvalidInput(format!(
            "cannot read {}",
            home.join("secret/file").display()
        )));
        assert!(!message.contains(&home.display().to_string()), "{message}");
        assert!(message.contains("…/file"), "{message}");
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn search_view_finds_profile_data_without_paths_or_secrets() {
        let (core, home) = temp_core("search");
        let mut profile = Profile {
            description: "Searchable profile".into(),
            ..Default::default()
        };
        profile.set_permission("shell", "*", Some(PermissionEffect::Ask));
        core.save_profile("default", &profile).unwrap();
        let catalog = core.roots().opencode_config_dir.clone();
        std::fs::create_dir_all(&catalog).unwrap();
        std::fs::write(catalog.join("AGENTS.md"), "prompt instructions\n").unwrap();
        let plugin = core.roots().overlay_dir("default").join("plugins/demo");
        std::fs::create_dir_all(&plugin).unwrap();
        std::fs::write(plugin.join("index.js"), "export default {}\n").unwrap();

        let results = search_view(&core, "default", "coder").unwrap();
        let rows = results["results"].as_array().unwrap();
        assert!(rows
            .iter()
            .any(|row| row["type"] == "asset" && row["id"] == "coder"));
        let shell = search_view(&core, "default", "shell").unwrap();
        let shell_rows = shell["results"].as_array().unwrap();
        assert!(shell_rows
            .iter()
            .any(|row| row["type"] == "policy" && row["action"] == "shell"));
        assert!(shell_rows
            .iter()
            .any(|row| row["type"] == "setting" && row["key"] == "shell"));
        let prompt = search_view(&core, "default", "AGENTS").unwrap();
        assert!(prompt["results"].as_array().unwrap().iter().any(|row| {
            row["type"] == "prompt-file" && row["title"] == "AGENTS.md" && row["viewable"] == true
        }));
        let overlay = search_view(&core, "default", "demo").unwrap();
        assert!(overlay["results"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| { row["type"] == "asset" && row["id"] == "demo" }));
        for value in [&results, &shell, &prompt, &overlay] {
            let text = value.to_string();
            assert!(!text.contains(&home.display().to_string()), "{text}");
        }
        let empty = search_view(&core, "default", "   ").unwrap();
        assert!(empty["results"].as_array().unwrap().is_empty());
        let long = "x".repeat(101);
        assert!(matches!(
            search_view(&core, "default", &long),
            Err(Error::InvalidInput(_))
        ));
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn usage_lists_configured_agents_and_mcp_servers_with_calls() {
        let (core, home) = temp_core("agentmcp");
        core.save_profile("default", &Profile::default()).unwrap();
        let overlay = core.roots().overlay_dir("default");
        std::fs::create_dir_all(&overlay).unwrap();
        std::fs::write(
            overlay.join("mcp.json"),
            json!({"server": {"type": "local", "command": ["echo"]}}).to_string(),
        )
        .unwrap();
        let db = usage::database(&home);
        if !db.starts_with(&home) {
            return;
        }
        std::fs::create_dir_all(db.parent().unwrap()).unwrap();
        let now = 1_800_000_000u64;
        let open = rusqlite::Connection::open(&db).unwrap();
        open.execute_batch(
            "CREATE TABLE session_part (session_id TEXT, type TEXT, time_created INTEGER, data TEXT);
             CREATE TABLE session_v2 (id TEXT, title TEXT, parent_id TEXT);
             INSERT INTO session_v2 VALUES ('s1', 'Task', NULL);",
        )
        .unwrap();
        let add = |at: u64, name: &str, status: &str, input: Value| {
            let data = json!({
                "name": name,
                "state": {"status": status, "input": input},
                "time": {"ran": 1000, "completed": 1250},
            });
            open.execute(
                "INSERT INTO session_part VALUES ('s1', 'tool', ?1, ?2)",
                ((at * 1000) as i64, data.to_string()),
            )
            .unwrap();
        };
        add(
            now - 100,
            "subagent",
            "completed",
            json!({"agent": "coder"}),
        );
        add(now - 95, "shell", "completed", json!({"command": "ls"}));
        add(
            now - 90,
            "server.search",
            "completed",
            json!({"query": "docs"}),
        );
        add(
            now - 85,
            "execute",
            "completed",
            json!({"code": "server.fetch()"}),
        );
        open.execute(
            "UPDATE session_part SET data = json_set(data, '$.state.metadata.toolCalls', json('[
                {\"tool\":\"server.fetch\",\"status\":\"error\",\"input\":{\"query\":\"bug\"}}
            ]')) WHERE data ->> '$.name' = 'execute'",
            [],
        )
        .unwrap();
        let sessions = core.roots().state_dir.join("sessions");
        std::fs::create_dir_all(&sessions).unwrap();
        std::fs::write(
            sessions.join("default.jsonl"),
            format!(
                "{}\n",
                json!({"session": "s1", "profile": "default", "at": now - 10 * 86_400})
            ),
        )
        .unwrap();

        let view = usage_view_at(&core, "default", "profile", 30, now).unwrap();
        let agents = view["agent_usage"].as_array().unwrap();
        let coder = agents.iter().find(|row| row["name"] == "coder").unwrap();
        assert_eq!(coder["calls"], 1);
        assert_eq!(coder["sessions"], 1);
        let mcps = view["mcps"].as_array().unwrap();
        let server = mcps.iter().find(|row| row["name"] == "server").unwrap();
        assert_eq!(server["calls"], 2);
        assert_eq!(server["failed"], 1);
        assert_eq!(server["sessions"], 1);
        let snap = snapshot(&core, "default", 30, now).unwrap();
        let snap_mcp = snap["usage"]["mcps"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["name"] == "server")
            .unwrap();
        assert_eq!(snap_mcp["calls"], 2);
        let snap_agent = snap["usage"]["agent_usage"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["name"] == "coder")
            .unwrap();
        assert_eq!(snap_agent["calls"], 1);
        let _ = std::fs::remove_dir_all(&home);
    }
}
