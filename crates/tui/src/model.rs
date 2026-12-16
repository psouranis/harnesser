//! What the screens show: sections, rows, settings, and prompt weight.

use crate::text;
use crate::{App, PluginSkills};
use harnesser_core::domain::{Inventory, Item, ItemKind, PermissionEffect, Profile, Source};
use harnesser_opencode::context::Measurement;
use harnesser_opencode::usage::{self, Count};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::PathBuf;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Section {
    Agents,
    Commands,
    Skills,
    Plugins,
    Mcp,
    Tools,
    Permissions,
    Settings,
    Overlay,
    Prompt,
    Usage,
}

impl Section {
    pub const ALL: [Self; 11] = [
        Self::Agents,
        Self::Commands,
        Self::Skills,
        Self::Plugins,
        Self::Mcp,
        Self::Tools,
        Self::Permissions,
        Self::Settings,
        Self::Overlay,
        Self::Prompt,
        Self::Usage,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Agents => "Agents",
            Self::Commands => "Commands",
            Self::Skills => "Skills",
            Self::Plugins => "Plugins",
            Self::Mcp => "MCP",
            Self::Tools => "Tools",
            Self::Permissions => "Permissions",
            Self::Settings => "Settings",
            Self::Overlay => "Overlay",
            Self::Prompt => "Prompt",
            Self::Usage => "Usage",
        }
    }

    pub fn kind(self) -> Option<ItemKind> {
        match self {
            Self::Agents => Some(ItemKind::Agent),
            Self::Commands => Some(ItemKind::Command),
            Self::Skills => Some(ItemKind::Skill),
            Self::Plugins => Some(ItemKind::Plugin),
            Self::Mcp => Some(ItemKind::Mcp),
            Self::Tools => Some(ItemKind::Tool),
            _ => None,
        }
    }

    pub fn of(kind: ItemKind) -> Self {
        match kind {
            ItemKind::Agent => Self::Agents,
            ItemKind::Command => Self::Commands,
            ItemKind::Skill => Self::Skills,
            ItemKind::Plugin => Self::Plugins,
            ItemKind::Mcp => Self::Mcp,
            ItemKind::Tool => Self::Tools,
        }
    }

    /// The slice of the context bar this section controls.
    pub fn segment(self) -> Option<usize> {
        match self {
            Self::Mcp => Some(MCP),
            Self::Skills => Some(SKILLS),
            Self::Tools => Some(OTHER),
            _ => None,
        }
    }

    /// A blank line in the rail separates assets, rules, and the prompt.
    pub fn starts_group(self) -> bool {
        matches!(self, Self::Permissions | Self::Prompt)
    }
}

const HARNESS: usize = 0;
const INSTRUCTIONS: usize = 1;
pub const MCP: usize = 2;
pub const SKILLS: usize = 3;
const OTHER: usize = 4;
pub const SEGMENTS: [&str; 5] = [
    "harness",
    "instructions",
    "MCP",
    "skills",
    "tools and other",
];

#[derive(Clone, Copy, Debug)]
pub enum Values {
    /// Switches with space; the value is OpenCode's default.
    Bool(bool),
    Choice(&'static [&'static str]),
    Free,
}

pub struct SettingDef {
    pub group: &'static str,
    pub key: &'static str,
    pub label: &'static str,
    pub about: &'static str,
    pub values: Values,
}

const fn def(
    group: &'static str,
    key: &'static str,
    label: &'static str,
    values: Values,
    about: &'static str,
) -> SettingDef {
    SettingDef {
        group,
        key,
        label,
        about,
        values,
    }
}

use Values::{Bool, Choice, Free};

