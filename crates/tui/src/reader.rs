//! Full-screen reader for sources and prompts, and what opens in it.

use crate::model::{FileRow, Row};
use crate::text::{self, expand_home, plugin_code_file, source_files};
use crate::{App, Confirm, Mode};
use harnesser_core::domain::{Inventory, Item, ItemKind, Profile};
use harnesser_opencode::{adapters, implsrc, packages};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

const MAX_BYTES: usize = 256 * 1024;

pub struct SourceView {
    pub title: String,
    pub files: Vec<PathBuf>,
    pub index: usize,
    pub lines: Vec<String>,
    /// First visible line after wrapping.
    pub scroll: usize,
    pub note: String,
}

impl SourceView {
    pub fn text(title: String, note: String, text: String) -> Self {
        Self {
            title,
            files: Vec::new(),
            index: 0,
            lines: text.lines().map(str::to_string).collect(),
            scroll: 0,
            note,
        }
    }

    pub fn files(title: String, files: Vec<PathBuf>) -> Self {
        let mut view = Self {
            title,
            files,
            index: 0,
            lines: Vec::new(),
            scroll: 0,
            note: String::new(),
        };
        view.load();
        view
    }

    pub fn turn(&mut self, forward: bool) {
        let count = self.files.len();
        if count > 1 {
            self.index = if forward {
                self.index + 1
            } else {
                self.index + count - 1
            } % count;
            self.load();
        }
    }

    fn load(&mut self) {
        self.scroll = 0;
        self.lines.clear();
        self.note.clear();
        let Some(path) = self.files.get(self.index) else {
            return;
        };
        let bytes = match fs::read(path) {
            Ok(bytes) => bytes,
            Err(err) => {
                self.note = format!("Cannot read it: {err}");
                return;
            }
        };
        if bytes.contains(&0) {
            self.note = "Binary file".to_string();
            return;
        }
        if bytes.len() > MAX_BYTES {
            self.note = "First 256 KiB".to_string();
        }
        let mut content =
            String::from_utf8_lossy(&bytes[..bytes.len().min(MAX_BYTES)]).into_owned();
        let extension = path.extension().and_then(|ext| ext.to_str());
        if matches!(extension, Some("json" | "jsonc")) {
            // Never show config text that could not be masked.
            match harnesser_core::jsonc::read_jsonc(path) {
                Ok(mut value) => {
                    harnesser_core::redact::json(&mut value);
                    content = serde_json::to_string_pretty(&value).unwrap_or_default();
                    self.note = "Secrets are masked".to_string();
                }
                Err(_) => {
                    self.note = "Not valid JSON. Press e to open it in your editor".to_string();
                    return;
                }
            }
        }
        self.lines = content.lines().map(str::to_string).collect();
    }
}

