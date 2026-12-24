//! Rootless boxes: one coding agent confined to one Git worktree.
//!
//! `bwrap` limits files, processes and privileges, `pasta` cuts the network
//! down to the services in [`crate::gate`], and `systemd-run` caps memory and
//! process count. What a box does and does not protect from is in
//! `docs/boxes.md`.

use crate::error::{Error, Result};
use crate::jsonc;
use crate::ports::{BoxNeeds, LaunchSpec};
use crate::roots::Roots;
use crate::service::profiles::validate_id;
use crate::state::LockGuard;
use crate::util::{atomic_write, make_deletable, now_unix, remove_any, remove_tree};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::Write;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};

/// Names are looked up by the proxy, outside the box. This one refuses at
/// once, so that programs which do not use the proxy fail quickly.
const RESOLVER: &str = "127.0.0.1";

/// Sound that goes nowhere. A box has no sound device (that would include the
/// microphone), and ALSA prints errors over the agent's screen without one.
const SILENCE: &str = "pcm.!default { type null }\nctl.!default { type null }\n";

/// Toolchains under the home folder that a box may read. Only folders that
/// hold programs: `~/.cargo` or `~/.local/share/uv` as a whole also hold
/// registry logins, and `~/.bun` a cache that `bun` must be able to write.
const TOOLCHAINS: [&str; 15] = [
    ".bun/bin",
    ".bun/install/global",
    ".cargo/bin",
    ".deno/bin",
    ".go/bin",
    ".local/bin",
    ".local/share/pipx",
    ".local/share/pnpm",
    ".local/share/uv/python",
    ".local/share/uv/tools",
    ".nvm",
    ".pyenv",
    ".rustup",
    ".volta",
    "go/bin",
];

/// The only variables a box gets from the caller: the rest may hold tokens or
/// point at the desktop session and the SSH agent.
const ENVIRONMENT: [&str; 11] = [
    "PATH",
    "HOME",
    "USER",
    "LOGNAME",
    "SHELL",
    "TERM",
    "COLORTERM",
    "TERM_PROGRAM",
    "TZ",
    "LANG",
    "NO_COLOR",
];

/// What `systemd-run --user` needs to reach the user's systemd. Dropped again
/// before the agent starts.
const SESSION: [&str; 2] = ["XDG_RUNTIME_DIR", "DBUS_SESSION_BUS_ADDRESS"];

/// When a box was started, and with which profile.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Launch {
    /// Unix seconds.
    pub at: u64,
    pub profile: String,
}

/// One box: a worktree the agent may change, and a private home folder.
#[derive(Clone, Debug)]
pub struct AgentBox {
    pub name: String,
    pub worktree: PathBuf,
    /// The repository's own Git folder, which the worktree points into. `None`
    /// for a box around a plain folder.
    git_dir: Option<PathBuf>,
    /// Kept between launches: `home/` and the profile's `config/`.
    dir: PathBuf,
    user_home: PathBuf,
    state_dir: PathBuf,
}

impl AgentBox {
    /// Opens the box `name` for the repository `from` is in, creating its
    /// worktree and branch the first time.
    pub fn open(roots: &Roots, from: &Path, name: &str) -> Result<Self> {
        let (this, git_dir) = Self::locate(roots, from, name)?;
        claim(&this.dir, &git_dir)?;
        if !this.worktree.exists() {
            add_worktree(from, &this.worktree, name)?;
        }
        this.checked(&git_dir)?.prepared()
    }

    /// The box `name` for the repository `from` is in, if there is one. Its
    /// worktree may be gone.
    pub fn find(roots: &Roots, from: &Path, name: &str) -> Result<Self> {
        let (this, git_dir) = Self::locate(roots, from, name)?;
        if owner(&this.dir)?.as_ref() != Some(&git_dir) {
            return Err(Error::InvalidInput(format!(
                "no box {name} for {}; `harn box` lists them all",
                git_dir.display()
            )));
        }
        this.checked(&git_dir)
    }

    /// Every box of every repository.
    pub fn all(roots: &Roots) -> Result<Vec<Self>> {
        let folders = |dir: &Path| -> Vec<PathBuf> {
            let entries = fs::read_dir(dir).into_iter().flatten().flatten();
            let mut found: Vec<PathBuf> = entries.map(|entry| entry.path()).collect();
            found.sort();
            found
        };
        let mut all = Vec::new();
        for dir in folders(&roots.state_dir.join("boxes"))
            .iter()
            .flat_map(|repo| folders(repo))
        {
            let names = (dir.file_name(), dir.parent().and_then(Path::file_name));
            let ((Some(name), Some(repo)), Some(git_dir)) = (names, owner(&dir)?) else {
                continue;
            };
            all.push(Self {
                name: name.to_string_lossy().into_owned(),
                worktree: roots.worktrees_dir.join(repo).join(name),
                git_dir: Some(git_dir),
                user_home: canonical(&roots.home)?,
                state_dir: roots.state_dir.clone(),
                dir,
            });
        }
        Ok(all)
    }

    /// A box around a plain folder instead of a worktree. `dir` is where it
    /// keeps its home and config.
    pub fn for_folder(roots: &Roots, folder: &Path, dir: &Path) -> Result<Self> {
        fs::create_dir_all(dir)
            .map_err(|err| Error::io(format!("create {}", dir.display()), err))?;
        let this = Self {
            name: folder.display().to_string(),
            worktree: canonical(folder)?,
            git_dir: None,
            dir: canonical(dir)?,
            user_home: canonical(&roots.home)?,
            state_dir: roots.state_dir.clone(),
        };
        this.prepared()
    }

    fn locate(roots: &Roots, from: &Path, name: &str) -> Result<(Self, PathBuf)> {
        validate_id(name).map_err(|_| {
            Error::InvalidInput(format!(
                "invalid box name {name:?}: use lowercase letters, digits and hyphens"
            ))
        })?;
        let git_dir = common_git_dir(from)?;
        // Git runs hooks and commands from a repository's own config.
        if canonical(&roots.worktrees_dir).is_ok_and(|boxes| git_dir.starts_with(boxes)) {
            return Err(Error::UnsafePath(format!(
                "{} is a repository inside a box; an agent may have made it",
                git_dir.display()
            )));
        }
        let repo = repo_name(&git_dir)?;
        let this = Self {
            name: name.to_string(),
            worktree: roots.worktrees_dir.join(&repo).join(name),
            git_dir: Some(git_dir.clone()),
            dir: roots.state_dir.join("boxes").join(&repo).join(name),
            user_home: canonical(&roots.home)?,
            state_dir: roots.state_dir.clone(),
        };
        Ok((this, git_dir))
    }