#[rustfmt::skip]
pub const SETTINGS: &[SettingDef] = &[
    def("Model", "model", "Default model", Free, "Model used when an agent does not pick its own: provider/model#variant."),
    def("Model", "default_agent", "Default agent", Free, "Primary agent a new session starts with."),
    def("Session", "snapshots", "Snapshots", Bool(true), "Filesystem snapshots, used by undo and revert."),
    def("Session", "compaction", "Compaction", Free, "When and how long conversations are summarized."),
    def("Session", "tool_output", "Tool output limit", Free, "Truncation thresholds: max_lines and max_bytes."),
    def("Session", "references", "References", Free, "Named extra directories or repos for context."),
    def("Session", "media", "Images", Free, "Image attachment limits and resizing."),
    def("Editing", "formatter", "Formatters", Bool(false), "Format files after the agent edits them."),
    def("Editing", "lsp", "Language servers", Bool(false), "Feed diagnostics back to the agent."),
    def("Editing", "watcher", "File watcher", Free, "Paths the file watcher skips."),
    def("Editing", "shell", "Shell", Free, "Shell for the terminal and the shell tool."),
    def("Background", "automations", "Automations", Bool(false), "Timers, cron and MCP push."),
    def("Background", "warming", "Keep sessions warm", Bool(false), "Keep active sessions warm between turns."),
    def("Background", "websearch", "Web search", Free, "Web search provider. Off disables it."),
    def("Background", "update", "Updates", Choice(&["disable", "notify", "auto"]), "Self-update behavior."),
    def("Background", "share", "Sharing", Choice(&["manual", "auto", "disabled"]), "Session sharing."),
    def("Background", "timezone", "Timezone", Free, "IANA timezone for schedules."),
];

#[rustfmt::skip]
pub const AGENT_SETTINGS: &[SettingDef] = &[
    def("Model", "model", "Model", Free, "provider/model#variant for this agent only."),
    def("Model", "temperature", "Temperature", Free, "Sampling temperature."),
    def("Model", "top_p", "Top-p", Free, "Nucleus sampling."),
    def("Behavior", "steps", "Step limit", Free, "Most model steps it may take in one turn."),
    def("Behavior", "mode", "Mode", Choice(&["primary", "subagent", "all"]), "Pick it yourself, let other agents call it, or both."),
    def("Behavior", "description", "Description", Free, "Tells the parent agent when to use it."),
    def("Display", "hidden", "Hidden", Bool(false), "Leave it out of @ autocomplete."),
    def("Display", "color", "Color", Free, "Hex color or a theme color name."),
];

/// Turns typed text into a value. Settings that only take text stay text, so a
/// model called "1" is not a number.
pub fn typed_value(key: &str, raw: &str) -> Value {
    const TEXT: &[&str] = &[
        "model",
        "default_agent",
        "shell",
        "timezone",
        "update",
        "share",
        "mode",
        "description",
        "color",
    ];
    if TEXT.contains(&key) {
        Value::String(raw.trim().to_string())
    } else {
        text::parse_value(raw)
    }
}

#[derive(Clone, Debug)]
pub struct SettingRow {
    pub key: String,
    pub label: String,
    pub about: String,
    pub values: Values,
    /// This profile's override, if any.
    pub own: Option<Value>,
    /// Where the value comes from without an override.
    pub inherited: Option<(&'static str, Value)>,
}

impl SettingRow {
    pub fn value(&self) -> Option<&Value> {
        self.own
            .as_ref()
            .or(self.inherited.as_ref().map(|(_, value)| value))
    }
}

#[derive(Clone, Debug)]
pub struct FileRow {
    pub name: String,
    pub note: String,
    pub path: PathBuf,
    pub tokens: u64,
}

#[derive(Clone, Debug)]
pub enum Row {
    Gap,
    Head(String),
    Item(Item),
    Action {
        action: String,
        label: String,
    },
    Rule {
        action: String,
        label: String,
        resource: String,
        effect: PermissionEffect,
    },
    Setting(SettingRow),
    Overlay(usize),
    Part {
        title: String,
        about: String,
        segment: usize,
        tokens: u64,
    },
    File(FileRow),
    Use {
        kind: usage::Kind,
        name: String,
        count: Count,
    },
}

impl Row {
    pub fn selectable(&self) -> bool {
        !matches!(self, Self::Gap | Self::Head(_))
    }