impl App<'_> {
    /// `v`: read whatever is behind the selected row.
    pub fn view_selected(&mut self) {
        match self.selected() {
            Some(Row::Item(item)) => self.view_item(&item),
            Some(Row::Overlay(index)) => {
                let one = &self.overlay_entries[index];
                let (title, path) = (one.entry.id.clone(), one.path.clone());
                self.view_path(title, &path);
            }
            Some(Row::File(file)) => self.view_path(file.name, &file.path),
            Some(Row::Use { kind, name, .. }) => self.start_calls(kind, name),
            Some(Row::Part { title, .. }) => self.start_prompt(title != "Base system prompt"),
            _ => {}
        }
    }

    /// `e`: the file to open in the editor for the selected row.
    pub fn edit_target(&self) -> Option<PathBuf> {
        match self.selected()? {
            Row::Item(item) if item.kind == ItemKind::Plugin => plugin_code_file(&item),
            Row::Item(item) if item.kind == ItemKind::Skill => {
                let path = item.path?;
                Some(if path.is_dir() {
                    path.join("SKILL.md")
                } else {
                    path
                })
            }
            Row::Item(item) if item.kind == ItemKind::Mcp => {
                Some(item.path.unwrap_or_else(|| {
                    self.core.roots().opencode_config_dir.join("opencode.jsonc")
                }))
            }
            Row::Item(item) => item.path,
            Row::Overlay(index) => {
                let path = &self.overlay_entries[index].path;
                if path.is_file() {
                    return Some(path.clone());
                }
                [
                    "SKILL.md",
                    "plugin.js",
                    "index.js",
                    "index.ts",
                    "index.mjs",
                    "server.js",
                ]
                .iter()
                .map(|name| path.join(name))
                .find(|path| path.is_file())
                .or_else(|| source_files(path).into_iter().next())
            }
            Row::File(file) => Some(file.path),
            _ => None,
        }
    }

    fn view_path(&mut self, title: String, path: &Path) {
        let files = if path.is_file() {
            vec![path.to_path_buf()]
        } else {
            source_files(path)
        };
        if files.is_empty() {
            let path = self.nice_path(path, 60);
            return self.fail(format!("Nothing readable at {path}"));
        }
        self.source = Some(SourceView::files(title, files));
        self.mode = Mode::Source;
    }

    fn view_item(&mut self, item: &Item) {
        match item.kind {
            ItemKind::Agent => {
                if self.profile.item_disabled(item) {
                    return self.say(format!("{} is off here. Turn it on first", item.id));
                }
                self.start_agent_prompt(item.id.clone());
            }
            ItemKind::Plugin => self.view_plugin(item),
            ItemKind::Tool if implsrc::has_clone() => self.open_tool_source(&item.id),
            ItemKind::Tool => self.mode = Mode::Confirm(Confirm::CloneSource(item.id.clone())),
            _ => match &item.path {
                Some(path) => self.view_path(item.id.clone(), path),
                None => self.say(format!("{} has no local source", item.id)),
            },
        }
    }

    pub fn open_tool_source(&mut self, id: &str) {
        match implsrc::read_local(id) {
            Ok(code) => {
                self.source = Some(SourceView::text(
                    id.to_string(),
                    "From OpenCode's main branch; your version may differ".to_string(),
                    code,
                ));
                self.mode = Mode::Source;
            }
            Err(err) => self.fail(err),
        }
    }

    /// Text a plugin adds to the prompt, from its pinned copy when it has one.
    fn plugin_text(&self, item: &Item) -> Option<String> {
        plugin_text(self.core, &self.profile_id, &self.profile, item)
    }

    fn view_plugin(&mut self, item: &Item) {
        if self.injects(item) {
            if let Some(text) = self.plugin_text(item) {
                self.source = Some(SourceView::text(
                    format!("What {} adds to the prompt", item.name),
                    "Built by the plugin's own code, without a model".to_string(),
                    text,
                ));
                self.mode = Mode::Source;
                return;
            }
        }
        match harnesser_opencode::estimate::plugin_dir(item) {
            Some(dir) => self.view_path(item.name.clone(), &dir),
            None => self.say(format!("{} is not installed yet", item.name)),
        }
    }

    pub fn injected_blocks(&self) -> String {
        injected_blocks(self.core, &self.profile_id, &self.profile, &self.inventory)
    }

    /// Files that shape the prompt or the generated config.
    pub fn prompt_files(&self) -> Vec<FileRow> {
        prompt_files(self.core, &self.profile_id, &self.catalog_config)
    }

    pub fn filter_assembly(&self, data: &mut serde_json::Value) {
        filter_assembly(data, &self.profile, &self.inventory);
    }
}