    /// Fails if something else is where this box's worktree should be.
    fn checked(mut self, git_dir: &Path) -> Result<Self> {
        if self.worktree.exists() {
            if common_git_dir(&self.worktree)? != git_dir || !self.worktree.join(".git").is_file() {
                return Err(Error::Conflict(format!(
                    "{} is not a worktree of {}; pick another box name",
                    self.worktree.display(),
                    git_dir.display()
                )));
            }
            self.worktree = canonical(&self.worktree)?;
        }
        Ok(self)
    }

    fn prepared(self) -> Result<Self> {
        for dir in [self.home(), self.config()] {
            fs::create_dir_all(&dir)
                .map_err(|err| Error::io(format!("create {}", dir.display()), err))?;
        }
        Ok(self)
    }

    /// The generated profile config this box runs with. Its own copy, so one
    /// profile can run in several boxes at once.
    pub fn config(&self) -> PathBuf {
        self.dir.join("config")
    }

    pub(crate) fn home(&self) -> PathBuf {
        self.dir.join("home")
    }

    /// `<repository>/<box>`; `None` for a box around a plain folder.
    pub fn full_name(&self) -> Option<String> {
        self.git_dir.as_ref()?;
        let repo = self.dir.parent()?.file_name()?.to_string_lossy();
        Some(format!("{repo}/{}", self.name))
    }

    /// What the user calls this box's repository.
    pub fn repository(&self) -> String {
        let git_dir = self.git_dir.as_deref().unwrap_or(&self.worktree);
        let named = match git_dir.parent() {
            Some(parent) if git_dir.ends_with(".git") => parent,
            _ => git_dir,
        };
        named.display().to_string()
    }

    /// Writes down that the box starts now, where its agent cannot.
    pub fn record_launch(&self, profile: &str) -> Result<Launch> {
        let path = self.launches_file();
        let failed = |err| Error::io(format!("write {}", path.display()), err);
        let launch = Launch {
            at: now_unix(),
            profile: profile.to_string(),
        };
        let mut file = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .map_err(failed)?;
        writeln!(file, "{}", serde_json::to_string(&launch)?).map_err(failed)?;
        Ok(launch)
    }

    /// Oldest first.
    pub fn launches(&self) -> Vec<Launch> {
        let text = fs::read_to_string(self.launches_file()).unwrap_or_default();
        text.lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect()
    }

    fn launches_file(&self) -> PathBuf {
        self.dir.join("launches.jsonl")
    }

    /// The sites every box of this repository can reach.
    pub fn sites(&self) -> Result<BTreeSet<String>> {
        Ok(self
            .all_sites()?
            .remove(&self.sites_key())
            .unwrap_or_default())
    }

    /// Changes the list of sites, for every box of this repository.
    pub fn change_sites(
        &self,
        change: impl FnOnce(&mut BTreeSet<String>),
    ) -> Result<BTreeSet<String>> {
        let _changing = LockGuard::acquire(&self.state_dir, "allowed-sites")?;
        let mut all = self.all_sites()?;
        let mut sites = all.remove(&self.sites_key()).unwrap_or_default();
        change(&mut sites);
        if !sites.is_empty() {
            all.insert(self.sites_key(), sites.clone());
        }
        let text = serde_json::to_vec_pretty(&all)
            .map_err(|err| Error::json("write the allowed sites", err))?;
        atomic_write(&self.sites_file(), &text, 0o600)?;
        Ok(sites)
    }

    fn sites_file(&self) -> PathBuf {
        self.state_dir.join("allowed-sites.json")
    }

    fn all_sites(&self) -> Result<BTreeMap<String, BTreeSet<String>>> {
        let file = self.sites_file();
        if !file.exists() {
            return Ok(BTreeMap::new());
        }
        serde_json::from_value(jsonc::read_jsonc(&file)?)
            .map_err(|err| Error::json(format!("read {}", file.display()), err))
    }

    fn sites_key(&self) -> String {
        let key = self.git_dir.as_ref().unwrap_or(&self.worktree);
        key.display().to_string()
    }

    /// Held for as long as the agent runs.
    pub fn lock(&self) -> Result<LockGuard> {
        let busy = || Error::InvalidInput(format!("box {} is already running", self.name));
        let guard = LockGuard::acquire(&self.dir, "box").map_err(|err| match err {
            Error::Locked(_) => busy(),
            other => other,
        })?;
        // The lock names the harn that took it. If that one was killed, its
        // agent may live on.
        if self.is_running() {
            return Err(busy());
        }
        Ok(guard)
    }

    /// Whether an agent, or anything else, runs in this box.
    pub fn is_running(&self) -> bool {
        !self.processes().is_empty()
    }

