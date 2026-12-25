pub mod domain;
pub mod error;
pub mod folders;
pub mod gate;
pub mod jsonc;
pub mod overlay;
pub mod ports;
pub mod protocol;
pub mod redact;
pub mod roots;
pub mod sandbox;
pub mod service;
pub mod services;
pub mod state;
pub mod util;

pub use domain::*;
pub use error::{Error, Result};
pub use overlay::{
    overlay_entry_path, OverlayEntry, OverlayKind, OverlayManifest, OverlayOperationReport,
    OverlayOrigin, OverlayRemovalReport, OverlayStore,
};
pub use ports::*;
pub use roots::Roots;
pub use sandbox::AgentBox;
pub use service::profiles::{validate_id, ProfileStore};
pub use state::{LockGuard, StateStore};

use gate::{ModelAccess, SiteProxy};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

pub struct Core {
    roots: Roots,
    harnesses: BTreeMap<String, Box<dyn Harness>>,
    default_harness: String,
    store: ProfileStore,
    state: StateStore,
    overlays: OverlayStore,
}

impl Core {
    /// Core backed by a single harness (its id is also the default).
    pub fn new(roots: Roots, harness: Box<dyn Harness>) -> Self {
        let id = harness.id().to_string();
        Self::with_default_harness(roots, vec![harness], &id)
            .expect("a single harness is a valid registry")
    }

    /// Core backed by several harness adapters. Profiles choose one by
    /// `profile.harness`; the first registered is used when no profile is
    /// involved (`inventory`, `remove`).
    pub fn with_harnesses(roots: Roots, harnesses: Vec<Box<dyn Harness>>) -> Result<Self> {
        let default = harnesses
            .first()
            .map(|harness| harness.id().to_string())
            .ok_or_else(|| Error::InvalidInput("no harness adapters registered".into()))?;
        Self::with_default_harness(roots, harnesses, &default)
    }

    pub fn with_default_harness(
        roots: Roots,
        harnesses: Vec<Box<dyn Harness>>,
        default_harness: &str,
    ) -> Result<Self> {
        let mut registered: BTreeMap<String, Box<dyn Harness>> = BTreeMap::new();
        for harness in harnesses {
            let id = harness.id().to_string();
            if id.trim().is_empty() {
                return Err(Error::InvalidInput("harness adapter id is empty".into()));
            }
            if registered.insert(id.clone(), harness).is_some() {
                return Err(Error::InvalidInput(format!(
                    "harness adapter {id} registered twice"
                )));
            }
        }
        if !registered.contains_key(default_harness) {
            return Err(Error::HarnessNotFound(default_harness.to_string()));
        }
        let store = ProfileStore::new(
            roots.profiles_dir.clone(),
            roots.state_dir.join("profile-extras"),
        );
        let state = StateStore::new(roots.running_dir());
        let overlays = OverlayStore::new(roots.overlay_root());
        Ok(Self {
            roots,
            harnesses: registered,
            default_harness: default_harness.to_string(),
            store,
            state,
            overlays,
        })
    }

    pub fn roots(&self) -> &Roots {
        &self.roots
    }

    pub fn overlay_store(&self) -> &OverlayStore {
        &self.overlays
    }

    /// The default harness used by profile-less operations.
    pub fn harness_id(&self) -> &str {
        &self.default_harness
    }

    pub fn harness_ids(&self) -> Vec<&str> {
        self.harnesses.keys().map(String::as_str).collect()
    }

    pub fn harness_for(&self, id: &str) -> Result<&dyn Harness> {
        self.harnesses
            .get(id)
            .map(|harness| harness.as_ref())
            .ok_or_else(|| Error::HarnessNotFound(id.to_string()))
    }

    pub fn has_harness(&self, id: &str) -> bool {
        self.harnesses.contains_key(id)
    }

    pub fn inventory(&self) -> Result<Inventory> {
        let harness = self.harness_for(&self.default_harness)?;
        harness.scan(&ScanContext {
            home: self.roots.home.clone(),
            config_dir: self.roots.catalog_dir.clone(),
            overlay_dir: None,
        })
    }

    /// Inventory merged with the profile's private overlay, if it has one.
    /// Uses the harness adapter named by the profile.
    pub fn inventory_for(&self, id: &str) -> Result<Inventory> {
        validate_id(id)?;
        let profile = self.store.load(id)?;
        let harness = self.harness_for(&profile.harness)?;
        let overlay = self.roots.overlay_dir(id);
        harness.scan(&ScanContext {
            home: self.roots.home.clone(),
            config_dir: self.roots.catalog_dir.clone(),
            overlay_dir: Some(overlay),
        })
    }

