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
}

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
        }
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