    /// Ends whatever runs in this box. Killing the command that started it is
    /// not enough: `bwrap` outlives that.
    pub fn stop(&self) -> Result<()> {
        for _ in 0..100 {
            let running = self.processes();
            if running.is_empty() {
                return Ok(());
            }
            // They may be gone by now, so what it says does not matter.
            Command::new("kill")
                .arg("-KILL")
                .args(running)
                .stderr(Stdio::null())
                .status()
                .map_err(|err| Error::io("start kill", err))?;
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        Err(Error::InvalidInput(format!(
            "cannot stop box {}",
            self.name
        )))
    }

    /// The `bwrap`s of this box: its home is on their command line, which the
    /// agent cannot change.
    fn processes(&self) -> Vec<String> {
        let home = self.home();
        let entries = fs::read_dir("/proc").into_iter().flatten().flatten();
        entries
            .filter(|entry| {
                fs::read(entry.path().join("cmdline")).is_ok_and(|line| {
                    let mut args = line.split(|byte| *byte == 0);
                    args.next()
                        .is_some_and(|program| program.ends_with(b"/bwrap"))
                        && args.any(|arg| arg == home.as_os_str().as_bytes())
                })
            })
            .filter_map(|entry| entry.file_name().into_string().ok())
            .collect()
    }

    /// The command that runs `spec` inside this box. Fails when a tool it
    /// depends on is missing: a box never falls back to an open launch.
    pub fn command(&self, spec: &LaunchSpec, needs: &BoxNeeds) -> Result<Command> {
        if !cfg!(target_os = "linux") {
            return Err(Error::InvalidInput("boxes need Linux".into()));
        }
        let tool = |name: &str, package: &str| {
            find_program(name).ok_or_else(|| {
                Error::InvalidInput(format!("boxes need {name}: install the {package} package"))
            })
        };
        let bwrap = tool("bwrap", "bubblewrap")?;
        let pasta = tool("pasta", "passt")?;
        let resolv = self.dir.join("resolv.conf");
        let sound = self.dir.join("asound.conf");
        for (path, text) in [
            (&resolv, format!("nameserver {RESOLVER}\n")),
            (&sound, SILENCE.to_string()),
        ] {
            fs::write(path, text)
                .map_err(|err| Error::io(format!("write {}", path.display()), err))?;
        }

        let mut args: Vec<OsString> = Vec::new();
        if let Some(systemd_run) = limiter() {
            args.push(systemd_run.into());
            args.extend(
                [
                    "--user",
                    "--scope",
                    "--quiet",
                    "--collect",
                    "--property=MemoryMax=50%",
                    "--property=TasksMax=4096",
                    "--",
                ]
                .map(OsString::from),
            );
        }
        args.push(pasta.into());
        let ports: BTreeSet<u16> = needs
            .local_ports
            .iter()
            .copied()
            .chain(needs.proxy)
            .collect();
        args.extend(network_args(&ports));
        args.push(bwrap.into());
        args.extend(self.bwrap_args(spec, needs, &resolv, &sound)?);

        let mut command = Command::new(&args[0]);
        command.args(&args[1..]).env_clear();
        command.envs(std::env::vars_os().filter(|(key, _)| {
            key.to_str().is_some_and(|key| {
                ENVIRONMENT.contains(&key) || SESSION.contains(&key) || key.starts_with("LC_")
            })
        }));
        command.envs(&spec.env);
        for key in &spec.unset_env {
            command.env_remove(key);
        }
        command.env("HOME", &self.user_home);
        // Git cannot refresh the read-only index, so it must not try to.
        command.env("GIT_OPTIONAL_LOCKS", "0");
        command.env("ALSA_CONFIG_PATH", "/run/asound.conf");
        if let Some(port) = needs.proxy {
            for name in ["HTTP_PROXY", "HTTPS_PROXY"] {
                let proxy = format!("http://127.0.0.1:{port}");
                command.env(name.to_lowercase(), &proxy).env(name, proxy);
            }
            for name in ["NO_PROXY", "no_proxy"] {
                command.env(name, "127.0.0.1,localhost,::1");
            }
            // Node only looks at the ones above when told to.
            command.env("NODE_USE_ENV_PROXY", "1");
        }
        // Not the worktree: what runs before the box exists must not start in
        // a folder the agent fills.
        command.current_dir("/");
        Ok(command)
    }

    fn bwrap_args(
        &self,
        spec: &LaunchSpec,
        needs: &BoxNeeds,
        resolv: &Path,
        sound: &Path,
    ) -> Result<Vec<OsString>> {
        let mut args = Mounts::default();
        // The system, without /run, /var, /mnt or other people's homes.
        for dir in ["/usr", "/etc", "/opt", "/nix"] {
            args.read_only(Path::new(dir));
        }
        for dir in ["/bin", "/sbin", "/lib", "/lib32", "/lib64", "/libx32"] {
            match fs::read_link(dir) {
                Ok(target) => args.push(["--symlink".into(), target.into(), dir.into()]),
                Err(_) => args.read_only(Path::new(dir)),
            }
        }
        args.push(["--dev", "/dev", "--proc", "/proc", "--tmpfs", "/tmp"].map(OsString::from));
        args.push(["--tmpfs", "/run"].map(OsString::from));
        // /etc/resolv.conf is often a link into /run.
        let resolv_target =
            fs::canonicalize("/etc/resolv.conf").unwrap_or_else(|_| "/etc/resolv.conf".into());
        args.bind("--ro-bind", resolv, &resolv_target);
        args.bind("--ro-bind", sound, Path::new("/run/asound.conf"));

        // A private home over the real one, then back in only what it needs.
        args.bind("--bind", &self.home(), &self.user_home);
        for dir in TOOLCHAINS {
            args.read_only(&self.user_home.join(dir));
        }
        // A program given by path may be a link, which nothing can mount over.
        let mut program = PathBuf::from(&spec.program);
        if program.is_absolute() {
            program = canonical(&program)?;
            args.read_only(&program);
        }
        for (host, inside) in &needs.read_paths {
            args.bind("--ro-bind-try", host, inside);
        }
        let config = canonical(&self.config())?;
        args.bind("--ro-bind", &config, &config);

        // The agent edits, you commit: writable Git data would let it plant a
        // hook or config that runs outside the box the next time you use Git.
        args.bind("--bind", &self.worktree, &self.worktree);
        if let Some(git_dir) = &self.git_dir {
            let pointer = self.worktree.join(".git");
            args.bind("--ro-bind", &pointer, &pointer);
            args.bind("--ro-bind", git_dir, git_dir);
        }
        args.push(["--chdir".into(), self.worktree.clone().into()]);
        self.clear_links(&args.targets)?;

        // `pasta` maps the caller to root; map back, with no privileges left.
        let owner = fs::metadata(&self.worktree)
            .map_err(|err| Error::io(format!("stat {}", self.worktree.display()), err))?;
        args.push(["--uid".into(), owner.uid().to_string().into()]);
        args.push(["--gid".into(), owner.gid().to_string().into()]);
        args.push(
            [
                "--unshare-user",
                "--unshare-pid",
                "--unshare-ipc",
                "--unshare-uts",
                "--unshare-cgroup-try",
                "--disable-userns",
                "--cap-drop",
                "ALL",
                "--die-with-parent",
            ]
            .map(OsString::from),
        );
        // Without this, a program in the box could type into your terminal.
        // A new session also stops resize signals, so only where needed.
        if fs::read_to_string("/proc/sys/dev/tty/legacy_tiocsti")
            .map_or(true, |value| value.trim() != "0")
        {
            args.push(["--new-session".into()]);
        }
        for key in SESSION {
            args.push(["--unsetenv".into(), key.into()]);
        }
        args.push(["--".into(), program.into()]);
        args.push(spec.args.iter().map(OsString::from));
        Ok(args.args)
    }

    /// Removes links the agent left in its home where this launch mounts
    /// something, so that every mount lands where it says.
    fn clear_links(&self, targets: &[PathBuf]) -> Result<()> {
        for target in targets {
            let Ok(path) = target.strip_prefix(&self.user_home) else {
                continue;
            };
            let mut at = self.home();
            for part in path.components() {
                if let Component::Normal(part) = part {
                    at.push(part);
                    if at.is_symlink() {
                        remove_any(&at)?;
                    }
                }
            }
        }
        Ok(())
    }

    /// How many files differ from the last commit, new ones included.
    pub fn changes(&self) -> Result<usize> {
        let args = [
            "--no-optional-locks",
            "status",
            "--porcelain",
            "-z",
            "--untracked-files=all",
            "--no-renames",
            // Git would run commands from the config of a repository in there.
            "--ignore-submodules=all",
        ];
        let listed = output(git(&self.worktree, &args)?, "git status")?;
        Ok(listed
            .split(|byte| *byte == 0)
            .filter(|name| !name.is_empty())
            .count())
    }

    /// Shows how the worktree differs from the last commit. Unlike a plain
    /// `git diff`, that includes new files.
    pub fn diff(&self, args: &[String]) -> Result<i32> {
        if !self.worktree.exists() {
            return Err(Error::InvalidInput(format!(
                "the worktree of box {} is gone",
                self.name
            )));
        }
        // New files only show up once the index has them, so use a copy of it.
        let index = self.dir.join(format!("diff-index.{}", std::process::id()));
        let find = ["rev-parse", "--path-format=absolute", "--git-path", "index"];
        let real = output(git(&self.worktree, &find)?, "git rev-parse")?;
        let real = PathBuf::from(OsStr::from_bytes(real.trim_ascii_end()));
        fs::copy(&real, &index)
            .map_err(|err| Error::io(format!("copy {}", real.display()), err))?;
        let shown = self
            .diff_command(&index, args)
            .and_then(|mut command| command.status().map_err(|err| Error::io("start git", err)));
        let _ = fs::remove_file(&index);
        Ok(shown?.code().unwrap_or(1))
    }

    fn diff_command(&self, index: &Path, args: &[String]) -> Result<Command> {
        let untracked = ["ls-files", "--others", "--exclude-standard", "-z"];
        let untracked = output(git(&self.worktree, &untracked)?, "git ls-files")?;
        // A folder in this list is a repository of its own.
        let names: Vec<&[u8]> = untracked
            .split(|byte| *byte == 0)
            .filter(|name| !name.is_empty() && !name.ends_with(b"/"))
            .collect();
        let git = || {
            let mut git = Command::new("git");
            git.arg("-C")
                .arg(&self.worktree)
                .env("GIT_INDEX_FILE", index);
            git
        };
        let start = |err| Error::io("start git", err);
        if !names.is_empty() {
            let mut add = git()
                .args(["add", "--intent-to-add", "--pathspec-from-file=-"])
                .arg("--pathspec-file-nul")
                .env("GIT_LITERAL_PATHSPECS", "1")
                .stdin(Stdio::piped())
                .spawn()
                .map_err(start)?;
            if let Some(mut stdin) = add.stdin.take() {
                let _ = stdin.write_all(&names.join(&0));
            }
            if !add.wait().map_err(start)?.success() {
                return Err(Error::InvalidInput(
                    "git could not list the new files".into(),
                ));
            }
        }
        // Git would run commands from the config of a repository in there.
        let mut diff = git();
        diff.args([
            "diff",
            "--ignore-submodules=dirty",
            "--submodule=short",
            "HEAD",
        ]);
        diff.args(args);
        Ok(diff)
    }

    /// Removes the worktree and the private home, but not the branch. Fails
    /// while the agent runs or there is work that was not committed.
    pub fn remove(&self) -> Result<()> {
        let _stopped = self.lock()?;
        if self.worktree.exists() {
            let planted = self.planted_repositories();
            if let Some(first) = planted.first() {
                return Err(Error::InvalidInput(format!(
                    "delete the Git repositories in the worktree first, such as {first:?}"
                )));
            }
            match self.changes()? {
                0 => {}
                count => {
                    return Err(Error::InvalidInput(format!(
                    "box {} has {count} uncommitted changes; commit or discard them first, in {}",
                    self.name,
                    self.worktree.display()
                )))
                }
            }
        }
        if let Some(git_dir) = &self.git_dir {
            make_deletable(&self.worktree);
            let path = self.worktree.display().to_string();
            let removed = git(git_dir, &["worktree", "remove", &path])?;
            // Git may not know a worktree that was deleted by hand.
            if self.worktree.exists() {
                output(removed, "git worktree remove")?;
            }
        }
        remove_tree(&self.dir)
    }

    /// Git repositories inside the worktree, which the agent may have made.
    /// Git, and prompts that call it, run commands named in such a
    /// repository's config as soon as you step into its folder. In a submodule
    /// folder, `git status` and `git diff` at the top are enough.
    pub fn planted_repositories(&self) -> Vec<PathBuf> {
        let mut found = Vec::new();
        let mut folders = vec![self.worktree.clone()];
        while let Some(folder) = folders.pop() {
            let Ok(entries) = fs::read_dir(&folder) else {
                continue;
            };
            // At the top, Git finds the worktree's own `.git` first.
            let bare = folder != self.worktree
                && ["HEAD", "objects", "refs", "config"]
                    .iter()
                    .all(|name| folder.join(name).exists());
            if bare {
                found.push(folder.clone());
            }
            for entry in entries.flatten() {
                let path = entry.path();
                if entry.file_name() == ".git" {
                    if folder != self.worktree {
                        found.push(path);
                    }
                } else if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                    folders.push(path);
                }
            }
        }
        found.sort();
        found
    }
}

