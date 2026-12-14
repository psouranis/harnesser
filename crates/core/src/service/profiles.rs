use crate::domain::{Profile, ProfileSummary};
use crate::error::{Error, Result};
use crate::util::atomic_write;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
pub struct ProfileStore {
    dir: PathBuf,
}

impl ProfileStore {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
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
        let profile: Profile =
            serde_json::from_slice(&bytes).map_err(|err| Error::InvalidProfile {
                profile: id.to_string(),
                message: err.to_string(),
            })?;
        validate_profile(id, &profile)?;
        Ok(profile)
    }

    pub fn save(&self, id: &str, profile: &Profile) -> Result<()> {
        validate_id(id)?;
        validate_profile(id, profile)?;
        fs::create_dir_all(&self.dir)
            .map_err(|err| Error::io(format!("create {}", self.dir.display()), err))?;
        let mut bytes = serde_json::to_vec_pretty(profile)?;
        bytes.push(b'\n');
        atomic_write(&self.path(id), &bytes, 0o644)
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
    Ok(())
}
