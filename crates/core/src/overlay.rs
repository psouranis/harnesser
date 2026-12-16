//! Per-profile overlays: machine-local copies of assets, config patches, and
//! instructions stored under `~/.harnesser/profiles/<id>/`.

use crate::domain::{ItemKind, Warning};
use crate::error::{Error, Result};
use crate::service::profiles::validate_id;
use crate::util::atomic_write;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OverlayKind {
    Agent,
    Command,
    Skill,
    Plugin,
    Mcp,
    Instructions,
    Config,
}

impl OverlayKind {
    pub const ALL: [Self; 7] = [
        Self::Plugin,
        Self::Agent,
        Self::Command,
        Self::Skill,
        Self::Mcp,
        Self::Instructions,
        Self::Config,
    ];

    pub fn key(self) -> &'static str {
        match self {
            Self::Agent => "agents",
            Self::Command => "commands",
            Self::Skill => "skills",
            Self::Plugin => "plugins",
            Self::Mcp => "mcps",
            Self::Instructions => "instructions",
            Self::Config => "config",
        }
    }

    pub fn singular(self) -> &'static str {
        match self {
            Self::Agent => "agent",
            Self::Command => "command",
            Self::Skill => "skill",
            Self::Plugin => "plugin",
            Self::Mcp => "MCP server",
            Self::Instructions => "instructions",
            Self::Config => "config",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Agent => "Agents",
            Self::Command => "Commands",
            Self::Skill => "Skills",
            Self::Plugin => "Plugins",
            Self::Mcp => "MCP",
            Self::Instructions => "Instructions",
            Self::Config => "Config patches",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "agent" | "agents" => Some(Self::Agent),
            "command" | "commands" => Some(Self::Command),
            "skill" | "skills" => Some(Self::Skill),
            "plugin" | "plugins" => Some(Self::Plugin),
            "mcp" | "mcps" | "mcp-server" | "mcp-servers" => Some(Self::Mcp),
            "instructions" | "instruction" | "agents.md" => Some(Self::Instructions),
            "config" | "configs" => Some(Self::Config),
            _ => None,
        }
    }

    pub fn item_kind(self) -> Option<ItemKind> {
        match self {
            Self::Agent => Some(ItemKind::Agent),
            Self::Command => Some(ItemKind::Command),
            Self::Skill => Some(ItemKind::Skill),
            Self::Plugin => Some(ItemKind::Plugin),
            Self::Mcp => Some(ItemKind::Mcp),
            Self::Instructions | Self::Config => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OverlayOrigin {
    Catalog,
    Path,
    Git,
    Npm,
    #[default]
    Local,
}

impl OverlayOrigin {
    pub fn label(self) -> &'static str {
        match self {
            Self::Catalog => "catalog",
            Self::Path => "path",
            Self::Git => "git",
            Self::Npm => "npm",
            Self::Local => "local",
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct OverlayEntry {
    pub kind: OverlayKind,
    pub id: String,
    #[serde(default)]
    pub source: OverlayOrigin,
    /// Original source spec, path, or catalog id used for updates.
    #[serde(default)]
    pub spec: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub hash: String,
    #[serde(default)]
    pub installed_at: u64,
    #[serde(default)]
    pub shadows_catalog: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default)]
pub struct OverlayManifest {
    pub version: u32,
    pub entries: Vec<OverlayEntry>,
}

impl Default for OverlayManifest {
    fn default() -> Self {
        Self {
            version: 1,
            entries: Vec::new(),
        }
    }
}

impl OverlayManifest {
    pub fn find(&self, kind: OverlayKind, id: &str) -> Option<&OverlayEntry> {
        self.entries
            .iter()
            .find(|entry| entry.kind == kind && entry.id == id)
    }

    pub fn upsert(&mut self, entry: OverlayEntry) {
        if let Some(existing) = self
            .entries
            .iter_mut()
            .find(|current| current.kind == entry.kind && current.id == entry.id)
        {
            *existing = entry;
        } else {
            self.entries.push(entry);
        }
    }

    pub fn remove(&mut self, kind: OverlayKind, id: &str) -> Option<OverlayEntry> {
        let index = self
            .entries
            .iter()
            .position(|entry| entry.kind == kind && entry.id == id)?;
        Some(self.entries.remove(index))
    }
}

/// File backing an overlay entry inside the profile's overlay directory.
pub fn overlay_entry_path(dir: &Path, kind: OverlayKind, id: &str) -> PathBuf {
    match kind {
        OverlayKind::Agent => dir.join("agents").join(format!("{id}.md")),
        OverlayKind::Command => dir.join("commands").join(format!("{id}.md")),
        OverlayKind::Skill => dir.join("skills").join(id),
        OverlayKind::Plugin => dir.join("plugins").join(id),
        OverlayKind::Mcp => dir.join("mcp.json"),
        OverlayKind::Instructions => dir.join("AGENTS.md"),
        OverlayKind::Config => dir.join(id),
    }
}

impl OverlayEntry {
    pub fn path(&self, overlay_dir: &Path) -> PathBuf {
        overlay_entry_path(overlay_dir, self.kind, &self.id)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct OverlayOperationReport {
    pub profile: String,
    pub kind: OverlayKind,
    pub id: String,
    pub path: PathBuf,
    pub manifest: PathBuf,
    pub source: OverlayOrigin,
    pub spec: String,
    pub version: String,
    #[serde(default)]
    pub shadows_catalog: bool,
    #[serde(default)]
    pub warnings: Vec<Warning>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct OverlayRemovalReport {
    pub profile: String,
    pub kind: OverlayKind,
    pub id: String,
    pub backup: PathBuf,
    pub removed: Vec<PathBuf>,
    pub manifest: PathBuf,
    #[serde(default)]
    pub warnings: Vec<Warning>,
}

#[derive(Clone, Debug)]
pub struct OverlayStore {
    root: PathBuf,
}

impl OverlayStore {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn dir(&self, profile: &str) -> PathBuf {
        self.root.join(profile)
    }

    pub fn manifest_path(&self, profile: &str) -> PathBuf {
        self.dir(profile).join("manifest.json")
    }

    pub fn exists(&self, profile: &str) -> bool {
        self.dir(profile).is_dir()
    }

    pub fn load(&self, profile: &str) -> Result<OverlayManifest> {
        validate_id(profile)?;
        let path = self.manifest_path(profile);
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Ok(OverlayManifest::default())
            }
            Err(err) => return Err(Error::io(format!("read {}", path.display()), err)),
        };
        serde_json::from_slice(&bytes)
            .map_err(|err| Error::json(format!("parse {}", path.display()), err))
    }

    pub fn save(&self, profile: &str, manifest: &OverlayManifest) -> Result<()> {
        validate_id(profile)?;
        let path = self.manifest_path(profile);
        let mut bytes = serde_json::to_vec_pretty(manifest)?;
        bytes.push(b'\n');
        atomic_write(&path, &bytes, 0o644)
    }

    pub fn remove_profile(&self, profile: &str) -> Result<()> {
        validate_id(profile)?;
        crate::util::remove_any(&self.dir(profile))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manifest_roundtrips_and_upserts() {
        let base = std::env::temp_dir().join(format!(
            "harnesser-overlay-store-{}-{}",
            std::process::id(),
            crate::util::now_unix()
        ));
        let _ = fs::remove_dir_all(&base);
        let store = OverlayStore::new(&base);
        let mut manifest = store.load("minimal").unwrap();
        assert_eq!(manifest.version, 1);
        manifest.upsert(OverlayEntry {
            kind: OverlayKind::Plugin,
            id: "caveman".into(),
            source: OverlayOrigin::Git,
            spec: "github:x/caveman#main".into(),
            version: "1".into(),
            hash: "h".into(),
            installed_at: 1,
            shadows_catalog: false,
        });
        manifest.upsert(OverlayEntry {
            kind: OverlayKind::Plugin,
            id: "caveman".into(),
            source: OverlayOrigin::Git,
            spec: "github:x/caveman#main".into(),
            version: "2".into(),
            hash: "h2".into(),
            installed_at: 2,
            shadows_catalog: false,
        });
        assert_eq!(manifest.entries.len(), 1);
        assert_eq!(manifest.entries[0].version, "2");
        store.save("minimal", &manifest).unwrap();
        assert_eq!(store.load("minimal").unwrap().entries, manifest.entries);
        let _ = fs::remove_dir_all(&base);
    }
}
