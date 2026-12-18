use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::PathBuf;

#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemKind {
    Agent,
    Command,
    Skill,
    Plugin,
    Mcp,
    Tool,
}

impl ItemKind {
    pub const ALL: [Self; 6] = [
        Self::Agent,
        Self::Command,
        Self::Skill,
        Self::Plugin,
        Self::Mcp,
        Self::Tool,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Agent => "Agents",
            Self::Command => "Commands",
            Self::Skill => "Skills",
            Self::Plugin => "Plugins",
            Self::Mcp => "MCP",
            Self::Tool => "Tools",
        }
    }

    pub fn singular(self) -> &'static str {
        match self {
            Self::Agent => "agent",
            Self::Command => "command",
            Self::Skill => "skill",
            Self::Plugin => "plugin",
            Self::Mcp => "MCP server",
            Self::Tool => "tool",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Self::Agent => "agents",
            Self::Command => "commands",
            Self::Skill => "skills",
            Self::Plugin => "plugins",
            Self::Mcp => "mcps",
            Self::Tool => "tools",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    #[default]
    Global,
    Compatibility,
    Project,
    Package,
    Builtin,
    /// Asset from this profile's private overlay directory.
    Profile,
}

/// Permission effect for an OpenCode permission rule.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionEffect {
    Allow,
    Ask,
    Deny,
}

impl PermissionEffect {
    pub fn label(self) -> &'static str {
        match self {
            Self::Allow => "allow",
            Self::Ask => "ask",
            Self::Deny => "deny",
        }
    }
}

/// A single permission rule: action pattern → effect.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PermissionRule {
    pub action: String,
    pub resource: String,
    pub effect: PermissionEffect,
}

pub struct KnownPermissionAction {
    pub action: &'static str,
    pub label: &'static str,
    pub description: &'static str,
}

pub const KNOWN_PERMISSION_ACTIONS: &[KnownPermissionAction] = &[
    KnownPermissionAction {
        action: "browser",
        label: "Browser",
        description: "Control the attached browser",
    },
    KnownPermissionAction {
        action: "edit",
        label: "Edit / Write / Patch",
        description: "Change files on disk",
    },
    KnownPermissionAction {
        action: "execute",
        label: "Code Mode",
        description: "Run JavaScript that calls tools",
    },
    KnownPermissionAction {
        action: "external_directory",
        label: "External directories",
        description: "Read or edit paths outside the project",
    },
    KnownPermissionAction {
        action: "generate_image",
        label: "Image generate",
        description: "Generate or edit images",
    },
    KnownPermissionAction {
        action: "glob",
        label: "Glob",
        description: "Find paths by pattern",
    },
    KnownPermissionAction {
        action: "grep",
        label: "Grep",
        description: "Search file contents",
    },
    KnownPermissionAction {
        action: "opencode_list_mcp_resources",
        label: "List MCP resources",
        description: "List resources from MCP servers",
    },
    KnownPermissionAction {
        action: "opencode_read_mcp_resource",
        label: "Read MCP resource",
        description: "Read a resource from an MCP server",
    },
    KnownPermissionAction {
        action: "question",
        label: "Question",
        description: "Ask the user a question",
    },
    KnownPermissionAction {
        action: "read",
        label: "Read",
        description: "Read files and directories",
    },
    KnownPermissionAction {
        action: "shell",
        label: "Shell",
        description: "Run commands",
    },
    KnownPermissionAction {
        action: "skill",
        label: "Skill",
        description: "Load a skill",
    },
    KnownPermissionAction {
        action: "subagent",
        label: "Subagent",
        description: "Launch a child agent",
    },
    KnownPermissionAction {
        action: "webfetch",
        label: "Webfetch",
        description: "Fetch one URL",
    },
    KnownPermissionAction {
        action: "websearch",
        label: "Websearch",
        description: "Search the web",
    },
];

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Disabled {
    pub agents: BTreeSet<String>,
    pub commands: BTreeSet<String>,
    pub skills: BTreeSet<String>,
    pub plugins: BTreeSet<String>,
    pub mcps: BTreeSet<String>,
    pub tools: BTreeSet<String>,
}