    /// Identity that survives regrouping, so the cursor stays on its row.
    pub fn key(&self) -> String {
        match self {
            Self::Gap | Self::Head(_) => String::new(),
            Self::Item(item) => item.id.clone(),
            Self::Action { action, .. } => action.clone(),
            Self::Rule {
                action, resource, ..
            } => format!("{action}\n{resource}"),
            Self::Setting(row) => row.key.clone(),
            Self::Overlay(index) => index.to_string(),
            Self::Part { title, about, .. } => format!("{title}\n{about}"),
            Self::File(file) => file.path.display().to_string(),
            Self::Use { kind, name, .. } => format!("{kind:?}\n{name}"),
        }
    }
}

/// Everyday wording for OpenCode's permission actions, safest first.
pub const ACTIONS: &[(&str, &str)] = &[
    ("read", "Read files"),
    ("glob", "Find paths"),
    ("grep", "Search contents"),
    ("edit", "Change files"),
    ("external_directory", "Leave the project folder"),
    ("shell", "Run commands"),
    ("execute", "Run Code Mode"),
    ("webfetch", "Fetch a URL"),
    ("websearch", "Search the web"),
    ("browser", "Control the browser"),
    ("generate_image", "Make images"),
    ("subagent", "Launch subagents"),
    ("skill", "Load skills"),
    ("question", "Ask you questions"),
    ("opencode_list_mcp_resources", "List MCP resources"),
    ("opencode_read_mcp_resource", "Read MCP resources"),
];

pub fn action_label(action: &str) -> String {
    ACTIONS
        .iter()
        .find(|(id, _)| *id == action)
        .map(|(_, label)| label.to_string())
        .unwrap_or_else(|| action.to_string())
}

/// A shell command pattern filed under another action never stops a command.
pub fn misplaced_command(action: &str, resource: &str) -> bool {
    const COMMANDS: &[&str] = &[
        "apt",
        "brew",
        "bun",
        "cargo",
        "chmod",
        "curl",
        "docker",
        "gh",
        "git",
        "kubectl",
        "make",
        "mv",
        "npm",
        "pip",
        "pnpm",
        "rm",
        "ssh",
        "sudo",
        "systemctl",
        "wget",
        "yarn",
    ];
    action != "shell"
        && resource
            .split_whitespace()
            .next()
            .is_some_and(|word| COMMANDS.contains(&word))
        && resource.contains(' ')
}

/// Agent mode and model, as its definition sets them.
pub fn agent_facts(item: &Item) -> (&'static str, Option<String>) {
    let detail = item.detail.as_deref().unwrap_or_default();
    let field = |name: &str| {
        detail
            .split(" · ")
            .find_map(|part| part.strip_prefix(name))
            .map(str::to_string)
    };
    let mode = match field("mode ").as_deref() {
        Some("primary") => "primary",
        Some("all") => "both",
        Some(_) => "subagent",
        None if item.source == Source::Builtin && matches!(item.id.as_str(), "build" | "plan") => {
            "primary"
        }
        None if item.source == Source::Builtin => "subagent",
        None => "both",
    };
    (mode, field("model "))
}

/// Tokens of one skill list entry. OpenCode counts four characters per token
/// of `{"id":…,"name":…,"description":…},`.
pub fn entry_tokens(id: &str, name: &str, description: &str) -> u64 {
    const WRAPPING: usize = 36;
    let length = |text: &str| text.chars().count();
    (WRAPPING + length(id) + length(name) + length(description)).div_ceil(4) as u64
}

/// Shortened skills send at most 180 characters of description.
fn skill_weight(item: &Item, profile: &Profile) -> u64 {
    let mut text = item
        .description
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if profile.short_skills.contains(&item.id)
        && matches!(item.source, Source::Global | Source::Profile)
    {
        text = text.chars().take(180).collect();
    }
    entry_tokens(&item.id, &item.name, &text)
}

/// Splits a measurement into the five bar segments.
pub fn split(measured: &Measurement) -> [f64; 5] {
    let mut out = [0.0; 5];
    for (title, tokens) in &measured.parts {
        if let Some(segment) = segment_of(title) {
            out[segment] += *tokens as f64;
        }
    }
    let known: f64 = out.iter().sum();
    out[OTHER] = (measured.measured_prompt as f64 - known).max(0.0);
    out
}

fn segment_of(title: &str) -> Option<usize> {
    if title.starts_with("mcp-guidance") {
        Some(MCP)
    } else if title.starts_with("skill-guidance") {
        Some(SKILLS)
    } else if title.starts_with('/') && title.ends_with(".md") {
        Some(INSTRUCTIONS)
    } else if title.starts_with("codemode")
        || [
            "Base harness prompt",
            "Model identity",
            "date",
            "environment",
        ]
        .contains(&title)
    {
        Some(HARNESS)
    } else {
        None
    }
}

fn part_text(title: &str) -> (String, String) {
    if title.starts_with('/') {
        // Two files can share a name, so keep the folder.
        let mut parts = title.rsplit('/');
        let file = parts.next().unwrap_or(title);
        let folder = parts.next().unwrap_or_default();
        return (
            format!("{folder}/{file}"),
            format!("Instructions OpenCode found here when this profile was measured: {title}"),
        );
    }
    let (name, about) = match title {
        "Base harness prompt" => (
            "Base system prompt",
            "Built into OpenCode. Every profile gets it.",
        ),
        "Model identity" => ("Model identity", "Tells the model which model it is."),
        "date" => ("Date", "Today's date."),
        "environment" => ("Environment", "Working folder, platform and shell."),
        _ if title.starts_with("codemode") => (
            "Code Mode",
            "How to call tools from JavaScript. Sent while the execute tool is on.",
        ),
        _ => (title, "Part of the prompt."),
    };
    (name.to_string(), about.to_string())
}

#[derive(Clone, Copy, Debug)]
pub struct Weight {
    pub segments: [f64; 5],
    /// Changed since it was measured, so the number is an estimate.
    pub estimated: bool,
    pub change: i64,
}

impl Weight {
    pub fn total(&self) -> u64 {
        self.segments.iter().sum::<f64>().round() as u64
    }
}

impl App<'_> {
    pub fn working(&self, id: &str) -> Option<&Profile> {
        if id == self.profile_id {
            return Some(&self.profile);
        }
        self.drafts.get(id).or_else(|| self.saved.get(id))
    }