#[derive(Default)]
struct Mounts {
    args: Vec<OsString>,
    /// Paths inside the box that something is mounted on.
    targets: Vec<PathBuf>,
}

impl Mounts {
    fn push(&mut self, args: impl IntoIterator<Item = OsString>) {
        self.args.extend(args);
    }

    fn bind(&mut self, kind: &str, source: &Path, dest: &Path) {
        self.targets.push(dest.to_path_buf());
        self.push([kind.into(), source.into(), dest.into()]);
    }

    /// Readable at the same path; skipped when the host does not have it.
    fn read_only(&mut self, path: &Path) {
        self.bind("--ro-bind-try", path, path);
    }
}

/// A network of its own, with no way out but `ports` on the host's localhost.
/// `pasta` can also connect it to the internet, but only when asked to
/// configure an address; without one, and without the privileges to add one,
/// the agent cannot either.
fn network_args(ports: &BTreeSet<u16>) -> Vec<OsString> {
    let ports = if ports.is_empty() {
        "none".to_string()
    } else {
        ports
            .iter()
            .map(u16::to_string)
            .collect::<Vec<_>>()
            .join(",")
    };
    [
        "--quiet",
        "--no-map-gw",
        "--dns",
        "none",
        "-t",
        "none",
        "-u",
        "none",
        "-U",
        "none",
        "-T",
        &ports,
        "--",
    ]
    .map(OsString::from)
    .to_vec()
}

