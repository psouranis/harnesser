use crate::domain::{Profile, ProfileSummary};
use crate::error::{Error, Result};
use crate::util::atomic_write;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
pub struct ProfileStore {
    dir: PathBuf,
    extras_dir: PathBuf,
}

#[derive(serde::Deserialize, serde::Serialize, Default)]
struct Extras {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    plugins: Vec<crate::domain::PluginPin>,
}

impl ProfileStore {
    pub fn new(dir: impl Into<PathBuf>, extras_dir: impl Into<PathBuf>) -> Self {
        Self {
            dir: dir.into(),
            extras_dir: extras_dir.into(),
        }
    }

    fn extras_path(&self, id: &str) -> PathBuf {
        self.extras_dir.join(format!("{id}.json"))
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn list(&self) -> Result<Vec<ProfileSummary>> {
        let mut profiles = Vec::new();
        let entries = match fs::read_dir(&self.dir) {
            Ok(entries) => entries,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(profiles),
            Err(err) => return Err(Error::io(format!("read {}", self.dir.display()), err)),
        };
        for entry in entries {
            let entry =
                entry.map_err(|err| Error::io(format!("read {}", self.dir.display()), err))?;
            let path = entry.path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
                continue;
            }
            let Some(id) = path.file_stem().and_then(|stem| stem.to_str()) else {
                continue;
            };
            let profile = self.load(id)?;
            profiles.push(ProfileSummary {
                id: id.to_string(),
                description: profile.description,
                harness: profile.harness,
                disabled: profile.disabled.count(),
            });
        }
        profiles.sort_by(|left, right| left.id.cmp(&right.id));
        Ok(profiles)
    }

    pub fn load(&self, id: &str) -> Result<Profile> {
        validate_id(id)?;
        let path = self.path(id);
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Err(Error::ProfileNotFound(id.to_string()))
            }
            Err(err) => return Err(Error::io(format!("read {}", path.display()), err)),
        };
        let mut profile: Profile =
            serde_json::from_slice(&bytes).map_err(|err| Error::InvalidProfile {
                profile: id.to_string(),
                message: err.to_string(),
            })?;
        // Pins carry absolute paths, so they are machine-local state kept
        // beside the portable profile JSON rather than inside it.
        if let Ok(bytes) = fs::read(self.extras_path(id)) {
            if let Ok(extras) = serde_json::from_slice::<Extras>(&bytes) {
                profile.plugins = extras.plugins;
            }
        }
        validate_profile(id, &profile)?;
        Ok(profile)
    }

    pub fn save(&self, id: &str, profile: &Profile) -> Result<()> {
        validate_id(id)?;
        validate_profile(id, profile)?;
        fs::create_dir_all(&self.dir)
            .map_err(|err| Error::io(format!("create {}", self.dir.display()), err))?;
        let mut portable = profile.clone();
        let extras = Extras {
            plugins: std::mem::take(&mut portable.plugins),
        };
        let mut bytes = serde_json::to_vec_pretty(&portable)?;
        bytes.push(b'\n');
        atomic_write(&self.path(id), &bytes, 0o644)?;
        let extra_path = self.extras_path(id);
        if extras.plugins.is_empty() {
            let _ = fs::remove_file(extra_path);
        } else {
            fs::create_dir_all(&self.extras_dir)
                .map_err(|err| Error::io(format!("create {}", self.extras_dir.display()), err))?;
            let mut bytes = serde_json::to_vec_pretty(&extras)?;
            bytes.push(b'\n');
            atomic_write(&extra_path, &bytes, 0o644)?;
        }
        Ok(())
    }

    pub fn exists(&self, id: &str) -> bool {
        validate_id(id).is_ok() && self.path(id).is_file()
    }

    pub fn path(&self, id: &str) -> PathBuf {
        self.dir.join(format!("{id}.json"))
    }
}

pub fn validate_id(id: &str) -> Result<()> {
    let mut chars = id.chars();
    let Some(first) = chars.next() else {
        return Err(Error::InvalidProfileId(id.to_string()));
    };
    if !(first.is_ascii_lowercase() || first.is_ascii_digit()) {
        return Err(Error::InvalidProfileId(id.to_string()));
    }
    if id.len() > 64 || !chars.all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '-')
    {
        return Err(Error::InvalidProfileId(id.to_string()));
    }
    Ok(())
}