    fn world(&self, id: &str) -> Option<(&Inventory, &PluginSkills)> {
        if id == self.profile_id {
            return Some((&self.inventory, &self.plugin_skills));
        }
        let world = self.worlds.get(id)?;
        Some((&world.inventory, &world.plugin_skills))
    }

    /// Tokens an item adds to the open profile's prompt.
    pub fn weight(&self, item: &Item) -> Option<u64> {
        self.weight_in(item, &self.profile, &self.plugin_skills)
    }

    fn weight_in(&self, item: &Item, profile: &Profile, skills: &PluginSkills) -> Option<u64> {
        match item.kind {
            ItemKind::Skill => Some(skill_weight(item, profile)),
            ItemKind::Mcp => self.mcp_weight,
            ItemKind::Plugin => skills.get(&item.id).map(|(_, tokens)| *tokens),
            _ => None,
        }
    }

    /// How much agents used an item. `None` when that cannot be known; zero
    /// calls means it was available to count and nothing used it.
    pub fn used(&self, item: &Item) -> Option<Count> {
        let usage = self.usage.as_ref()?.as_ref().ok()?;
        let skill = |id: &str| {
            let mut all = usage.skills.iter();
            all.find(|(name, _)| name.eq_ignore_ascii_case(id))
                .map(|(_, count)| count)
        };
        let count = match item.kind {
            ItemKind::Skill => skill(&item.id).or_else(|| skill(&item.name)).cloned(),
            ItemKind::Mcp => {
                let servers: Vec<&str> = self
                    .inventory
                    .of_kind(ItemKind::Mcp)
                    .map(|server| server.id.as_str())
                    .collect();
                usage.server(&item.id, &servers)
            }
            ItemKind::Tool => usage.tools.get(&item.id).cloned(),
            // Sessions do not say which primary agent ran them.
            ItemKind::Agent => return usage.agents.get(&item.id).cloned(),
            ItemKind::Command => return None,
            ItemKind::Plugin => {
                let (skills, _) = self.plugin_skills.get(&item.id)?;
                skills.iter().filter_map(|id| skill(id)).fold(
                    None,
                    |total: Option<Count>, count| {
                        let mut total = total.unwrap_or_default();
                        total.add(count);
                        Some(total)
                    },
                )
            }
        };
        Some(count.unwrap_or_default())
    }