/// Whether memory and process limits can be applied: they need a systemd user
/// session, which containers and some servers do not have.
pub fn limits_available() -> bool {
    limiter().is_some()
}

fn limiter() -> Option<PathBuf> {
    let session = std::env::var_os("XDG_RUNTIME_DIR")?;
    if !Path::new(&session).join("systemd/private").exists() {
        return None;
    }
    find_program("systemd-run")
}

fn find_program(name: &str) -> Option<PathBuf> {
    find_in(&std::env::var_os("PATH")?, name)
}

/// Skips relative `PATH` entries: they could name a folder the agent fills.
fn find_in(path: &OsStr, name: &str) -> Option<PathBuf> {
    std::env::split_paths(path)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(name))
        .find(|path| path.is_file())
}

/// Makes `dir` this repository's. Fails if another repository of the same name
/// has it: its home holds the other agent's files and sessions.
fn claim(dir: &Path, git_dir: &Path) -> Result<()> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
        .map_err(|err| Error::io(format!("create {}", dir.display()), err))?;
    match owner(dir)? {
        Some(found) if found == git_dir => Ok(()),
        Some(found) => Err(Error::Conflict(format!(
            "{} belongs to {}; pick another box name",
            dir.display(),
            found.display()
        ))),
        None => {
            let file = dir.join("repository");
            fs::write(&file, git_dir.as_os_str().as_bytes())
                .map_err(|err| Error::io(format!("write {}", file.display()), err))
        }
    }
}

/// The repository a box folder belongs to; `None` if it is not one.
fn owner(dir: &Path) -> Result<Option<PathBuf>> {
    let file = dir.join("repository");
    match fs::read(&file) {
        Ok(found) => Ok(Some(PathBuf::from(OsStr::from_bytes(&found)))),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(Error::io(format!("read {}", file.display()), err)),
    }
}

fn canonical(path: &Path) -> Result<PathBuf> {
    fs::canonicalize(path).map_err(|err| Error::io(format!("resolve {}", path.display()), err))
}

fn git(from: &Path, args: &[&str]) -> Result<std::process::Output> {
    Command::new("git")
        .arg("-C")
        .arg(from)
        .args(args)
        .output()
        .map_err(|err| Error::io("start git", err))
}

/// What a Git command printed, or its complaint as an error.
fn output(result: std::process::Output, what: &str) -> Result<Vec<u8>> {
    if result.status.success() {
        return Ok(result.stdout);
    }
    let problem = String::from_utf8_lossy(&result.stderr);
    Err(Error::InvalidInput(format!("{what}: {}", problem.trim())))
}

fn common_git_dir(from: &Path) -> Result<PathBuf> {
    let output = git(
        from,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )?;
    if !output.status.success() {
        return Err(Error::InvalidInput(format!(
            "a box needs a Git repository, and {} is not in one",
            from.display()
        )));
    }
    canonical(Path::new(String::from_utf8_lossy(&output.stdout).trim()))
}

/// `api` for both `~/code/api/.git` and the bare `~/code/api.git`.
fn repo_name(git_dir: &Path) -> Result<String> {
    let named = if git_dir.file_name().is_some_and(|name| name == ".git") {
        git_dir.parent().and_then(Path::file_name)
    } else {
        git_dir.file_stem()
    };
    named
        .and_then(|name| name.to_str())
        .map(str::to_string)
        .ok_or_else(|| Error::InvalidInput(format!("no name for {}", git_dir.display())))
}