fn validate_profile(id: &str, profile: &Profile) -> Result<()> {
    if profile.harness.trim().is_empty() {
        return Err(Error::InvalidProfile {
            profile: id.to_string(),
            message: "harness is empty".to_string(),
        });
    }
    for kind in crate::domain::ItemKind::ALL {
        if profile
            .disabled
            .get(kind)
            .iter()
            .any(|value| value.trim().is_empty())
        {
            return Err(Error::InvalidProfile {
                profile: id.to_string(),
                message: format!("empty id in disabled.{}", kind.key()),
            });
        }
    }
    for rule in &profile.permissions {
        if rule.action.trim().is_empty() {
            return Err(Error::InvalidProfile {
                profile: id.to_string(),
                message: "empty action in permissions".to_string(),
            });
        }
        if rule.resource.trim().is_empty() {
            return Err(Error::InvalidProfile {
                profile: id.to_string(),
                message: "empty resource in permissions".to_string(),
            });
        }
        if rule.action.trim() != rule.action || rule.resource.trim() != rule.resource {
            return Err(Error::InvalidProfile {
                profile: id.to_string(),
                message: "permission action/resource has surrounding whitespace".to_string(),
            });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::PluginPin;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn pins_stay_out_of_the_portable_profile() {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let base =
            std::env::temp_dir().join(format!("harnesser-profiles-{}-{stamp}", std::process::id()));
        let store = ProfileStore::new(base.join("profiles"), base.join("state/profile-extras"));
        let pin = PluginPin {
            name: "caveman".into(),
            spec: "/config/plugins/caveman".into(),
            version: "local".into(),
            dir: base.join("store/caveman/local"),
            hash: "abc".into(),
            source: None,
        };
        let mut profile = Profile {
            plugins: vec![pin.clone()],
            ..Default::default()
        };
        store.save("work", &profile).unwrap();

        let raw: serde_json::Value =
            serde_json::from_slice(&fs::read(store.path("work")).unwrap()).unwrap();
        assert!(raw.get("plugins").is_none(), "pin leaked into profile JSON");
        let extras: serde_json::Value =
            serde_json::from_slice(&fs::read(store.extras_path("work")).unwrap()).unwrap();
        assert_eq!(extras["plugins"][0]["name"], "caveman");
        assert_eq!(store.load("work").unwrap().plugins, vec![pin]);

        profile.plugins.clear();
        store.save("work", &profile).unwrap();
        assert!(
            !store.extras_path("work").exists(),
            "empty extras left behind"
        );
        assert!(store.load("work").unwrap().plugins.is_empty());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn permissions_roundtrip_and_omit_when_empty() {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let base =
            std::env::temp_dir().join(format!("harnesser-perms-{}-{stamp}", std::process::id()));
        let store = ProfileStore::new(base.join("profiles"), base.join("state/profile-extras"));
        let empty = Profile::default();
        store.save("empty", &empty).unwrap();
        let raw: serde_json::Value =
            serde_json::from_slice(&fs::read(store.path("empty")).unwrap()).unwrap();
        assert!(raw.get("permissions").is_none());

        let mut profile = Profile::default();
        profile.set_permission("shell", "*", Some(crate::domain::PermissionEffect::Ask));
        store.save("work", &profile).unwrap();
        let loaded = store.load("work").unwrap();
        assert_eq!(loaded.permissions, profile.permissions);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn rejects_empty_permission_fields() {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let base = std::env::temp_dir().join(format!(
            "harnesser-perms-bad-{}-{stamp}",
            std::process::id()
        ));
        let store = ProfileStore::new(base.join("profiles"), base.join("state/profile-extras"));
        let mut profile = Profile::default();
        profile.set_permission(" ", "*", Some(crate::domain::PermissionEffect::Ask));
        assert!(matches!(
            store.save("bad", &profile),
            Err(Error::InvalidProfile { .. })
        ));
        let mut profile = Profile::default();
        profile.set_permission("shell", " ", Some(crate::domain::PermissionEffect::Ask));
        assert!(matches!(
            store.save("bad", &profile),
            Err(Error::InvalidProfile { .. })
        ));
        let mut profile = Profile::default();
        profile.set_permission(" shell ", "*", Some(crate::domain::PermissionEffect::Ask));
        assert!(matches!(
            store.save("bad", &profile),
            Err(Error::InvalidProfile { .. })
        ));
        let mut profile = Profile::default();
        profile.set_permission(
            "shell",
            "git status * ",
            Some(crate::domain::PermissionEffect::Ask),
        );
        assert!(matches!(
            store.save("bad", &profile),
            Err(Error::InvalidProfile { .. })
        ));
        let _ = fs::remove_dir_all(&base);
    }
}