    pub fn profiles(&self) -> Result<Vec<ProfileSummary>> {
        self.store.list()
    }

    pub fn profile(&self, id: &str) -> Result<Profile> {
        self.store.load(id)
    }

    /// Profile and revision from the same on-disk read.
    pub fn profile_with_revision(&self, id: &str) -> Result<(Profile, u64)> {
        self.store.load_with_revision(id)
    }

    pub fn save_profile(&self, id: &str, profile: &Profile) -> Result<()> {
        self.store.save(id, profile)
    }

    /// Create a self-contained copy of a profile, including its overlay.
    pub fn clone_profile(&self, from: &str, to: &str) -> Result<()> {
        validate_id(from)?;
        validate_id(to)?;
        let _locks = LockGuard::acquire_all(&self.roots.lock_dir(), &[from, to])?;
        self.clone_profile_locked(from, to)
    }

    fn clone_profile_locked(&self, from: &str, to: &str) -> Result<()> {
        if self.store.exists(to) {
            return Err(Error::InvalidInput(format!("profile {to} already exists")));
        }
        let profile = self.store.load(from)?;
        self.store.save_new(to, &profile)?;
        let source = self.roots.overlay_dir(from);
        let dest = self.roots.overlay_dir(to);
        if source.is_dir() {
            if dest.exists() {
                return Err(Error::InvalidInput(format!(
                    "profile {to} overlay already exists"
                )));
            }
            util::copy_dir_all(&source, &dest)?;
        }
        Ok(())
    }

    /// Clone a profile only if the source still has `expected` as its
    /// revision, under both profiles' write locks.
    pub fn clone_profile_checked(&self, from: &str, expected: u64, to: &str) -> Result<()> {
        validate_id(from)?;
        validate_id(to)?;
        let _locks = LockGuard::acquire_all(&self.roots.lock_dir(), &[from, to])?;
        if self.store.revision(from)? != expected {
            return Err(Error::Conflict(format!(
                "profile {from} changed since it was read"
            )));
        }
        self.clone_profile_locked(from, to)
    }

    /// Rename a profile only if it is not running and has not changed since
    /// it was read, under both profiles' write locks.
    pub fn rename_profile_checked(&self, old: &str, expected: u64, new: &str) -> Result<()> {
        validate_id(old)?;
        validate_id(new)?;
        let _locks = LockGuard::acquire_all(&self.roots.lock_dir(), &[old, new])?;
        if self.store.revision(old)? != expected {
            return Err(Error::Conflict(format!(
                "profile {old} changed since it was read"
            )));
        }
        if self.running_for(old)?.is_some() {
            return Err(Error::InvalidInput(format!(
                "profile {old} is running; close OpenCode first"
            )));
        }
        self.rename_profile_locked(old, new)
    }

    /// Delete a profile only if it is not running and has not changed since
    /// it was read.
    pub fn delete_profile_checked(&self, id: &str, expected: u64) -> Result<PathBuf> {
        validate_id(id)?;
        let _lock = LockGuard::acquire(&self.roots.lock_dir(), id)?;
        if self.store.revision(id)? != expected {
            return Err(Error::Conflict(format!(
                "profile {id} changed since it was read"
            )));
        }
        if self.running_for(id)?.is_some() {
            return Err(Error::InvalidInput(format!(
                "profile {id} is running; close OpenCode first"
            )));
        }
        self.delete_profile_locked(id)
    }

    /// Rename the profile JSON, sidecar extras, overlay, and generated config
    /// directory together.
    pub fn rename_profile(&self, old: &str, new: &str) -> Result<()> {
        validate_id(old)?;
        validate_id(new)?;
        let _locks = LockGuard::acquire_all(&self.roots.lock_dir(), &[old, new])?;
        self.rename_profile_locked(old, new)
    }