/// Text a plugin adds to the prompt, from its pinned copy when it has one.
pub fn plugin_text(
    core: &harnesser_core::Core,
    profile_id: &str,
    profile: &Profile,
    item: &Item,
) -> Option<String> {
    let pin = profile.plugins.iter().find(|pin| pin.name == item.name);
    let pinned = pin.and_then(|pin| match packages::current_mode(&pin.name) {
        Some(mode) if mode == "off" => None,
        Some(mode) => packages::preview_mode(&pin.dir, &pin.name, &mode),
        None => packages::preview(&pin.dir, &pin.name).map(|(text, _)| text),
    });
    let dir = pin
        .map(|pin| pin.dir.clone())
        .or_else(|| harnesser_opencode::estimate::plugin_dir(item));
    pinned
        .or_else(|| {
            let dir = dir.as_ref()?;
            adapters::offline(core, profile_id, &item.name, dir).map(|(text, _)| text)
        })
        .or_else(|| packages::skill_catalog(dir.as_ref()?))
        .filter(|text| !text.trim().is_empty())
}

/// Whether a plugin contributes text or prompt code to OpenCode.
pub fn plugin_injects(item: &Item) -> bool {
    let Some(dir) = item
        .path
        .clone()
        .or_else(|| harnesser_opencode::estimate::plugin_dir(item))
    else {
        return false;
    };
    adapters::injects(&dir)
        || packages::skill_catalog(&dir).is_some()
        || !packages::modes(&item.name).is_empty()
}

/// Text each enabled plugin adds to the prompt, built offline.
pub fn injected_blocks(
    core: &harnesser_core::Core,
    profile_id: &str,
    profile: &Profile,
    inventory: &Inventory,
) -> String {
    let mut out = String::new();
    for item in inventory.of_kind(ItemKind::Plugin) {
        if profile.item_disabled(item) || !plugin_injects(item) {
            continue;
        }
        if let Some(text) = plugin_text(core, profile_id, profile, item) {
            out.push_str(&format!(
                "\n===== injected by {} =====\n{text}\n",
                item.name
            ));
        }
    }
    out
}

/// Files that shape the prompt or the generated config.
pub fn prompt_files(
    core: &harnesser_core::Core,
    profile: &str,
    catalog_config: &serde_json::Value,
) -> Vec<FileRow> {
    let roots = core.roots();
    let mut rows = Vec::new();
    let mut seen = BTreeSet::new();
    let mut add = |name: &str, note: &str, path: PathBuf| {
        let path = expand_home(&path);
        let Ok(meta) = fs::metadata(&path) else {
            return;
        };
        if meta.is_file() && seen.insert(path.clone()) {
            rows.push(FileRow {
                name: name.to_string(),
                note: note.to_string(),
                path,
                tokens: meta.len() / 4,
            });
        }
    };
    let overlay = roots.overlay_dir(profile);
    let catalog = &roots.opencode_config_dir;
    add(
        "AGENTS.md",
        "Instructions for this profile only",
        overlay.join("AGENTS.md"),
    );
    add(
        "AGENTS.md",
        "Instructions shared by every profile",
        catalog.join("AGENTS.md"),
    );
    add(
        "AGENTS.md",
        "Instructions in your home folder",
        roots.home.join("AGENTS.md"),
    );
    add(
        "AGENTS.md",
        "Claude's shared instructions",
        roots.home.join(".claude/AGENTS.md"),
    );
    add(
        "CLAUDE.md",
        "Claude's shared instructions",
        roots.home.join(".claude/CLAUDE.md"),
    );
    if let Some(path) = std::env::current_dir().ok().and_then(|dir| {
        dir.ancestors()
            .map(|dir| dir.join("AGENTS.md"))
            .find(|path| path.is_file())
    }) {
        add(
            "AGENTS.md",
            "Instructions for the folder harn runs in",
            path,
        );
    }
    let listed = catalog_config.get("instructions");
    for raw in listed
        .and_then(|list| list.as_array())
        .into_iter()
        .flatten()
    {
        if let Some(raw) = raw.as_str().filter(|raw| !raw.starts_with("http")) {
            let name = raw.rsplit('/').next().unwrap_or(raw);
            add(
                name,
                "Listed under instructions in the catalog",
                PathBuf::from(raw),
            );
        }
    }
    for name in [
        "opencode.json",
        "opencode.jsonc",
        "opencode.jsonc",
        "cli.json",
        "tui.json",
        "mcp.json",
    ] {
        add(name, "Config for this profile only", overlay.join(name));
    }
    for name in ["opencode.json", "opencode.jsonc", "cli.json", "tui.json"] {
        add(name, "Config shared by every profile", catalog.join(name));
    }
    add(
        &format!("{profile}.json"),
        "This profile",
        roots.profiles_dir.join(format!("{profile}.json")),
    );
    add(
        "overrides.json",
        "Generated from this profile. Edits are overwritten",
        roots
            .generated_dir(core.harness_id(), profile)
            .join("overrides.json"),
    );
    rows
}

