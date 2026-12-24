use crate::domain::{Inventory, Item, Profile, RemovalReport, Warning};
use crate::error::Result;
use crate::gate::{ModelAccess, ModelApi};
use crate::sandbox::Launch;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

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
    /// The model providers an app launched from `plan` uses, with their keys.
    /// A box gets neither: it calls them through a broker that adds the key.
    fn box_models(&self, _plan: &Plan, _home: &Path) -> Result<Vec<ModelApi>> {
        Ok(vec![])
    }
    /// Points the applied `plan` at `models`, and says what else the app
    /// cannot work without, so that a box lets exactly that in.
    fn box_needs(&self, _plan: &Plan, _home: &Path, _models: &ModelAccess) -> Result<BoxNeeds> {
        Ok(BoxNeeds::default())
    }
    /// Runs after the agent in a box exited, to keep what the usage counts
    /// need. The agent could write anything in `home`, the box's own.
    fn keep_box_usage(
        &self,
        _state_dir: &Path,
        _home: &Path,
        _box_name: &str,
        _launch: &Launch,
    ) -> Result<()> {
        Ok(())
    }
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

    /// Runs one chat turn through this harness, streaming assistant text and
    /// reasoning chunks to `on_delta`. Adapters that cannot map the catalog's
    /// agents and models onto a chat client leave the default unsupported
    /// error and `supports(Chat)` false.
    fn chat(
        &self,
        _request: &ChatRequest,
        _on_delta: &mut dyn FnMut(ChatDelta<'_>) -> Result<()>,
    ) -> Result<ChatOutcome> {
        Err(crate::Error::InvalidInput(format!(
            "{} does not support chat completions",
            self.id()
        )))
    }

    /// Optional adapter-specific features exposed by the CLI/TUI. The basic
    /// profile lifecycle (scan/plan/apply/launch) is always supported.
    fn supports(&self, _capability: Capability) -> bool {
        false
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Capability {
    Chat,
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
    Box,
}

impl Capability {
    pub fn label(self) -> &'static str {
        match self {
            Self::Chat => "chat completions",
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
            Self::Box => "boxed launches",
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

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct BoxNeeds {
    /// Files the app reads, such as key files: the path on the host, and the
    /// path inside the box.
    pub read_paths: Vec<(PathBuf, PathBuf)>,
    /// Ports on the host's localhost, such as a local tool server's.
    pub local_ports: Vec<u16>,
    /// Sites the app itself downloads from.
    pub sites: Vec<String>,
    /// The localhost port of the proxy to the allowed sites.
    pub proxy: Option<u16>,
    /// What the user should know before the agent starts.
    pub notes: Vec<String>,
}

/// One prompt to send through a harness's non-interactive chat client.
#[derive(Clone, Debug)]
pub struct ChatRequest {
    pub profile: String,
    pub config_dir: PathBuf,
    pub agent: Option<String>,
    pub model: Option<String>,
    /// Harness-native session id to continue, when the caller has one.
    pub session: Option<String>,
    pub prompt: String,
    pub workspace: PathBuf,
    pub timeout: Duration,
}

/// One file change reported by a harness, ready for a frontend to render.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ChatDiff {
    pub file: String,
    pub patch: String,
    pub status: String,
    pub additions: u64,
    pub deletions: u64,
}

/// One streamed piece of an assistant turn.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ChatDelta<'a> {
    Text(&'a str),
    Reasoning(&'a str),
    Diff(&'a ChatDiff),
}

#[derive(Clone, Debug, Default)]
pub struct ChatUsage {
    pub input: u64,
    pub output: u64,
    pub reasoning: u64,
    pub cost: f64,
}

#[derive(Clone, Debug, Default)]
pub struct ChatOutcome {
    pub text: String,
    pub reasoning: String,
    pub diffs: Vec<ChatDiff>,
    pub session_id: Option<String>,
    pub usage: ChatUsage,
    pub finish_reason: String,
}