    fn usage_rows(&self) -> Vec<Row> {
        let Some(Ok(usage)) = &self.usage else {
            return Vec::new();
        };
        let mut rows = Vec::new();
        for (title, kind, group) in [
            ("Tools", usage::Kind::Tool, &usage.tools),
            (
                "Called from Code Mode",
                usage::Kind::CodeMode,
                &usage.code_mode,
            ),
            ("Skills agents loaded", usage::Kind::Skill, &usage.skills),
            ("Subagents", usage::Kind::Agent, &usage.agents),
        ] {
            if group.is_empty() {
                continue;
            }
            if !rows.is_empty() {
                rows.push(Row::Gap);
            }
            rows.push(Row::Head(title.to_string()));
            let mut group: Vec<_> = group.iter().collect();
            group.sort_by_key(|(name, count)| (std::cmp::Reverse(count.calls), *name));
            rows.extend(group.into_iter().map(|(name, count)| Row::Use {
                kind,
                name: name.clone(),
                count: count.clone(),
            }));
        }
        rows
    }

    pub fn weigh(&self, id: &str) -> Option<Weight> {
        let measured = self.measures.get(id)?;
        let profile = self.working(id)?;
        let (inventory, skills) = self.world(id)?;
        let before = Profile {
            disabled: measured
                .disabled
                .as_ref()
                .or(self.baseline.get(id))?
                .clone(),
            ..Default::default()
        };
        let mut segments = split(measured);
        let mut change = 0;
        for item in &inventory.items {
            let Some(tokens) = self.weight_in(item, profile, skills) else {
                continue;
            };
            // Plugins weigh what their bundled skills add to the skill list.
            let segment = if item.kind == ItemKind::Mcp {
                MCP
            } else {
                SKILLS
            };
            let was = !before.item_disabled(item);
            let delta = match (was, !profile.item_disabled(item)) {
                (true, false) => -(tokens as f64),
                (false, true) => tokens as f64,
                _ => continue,
            };
            let next = (segments[segment] + delta).max(0.0);
            change += (next - segments[segment]).round() as i64;
            segments[segment] = next;
        }
        Some(Weight {
            segments,
            estimated: change != 0,
            change,
        })
    }

    /// Guidance tokens of one MCP server, averaged from a profile that was
    /// measured with servers on.
    pub fn measure_mcp(&self) -> Option<u64> {
        self.measures
            .iter()
            .filter_map(|(id, measured)| {
                let off = measured.disabled.as_ref().or(self.baseline.get(id))?;
                let (inventory, _) = self.world(id)?;
                let on = inventory
                    .of_kind(ItemKind::Mcp)
                    .filter(|item| !off.is_disabled(ItemKind::Mcp, &item.id))
                    .count() as f64;
                let tokens = split(measured)[MCP];
                (tokens > 0.0 && on > 0.0).then(|| (tokens / on).round() as u64)
            })
            .max()
    }

    pub fn rows(&self) -> Vec<Row> {
        if let Some(agent) = &self.agent {
            return grouped(self.agent_setting_rows(agent), AGENT_SETTINGS);
        }
        match self.section {
            Section::Permissions => self.permission_rows(),
            Section::Settings => grouped(self.setting_rows(), SETTINGS),
            Section::Overlay => (0..self.overlay_entries.len()).map(Row::Overlay).collect(),
            Section::Prompt => self.prompt_rows(),
            Section::Usage => self.usage_rows(),
            section => self.item_rows(section.kind().unwrap_or(ItemKind::Agent)),
        }
    }

    fn item_rows(&self, kind: ItemKind) -> Vec<Row> {
        let (mut off, mut on): (Vec<&Item>, Vec<&Item>) = self
            .inventory
            .of_kind(kind)
            .partition(|item| self.grouped_off.contains(&(kind, item.id.clone())));
        for group in [&mut on, &mut off] {
            group.sort_by_key(|item| {
                let rank = match kind {
                    ItemKind::Agent => u64::from(agent_facts(item).0 == "subagent"),
                    _ => u64::MAX - self.weight(item).unwrap_or(0),
                };
                (rank, item.id.clone())
            });
        }
        let mut rows: Vec<Row> = on.into_iter().cloned().map(Row::Item).collect();
        if !off.is_empty() {
            if !rows.is_empty() {
                rows.push(Row::Gap);
            }
            rows.push(Row::Head(format!("Off in {}", self.profile_id)));
            rows.extend(off.into_iter().cloned().map(Row::Item));
        }
        rows
    }