    fn rename_profile_locked(&self, old: &str, new: &str) -> Result<()> {
        if !self.store.exists(old) {
            return Err(Error::ProfileNotFound(old.to_string()));
        }
        if self.store.exists(new) {
            return Err(Error::InvalidInput(format!("profile {new} already exists")));
        }
        let old_profile = self.store.load(old)?;
        let old_overlay = self.roots.overlay_dir(old);
        let new_overlay = self.roots.overlay_dir(new);
        if old_overlay.is_dir() && new_overlay.exists() {
            return Err(Error::InvalidInput(format!("profile {new} already exists")));
        }
        let old_json = self.store.path(old);
        let new_json = self.store.path(new);
        match std::fs::hard_link(&old_json, &new_json) {
            Ok(()) => {
                if let Err(err) = std::fs::remove_file(&old_json) {
                    let _ = std::fs::remove_file(&new_json);
                    return Err(Error::io(format!("rename {}", old_json.display()), err));
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                return Err(Error::InvalidInput(format!("profile {new} already exists")));
            }
            Err(err) => {
                return Err(Error::io(
                    format!("rename {} -> {}", old_json.display(), new_json.display()),
                    err,
                ))
            }
        }
        let extras_dir = self.roots.state_dir.join("profile-extras");
        let old_extra = extras_dir.join(format!("{old}.json"));
        if old_extra.exists() {
            let _ = move_file_no_replace(&old_extra, &extras_dir.join(format!("{new}.json")));
        }
        let measured = self.roots.state_dir.join("context");
        let _ = move_file_no_replace(
            &measured.join(format!("{old}.json")),
            &measured.join(format!("{new}.json")),
        );
        let tags = self.roots.state_dir.join("sessions");
        let _ = move_file_no_replace(
            &tags.join(format!("{old}.jsonl")),
            &tags.join(format!("{new}.jsonl")),
        );
        if old_overlay.is_dir() {
            std::fs::rename(&old_overlay, &new_overlay)
                .map_err(|err| Error::io(format!("rename {}", old_overlay.display()), err))?;
        }
        let harness = self.harness_for(&old_profile.harness)?;
        let old_generated = self.roots.generated_dir(harness.id(), old);
        let new_generated = self.roots.generated_dir(harness.id(), new);
        if old_generated.is_dir() && !new_generated.exists() {
            let _ = std::fs::rename(&old_generated, &new_generated);
        }
        // The rename is done; a broken config file must not report it as failed.
        let _ = folders::rename(&self.roots.config_dir, old, Some(new));
        Ok(())
    }

    /// Move a profile, its extras, and its overlay to the removed backup.
    pub fn delete_profile(&self, id: &str) -> Result<PathBuf> {
        validate_id(id)?;
        let _lock = LockGuard::acquire(&self.roots.lock_dir(), id)?;
        self.delete_profile_locked(id)
    }

    fn delete_profile_locked(&self, id: &str) -> Result<PathBuf> {
        if !self.store.exists(id) {
            return Err(Error::ProfileNotFound(id.to_string()));
        }
        let backup_dir = self.roots.state_dir.join("removed/profiles");
        std::fs::create_dir_all(&backup_dir)
            .map_err(|err| Error::io(format!("create {}", backup_dir.display()), err))?;
        let stamp = util::now_unix();
        let backup = backup_dir.join(format!("{stamp}-{id}.json"));
        std::fs::rename(self.store.path(id), &backup)
            .map_err(|err| Error::io(format!("back up {}", self.store.path(id).display()), err))?;
        let extras = self
            .roots
            .state_dir
            .join(format!("profile-extras/{id}.json"));
        if extras.exists() {
            let _ = std::fs::rename(
                &extras,
                backup_dir.join(format!("{stamp}-{id}.extras.json")),
            );
        }
        // Otherwise a new profile with this name would start with old numbers.
        let _ = std::fs::rename(
            self.roots.state_dir.join(format!("context/{id}.json")),
            backup_dir.join(format!("{stamp}-{id}.context.json")),
        );
        let _ = std::fs::rename(
            self.roots.state_dir.join(format!("sessions/{id}.jsonl")),
            backup_dir.join(format!("{stamp}-{id}.sessions.jsonl")),
        );
        let overlay = self.roots.overlay_dir(id);
        if overlay.is_dir() {
            let dest = backup_dir.join(format!("{stamp}-{id}.overlay"));
            std::fs::rename(&overlay, &dest)
                .map_err(|err| Error::io(format!("back up {}", overlay.display()), err))?;
        }
        let _ = folders::rename(&self.roots.config_dir, id, None);
        Ok(backup)
    }

    pub fn running(&self) -> Result<Vec<RunningState>> {
        let mut running = self.state.list()?;
        running.retain(|state| util::pid_alive(state.pid));
        Ok(running)
    }

    pub fn running_for(&self, id: &str) -> Result<Option<RunningState>> {
        match self.state.read(id)? {
            Some(state) if util::pid_alive(state.pid) => Ok(Some(state)),
            Some(_) => {
                self.state.remove(id)?;
                Ok(None)
            }
            None => Ok(None),
        }
    }

    pub fn cleanup_stale(&self) -> Result<Vec<String>> {
        self.state.cleanup_stale()
    }

    pub fn running_states(&self) -> Result<Vec<RunningState>> {
        self.state.list()
    }

    pub fn plan(&self, id: &str, disabled: Option<Disabled>) -> Result<Plan> {
        let (_, _, plan) = self.plan_for(id, disabled)?;
        Ok(plan)
    }

    pub fn apply(
        &self,
        id: &str,
        disabled: Option<Disabled>,
        mode: ApplyMode,
    ) -> Result<ApplyReport> {
        validate_id(id)?;
        let _lock = LockGuard::acquire(&self.roots.lock_dir(), id)?;
        if let Some(disabled) = disabled {
            let mut profile = self.store.load(id)?;
            profile.disabled = disabled;
            self.store.save(id, &profile)?;
        }
        self.apply_saved(id, mode)
    }

    pub fn apply_profile(
        &self,
        id: &str,
        profile: &Profile,
        mode: ApplyMode,
    ) -> Result<ApplyReport> {
        validate_id(id)?;
        let _lock = LockGuard::acquire(&self.roots.lock_dir(), id)?;
        self.store.save(id, profile)?;
        self.apply_saved(id, mode)
    }

    /// Current revision stamp for optimistic concurrency on profile edits.
    pub fn profile_revision(&self, id: &str) -> Result<u64> {
        self.store.revision(id)
    }

    /// Run a profile/overlay mutation under the profile lock and optionally
    /// apply the profile before releasing the lock, so writes cannot
    /// interleave between the mutation and apply.
    pub fn locked_operation<T>(
        &self,
        id: &str,
        operation: impl FnOnce() -> Result<(T, bool)>,
    ) -> Result<(T, Option<ApplyReport>)> {
        validate_id(id)?;
        let _lock = LockGuard::acquire(&self.roots.lock_dir(), id)?;
        let (value, apply) = operation()?;
        let report = if apply {
            Some(self.apply_saved(id, ApplyMode::Full)?)
        } else {
            None
        };
        Ok((value, report))
    }

    /// Edit the latest profile on disk if it still has `expected` as its
    /// revision, save it, and apply it (live while the profile is running).
    /// A stale revision or a failed edit leaves the profile untouched.
    pub fn edit_profile(
        &self,
        id: &str,
        expected: u64,
        edit: impl FnOnce(&mut Profile) -> Result<()>,
    ) -> Result<ApplyReport> {
        validate_id(id)?;
        let _lock = LockGuard::acquire(&self.roots.lock_dir(), id)?;
        if self.store.revision(id)? != expected {
            return Err(Error::Conflict(format!(
                "profile {id} changed since it was read"
            )));
        }
        let mut profile = self.store.load(id)?;
        edit(&mut profile)?;
        self.store.save(id, &profile)?;
        self.apply_saved(id, ApplyMode::Full)
    }

    fn apply_saved(&self, id: &str, mode: ApplyMode) -> Result<ApplyReport> {
        let running = self.running_for(id)?.is_some();
        let (profile, _, plan) = self.plan_for(id, None)?;
        let mode = if running {
            ApplyMode::Live
        } else if mode == ApplyMode::Live && !plan.dest.exists() {
            ApplyMode::Full
        } else {
            mode
        };
        self.harness_for(&profile.harness)?.apply(&plan, mode)
    }

    pub fn doctor(&self, id: Option<&str>) -> Result<DoctorReport> {
        Ok(service::doctor::run(self, id))
    }

    pub fn panel(&self, id: &str) -> Result<PanelData> {
        let profile = self.store.load(id)?;
        let inventory = self.inventory_for(id)?;
        let running = self.running_for(id)?;
        Ok(PanelData {
            profile,
            inventory,
            running,
        })
    }

    pub fn remove(&self, kind: ItemKind, id: &str) -> Result<RemovalReport> {
        if !matches!(kind, ItemKind::Plugin | ItemKind::Mcp) {
            return Err(Error::InvalidInput(
                "removal supports plugins and MCP servers; disable other kinds per profile"
                    .to_string(),
            ));
        }
        let inventory = self.inventory()?;
        let item = inventory
            .items
            .iter()
            .find(|item| item.kind == kind && item.id == id)
            .cloned()
            .ok_or_else(|| {
                Error::InvalidInput(format!("{} {:?} not found", kind.singular(), id))
            })?;
        let slug = id
            .chars()
            .map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '_' })
            .take(48)
            .collect::<String>();
        let base = format!("{}-{}-{slug}", util::now_unix(), kind.key());
        let mut backup = self.roots.state_dir.join("removed").join(&base);
        let mut suffix = 1;
        while backup.exists() {
            backup = self
                .roots
                .state_dir
                .join("removed")
                .join(format!("{base}-{suffix}"));
            suffix += 1;
        }
        std::fs::create_dir_all(&backup)
            .map_err(|err| Error::io(format!("create {}", backup.display()), err))?;
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&backup, std::fs::Permissions::from_mode(0o700))
            .map_err(|err| Error::io(format!("chmod {}", backup.display()), err))?;
        let harness = self.harness_for(&self.default_harness)?;
        harness.remove(&inventory.source_dir, &item, &backup)
    }

    pub fn launch(&self, id: &str, request: LaunchRequest) -> Result<i32> {
        validate_id(id)?;
        if let Some(running) = self.running_for(id)? {
            return Err(Error::InvalidInput(format!(
                "profile {id} is already running (pid {}); use another profile or close it first",
                running.pid
            )));
        }
        let (profile, _, plan) = self.plan_for(id, None)?;
        let harness = self.harness_for(&profile.harness)?;
        harness.apply(&plan, ApplyMode::Full)?;
        let spec = harness.launch_spec(&plan, &request)?;
        let code = self.spawn(id, spec)?;
        harness.verify_after_launch(&plan)?;
        Ok(code)
    }

    /// The box `name` for the repository `from` is in; see [`AgentBox::open`].
    pub fn open_box(&self, from: &Path, name: &str) -> Result<AgentBox> {
        AgentBox::open(&self.roots, from, name)
    }

    /// Like [`Core::open_box`], but only finds one that is there.
    pub fn find_box(&self, from: &Path, name: &str) -> Result<AgentBox> {
        AgentBox::find(&self.roots, from, name)
    }

    pub fn boxes(&self) -> Result<Vec<AgentBox>> {
        AgentBox::all(&self.roots)
    }

    /// Runs a profile confined to `agent_box`. Unlike [`Core::launch`], one
    /// profile can run in several boxes at once. `notify` gets what the user
    /// should know before the agent starts; `run` starts it and waits. Returns
    /// the exit code, and the sites the agent asked for and did not get.
    pub fn launch_box(
        &self,
        id: &str,
        agent_box: &AgentBox,
        request: &LaunchRequest,
        notify: &dyn Fn(&str),
        run: impl FnOnce(Command) -> Result<i32>,
    ) -> Result<(i32, BTreeMap<String, u32>)> {
        validate_id(id)?;
        let harness = self.harness_for(&self.store.load(id)?.harness)?;
        if !harness.supports(Capability::Box) {
            return Err(Error::InvalidInput(format!(
                "{} is not supported by the {} harness",
                Capability::Box.label(),
                harness.id()
            )));
        }
        let _running = agent_box.lock()?;
        let (_, _, plan) = self.plan_into(id, None, agent_box.config())?;
        harness.apply(&plan, ApplyMode::Full)?;
        let spec = harness.launch_spec(&plan, request)?;
        let models = ModelAccess::start(harness.box_models(&plan, &self.roots.home)?)?;
        let needs = harness.box_needs(&plan, &self.roots.home, &models)?;
        needs.notes.iter().for_each(|note| notify(note));
        let launch = agent_box.record_launch(id)?;
        let result = run_with_sites(agent_box, &spec, needs, run)?;
        if let Some(name) = agent_box.full_name() {
            let state_dir = &self.roots.state_dir;
            let kept = harness.keep_box_usage(state_dir, &agent_box.home(), &name, &launch);
            if let Err(err) = kept {
                notify(&format!(
                    "this launch is missing from the usage counts: {err}"
                ));
            }
        }
        harness.verify_after_launch(&plan)?;
        Ok(result)
    }

    /// Runs any program in `agent_box`, such as the tests of what its agent
    /// wrote. It gets the allowed sites, but no models.
    pub fn run_in_box(
        &self,
        agent_box: &AgentBox,
        program: &str,
        args: &[String],
        run: impl FnOnce(Command) -> Result<i32>,
    ) -> Result<(i32, BTreeMap<String, u32>)> {
        let _running = agent_box.lock()?;
        let spec = LaunchSpec {
            program: program.to_string(),
            args: args.to_vec(),
            env: BTreeMap::new(),
            cwd: None,
            unset_env: vec![],
            config_dir: None,
        };
        run_with_sites(agent_box, &spec, BoxNeeds::default(), run)
    }

    fn spawn(&self, id: &str, spec: LaunchSpec) -> Result<i32> {
        let mut command = Command::new(&spec.program);
        command.args(&spec.args).envs(&spec.env);
        for key in &spec.unset_env {
            command.env_remove(key);
        }
        if let Some(cwd) = &spec.cwd {
            command.current_dir(cwd);
        }
        let mut child = command.spawn().map_err(|err| {
            Error::io(
                format!("start {} {}", spec.program, spec.args.join(" ")),
                err,
            )
        })?;
        let state = RunningState {
            profile: id.to_string(),
            pid: child.id(),
            config_dir: spec.config_dir.clone().unwrap_or_default(),
            started_at_unix: util::now_unix(),
        };
        if let Err(err) = self.state.write(&state) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(err);
        }
        let status = child
            .wait()
            .map_err(|err| Error::io(format!("wait for {}", spec.program), err));
        let _ = self.state.remove(id);
        let status = status?;
        Ok(status.code().unwrap_or(1))
    }

    fn plan_for(&self, id: &str, disabled: Option<Disabled>) -> Result<(Profile, Inventory, Plan)> {
        let harness = self.store.load(id)?.harness;
        let dest = self
            .roots
            .generated_dir(self.harness_for(&harness)?.id(), id);
        if !dest.starts_with(self.roots.generated_root()) {
            return Err(Error::UnsafePath(format!(
                "generated directory escapes ~/.harnesser: {}",
                dest.display()
            )));
        }
        self.plan_into(id, disabled, dest)
    }

    fn plan_into(
        &self,
        id: &str,
        disabled: Option<Disabled>,
        dest: PathBuf,
    ) -> Result<(Profile, Inventory, Plan)> {
        let mut profile = self.store.load(id)?;
        if let Some(disabled) = disabled {
            profile.disabled = disabled;
        }
        let harness = self.harness_for(&profile.harness)?;
        let overlay = self.roots.overlay_dir(id);
        let inventory = harness.scan(&ScanContext {
            home: self.roots.home.clone(),
            config_dir: self.roots.catalog_dir.clone(),
            overlay_dir: Some(overlay.clone()),
        })?;
        let overlay = overlay.is_dir().then_some(overlay.as_path());
        let mut plan = harness.plan(&profile, &inventory, &dest, overlay)?;
        plan.profile_id = id.to_string();
        harness.tag_sessions(&mut plan, id, &self.roots.state_dir);
        Ok((profile, inventory, plan))
    }
}