impl Disabled {
    pub fn get(&self, kind: ItemKind) -> &BTreeSet<String> {
        match kind {
            ItemKind::Agent => &self.agents,
            ItemKind::Command => &self.commands,
            ItemKind::Skill => &self.skills,
            ItemKind::Plugin => &self.plugins,
            ItemKind::Mcp => &self.mcps,
            ItemKind::Tool => &self.tools,
        }
    }

    pub fn set(&mut self, kind: ItemKind, id: &str, disabled: bool) {
        let set = match kind {
            ItemKind::Agent => &mut self.agents,
            ItemKind::Command => &mut self.commands,
            ItemKind::Skill => &mut self.skills,
            ItemKind::Plugin => &mut self.plugins,
            ItemKind::Mcp => &mut self.mcps,
            ItemKind::Tool => &mut self.tools,
        };
        if disabled {
            set.insert(id.to_string());
        } else {
            set.remove(id);
        }
    }

    pub fn is_disabled(&self, kind: ItemKind, id: &str) -> bool {
        self.get(kind).contains(id)
    }

    pub fn count(&self) -> usize {
        ItemKind::ALL.iter().map(|kind| self.get(*kind).len()).sum()
    }
}

fn default_harness() -> String {
    "opencode".to_string()
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    #[serde(default)]
    pub description: String,
    #[serde(default = "default_harness")]
    pub harness: String,
    #[serde(default)]
    pub disabled: Disabled,
    /// Pinned plugin versions for this profile. Empty means "follow the
    /// installed versions" (they can auto-update).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub plugins: Vec<PluginPin>,
    /// Skills copied into the profile with their catalog description shortened
    /// to one sentence (resources are copied too).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub short_skills: Vec<String>,
    /// Permission rules for this profile. Empty means no custom permissions.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub permissions: Vec<PermissionRule>,
    /// OpenCode config overrides for this profile (merged into overrides.json).
    #[serde(default, skip_serializing_if = "serde_json::Map::is_empty")]
    pub settings: serde_json::Map<String, serde_json::Value>,
    /// OpenCode agent config overrides for this profile (`agents.<id>.*`).
    #[serde(default, skip_serializing_if = "serde_json::Map::is_empty")]
    pub agents: serde_json::Map<String, serde_json::Value>,
    /// Pruning alert and the skills it must not count as unused.
    #[serde(default, skip_serializing_if = "UsagePrefs::is_default")]
    pub usage: UsagePrefs,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct UsagePrefs {
    /// Percent of the prompt that may go to unused things before harn
    /// warns. `None` means the default; 0 turns the warning off.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alert_percent: Option<u8>,
    /// Skills started by hand with `/`, which OpenCode does not record.
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub keep: BTreeSet<String>,
}

impl UsagePrefs {
    pub const DEFAULT_PERCENT: u8 = 5;

    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    pub fn threshold(&self) -> u8 {
        self.alert_percent.unwrap_or(Self::DEFAULT_PERCENT)
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, Default, PartialEq, Eq)]
pub struct PluginPin {
    pub name: String,
    pub spec: String,
    pub version: String,
    pub dir: PathBuf,
    #[serde(default)]
    pub hash: String,
    #[serde(default)]
    pub source: Option<PathBuf>,
}

impl Default for Profile {
    fn default() -> Self {
        Self {
            description: String::new(),
            harness: default_harness(),
            disabled: Disabled::default(),
            plugins: Vec::new(),
            short_skills: Vec::new(),
            permissions: Vec::new(),
            settings: serde_json::Map::new(),
            agents: serde_json::Map::new(),
            usage: UsagePrefs::default(),
        }
    }
}

impl Profile {
    /// Last exact action/resource rule (no pattern matching).
    pub fn permission_rule(&self, action: &str, resource: &str) -> Option<&PermissionRule> {
        self.permissions
            .iter()
            .rev()
            .find(|rule| rule.action == action && rule.resource == resource)
    }

    /// Last wildcard rule for an action (resource = "*").
    pub fn permission_wildcard(&self, action: &str) -> Option<PermissionEffect> {
        self.permissions
            .iter()
            .rev()
            .find(|rule| rule.action == action && rule.resource == "*")
            .map(|rule| rule.effect)
    }

    /// Set a permission rule, or clear it when effect is None.
    /// Editing an existing rule keeps its order. A new wildcard goes before the
    /// action's specific rules so specifics still win.
    pub fn set_permission(
        &mut self,
        action: &str,
        resource: &str,
        effect: Option<PermissionEffect>,
    ) {
        let existing = self
            .permissions
            .iter()
            .position(|rule| rule.action == action && rule.resource == resource);
        self.permissions
            .retain(|rule| !(rule.action == action && rule.resource == resource));
        let Some(effect) = effect else {
            return;
        };
        let new_rule = PermissionRule {
            action: action.to_string(),
            resource: resource.to_string(),
            effect,
        };
        let insert_pos = if let Some(position) = existing {
            position.min(self.permissions.len())
        } else if resource == "*" {
            self.permissions
                .iter()
                .position(|rule| rule.action == action)
                .unwrap_or(self.permissions.len())
        } else {
            self.permissions
                .iter()
                .rposition(|rule| rule.action == action)
                .map(|pos| pos + 1)
                .unwrap_or(self.permissions.len())
        };
        self.permissions.insert(insert_pos, new_rule);
    }

    /// Remove every permission rule for an action.
    pub fn clear_permission_action(&mut self, action: &str) {
        self.permissions.retain(|rule| rule.action != action);
    }

    pub fn reset_permissions(&mut self) {
        self.permissions.clear();
    }

    /// Number of specific (non-wildcard) rules for an action.
    pub fn permission_custom_count(&self, action: &str) -> usize {
        self.permissions
            .iter()
            .filter(|rule| rule.action == action && rule.resource != "*")
            .count()
    }

    /// Whether an inventory item is disabled in this profile. Local plugins
    /// used to be identified by absolute paths; keep those profiles working.
    pub fn item_disabled(&self, item: &Item) -> bool {
        if self.disabled.is_disabled(item.kind, &item.id) {
            return true;
        }
        if item.kind == ItemKind::Plugin {
            if let Some(path) = &item.path {
                let raw = path.display().to_string();
                if self.disabled.plugins.contains(&raw) {
                    return true;
                }
                if let Ok(canonical) = std::fs::canonicalize(path) {
                    if self
                        .disabled
                        .plugins
                        .contains(&canonical.display().to_string())
                    {
                        return true;
                    }
                }
            }
        }
        false
    }

    /// Toggle an inventory item, clearing legacy path aliases when enabling.
    pub fn set_item_disabled(&mut self, item: &Item, disabled: bool) {
        if !disabled && item.kind == ItemKind::Plugin {
            if let Some(path) = &item.path {
                let raw = path.display().to_string();
                self.disabled.plugins.remove(&raw);
                if let Ok(canonical) = std::fs::canonicalize(path) {
                    self.disabled
                        .plugins
                        .remove(&canonical.display().to_string());
                }
            }
        }
        self.disabled.set(item.kind, &item.id, disabled);
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ProfileSummary {
    pub id: String,
    pub description: String,
    pub harness: String,
    pub disabled: usize,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Item {
    pub id: String,
    pub kind: ItemKind,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub source: Source,
    #[serde(default)]
    pub path: Option<PathBuf>,
    #[serde(default)]
    pub policy: Option<String>,
    #[serde(default)]
    pub detail: Option<String>,
    /// True when this profile-overlay asset replaces a catalog/builtin asset
    /// with the same kind and id.
    #[serde(default)]
    pub shadows_catalog: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Warning {
    pub code: String,
    pub message: String,
}

impl Warning {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct Inventory {
    pub harness: String,
    pub source_dir: PathBuf,
    pub items: Vec<Item>,
    pub warnings: Vec<Warning>,
}

impl Inventory {
    pub fn of_kind(&self, kind: ItemKind) -> impl Iterator<Item = &Item> {
        self.items.iter().filter(move |item| item.kind == kind)
    }

    pub fn find(&self, kind: ItemKind, id: &str) -> Option<&Item> {
        self.items
            .iter()
            .find(|item| item.kind == kind && item.id == id)
    }

    pub fn count(&self, kind: ItemKind) -> usize {
        self.of_kind(kind).count()
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct RunningState {
    pub profile: String,
    pub pid: u32,
    pub config_dir: PathBuf,
    pub started_at_unix: u64,
}

#[derive(Clone, Debug)]
pub struct PanelData {
    pub profile: Profile,
    pub inventory: Inventory,
    pub running: Option<RunningState>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct RemovalReport {
    pub kind: ItemKind,
    pub id: String,
    pub backup: PathBuf,
    pub removed: Vec<PathBuf>,
    pub config_files: Vec<PathBuf>,
    pub warnings: Vec<Warning>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct DoctorIssue {
    pub severity: String,
    pub code: String,
    pub message: String,
    #[serde(default)]
    pub profile: Option<String>,
}

impl DoctorIssue {
    pub fn error(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            severity: "error".to_string(),
            code: code.into(),
            message: message.into(),
            profile: None,
        }
    }

    pub fn warning(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            severity: "warning".to_string(),
            code: code.into(),
            message: message.into(),
            profile: None,
        }
    }

    pub fn with_profile(mut self, profile: impl Into<String>) -> Self {
        self.profile = Some(profile.into());
        self
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct DoctorReport {
    pub ok: bool,
    pub issues: Vec<DoctorIssue>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_without_usage_round_trips_unchanged() {
        let profile: Profile =
            serde_json::from_str(r#"{"description":"x","harness":"opencode"}"#).unwrap();
        let text = serde_json::to_string(&profile).unwrap();
        assert!(!text.contains("usage"), "{text}");
    }

    #[test]
    fn usage_prefs_parse_and_default() {
        let profile: Profile = serde_json::from_str(r#"{"usage":{"keep":["a"]}}"#).unwrap();
        assert_eq!(profile.usage.threshold(), 5);
        assert!(profile.usage.keep.contains("a"));
        let off: Profile = serde_json::from_str(r#"{"usage":{"alert_percent":0}}"#).unwrap();
        assert_eq!(off.usage.threshold(), 0);
        assert!(serde_json::from_str::<Profile>(r#"{"usage":{"nope":1}}"#).is_err());
    }

    #[test]
    fn wildcard_rule_keeps_specific_rules_after_it() {
        let mut profile = Profile::default();
        profile.set_permission("shell", "git status *", Some(PermissionEffect::Allow));
        profile.set_permission("shell", "*", Some(PermissionEffect::Ask));
        let effects: Vec<_> = profile
            .permissions
            .iter()
            .map(|rule| (rule.resource.as_str(), rule.effect))
            .collect();
        assert_eq!(
            effects,
            vec![
                ("*", PermissionEffect::Ask),
                ("git status *", PermissionEffect::Allow)
            ]
        );
        assert_eq!(
            profile.permission_wildcard("shell"),
            Some(PermissionEffect::Ask)
        );
        assert_eq!(profile.permission_custom_count("shell"), 1);

        profile.set_permission("shell", "*", None);
        assert_eq!(profile.permission_wildcard("shell"), None);
        assert_eq!(profile.permissions.len(), 1);
        assert_eq!(profile.permissions[0].resource, "git status *");
    }

    #[test]
    fn editing_existing_wildcard_keeps_its_order() {
        let mut profile = Profile {
            permissions: vec![
                PermissionRule {
                    action: "shell".into(),
                    resource: "git *".into(),
                    effect: PermissionEffect::Allow,
                },
                PermissionRule {
                    action: "shell".into(),
                    resource: "*".into(),
                    effect: PermissionEffect::Ask,
                },
            ],
            ..Default::default()
        };
        profile.set_permission("shell", "*", Some(PermissionEffect::Deny));
        assert_eq!(profile.permissions[0].resource, "git *");
        assert_eq!(profile.permissions[1].resource, "*");
        assert_eq!(profile.permissions[1].effect, PermissionEffect::Deny);
    }

    #[test]
    fn clear_action_and_reset_remove_rules() {
        let mut profile = Profile::default();
        profile.set_permission("shell", "*", Some(PermissionEffect::Deny));
        profile.set_permission("edit", "*", Some(PermissionEffect::Ask));
        profile.set_permission("shell", "git *", Some(PermissionEffect::Allow));
        profile.clear_permission_action("shell");
        assert!(profile
            .permissions
            .iter()
            .all(|rule| rule.action != "shell"));
        assert_eq!(profile.permissions.len(), 1);
        profile.reset_permissions();
        assert!(profile.permissions.is_empty());
    }
}
