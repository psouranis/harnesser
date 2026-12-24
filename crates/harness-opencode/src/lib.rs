pub mod activity;
pub mod adapters;
mod apply;
mod chat;
mod config;
pub mod context;
pub mod estimate;
mod frontmatter;
pub mod implsrc;
pub(crate) use harnesser_core::jsonc;
mod launch;
pub mod overlay;
pub mod packages;
mod plan;
mod policy;
pub mod preview;
pub mod prompt;
pub mod prune;
mod remove;
mod scan;
pub mod sources;
pub mod tags;
pub mod usage;
pub mod verify;

use harnesser_core::domain::{Inventory, Item, Profile, RemovalReport};
use harnesser_core::ports::{
    ApplyMode, ApplyReport, BoxNeeds, ChatDelta, ChatOutcome, ChatRequest, FilePlan, Harness,
    LaunchRequest, LaunchSpec, Plan, ScanContext,
};
use harnesser_core::Result;
use std::path::Path;

pub struct OpenCodeHarness;

impl Harness for OpenCodeHarness {
    fn id(&self) -> &'static str {
        "opencode"
    }

    fn scan(&self, ctx: &ScanContext) -> Result<Inventory> {
        scan::scan(ctx)
    }

    fn plan(
        &self,
        profile: &Profile,
        inventory: &Inventory,
        dest: &Path,
        overlay_dir: Option<&Path>,
    ) -> Result<Plan> {
        plan::build(profile, inventory, dest, overlay_dir)
    }

    fn apply(&self, plan: &Plan, mode: ApplyMode) -> Result<ApplyReport> {
        apply::apply(plan, mode)
    }

    fn launch_spec(&self, plan: &Plan, request: &LaunchRequest) -> Result<LaunchSpec> {
        launch::build(plan, request)
    }

    fn box_needs(&self, plan: &Plan, home: &Path) -> Result<BoxNeeds> {
        launch::box_needs(&plan.dest, home)
    }

    fn verify_after_launch(&self, plan: &Plan) -> Result<()> {
        plan::verify_cli_plugins(plan)
    }

    fn chat(
        &self,
        request: &ChatRequest,
        on_delta: &mut dyn FnMut(ChatDelta<'_>) -> Result<()>,
    ) -> Result<ChatOutcome> {
        chat::run(request, on_delta)
    }

    fn remove(&self, config_dir: &Path, item: &Item, backup_dir: &Path) -> Result<RemovalReport> {
        remove::remove(config_dir, item, backup_dir)
    }

    fn tag_sessions(&self, plan: &mut Plan, profile: &str, state_dir: &Path) {
        let file = tags::file(state_dir, profile);
        plan.files.push(FilePlan {
            path: plan.dest.join("plugins").join(tags::PLUGIN_FILE),
            contents: tags::plugin(profile, &file).into_bytes(),
        });
    }

    fn supports(&self, _capability: harnesser_core::ports::Capability) -> bool {
        true
    }
}