    fn permission_rows(&self) -> Vec<Row> {
        let mut actions: Vec<String> = ACTIONS.iter().map(|(id, _)| id.to_string()).collect();
        for rule in &self.profile.permissions {
            if !actions.contains(&rule.action) {
                actions.push(rule.action.clone());
            }
        }
        let mut rows = Vec::new();
        for action in actions {
            let label = action_label(&action);
            rows.push(Row::Action {
                action: action.clone(),
                label: label.clone(),
            });
            let mut seen = BTreeMap::new();
            for rule in self
                .profile
                .permissions
                .iter()
                .filter(|rule| rule.action == action && rule.resource != "*")
            {
                seen.insert(rule.resource.clone(), rule.effect);
            }
            rows.extend(seen.into_iter().map(|(resource, effect)| Row::Rule {
                action: action.clone(),
                label: label.clone(),
                resource,
                effect,
            }));
        }
        rows
    }

    /// The catch-all effect an action gets without a rule in this profile.
    pub fn inherited_effect(&self, action: &str) -> Option<(&'static str, PermissionEffect)> {
        [
            ("Overlay", &self.overlay_config),
            ("Catalog", &self.catalog_config),
        ]
        .into_iter()
        .find_map(|(layer, config)| {
            config
                .get("permissions")?
                .as_array()?
                .iter()
                .rev()
                .find(|rule| {
                    let field = |name: &str| rule.get(name).and_then(Value::as_str);
                    matches!(field("action"), Some(found) if found == action || found == "*")
                        && field("resource") == Some("*")
                })
                .and_then(|rule| serde_json::from_value(rule.get("effect")?.clone()).ok())
                .map(|effect| (layer, effect))
        })
    }

    pub fn effect(&self, action: &str) -> Option<PermissionEffect> {
        self.profile
            .permission_wildcard(action)
            .or_else(|| self.inherited_effect(action).map(|(_, effect)| effect))
    }

    pub fn setting_rows(&self) -> Vec<SettingRow> {
        let inherited = |key: &str| {
            [
                ("Overlay", &self.overlay_config),
                ("Catalog", &self.catalog_config),
            ]
            .into_iter()
            .find_map(|(layer, config)| Some((layer, text::lookup(config, key)?.clone())))
        };
        setting_list(SETTINGS, &self.profile.settings, inherited)
            .into_iter()
            .filter(|row| {
                !matches!(
                    row.key.as_str(),
                    "$schema" | "permissions" | "policies" | "agents"
                )
            })
            .collect()
    }

    pub fn agent_setting_rows(&self, agent: &str) -> Vec<SettingRow> {
        let empty = serde_json::Map::new();
        let own = self
            .profile
            .agents
            .get(agent)
            .and_then(Value::as_object)
            .unwrap_or(&empty);
        let item = self.inventory.find(ItemKind::Agent, agent);
        let inherited = |key: &str| {
            let shared = [
                ("Overlay", &self.overlay_config),
                ("Catalog", &self.catalog_config),
            ]
            .into_iter()
            .find_map(|(layer, config)| {
                Some((layer, config.get("agents")?.get(agent)?.get(key)?.clone()))
            });
            shared.or_else(|| {
                let item = item?;
                let value = match key {
                    "model" => agent_facts(item).1?,
                    "mode" if item.path.is_some() => match agent_facts(item).0 {
                        "both" => "all".to_string(),
                        mode => mode.to_string(),
                    },
                    "description" if item.path.is_some() && !item.description.is_empty() => {
                        item.description.clone()
                    }
                    _ => return None,
                };
                Some(("Agent file", Value::String(value)))
            })
        };
        setting_list(AGENT_SETTINGS, own, inherited)
    }

