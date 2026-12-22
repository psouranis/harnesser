use crate::domain::{Inventory, Item, Profile, RemovalReport, Warning};
use crate::error::Result;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
pub struct ScanContext {
    pub home: PathBuf,
    pub config_dir: PathBuf,
    /// Per-profile overlay directory merged over the catalog when present.
    pub overlay_dir: Option<PathBuf>,
}

pub trait Harness: Send + Sync {
    fn id(&self) -> &'static str;
    fn scan(&self, ctx: &ScanContext) -> Result<Inventory>;
    fn plan(
        &self,
        profile: &Profile,
        inventory: &Inventory,
        dest: &Path,
        overlay_dir: Option<&Path>,
    ) -> Result<Plan>;
    fn apply(&self, plan: &Plan, mode: ApplyMode) -> Result<ApplyReport>;
    fn launch_spec(&self, plan: &Plan, request: &LaunchRequest) -> Result<LaunchSpec>;
    /// Runs after a launched app exits; fails loudly if it stripped generated
    /// files that must stay intact.
    fn verify_after_launch(&self, _plan: &Plan) -> Result<()> {
        Ok(())
    }
    fn remove(
        &self,
        config_dir: &std::path::Path,
        item: &Item,
        backup_dir: &std::path::Path,
    ) -> Result<RemovalReport>;
    /// Adds whatever records which profile a session runs under.
    fn tag_sessions(&self, _plan: &mut Plan, _profile: &str, _state_dir: &std::path::Path) {}

    /// Optional adapter-specific features exposed by the CLI/TUI. The basic
    /// profile lifecycle (scan/plan/apply/launch) is always supported.
    fn supports(&self, _capability: Capability) -> bool {
        false
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Capability {
    Usage,
    Context,
    Prompt,
    Verify,
    Preview,
    Eval,
    Prune,
    Overlay,
    Packages,
    Source,
}

impl Capability {
    pub fn label(self) -> &'static str {
        match self {
            Self::Usage => "usage reporting",
            Self::Context => "context measurement",
            Self::Prompt => "prompt inspection",
            Self::Verify => "live verification",
            Self::Preview => "agent prompt capture",
            Self::Eval => "accuracy/speed evals",
            Self::Prune => "unused-item pruning",
            Self::Overlay => "profile overlays",
            Self::Packages => "plugin package tooling",
            Self::Source => "local source inspection",
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ApplyMode {
    Full,
    Live,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ReloadHint {
    Live,
    Manual,
    None,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeAction {
    Create,
    Update,
    Remove,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Change {
    pub action: ChangeAction,
    pub path: PathBuf,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct LinkPlan {
    pub path: PathBuf,
    pub target: PathBuf,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct FilePlan {
    pub path: PathBuf,
    pub contents: Vec<u8>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Plan {
    pub profile_id: String,
    pub harness: String,
    pub dest: PathBuf,
    pub links: Vec<LinkPlan>,
    /// Files written verbatim (used to pin plugin versions in config).
    #[serde(default)]
    pub files: Vec<FilePlan>,
    /// Directories whose entries are fully owned by the generated profile.
    pub managed_dirs: Vec<PathBuf>,
    pub overrides: serde_json::Value,
    pub warnings: Vec<Warning>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ApplyReport {
    pub changed: Vec<Change>,
    pub warnings: Vec<Warning>,
    pub reload: ReloadHint,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct LaunchRequest {
    pub directory: Option<PathBuf>,
    pub args: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct LaunchSpec {
    pub program: String,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub cwd: Option<PathBuf>,
    /// Environment variables to remove before spawning (adapter-owned).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unset_env: Vec<String>,
    /// Generated config directory for this launch; recorded in running state.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config_dir: Option<PathBuf>,
}