/// Removes disabled skills, tools and MCP servers from an assembled prompt.
pub fn filter_assembly(data: &mut serde_json::Value, profile: &Profile, inventory: &Inventory) {
    let Some(parts) = data.get_mut("parts").and_then(|parts| parts.as_array_mut()) else {
        return;
    };
    for part in parts {
        let title = part
            .get("title")
            .and_then(|title| title.as_str())
            .unwrap_or_default()
            .to_string();
        if title.contains("skill-guidance") {
            let mut lines = Vec::new();
            for item in inventory
                .items
                .iter()
                .filter(|item| item.kind == ItemKind::Skill)
            {
                if profile.item_disabled(item) {
                    continue;
                }
                lines.push(format!("- {}: {}", item.id, item.description));
            }
            let text = format!(
                "Skills available to this profile (disabled ones removed):\n{}",
                lines.join("\n")
            );
            if let Some(slot) = part.get_mut("text") {
                *slot = serde_json::Value::String(text.clone());
            }
            if let Some(tokens) = part.get_mut("tokens") {
                *tokens = serde_json::json!(text.chars().count() / 4);
            }
        } else if title.contains("Tool definitions") {
            if let Some(text) = part.get("text").and_then(|text| text.as_str()) {
                if let Ok(defs) = serde_json::from_str::<Vec<serde_json::Value>>(text) {
                    let kept: Vec<serde_json::Value> = defs
                        .into_iter()
                        .filter(|def| {
                            def.get("name")
                                .and_then(|name| name.as_str())
                                .map(|name| !profile.disabled.is_disabled(ItemKind::Tool, name))
                                .unwrap_or(true)
                        })
                        .collect();
                    if let Ok(pretty) = serde_json::to_string_pretty(&kept) {
                        if let Some(slot) = part.get_mut("text") {
                            *slot = serde_json::Value::String(pretty.clone());
                        }
                        if let Some(tokens) = part.get_mut("tokens") {
                            *tokens = serde_json::json!(pretty.chars().count() / 4);
                        }
                    }
                }
            }
        } else if title.contains("mcp-guidance") {
            if let Some(text) = part.get("text").and_then(|text| text.as_str()) {
                if let Ok(servers) = serde_json::from_str::<Vec<serde_json::Value>>(text) {
                    let kept: Vec<serde_json::Value> = servers
                        .into_iter()
                        .filter(|server| {
                            server
                                .get("server")
                                .and_then(|name| name.as_str())
                                .map(|name| !profile.disabled.is_disabled(ItemKind::Mcp, name))
                                .unwrap_or(true)
                        })
                        .collect();
                    if let Ok(pretty) = serde_json::to_string_pretty(&kept) {
                        if let Some(slot) = part.get_mut("text") {
                            *slot = serde_json::Value::String(pretty.clone());
                        }
                        if let Some(tokens) = part.get_mut("tokens") {
                            *tokens = serde_json::json!(pretty.chars().count() / 4);
                        }
                    }
                }
            }
        }
    }
}

/// Reader lines wrapped to the window.
pub fn visual_lines(view: &SourceView, width: usize) -> Vec<(Option<usize>, String)> {
    let mut out = Vec::new();
    for (number, line) in view.lines.iter().enumerate() {
        for (part, piece) in text::fold(line, width).into_iter().enumerate() {
            out.push(((part == 0).then_some(number + 1), piece));
        }
    }
    out
}
