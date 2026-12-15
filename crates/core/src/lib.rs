pub mod domain;
pub mod error;
pub mod ports;
pub mod protocol;
pub mod roots;
pub mod service;
pub mod state;
pub mod util;

pub use domain::*;
pub use error::{Error, Result};
pub use ports::*;
pub use roots::Roots;
pub use service::profiles::{validate_id, ProfileStore};
pub use state::{LockGuard, StateStore};

use std::path::PathBuf;
use std::process::Command;

pub struct Core {
    roots: Roots,
    harness: Box<dyn Harness>,
    store: ProfileStore,
    state: StateStore,
}

impl Core {
    pub fn new(roots: Roots, harness: Box<dyn Harness>) -> Self {
        let store = ProfileStore::new(
            roots.profiles_dir.clone(),
            roots.state_dir.join("profile-extras"),
        );
        let state = StateStore::new(roots.running_dir());
        Self {
            roots,
            harness,
            store,
            state,
        }
    }

    pub fn roots(&self) -> &Roots {
        &self.roots
    }

    pub fn harness_id(&self) -> &'static str {
        self.harness.id()
    }

    pub fn inventory(&self) -> Result<Inventory> {
        self.harness.scan(&ScanContext {
            home: self.roots.home.clone(),
            config_dir: self.roots.opencode_config_dir.clone(),
        })
    }

    pub fn profiles(&self) -> Result<Vec<ProfileSummary>> {
        self.store.list()
    }

    pub fn profile(&self, id: &str) -> Result<Profile> {
        self.store.load(id)
    }

    pub fn save_profile(&self, id: &str, profile: &Profile) -> Result<()> {
        self.store.save(id, profile)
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

    fn apply_saved(&self, id: &str, mode: ApplyMode) -> Result<ApplyReport> {
        let running = self.running_for(id)?.is_some();
        let (_, _, plan) = self.plan_for(id, None)?;
        let mode = if running {
            ApplyMode::Live
        } else if mode == ApplyMode::Live && !plan.dest.exists() {
            ApplyMode::Full
        } else {
            mode
        };
        self.harness.apply(&plan, mode)
    }

    pub fn doctor(&self, id: Option<&str>) -> Result<DoctorReport> {
        let inventory = self.inventory()?;
        Ok(service::doctor::run(
            &self.store,
            &self.state,
            &inventory,
            id,
        ))
    }

    pub fn panel(&self, id: &str) -> Result<PanelData> {
        let profile = self.store.load(id)?;
        let inventory = self.inventory()?;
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
        self.harness.remove(&inventory.source_dir, &item, &backup)
    }

    pub fn launch(&self, id: &str, request: LaunchRequest) -> Result<i32> {
        validate_id(id)?;
        if let Some(running) = self.running_for(id)? {
            return Err(Error::InvalidInput(format!(
                "profile {id} is already running (pid {}); use another profile or close it first",
                running.pid
            )));
        }
        let (_, _, plan) = self.plan_for(id, None)?;
        self.harness.apply(&plan, ApplyMode::Full)?;
        let spec = self.harness.launch_spec(&plan, &request)?;
        self.spawn(id, spec)
    }

    fn spawn(&self, id: &str, spec: LaunchSpec) -> Result<i32> {
        let mut command = Command::new(&spec.program);
        command
            .args(&spec.args)
            .envs(&spec.env)
            .env_remove("OPENCODE_CONFIG_CONTENT")
            .env_remove("OPENCODE_CLI_CONFIG_CONTENT");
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
            config_dir: PathBuf::from(
                spec.env
                    .get("OPENCODE_CONFIG_DIR")
                    .cloned()
                    .unwrap_or_default(),
            ),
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
        let mut profile = self.store.load(id)?;
        if let Some(disabled) = disabled {
            profile.disabled = disabled;
        }
        if profile.harness != self.harness.id() {
            return Err(Error::HarnessMismatch {
                profile: id.to_string(),
                expected: self.harness.id().to_string(),
                found: profile.harness,
            });
        }
        let inventory = self.inventory()?;
        let dest = self.roots.generated_dir(self.harness.id(), id);
        if !dest.starts_with(self.roots.generated_root()) {
            return Err(Error::UnsafePath(format!(
                "generated directory escapes ~/.harnesser: {}",
                dest.display()
            )));
        }
        let mut plan = self.harness.plan(&profile, &inventory, &dest)?;
        plan.profile_id = id.to_string();
        Ok((profile, inventory, plan))
    }
}