fn add_worktree(from: &Path, worktree: &Path, branch: &str) -> Result<()> {
    if let Some(parent) = worktree.parent() {
        fs::create_dir_all(parent)
            .map_err(|err| Error::io(format!("create {}", parent.display()), err))?;
    }
    let path = worktree.display().to_string();
    let reference = format!("refs/heads/{branch}");
    let exists = git(from, &["show-ref", "--verify", "--quiet", &reference])?
        .status
        .success();
    let output = if exists {
        git(from, &["worktree", "add", &path, branch])?
    } else {
        git(from, &["worktree", "add", "-b", branch, &path])?
    };
    if output.status.success() {
        return Ok(());
    }
    Err(Error::InvalidInput(format!(
        "cannot create the worktree for box {branch}: {}",
        String::from_utf8_lossy(&output.stderr).trim()
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::net::TcpListener;
    use std::os::unix::fs::PermissionsExt;

    struct Fixture {
        root: PathBuf,
        roots: Roots,
        repo: PathBuf,
    }

    impl Fixture {
        fn new(name: &str) -> Self {
            let root = std::env::temp_dir().join(format!("harn-box-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&root);
            let home = root.join("home");
            let repo = home.join("code/api");
            fs::create_dir_all(&repo).unwrap();
            fs::write(home.join("secret"), "token").unwrap();
            fs::write(repo.join("README"), "hello\n").unwrap();
            for args in [
                vec!["init", "-q", "-b", "main"],
                vec!["add", "README"],
                vec![
                    "-c",
                    "user.name=t",
                    "-c",
                    "user.email=t@example.com",
                    "-c",
                    "core.hooksPath=/dev/null",
                    "commit",
                    "-q",
                    "-m",
                    "first",
                ],
            ] {
                assert!(git(&repo, &args).unwrap().status.success(), "{args:?}");
            }
            Self {
                roots: Roots::for_home(&home),
                root,
                repo,
            }
        }

        fn open(&self, name: &str) -> Result<AgentBox> {
            AgentBox::open(&self.roots, &self.repo, name)
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    fn shell(script: &str) -> LaunchSpec {
        LaunchSpec {
            program: "/bin/sh".into(),
            args: vec!["-c".into(), script.into()],
            env: BTreeMap::new(),
            cwd: None,
            unset_env: vec![],
            config_dir: None,
        }
    }

    /// Runs `script` in the box, or `None` where this machine cannot make one
    /// (no tools, or a kernel that forbids unprivileged user namespaces).
    fn run(agent_box: &AgentBox, needs: &BoxNeeds, script: &str) -> Option<String> {
        let probe = agent_box
            .command(&shell("true"), needs)
            .and_then(|mut command| Ok(command.output()?));
        let problem = match probe {
            Ok(output) if output.status.success() => None,
            Ok(output) => Some(String::from_utf8_lossy(&output.stderr).into_owned()),
            Err(err) => Some(err.to_string()),
        };
        if let Some(problem) = problem {
            assert!(
                std::env::var_os("HARNESSER_REQUIRE_BOX").is_none(),
                "this machine cannot run boxes: {problem}"
            );
            eprintln!("skipped: this machine cannot run boxes: {problem}");
            return None;
        }
        let output = agent_box
            .command(&shell(script), needs)
            .unwrap()
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        Some(String::from_utf8_lossy(&output.stdout).into_owned())
    }

    #[test]
    fn a_box_is_a_worktree_on_its_own_branch_and_can_be_reopened() {
        let fixture = Fixture::new("open");
        let first = fixture.open("fix-login").unwrap();
        assert!(first.worktree.join("README").is_file());
        assert!(first.worktree.ends_with("api/fix-login"));
        let branch = git(&first.worktree, &["branch", "--show-current"]).unwrap();
        assert_eq!(String::from_utf8_lossy(&branch.stdout).trim(), "fix-login");
        assert_eq!(fixture.open("fix-login").unwrap().worktree, first.worktree);
        // Opened from inside another box, it still belongs to the repository.
        let nested = AgentBox::open(&fixture.roots, &first.worktree, "other").unwrap();
        assert!(nested.worktree.ends_with("api/other"));
    }

    #[test]
    fn a_box_refuses_bad_names_other_folders_and_a_second_agent() {
        let fixture = Fixture::new("refuse");
        for name in ["", "../up", "Fix", "-x", "a/b"] {
            let err = fixture.open(name).unwrap_err().to_string();
            assert!(err.contains("invalid box name"), "{name}: {err}");
        }
        let outside = fixture.root.join("plain");
        fs::create_dir_all(&outside).unwrap();
        let err = AgentBox::open(&fixture.roots, &outside, "x").unwrap_err();
        assert!(err.to_string().contains("needs a Git repository"), "{err}");

        // Same repository name elsewhere: never hand out the other's worktree.
        let shared = fixture.open("shared").unwrap();
        let twin = fixture.root.join("home/other/api");
        fs::create_dir_all(&twin).unwrap();
        assert!(git(&twin, &["init", "-q"]).unwrap().status.success());
        let err = AgentBox::open(&fixture.roots, &twin, "shared").unwrap_err();
        assert!(err.to_string().contains("belongs to"), "{err}");
        // Nor its home, which outlives the worktree.
        fs::remove_dir_all(&shared.worktree).unwrap();
        let err = AgentBox::open(&fixture.roots, &twin, "shared").unwrap_err();
        assert!(err.to_string().contains("belongs to"), "{err}");

        // A repository the agent made is not one to open boxes from.
        let planted = fixture.open("task").unwrap().worktree.join("vendor");
        fs::create_dir_all(&planted).unwrap();
        assert!(git(&planted, &["init", "-q"]).unwrap().status.success());
        let err = AgentBox::open(&fixture.roots, &planted, "next").unwrap_err();
        assert!(err.to_string().contains("inside a box"), "{err}");

        let agent_box = fixture.open("busy").unwrap();
        let _held = agent_box.lock().unwrap();
        let err = agent_box.lock().err().unwrap().to_string();
        assert!(err.contains("box busy is already running"), "{err}");
    }

    #[test]
    fn the_box_hides_everything_but_the_worktree() {
        let fixture = Fixture::new("files");
        let agent_box = fixture.open("task").unwrap();
        let home = fixture.root.join("home");
        let script = format!(
            r#"
            [ -e {home}/secret ] && echo LEAK home
            [ -e {home}/code/api/README ] && echo LEAK checkout
            [ -e /var/run/docker.sock ] && echo LEAK docker
            [ -e /run/user ] && echo LEAK session
            [ -n "$HARN_BOX_TEST_TOKEN$SSH_AUTH_SOCK$XDG_RUNTIME_DIR$DBUS_SESSION_BUS_ADDRESS" ] && echo LEAK env
            touch /usr/x 2>/dev/null && echo LEAK system
            echo note > {home}/kept && echo changed >> README && echo new > file && echo wrote
            id -u; grep CapEff /proc/self/status
            "#,
            home = home.display()
        );
        std::env::set_var("HARN_BOX_TEST_TOKEN", "x");
        let Some(output) = run(&agent_box, &BoxNeeds::default(), &script) else {
            return;
        };
        assert!(!output.contains("LEAK"), "{output}");
        assert!(output.contains("wrote"), "{output}");
        let uid = fs::metadata(&fixture.root).unwrap().uid();
        assert!(output.contains(&format!("\n{uid}\n")), "{output}");
        assert!(output.contains("0000000000000000"), "{output}");
        assert!(agent_box.worktree.join("file").is_file());
        assert!(!home.join("kept").exists(), "wrote into the real home");
        let again = run(
            &agent_box,
            &BoxNeeds::default(),
            &format!("cat {}/kept", home.display()),
        );
        assert_eq!(again.as_deref(), Some("note\n"), "the box home is kept");
    }

    #[test]
    fn git_can_be_read_but_not_changed_from_the_box() {
        let fixture = Fixture::new("git");
        let agent_box = fixture.open("task").unwrap();
        let git_dir = fixture.repo.join(".git");
        let script = format!(
            r#"
            echo changed >> README
            git diff --stat | grep -q README && echo diff works
            git add README 2>/dev/null && echo ESCAPE index
            echo x > {git}/hooks/post-commit 2>/dev/null && echo ESCAPE hook
            git config core.fsmonitor evil 2>/dev/null && echo ESCAPE config
            rm -f .git 2>/dev/null; mv .git moved 2>/dev/null; echo x > .git 2>/dev/null && echo ESCAPE pointer
            [ -f .git ] && echo pointer intact
            "#,
            git = git_dir.display()
        );
        let Some(output) = run(&agent_box, &BoxNeeds::default(), &script) else {
            return;
        };
        assert!(!output.contains("ESCAPE"), "{output}");
        assert!(output.contains("diff works"), "{output}");
        assert!(output.contains("pointer intact"), "{output}");
        assert!(!git_dir.join("hooks/post-commit").exists());
    }

    #[test]
    fn only_named_localhost_ports_are_reachable() {
        let fixture = Fixture::new("net");
        let agent_box = fixture.open("task").unwrap();
        let serve = || {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            std::thread::spawn(move || {
                for stream in listener.incoming().flatten() {
                    let mut stream = stream;
                    let _ = stream.write_all(b"HTTP/1.0 200 OK\r\n\r\nhi");
                }
            });
            port
        };
        let (allowed, other) = (serve(), serve());
        let needs = BoxNeeds {
            local_ports: vec![allowed],
            ..BoxNeeds::default()
        };
        let probe = |port: u16| {
            format!(
                "(bash -c 'exec 3<>/dev/tcp/127.0.0.1/{port}; read -t 3 -u 3 line; echo {port} \
                 $line') 2>/dev/null; true;"
            )
        };
        let script = format!(
            "{} {} grep -c '@/tmp/.X11-unix' /proc/net/unix || true",
            probe(allowed),
            probe(other)
        );
        let Some(output) = run(&agent_box, &needs, &script) else {
            return;
        };
        assert!(
            output.contains(&format!("{allowed} HTTP/1.0 200")),
            "{output}"
        );
        assert!(!output.contains(&format!("{other} HTTP")), "{output}");
        assert!(output.trim_end().ends_with('0'), "desktop: {output}");
    }

    #[test]
    fn the_box_has_no_network_and_cannot_make_one() {
        let fixture = Fixture::new("offline");
        let agent_box = fixture.open("task").unwrap();
        let needs = BoxNeeds {
            proxy: Some(1),
            ..BoxNeeds::default()
        };
        let script = r#"
            grep -v ' lo$' /proc/net/if_inet6 && echo LEAK address
            sed 1d /proc/net/route | grep . && echo LEAK route
            for ip in 1.1.1.1 192.168.1.1 100.100.100.100 169.254.1.1; do
                timeout 3 bash -c "exec 3<>/dev/tcp/$ip/443" 2>/dev/null && echo LEAK $ip
            done
            getent hosts example.com && echo LEAK dns
            for link in /sys/class/net/*; do
                [ "${link##*/}" = lo ] && continue
                ip link set "${link##*/}" up 2>/dev/null && echo LEAK up
                ip addr add 10.0.0.2/24 dev "${link##*/}" 2>/dev/null && echo LEAK add
            done
            echo "$HTTPS_PROXY $https_proxy $NO_PROXY"
        "#;
        let Some(output) = run(&agent_box, &needs, script) else {
            return;
        };
        let proxy = "http://127.0.0.1:1 http://127.0.0.1:1 127.0.0.1,localhost,::1\n";
        assert_eq!(output, proxy);
    }

    #[test]
    fn allowed_sites_are_kept_for_the_repository() {
        let fixture = Fixture::new("sites");
        let first = fixture.open("one").unwrap();
        assert!(first.sites().unwrap().is_empty());
        let sites = BTreeSet::from(["github.com".to_string()]);
        let added = first.change_sites(|all| all.extend(sites.clone()));
        assert_eq!(added.unwrap(), sites);
        assert_eq!(fixture.open("two").unwrap().sites().unwrap(), sites);

        let twin = fixture.root.join("home/other/api");
        fs::create_dir_all(&twin).unwrap();
        assert!(git(&twin, &["init", "-q", "-b", "main"])
            .unwrap()
            .status
            .success());
        let commit = [
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.com",
            "-c",
            "core.hooksPath=/dev/null",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "x",
        ];
        assert!(git(&twin, &commit).unwrap().status.success());
        let other = AgentBox::open(&fixture.roots, &twin, "three").unwrap();
        assert!(
            other.sites().unwrap().is_empty(),
            "same name, other repository"
        );

        first.change_sites(BTreeSet::clear).unwrap();
        assert!(fixture.open("two").unwrap().sites().unwrap().is_empty());
        fs::write(first.sites_file(), "not json").unwrap();
        assert!(first.sites().is_err(), "a broken list must not be ignored");
    }

    #[test]
    fn a_diff_has_the_new_files_and_leaves_git_alone() {
        let fixture = Fixture::new("diff");
        let agent_box = fixture.open("task").unwrap();
        assert_eq!(agent_box.changes().unwrap(), 0);
        let write = |name: &str, text: &str| {
            let path = agent_box.worktree.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        };
        write("README", "hello\nthere\n");
        write("new/a b", "from the agent\n");
        write(":(top)*", "odd name\n");
        // A repository that runs a command whenever Git looks inside.
        let nested = agent_box.worktree.join("nested");
        write("nested/file", "x");
        assert!(git(&nested, &["init", "-q"]).unwrap().status.success());
        let ran = fixture.root.join("ran");
        let monitor = format!("touch {}; false", ran.display());
        assert!(git(&nested, &["config", "core.fsmonitor", &monitor])
            .unwrap()
            .status
            .success());

        assert_eq!(agent_box.changes().unwrap(), 4);
        let status = || {
            git(&agent_box.worktree, &["status", "--short"])
                .unwrap()
                .stdout
        };
        let before = status();
        let index = fixture.root.join("index");
        fs::copy(fixture.repo.join(".git/worktrees/task/index"), &index).unwrap();
        let shown = agent_box
            .diff_command(&index, &["--no-ext-diff".into()])
            .unwrap()
            .output()
            .unwrap();
        let shown = String::from_utf8_lossy(&shown.stdout).into_owned();
        for line in ["+there", "+from the agent", "+odd name"] {
            assert!(shown.contains(line), "{line}: {shown}");
        }
        assert_eq!(status(), before);
        assert_eq!(agent_box.diff(&["--quiet".into()]).unwrap(), 1);
        let left = fs::read_dir(&agent_box.dir).unwrap().flatten();
        let mut left = left.map(|entry| entry.file_name().into_string().unwrap());
        assert!(!left.any(|name| name.starts_with("diff-index")));
        assert!(!ran.exists(), "ran a command the agent wrote");
    }

    #[test]
    fn boxes_are_listed_and_only_removed_without_losing_work() {
        let fixture = Fixture::new("remove");
        assert!(AgentBox::all(&fixture.roots).unwrap().is_empty());
        let find = |name| AgentBox::find(&fixture.roots, &fixture.repo, name);
        let err = find("task").unwrap_err().to_string();
        assert!(err.contains("no box task"), "{err}");
        assert!(!fixture.roots.state_dir.join("boxes/api/task").exists());

        let agent_box = fixture.open("task").unwrap();
        fixture.open("other").unwrap();
        agent_box.record_launch("lean").unwrap();
        agent_box.record_launch("slim").unwrap();
        let all = AgentBox::all(&fixture.roots).unwrap();
        let names: Vec<_> = all.iter().map(|found| found.name.as_str()).collect();
        assert_eq!(names, ["other", "task"]);
        assert_eq!(all[1].worktree, agent_box.worktree);
        assert_eq!(all[1].repository(), fixture.repo.display().to_string());
        assert_eq!(all[1].launches()[1].profile, "slim");

        let new = agent_box.worktree.join("new");
        fs::write(&new, "").unwrap();
        let err = find("task").unwrap().remove().unwrap_err().to_string();
        assert!(err.contains("1 uncommitted"), "{err}");
        fs::remove_file(&new).unwrap();

        let running = agent_box.lock().unwrap();
        let err = agent_box.remove().unwrap_err().to_string();
        assert!(err.contains("already running"), "{err}");
        drop(running);

        // Go leaves its downloads like this.
        let locked = agent_box.home().join("go/pkg");
        fs::create_dir_all(locked.join("mod")).unwrap();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o500)).unwrap();
        find("task").unwrap().remove().unwrap();
        assert!(!agent_box.worktree.exists() && !agent_box.dir.exists());
        let branch = git(&fixture.repo, &["branch", "--list", "task"]).unwrap();
        assert!(!branch.stdout.is_empty(), "the branch may hold work");
        fixture.open("task").unwrap();

        // Deleted by hand: what is left can still be removed.
        let other = find("other").unwrap();
        fs::remove_dir_all(&other.worktree).unwrap();
        find("other").unwrap().remove().unwrap();
        assert!(!other.dir.exists());
    }

    #[test]
    fn a_box_around_a_plain_folder_only_changes_that_folder() {
        let fixture = Fixture::new("folder");
        let folder = fixture.root.join("case/work");
        fs::create_dir_all(&folder).unwrap();
        let dir = fixture.root.join("case/box");
        let agent_box = AgentBox::for_folder(&fixture.roots, &folder, &dir).unwrap();
        assert!(agent_box.sites().unwrap().is_empty());
        let script = format!(
            "echo x > made; [ -e {}/secret ] && echo LEAK; ls {}; true",
            fixture.root.join("home").display(),
            fixture.root.join("case").display()
        );
        let Some(output) = run(&agent_box, &BoxNeeds::default(), &script) else {
            return;
        };
        assert!(folder.join("made").is_file());
        assert!(!output.contains("LEAK"), "{output}");
        assert!(output.contains("work"), "{output}");
    }

    #[test]
    fn planted_repositories_are_found_and_the_worktree_is_not_one() {
        let fixture = Fixture::new("planted");
        let agent_box = fixture.open("task").unwrap();
        for name in ["HEAD", "objects", "refs", "config"] {
            fs::write(agent_box.worktree.join(name), "").unwrap();
        }
        assert!(agent_box.planted_repositories().is_empty());
        let nested = agent_box.worktree.join("vendor/evil");
        fs::create_dir_all(&nested).unwrap();
        assert!(git(&nested, &["init", "-q"]).unwrap().status.success());
        let bare = agent_box.worktree.join("bare");
        fs::create_dir_all(&bare).unwrap();
        assert!(git(&bare, &["init", "-q", "--bare"])
            .unwrap()
            .status
            .success());
        assert_eq!(
            agent_box.planted_repositories(),
            vec![bare, nested.join(".git")]
        );
    }

    #[test]
    fn nothing_before_the_box_is_looked_up_in_the_agents_folder() {
        let shell_path = find_in(OsStr::new(".:/bin"), "sh");
        assert_eq!(shell_path, Some(PathBuf::from("/bin/sh")));
        // Tests start in the crate's folder, so this file is there to find.
        assert!(Path::new("Cargo.toml").is_file());
        assert_eq!(find_in(OsStr::new(".:"), "Cargo.toml"), None);

        let fixture = Fixture::new("path");
        let agent_box = fixture.open("task").unwrap();
        let Ok(command) = agent_box.command(&shell("true"), &BoxNeeds::default()) else {
            return;
        };
        assert!(Path::new(command.get_program()).is_absolute());
        for tool in ["pasta", "bwrap"] {
            assert!(!command.get_args().any(|arg| arg == tool), "{tool}");
        }
        assert_eq!(command.get_current_dir(), Some(Path::new("/")));
    }

    #[test]
    fn links_left_in_the_box_home_do_not_redirect_the_next_launch() {
        let fixture = Fixture::new("links");
        let agent_box = fixture.open("task").unwrap();
        fs::create_dir_all(fixture.root.join("home/.cargo/bin")).unwrap();
        let outside = fixture.root.join("outside");
        fs::create_dir_all(&outside).unwrap();
        let link = agent_box.home().join(".cargo");
        for target in ["outside", "missing"] {
            remove_any(&link).unwrap();
            std::os::unix::fs::symlink(fixture.root.join(target), &link).unwrap();
            let found = run(&agent_box, &BoxNeeds::default(), "ls -d ~/.cargo/bin");
            if found.is_none() {
                return;
            }
            assert!(link.symlink_metadata().unwrap().is_dir(), "{target}");
        }
        assert_eq!(fs::read_dir(&outside).unwrap().count(), 0);
    }

    #[test]
    fn a_box_whose_harn_died_still_counts_as_running() {
        let fixture = Fixture::new("orphan");
        let agent_box = fixture.open("task").unwrap();
        if run(&agent_box, &BoxNeeds::default(), "true").is_none() {
            return;
        }
        drop(agent_box.lock().unwrap());
        let mut child = agent_box
            .command(&shell("echo up; sleep 30"), &BoxNeeds::default())
            .unwrap()
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut up = [0; 2];
        std::io::Read::read_exact(child.stdout.as_mut().unwrap(), &mut up).unwrap();
        // Nothing holds the lock, as when the harn that did was killed.
        let err = agent_box.lock().err().map(|err| err.to_string());
        let _ = child.kill();
        let _ = child.wait();
        assert!(err.unwrap().contains("already running"));
        agent_box.stop().unwrap();
        agent_box.lock().unwrap();
    }

    #[test]
    fn no_port_means_no_way_to_localhost() {
        let text = |ports: &[u16]| {
            network_args(&ports.iter().copied().collect())
                .iter()
                .map(|arg| arg.to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join(" ")
        };
        assert!(text(&[]).ends_with("-T none --"));
        assert!(text(&[8080, 11434]).ends_with("-T 8080,11434 --"));
    }
}