fn move_file_no_replace(old: &std::path::Path, new: &std::path::Path) -> std::io::Result<()> {
    std::fs::hard_link(old, new)?;
    if let Err(err) = std::fs::remove_file(old) {
        let _ = std::fs::remove_file(new);
        return Err(err);
    }
    Ok(())
}

fn run_with_sites(
    agent_box: &AgentBox,
    spec: &LaunchSpec,
    mut needs: BoxNeeds,
    run: impl FnOnce(Command) -> Result<i32>,
) -> Result<(i32, BTreeMap<String, u32>)> {
    let mut sites = agent_box.sites()?;
    sites.extend(needs.sites.iter().cloned());
    let proxy = SiteProxy::start(sites)?;
    needs.proxy = Some(proxy.port());
    let result = run(agent_box.command(spec, &needs)?);
    // Also when it ran out of time: nothing may still write in the box when
    // harn looks at what is there.
    agent_box.stop()?;
    Ok((result?, proxy.blocked()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{PermissionEffect, PluginPin};

    struct Nothing;

    impl Harness for Nothing {
        fn id(&self) -> &'static str {
            "opencode"
        }
        fn scan(&self, _: &ScanContext) -> Result<Inventory> {
            Ok(Inventory::default())
        }
        fn plan(&self, _: &Profile, _: &Inventory, dest: &Path, _: Option<&Path>) -> Result<Plan> {
            Ok(Plan {
                profile_id: String::new(),
                harness: "opencode".into(),
                dest: dest.to_path_buf(),
                links: vec![],
                files: vec![],
                managed_dirs: vec![],
                overrides: serde_json::json!({}),
                warnings: vec![],
            })
        }
        fn apply(&self, _: &Plan, _: ApplyMode) -> Result<ApplyReport> {
            Ok(ApplyReport {
                changed: vec![],
                warnings: vec![],
                reload: ReloadHint::None,
            })
        }
        fn launch_spec(&self, _: &Plan, _: &LaunchRequest) -> Result<LaunchSpec> {
            unreachable!()
        }
        fn remove(&self, _: &Path, _: &Item, _: &Path) -> Result<RemovalReport> {
            unreachable!()
        }
    }

    struct Named(&'static str);

    impl Harness for Named {
        fn id(&self) -> &'static str {
            self.0
        }
        fn scan(&self, _: &ScanContext) -> Result<Inventory> {
            Ok(Inventory {
                harness: self.0.to_string(),
                ..Inventory::default()
            })
        }
        fn plan(&self, _: &Profile, _: &Inventory, dest: &Path, _: Option<&Path>) -> Result<Plan> {
            Ok(Plan {
                profile_id: String::new(),
                harness: self.0.into(),
                dest: dest.to_path_buf(),
                links: vec![],
                files: vec![],
                managed_dirs: vec![],
                overrides: serde_json::json!({}),
                warnings: vec![],
            })
        }
        fn apply(&self, _: &Plan, _: ApplyMode) -> Result<ApplyReport> {
            Ok(ApplyReport {
                changed: vec![],
                warnings: vec![],
                reload: ReloadHint::None,
            })
        }
        fn launch_spec(&self, _: &Plan, _: &LaunchRequest) -> Result<LaunchSpec> {
            unreachable!()
        }
        fn remove(&self, _: &Path, _: &Item, _: &Path) -> Result<RemovalReport> {
            unreachable!()
        }
    }

    #[test]
    fn profiles_dispatch_to_their_registered_harness() {
        let home = std::env::temp_dir().join(format!("harn-core-harnesses-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let core = Core::with_harnesses(
            Roots::for_home(&home),
            vec![Box::new(Named("opencode")), Box::new(Named("pi"))],
        )
        .unwrap();
        assert_eq!(core.harness_id(), "opencode");
        assert_eq!(core.harness_ids(), vec!["opencode", "pi"]);
        core.save_profile("default", &Profile::default()).unwrap();
        let pi_profile = Profile {
            harness: "pi".into(),
            ..Profile::default()
        };
        core.save_profile("pi", &pi_profile).unwrap();
        assert_eq!(core.inventory().unwrap().harness, "opencode");
        assert_eq!(core.inventory_for("default").unwrap().harness, "opencode");
        assert_eq!(core.inventory_for("pi").unwrap().harness, "pi");
        assert_eq!(core.plan("pi", None).unwrap().harness, "pi");
        let unknown = Profile {
            harness: "unknown".into(),
            ..Profile::default()
        };
        core.save_profile("unknown", &unknown).unwrap();
        assert!(matches!(
            core.plan("unknown", None),
            Err(Error::HarnessNotFound(id)) if id == "unknown"
        ));
        assert!(Core::with_harnesses(Roots::for_home(&home), vec![]).is_err());
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn session_tags_follow_the_profile() {
        let home = std::env::temp_dir().join(format!("harn-core-tags-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let core = Core::new(Roots::for_home(&home), Box::new(Nothing));
        core.save_profile("a", &Profile::default()).unwrap();
        core.save_profile("keep", &Profile::default()).unwrap();
        let tags = core.roots().state_dir.join("sessions");
        std::fs::create_dir_all(&tags).unwrap();
        std::fs::write(tags.join("a.jsonl"), "{}\n").unwrap();
        core.rename_profile("a", "b").unwrap();
        assert!(!tags.join("a.jsonl").exists());
        assert!(tags.join("b.jsonl").is_file());
        core.delete_profile("b").unwrap();
        assert!(!tags.join("b.jsonl").exists());
        let removed = core.roots().state_dir.join("removed/profiles");
        let backed_up = std::fs::read_dir(removed).unwrap().flatten().any(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .ends_with("-b.sessions.jsonl")
        });
        assert!(backed_up);
        let plan = core.plan("keep", None).unwrap();
        assert_eq!(plan.profile_id, "keep");
        let _ = std::fs::remove_dir_all(&home);
    }

    fn temp_core(name: &str) -> (Core, PathBuf) {
        let home = std::env::temp_dir().join(format!(
            "harn-core-{name}-{}-{}",
            std::process::id(),
            util::now_unix()
        ));
        let _ = std::fs::remove_dir_all(&home);
        (Core::new(Roots::for_home(&home), Box::new(Nothing)), home)
    }

    #[test]
    fn revision_is_stable_until_the_profile_changes() {
        let (core, home) = temp_core("revision");
        core.save_profile("lean", &Profile::default()).unwrap();
        let first = core.profile_revision("lean").unwrap();
        assert_eq!(first, core.profile_revision("lean").unwrap());
        let (loaded, same) = core.profile_with_revision("lean").unwrap();
        assert_eq!(first, same);
        assert_eq!(loaded.description, "");
        let mut profile = loaded;
        profile.description = "changed".into();
        core.save_profile("lean", &profile).unwrap();
        assert_ne!(first, core.profile_revision("lean").unwrap());
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn edit_profile_rejects_a_stale_revision_without_writing() {
        let (core, home) = temp_core("stale");
        core.save_profile("lean", &Profile::default()).unwrap();
        let revision = core.profile_revision("lean").unwrap();
        let path = core.roots().profiles_dir.join("lean.json");
        let before = std::fs::read(&path).unwrap();
        let err = core
            .edit_profile("lean", revision + 1, |profile| {
                profile.set_permission("shell", "*", Some(PermissionEffect::Allow));
                Ok(())
            })
            .unwrap_err();
        assert!(matches!(err, Error::Conflict(_)), "{err:?}");
        assert_eq!(before, std::fs::read(&path).unwrap());
        assert!(core.profile("lean").unwrap().permissions.is_empty());
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn edit_profile_writes_nothing_when_the_edit_fails() {
        let (core, home) = temp_core("editfail");
        core.save_profile("lean", &Profile::default()).unwrap();
        let revision = core.profile_revision("lean").unwrap();
        let path = core.roots().profiles_dir.join("lean.json");
        let before = std::fs::read(&path).unwrap();
        let result = core.edit_profile("lean", revision, |profile| {
            profile.set_permission("shell", "*", Some(PermissionEffect::Allow));
            Err(Error::InvalidInput("nope".into()))
        });
        assert!(result.is_err());
        assert_eq!(before, std::fs::read(&path).unwrap());
        assert_eq!(revision, core.profile_revision("lean").unwrap());
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn edit_profile_changes_rules_and_keeps_plugin_pins() {
        let (core, home) = temp_core("editok");
        let pin = PluginPin {
            name: "p".into(),
            spec: "github:p".into(),
            version: "1".into(),
            dir: home.join("pins/p"),
            hash: "abc".into(),
            source: None,
        };
        core.save_profile(
            "lean",
            &Profile {
                plugins: vec![pin.clone()],
                ..Default::default()
            },
        )
        .unwrap();
        let revision = core.profile_revision("lean").unwrap();
        core.edit_profile("lean", revision, |profile| {
            profile.set_permission("shell", "git status", Some(PermissionEffect::Allow));
            profile.set_permission("shell", "*", Some(PermissionEffect::Ask));
            profile.set_permission("shell", "git status", Some(PermissionEffect::Deny));
            Ok(())
        })
        .unwrap();
        let saved = core.profile("lean").unwrap();
        assert_eq!(saved.plugins, vec![pin]);
        let rules: Vec<(&str, &str, PermissionEffect)> = saved
            .permissions
            .iter()
            .map(|rule| (rule.action.as_str(), rule.resource.as_str(), rule.effect))
            .collect();
        assert_eq!(
            rules,
            vec![
                ("shell", "*", PermissionEffect::Ask),
                ("shell", "git status", PermissionEffect::Deny),
            ]
        );
        assert!(core
            .roots()
            .state_dir
            .join("profile-extras/lean.json")
            .is_file());
        let raw: serde_json::Value = serde_json::from_slice(
            &std::fs::read(core.roots().profiles_dir.join("lean.json")).unwrap(),
        )
        .unwrap();
        assert!(raw.get("plugins").is_none());
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn clearing_all_rules_omits_the_permissions_field() {
        let (core, home) = temp_core("editclear");
        let mut profile = Profile::default();
        profile.set_permission("shell", "*", Some(PermissionEffect::Allow));
        core.save_profile("lean", &profile).unwrap();
        let revision = core.profile_revision("lean").unwrap();
        core.edit_profile("lean", revision, |profile| {
            profile.set_permission("shell", "*", None);
            Ok(())
        })
        .unwrap();
        let raw: serde_json::Value = serde_json::from_slice(
            &std::fs::read(core.roots().profiles_dir.join("lean.json")).unwrap(),
        )
        .unwrap();
        assert!(raw.get("permissions").is_none());
        let _ = std::fs::remove_dir_all(&home);
    }
}