    fn prompt_rows(&self) -> Vec<Row> {
        let mut rows = Vec::new();
        if let Some(measured) = self.measures.get(&self.profile_id) {
            for (title, tokens) in &measured.parts {
                let Some(segment @ (HARNESS | INSTRUCTIONS)) = segment_of(title) else {
                    continue;
                };
                let (title, about) = part_text(title);
                rows.push(Row::Part {
                    title,
                    about,
                    segment,
                    tokens: *tokens,
                });
            }
            let segments = self
                .weigh(&self.profile_id)
                .map(|weight| weight.segments)
                .unwrap_or_else(|| split(measured));
            for (segment, title, about) in [
                (MCP, "MCP guidance", "How to use each connected MCP server."),
                (
                    SKILLS,
                    "Skill list",
                    "One entry per skill that is on. This is what the Skills section trims.",
                ),
                (
                    OTHER,
                    "Tools and other",
                    "Definitions of the tools the model can call, text added by plugins, and anything else OpenCode does not break out.",
                ),
            ] {
                let tokens = segments[segment].round() as u64;
                if tokens > 0 {
                    rows.push(Row::Part {
                        title: title.to_string(),
                        about: about.to_string(),
                        segment,
                        tokens,
                    });
                }
            }
        }
        let files = self.prompt_files();
        if !files.is_empty() {
            if !rows.is_empty() {
                rows.push(Row::Gap);
            }
            rows.push(Row::Head("Files behind it".to_string()));
            rows.extend(files.into_iter().map(Row::File));
        }
        rows
    }

    /// Unsaved changes between a profile's working copy and the saved one.
    pub fn changes(&self, id: &str) -> usize {
        let (Some(now), Some(saved), Some((inventory, _))) =
            (self.working(id), self.saved.get(id), self.world(id))
        else {
            return 0;
        };
        let items = inventory
            .items
            .iter()
            .filter(|item| now.item_disabled(item) != saved.item_disabled(item))
            .count();
        let rules = |profile: &Profile| -> BTreeMap<(String, String), &'static str> {
            profile
                .permissions
                .iter()
                .map(|rule| {
                    (
                        (rule.action.clone(), rule.resource.clone()),
                        rule.effect.label(),
                    )
                })
                .collect()
        };
        items
            + differing(&rules(now), &rules(saved))
            + differing(&now.settings, &saved.settings)
            + differing(&now.agents, &saved.agents)
    }
}

fn differing<'m, K, V, M>(left: &'m M, right: &'m M) -> usize
where
    K: Ord + 'm,
    V: PartialEq + 'm,
    &'m M: IntoIterator<Item = (&'m K, &'m V)>,
{
    let left: BTreeMap<&K, &V> = left.into_iter().collect();
    let right: BTreeMap<&K, &V> = right.into_iter().collect();
    let changed = left
        .iter()
        .filter(|(key, value)| right.get(*key) != Some(value))
        .count();
    changed + right.keys().filter(|key| !left.contains_key(*key)).count()
}

fn setting_list(
    defs: &[SettingDef],
    own: &serde_json::Map<String, Value>,
    inherited: impl Fn(&str) -> Option<(&'static str, Value)>,
) -> Vec<SettingRow> {
    let mut rows: Vec<SettingRow> = defs
        .iter()
        .map(|def| SettingRow {
            key: def.key.to_string(),
            label: def.label.to_string(),
            about: def.about.to_string(),
            values: def.values,
            own: own.get(def.key).cloned(),
            inherited: inherited(def.key),
        })
        .collect();
    for (key, value) in own {
        if !defs.iter().any(|def| def.key == key) {
            rows.push(SettingRow {
                key: key.clone(),
                label: key.clone(),
                about: "Added by hand. harn passes it to OpenCode unchanged.".to_string(),
                values: Free,
                own: Some(value.clone()),
                inherited: inherited(key),
            });
        }
    }
    rows
}

fn grouped(rows: Vec<SettingRow>, defs: &[SettingDef]) -> Vec<Row> {
    let mut out = Vec::new();
    let mut last = "";
    for row in rows {
        let group = defs
            .iter()
            .find(|def| def.key == row.key)
            .map_or("Other", |def| def.group);
        if group != last {
            if !out.is_empty() {
                out.push(Row::Gap);
            }
            out.push(Row::Head(group.to_string()));
            last = group;
        }
        out.push(Row::Setting(row));
    }
    out
}
