use std::env;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
pub struct Roots {
    pub home: PathBuf,
    pub config_dir: PathBuf,
    pub profiles_dir: PathBuf,
    pub cache_dir: PathBuf,
    pub state_dir: PathBuf,
    pub catalog_dir: PathBuf,
    /// Where boxes keep their worktrees, as `<repository>/<box>`.
    pub worktrees_dir: PathBuf,
}

impl Roots {
    pub fn from_env() -> Self {
        let home = env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));
        let config_home = env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".config"));
        let cache_home = env::var_os("XDG_CACHE_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".cache"));
        let state_home = env::var_os("XDG_STATE_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".local/state"));

        let config_dir =
            env_path("HARNESSER_CONFIG_DIR").unwrap_or_else(|| config_home.join("harnesser"));
        let state_dir =
            env_path("HARNESSER_STATE_DIR").unwrap_or_else(|| state_home.join("harnesser"));
        Self {
            profiles_dir: env_path("HARNESSER_PROFILES_DIR")
                .unwrap_or_else(|| config_dir.join("profiles")),
            cache_dir: env_path("HARNESSER_CACHE_DIR")
                .unwrap_or_else(|| cache_home.join("harnesser")),
            worktrees_dir: env_path("HARNESSER_WORKTREES_DIR")
                .unwrap_or_else(|| state_dir.join("worktrees")),
            state_dir,
            catalog_dir: env_path("HARNESSER_CATALOG_DIR")
                .or_else(|| env_path("HARNESSER_OPENCODE_CONFIG_DIR"))
                .unwrap_or_else(|| home.join(".harnesser/catalog")),
            config_dir,
            home,
        }
    }

    pub fn for_home(home: impl AsRef<Path>) -> Self {
        let home = home.as_ref().to_path_buf();
        Self {
            config_dir: home.join(".config/harnesser"),
            profiles_dir: home.join(".config/harnesser/profiles"),
            cache_dir: home.join(".cache/harnesser"),
            state_dir: home.join(".local/state/harnesser"),
            catalog_dir: home.join(".harnesser/catalog"),
            worktrees_dir: home.join(".local/state/harnesser/worktrees"),
            home,
        }
    }

    pub fn generated_root(&self) -> PathBuf {
        self.home.join(".harnesser")
    }

    /// Machine-local per-profile overlay root (`~/.harnesser/profiles/`).
    pub fn overlay_root(&self) -> PathBuf {
        self.generated_root().join("profiles")
    }

    pub fn overlay_dir(&self, profile: &str) -> PathBuf {
        self.overlay_root().join(profile)
    }

    pub fn generated_dir(&self, harness: &str, profile: &str) -> PathBuf {
        self.generated_root().join(harness).join(profile)
    }

    pub fn running_dir(&self) -> PathBuf {
        self.state_dir.join("running")
    }

    pub fn lock_dir(&self) -> PathBuf {
        self.state_dir.join("locks")
    }
}

fn env_path(name: &str) -> Option<PathBuf> {
    env::var_os(name)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_configs_live_under_dot_harnesser() {
        let roots = Roots::for_home("/home/me");
        assert_eq!(
            roots.generated_dir("opencode", "minimal"),
            PathBuf::from("/home/me/.harnesser/opencode/minimal")
        );
        assert!(roots
            .generated_dir("opencode", "minimal")
            .starts_with(roots.generated_root()));
    }

    #[test]
    fn source_catalog_lives_under_dot_harnesser() {
        let roots = Roots::for_home("/home/me");
        assert_eq!(
            roots.catalog_dir,
            PathBuf::from("/home/me/.harnesser/catalog")
        );
    }

    #[test]
    fn profile_overlays_live_beside_the_generated_configs() {
        let roots = Roots::for_home("/home/me");
        assert_eq!(
            roots.overlay_dir("minimal"),
            PathBuf::from("/home/me/.harnesser/profiles/minimal")
        );
        assert!(roots
            .overlay_dir("minimal")
            .starts_with(roots.generated_root()));
    }
}
