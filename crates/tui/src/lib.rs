use crossterm::event::{
    self, DisableMouseCapture, EnableMouseCapture, Event, KeyCode, KeyEventKind, MouseButton,
    MouseEvent, MouseEventKind,
};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use harnesser_core::domain::{
    Inventory, Item, ItemKind, PermissionEffect, Profile, ProfileSummary, Source,
    KNOWN_PERMISSION_ACTIONS,
};
use harnesser_core::ports::ApplyMode;
use harnesser_core::{Core, Error, OverlayKind, Result};
use harnesser_opencode::prompt;
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Constraint, Direction, Layout, Margin, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, List, Padding, Paragraph, Wrap};
use ratatui::Terminal;
use std::collections::BTreeSet;
use std::fs;
use std::io::{self, Stdout};
use std::path::{Path, PathBuf};
use std::time::Duration;

mod theme;
use theme::Theme;

type Term = Terminal<CrosstermBackend<Stdout>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ActionButton {
    Toggle,
    Edit,
    View,
    Remove,
}

#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Normal,
    Filter,
    Help,
    Doctor,
    ConfirmRemove,
    Source,
    Themes,
    Palette,
    Warnings,
    NewProfile,
    RenameProfile,
    ConfirmDeleteProfile,
    ConfirmClone,
    Harness,
    Permissions,
    PermissionForm,
    Settings,
    SettingForm,
    AgentSettings,
    AgentSettingsForm,
    Overlay,
    InstallOverlay,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Page {
    Assets,
    Settings,
    Overlay,
    Rules,
    Prompt,
}

const PAGES: &[(Page, &str)] = &[
    (Page::Assets, "assets"),
    (Page::Settings, "settings"),
    (Page::Overlay, "overlay"),
    (Page::Rules, "rules"),
    (Page::Prompt, "prompt"),
];

const INSTALL_KINDS: &[OverlayKind] = &[
    OverlayKind::Plugin,
    OverlayKind::Agent,
    OverlayKind::Command,
    OverlayKind::Skill,
    OverlayKind::Mcp,
    OverlayKind::Instructions,
    OverlayKind::Config,
];

#[derive(Clone)]
struct InstallForm {
    kind: usize,
    source: String,
    name: String,
    replace: bool,
    field: usize,
    return_to: Mode,
    error: Option<String>,
}

#[derive(Clone)]
struct SettingRow {
    key: String,
    label: String,
    description: String,
    value: Option<serde_json::Value>,
    custom: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum JsonFormKind {
    Setting,
    Agent,
}

#[derive(Clone)]
struct JsonForm {
    kind: JsonFormKind,
    agent: Option<String>,
    key: String,
    key_editable: bool,
    value: String,
    field: usize,
    original_key: Option<String>,
}

const SETTING_DEFS: &[(&str, &str, &str)] = &[
    (
        "model",
        "Model",
        "Default model (provider/model#variant or object)",
    ),
    (
        "default_agent",
        "Default agent",
        "Default primary agent when none is selected",
    ),
    (
        "update",
        "Updates",
        "Update behavior: disable | notify | auto",
    ),
    (
        "share",
        "Sharing",
        "Session sharing: manual | auto | disabled",
    ),
    (
        "automations",
        "Automations",
        "Timer/cron/MCP-push automations (bool)",
    ),
    (
        "shell",
        "Shell",
        "Shell used by the terminal and shell tool",
    ),
    (
        "snapshots",
        "Snapshots",
        "Filesystem snapshots for undo/revert (bool)",
    ),
    ("warming", "Warming", "Keep active sessions warm (bool)"),
    (
        "websearch",
        "Web search",
        "Web search provider selection; false disables",
    ),
    (
        "tool_output",
        "Tool output",
        "Truncation thresholds {max_lines,max_bytes}",
    ),
    (
        "compaction",
        "Compaction",
        "Conversation compaction {auto,keep,buffer,...}",
    ),
    (
        "watcher",
        "Watcher",
        "Filesystem watcher {ignore:[patterns]}",
    ),
    (
        "formatter",
        "Formatter",
        "Built-in formatters: bool or per-tool overrides",
    ),
    (
        "lsp",
        "LSP",
        "Built-in language servers: bool or per-server overrides",
    ),
    ("media", "Media", "Image attachment limits/resizing"),
    ("timezone", "Timezone", "IANA timezone for schedules"),
    (
        "references",
        "References",
        "Named extra context directories/repos",
    ),
];

const AGENT_SETTING_DEFS: &[(&str, &str, &str)] = &[
    (
        "model",
        "Model",
        "Model for this agent (provider/model#variant)",
    ),
    ("steps", "Steps", "Maximum model steps per turn"),
    ("mode", "Mode", "subagent | primary | all"),
    (
        "hidden",
        "Hidden",
        "Hide subagent from @ autocomplete (bool)",
    ),
    ("color", "Color", "Hex color or theme color name"),
    (
        "description",
        "Description",
        "When the parent should use this agent",
    ),
    ("temperature", "Temperature", "Sampling temperature"),
    ("top_p", "Top-p", "Nucleus sampling"),
];

#[derive(Clone)]
enum BodyRow {
    Head {
        kind: ItemKind,
        count: usize,
        label: Option<String>,
    },
    Item(usize),
    Gap,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PaletteAction {
    Toggle,
    Edit,
    View,
    Save,
    Launch,
    Profile,
    Doctor,
    Theme,
    Remove,
    EnableAll,
    DisableAll,
    DeleteClone,
    Warnings,
    Harness,
    Permissions,
    Overlay,
    InstallOverlay,
    Help,
    Quit,
}

impl PaletteAction {
    fn label(self) -> &'static str {
        match self {
            Self::Toggle => "Toggle selected",
            Self::Edit => "Edit source or config",
            Self::View => "View source",
            Self::Save => "Save profile",
            Self::Launch => "Launch profile",
            Self::Profile => "Choose profile",
            Self::Doctor => "Run doctor",
            Self::Theme => "Change theme",
            Self::Remove => "Remove plugin or MCP",
            Self::EnableAll => "Enable all in this tab",
            Self::DisableAll => "Disable all in this tab",
            Self::DeleteClone => "Delete the opencode source clone",
            Self::Warnings => "Show warnings",
            Self::Harness => "Harness files and instructions",
            Self::Permissions => "Permissions (profile rules)",
            Self::Overlay => "Profile overlay entries",
            Self::InstallOverlay => "Install asset into this profile",
            Self::Help => "How to use",
            Self::Quit => "Quit",
        }
    }
}

struct CloneRun {
    message: String,
    finished: bool,
    error: Option<String>,
    tool: Option<String>,
    tick: usize,
}

enum Action {
    None,
    Quit,
    Launch,
    Edit(PathBuf),
}

#[derive(Clone, Copy, Default)]
struct LayoutRects {
    pages: Rect,
    tabs: Rect,
    list: Rect,
    actions: Rect,
}

#[derive(Clone)]
struct OverlayListView {
    kind: OverlayKind,
    id: String,
    source: String,
    spec: String,
    path: PathBuf,
    exists: bool,
    shadows_catalog: bool,
    version: String,
    hash: String,
    installed_at: u64,
}

#[allow(dead_code)]
struct App<'a> {
    core: &'a Core,
    profiles: Vec<ProfileSummary>,
    profile_id: String,
    profile: Profile,
    inventory: Inventory,
    category: usize,
    selected: usize,
    filter: String,
    mode: Mode,
    profile_cursor: usize,
    new_name: String,
    new_source: String,
    rename_old: String,
    rename_name: String,
    delete_target: String,
    kind_tabs: Rect,
    list_top: u16,
    harness_cursor: usize,
    harness_top: usize,
    harness_area: Rect,
    harness_rows: Vec<(u16, Option<usize>)>,
    permission_cursor: usize,
    permission_top: usize,
    permission_form: Option<PermissionForm>,
    setting_cursor: usize,
    setting_top: usize,
    agent_setting_id: Option<String>,
    agent_setting_cursor: usize,
    agent_setting_top: usize,
    json_form: Option<JsonForm>,
    tab_hits: Vec<(u16, u16, usize)>,
    page_hits: Vec<(u16, u16, Page)>,
    overlay_entries: Vec<OverlayListView>,
    overlay_cursor: usize,
    overlay_top: usize,
    overlay_area: Rect,
    overlay_rows: Vec<(u16, usize)>,
    install_form: Option<InstallForm>,
    pending_overlay_remove: Option<(OverlayKind, String)>,
    pending_remove_return: Mode,
    dirty: bool,
    quit_armed: bool,
    status: String,
    doctor: Vec<String>,
    pending_remove: Option<(ItemKind, String)>,
    pending_clone: Option<String>,
    sidebar_rect: Rect,
    sidebar_rows: Vec<(u16, usize)>,
    profile_sizes: Vec<(String, Option<u64>)>,
    plugin_injects: std::collections::HashMap<String, bool>,
    clone_run: Option<std::sync::Arc<std::sync::Mutex<CloneRun>>>,
    clone_cancel: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    source: Option<SourceView>,
    theme: &'static Theme,
    theme_cursor: usize,
    palette_cursor: usize,
    palette_filter: String,
    layout: LayoutRects,
    action_hits: Vec<(u16, u16, ActionButton)>,
    list_offset: usize,
    list_rows: usize,
}

#[derive(Clone)]
struct HarnessEntry {
    section: &'static str,
    name: String,
    note: String,
    path: Option<PathBuf>,
    tokens: Option<u64>,
}

#[derive(Clone)]
enum PermissionRow {
    Action {
        action: String,
        label: String,
        description: String,
    },
    Rule {
        action: String,
        resource: String,
        effect: PermissionEffect,
    },
}

#[derive(Clone)]
struct PermissionForm {
    action: String,
    resource: String,
    effect: PermissionEffect,
    field: usize,
    original: Option<(String, String)>,
}

struct SourceView {
    title: String,
    files: Vec<PathBuf>,
    index: usize,
    lines: Vec<String>,
    scroll: usize,
    note: Option<String>,
    text: Option<String>,
}

impl SourceView {
    fn load(&mut self) {
        self.scroll = 0;
        self.lines.clear();
        if let Some(text) = self.text.clone() {
            for line in text.lines().take(5000) {
                self.lines.push(line.to_string());
            }
            return;
        }
        self.note = None;
        let Some(path) = self.files.get(self.index) else {
            return;
        };
        let bytes = match fs::read(path) {
            Ok(bytes) => bytes,
            Err(err) => {
                self.note = Some(format!("cannot read {}: {err}", path.display()));
                return;
            }
        };
        let mut note = None;
        let bytes = if bytes.len() > 256 * 1024 {
            note = Some(format!("truncated to 256 KiB of {}", path.display()));
            &bytes[..256 * 1024]
        } else {
            &bytes[..]
        };
        if bytes.contains(&0) {
            self.note = Some(format!("{} looks binary", path.display()));
            return;
        }
        let mut text = String::from_utf8_lossy(bytes).to_string();
        if matches!(
            path.extension().and_then(|ext| ext.to_str()),
            Some("json" | "jsonc")
        ) {
            match serde_json::from_str::<serde_json::Value>(&text) {
                Ok(mut value) => {
                    mask_json(&mut value);
                    text = serde_json::to_string_pretty(&value).unwrap_or(text);
                    note = Some("JSON preview · secrets masked".to_string());
                }
                Err(_) => {
                    self.note = Some("JSONC with comments: press e to edit".to_string());
                    return;
                }
            }
        }
        for line in text.lines().take(5000) {
            self.lines.push(line.to_string());
        }
        if text.lines().count() > 5000 {
            note = Some(format!("showing first 5000 lines of {}", path.display()));
        }
        self.note = note;
    }
}

fn source_files(path: &Path) -> Vec<PathBuf> {
    if path.is_file() {
        return if is_source_file(path) {
            vec![path.to_path_buf()]
        } else {
            Vec::new()
        };
    }
    let mut files = Vec::new();
    collect_sources(path, 0, &mut files);
    files.sort_by(|left, right| {
        source_rank(left)
            .cmp(&source_rank(right))
            .then_with(|| left.cmp(right))
    });
    files.truncate(80);
    files
}

fn collect_sources(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    if depth > 2 || out.len() >= 80 {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with('.')
            || matches!(name.as_str(), "node_modules" | "target" | "dist" | ".git")
        {
            continue;
        }
        if path.is_dir() {
            collect_sources(&path, depth + 1, out);
        } else if is_source_file(&path) {
            out.push(path);
        }
    }
}

fn is_source_file(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    let lower = name.to_ascii_lowercase();
    if lower.starts_with(".env")
        || lower.ends_with(".pem")
        || lower.ends_with(".key")
        || lower.contains("secret")
        || lower.contains("token")
        || lower.contains("password")
        || lower.contains("credential")
    {
        return false;
    }
    matches!(
        path.extension().and_then(|ext| ext.to_str()),
        Some(
            "rs" | "ts"
                | "tsx"
                | "js"
                | "jsx"
                | "mjs"
                | "cjs"
                | "py"
                | "go"
                | "sh"
                | "bash"
                | "zsh"
                | "md"
                | "toml"
                | "css"
                | "html"
                | "txt"
        )
    )
}

fn explain_warning(code: &str, message: &str) -> String {
    match code {
        "legacy_mcp" => "V1 config shape: top-level MCP names. It still works; V2 uses mcp.servers. No action needed unless you want to migrate.".to_string(),
        "legacy_plugin" => "V1 config shape: the `plugin` array. It still works; V2 uses `plugins`. No action needed unless you want to migrate.".to_string(),
        _ => message.to_string(),
    }
}

fn mask_json(value: &mut serde_json::Value) {
    match value {
        serde_json::Value::Object(map) => {
            for (key, item) in map {
                let lower = key.to_ascii_lowercase();
                if lower.contains("password")
                    || lower.contains("secret")
                    || lower.contains("token")
                    || lower.contains("apikey")
                    || lower.contains("api_key")
                    || lower.contains("cookie")
                    || lower.contains("credential")
                    || lower.contains("private")
                {
                    *item = serde_json::Value::String("***".to_string());
                } else {
                    mask_json(item);
                }
            }
        }
        serde_json::Value::Array(items) => {
            for item in items {
                mask_json(item);
            }
        }
        _ => {}
    }
}

fn expand_home(path: &Path) -> PathBuf {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default();
    let raw = path
        .to_string_lossy()
        .replace("{env:HOME}", &home.to_string_lossy());
    if let Some(rest) = raw.strip_prefix("~/") {
        home.join(rest)
    } else {
        PathBuf::from(raw)
    }
}

#[allow(dead_code)]
fn truncate_chars(text: &str, width: usize) -> String {
    if text.chars().count() <= width {
        return text.to_string();
    }
    let mut out: String = text.chars().take(width.saturating_sub(1)).collect();
    out.push('…');
    out
}

fn inner_area(area: Rect) -> Rect {
    if area.width > 2 && area.height > 2 {
        Rect {
            x: area.x + 1,
            y: area.y + 1,
            width: area.width - 2,
            height: area.height - 2,
        }
    } else {
        area
    }
}

fn files_hint(id: &str) -> &'static str {
    match id {
        "edit" => "packages/core/src/file-mutation.ts",
        "write" => "packages/core/src/file-write.ts",
        "shell" => "packages/core/src/shell.ts",
        "read" => "packages/core/src/tool/read-filesystem.ts",
        "glob" | "grep" => "packages/core/src/tool/search.ts",
        _ => "packages/core/src/tool.ts",
    }
}

fn thousands(value: u64) -> String {
    if value >= 1000 {
        format!("{:.1}k", value as f64 / 1000.0)
    } else {
        format!("{value}")
    }
}

/// Word-aware wrap with a hard fallback for tokens wider than the pane, so no
/// line can overflow (ratatui's Wrap panics on unbroken words wider than the
/// area).
fn wrap_lines(lines: &[Line<'static>], width: usize, max_lines: usize) -> Vec<Line<'static>> {
    if width == 0 {
        return Vec::new();
    }
    let mut out: Vec<Line<'static>> = Vec::new();
    for line in lines {
        let flat: Vec<(char, Style)> = line
            .spans
            .iter()
            .flat_map(|span| span.content.chars().map(|ch| (ch, span.style)))
            .collect();
        if flat.is_empty() {
            out.push(Line::from(""));
            if out.len() >= max_lines {
                break;
            }
            continue;
        }
        let mut current: Vec<(char, Style)> = Vec::new();
        let flush = |out: &mut Vec<Line<'static>>, current: &mut Vec<(char, Style)>| {
            if !current.is_empty() {
                out.push(chars_to_line(std::mem::take(current)));
            }
        };
        let mut index = 0;
        while index < flat.len() {
            if flat[index].0 == ' ' {
                if !current.is_empty() && current.len() < width {
                    current.push(flat[index]);
                } else if current.len() == width {
                    flush(&mut out, &mut current);
                }
                index += 1;
                continue;
            }
            let start = index;
            while index < flat.len() && flat[index].0 != ' ' {
                index += 1;
            }
            let mut word = &flat[start..index];
            if current.len() + word.len() > width && !current.is_empty() {
                flush(&mut out, &mut current);
            }
            while word.len() > width {
                let (head, tail) = word.split_at(width);
                current.extend_from_slice(head);
                flush(&mut out, &mut current);
                word = tail;
            }
            if current.len() + word.len() > width {
                flush(&mut out, &mut current);
            }
            current.extend_from_slice(word);
            if out.len() >= max_lines {
                return out;
            }
        }
        flush(&mut out, &mut current);
        while out.last().is_some_and(|line| {
            line.spans
                .iter()
                .all(|span| span.content.chars().all(|ch| ch == ' '))
        }) {
            out.pop();
        }
        if out.len() >= max_lines {
            break;
        }
    }
    out.truncate(max_lines);
    out
}

fn chars_to_line(chars: Vec<(char, Style)>) -> Line<'static> {
    let mut spans: Vec<Span<'static>> = Vec::new();
    for (ch, style) in chars {
        match spans.last_mut() {
            Some(span) if span.style == style => span.content.to_mut().push(ch),
            _ => spans.push(Span::styled(ch.to_string(), style)),
        }
    }
    Line::from(spans)
}

fn plugin_code_file(item: &harnesser_core::domain::Item) -> Option<PathBuf> {
    let dir = match &item.path {
        Some(path) if path.is_file() => return Some(path.clone()),
        Some(path) => path.clone(),
        None => harnesser_opencode::packages::find(&item.name)?.dir,
    };
    let candidates = [
        "plugin.js",
        "index.js",
        "index.ts",
        "server.js",
        "index.mjs",
    ];
    for name in candidates {
        let path = dir.join(name);
        if path.is_file() {
            return Some(path);
        }
    }
    for sub in [".opencode/plugins", "."] {
        if let Ok(entries) = std::fs::read_dir(dir.join(sub)) {
            for entry in entries.flatten() {
                let path = entry.path();
                if matches!(
                    path.extension().and_then(|value| value.to_str()),
                    Some("js" | "mjs" | "ts")
                ) {
                    return Some(path);
                }
            }
        }
    }
    None
}

fn overlay_edit_path(entry: &OverlayListView) -> Option<PathBuf> {
    if entry.path.is_file() {
        return Some(entry.path.clone());
    }
    if entry.kind == OverlayKind::Skill {
        let skill = entry.path.join("SKILL.md");
        if skill.is_file() {
            return Some(skill);
        }
    }
    if entry.kind == OverlayKind::Plugin {
        for name in [
            "plugin.js",
            "index.js",
            "index.ts",
            "index.mjs",
            "server.js",
        ] {
            let path = entry.path.join(name);
            if path.is_file() {
                return Some(path);
            }
        }
    }
    source_files(&entry.path).into_iter().next()
}

fn lookup_json_path(value: &serde_json::Value, key: &str) -> Option<serde_json::Value> {
    let mut current = value;
    for part in key.split('.') {
        current = current.get(part)?;
    }
    Some(current.clone())
}

fn source_label(source: Source) -> &'static str {
    match source {
        Source::Global => "catalog",
        Source::Compatibility => "compat",
        Source::Project => "project",
        Source::Package => "package",
        Source::Builtin => "builtin",
        Source::Profile => "profile",
    }
}

fn source_rank(path: &Path) -> u8 {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if name == "readme.md" {
        0
    } else if matches!(
        name.as_str(),
        "index.ts" | "index.js" | "main.rs" | "main.py" | "plugin.js" | "server.js" | "tui.tsx"
    ) {
        1
    } else {
        2
    }
}

pub fn run(core: &Core) -> Result<()> {
    let hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = restore();
        hook(info);
    }));
    let mut app = App::new(core)?;
    let mut terminal = setup()?;
    let result = loop {
        app.poll_clone();
        terminal
            .draw(|frame| app.render(frame))
            .map_err(|err| Error::io("draw", err))?;
        if !event::poll(Duration::from_millis(250))
            .map_err(|err| Error::io("poll terminal", err))?
        {
            continue;
        }
        let event = event::read().map_err(|err| Error::io("read terminal", err))?;
        let action = match event {
            Event::Key(key) if key.kind == KeyEventKind::Press => app.handle(key.code),
            Event::Mouse(mouse) => app.handle_mouse(mouse),
            _ => continue,
        };
        match action {
            Ok(Action::Quit) => break Ok(()),
            Ok(Action::Launch) => {
                if let Ok(Some(state)) = core.running_for(&app.profile_id) {
                    app.status = format!("already running · pid {}", state.pid);
                    continue;
                }
                restore()?;
                let result = core.launch(&app.profile_id, Default::default());
                terminal = setup()?;
                app.reload();
                match result {
                    Ok(code) => app.status = format!("profile exited with {code}"),
                    Err(err) => app.status = err.to_string(),
                }
            }
            Ok(Action::Edit(path)) => {
                restore()?;
                let result = edit_path(&path);
                terminal = setup()?;
                app.source = None;
                app.mode = Mode::Normal;
                app.reload();
                match result {
                    Ok(()) => app.status = format!("edited {}", path.display()),
                    Err(err) => app.status = err.to_string(),
                }
            }
            Ok(Action::None) => {}
            Err(err) => app.status = err.to_string(),
        }
    };
    restore()?;
    result
}

#[allow(dead_code)]
impl<'a> App<'a> {
    fn new(core: &'a Core) -> Result<Self> {
        let profiles = core.profiles()?;
        let Some(first) = profiles.first() else {
            return Err(Error::InvalidInput(format!(
                "no profiles in {}; add one first",
                core.roots().profiles_dir.display()
            )));
        };
        let profile_id = first.id.clone();
        let profile = core.profile(&profile_id)?;
        let inventory = core.inventory_for(&profile_id)?;
        let theme = theme::load(&core.roots().config_dir);
        let mut app = Self {
            core,
            profiles,
            profile_id,
            profile,
            inventory,
            category: 0,
            selected: 0,
            filter: String::new(),
            mode: Mode::Normal,
            profile_cursor: 0,
            new_name: String::new(),
            new_source: String::new(),
            rename_old: String::new(),
            rename_name: String::new(),
            delete_target: String::new(),
            kind_tabs: Rect::default(),
            list_top: 0,
            harness_cursor: 0,
            harness_top: 0,
            harness_area: Rect::default(),
            harness_rows: Vec::new(),
            permission_cursor: 0,
            permission_top: 0,
            permission_form: None,
            setting_cursor: 0,
            setting_top: 0,
            agent_setting_id: None,
            agent_setting_cursor: 0,
            agent_setting_top: 0,
            json_form: None,
            tab_hits: Vec::new(),
            page_hits: Vec::new(),
            overlay_entries: Vec::new(),
            overlay_cursor: 0,
            overlay_top: 0,
            overlay_area: Rect::default(),
            overlay_rows: Vec::new(),
            install_form: None,
            pending_overlay_remove: None,
            pending_remove_return: Mode::Normal,
            dirty: false,
            quit_armed: false,
            status: String::new(),
            doctor: Vec::new(),
            pending_remove: None,
            pending_clone: None,
            sidebar_rect: Rect::default(),
            sidebar_rows: Vec::new(),
            profile_sizes: Vec::new(),
            plugin_injects: std::collections::HashMap::new(),
            clone_run: None,
            clone_cancel: None,
            source: None,
            theme,
            theme_cursor: theme::ALL
                .iter()
                .position(|entry| entry.name == theme.name)
                .unwrap_or(0),
            palette_cursor: 0,
            palette_filter: String::new(),
            layout: LayoutRects::default(),
            action_hits: Vec::new(),
            list_offset: 0,
            list_rows: 0,
        };
        app.refresh_sizes();
        app.refresh_plugin_injects();
        app.refresh_overlay();
        let count = app.items().len();
        if count > 0 {
            app.selected = 0;
        }
        Ok(app)
    }

    fn refresh_overlay(&mut self) {
        self.overlay_entries = harnesser_opencode::overlay::list(self.core, &self.profile_id)
            .unwrap_or_default()
            .into_iter()
            .map(|item| OverlayListView {
                kind: item.entry.kind,
                id: item.entry.id,
                source: item.entry.source.label().to_string(),
                spec: item.entry.spec,
                path: item.path,
                exists: item.exists,
                shadows_catalog: item.entry.shadows_catalog,
                version: item.entry.version,
                hash: item.entry.hash,
                installed_at: item.entry.installed_at,
            })
            .collect();
        if self.overlay_cursor >= self.overlay_entries.len() {
            self.overlay_cursor = self.overlay_entries.len().saturating_sub(1);
        }
    }

    fn active_page(&self) -> Page {
        match self.mode {
            Mode::Settings | Mode::SettingForm | Mode::AgentSettings | Mode::AgentSettingsForm => {
                Page::Settings
            }
            Mode::Overlay | Mode::InstallOverlay => Page::Overlay,
            Mode::Permissions | Mode::PermissionForm => Page::Rules,
            Mode::Harness => Page::Prompt,
            _ => Page::Assets,
        }
    }

    fn go_page(&mut self, page: Page) {
        self.install_form = None;
        self.mode = match page {
            Page::Assets => Mode::Normal,
            Page::Settings => {
                self.agent_setting_id = None;
                self.setting_cursor = 0;
                self.setting_top = 0;
                Mode::Settings
            }
            Page::Overlay => {
                self.refresh_overlay();
                self.overlay_cursor = self
                    .overlay_cursor
                    .min(self.overlay_entries.len().saturating_sub(1));
                self.overlay_top = 0;
                Mode::Overlay
            }
            Page::Rules => {
                self.permission_cursor = 0;
                self.permission_top = 0;
                Mode::Permissions
            }
            Page::Prompt => {
                self.harness_cursor = 0;
                self.harness_top = 0;
                Mode::Harness
            }
        };
    }

    fn cycle_page(&mut self, forward: bool) {
        let pages = [
            Page::Assets,
            Page::Settings,
            Page::Overlay,
            Page::Rules,
            Page::Prompt,
        ];
        let current = self.active_page();
        let index = pages.iter().position(|page| *page == current).unwrap_or(0);
        let next = if forward {
            (index + 1) % pages.len()
        } else {
            (index + pages.len() - 1) % pages.len()
        };
        self.go_page(pages[next]);
    }

    fn refresh_sizes(&mut self) {
        self.profile_sizes = self
            .profiles
            .iter()
            .map(|profile| {
                let path = self
                    .core
                    .roots()
                    .state_dir
                    .join("context")
                    .join(format!("{}.json", profile.id));
                let tokens = std::fs::read(&path)
                    .ok()
                    .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
                    .and_then(|value| {
                        value
                            .get("measured_prompt")
                            .and_then(|tokens| tokens.as_u64())
                    });
                (profile.id.clone(), tokens)
            })
            .collect();
    }

    fn reload(&mut self) {
        self.profiles = self.core.profiles().unwrap_or_default();
        if !self
            .profiles
            .iter()
            .any(|profile| profile.id == self.profile_id)
        {
            if let Some(first) = self.profiles.first() {
                self.profile_id = first.id.clone();
            }
        }
        if let Ok(profile) = self.core.profile(&self.profile_id) {
            self.profile = profile;
        }
        if let Ok(inventory) = self.core.inventory_for(&self.profile_id) {
            self.inventory = inventory;
        }
        self.refresh_sizes();
        self.refresh_plugin_injects();
        self.refresh_overlay();
        self.selected = 0;
        self.dirty = false;
    }

    fn refresh_plugin_injects(&mut self) {
        self.plugin_injects.clear();
        for item in self
            .inventory
            .items
            .iter()
            .filter(|item| item.kind == ItemKind::Plugin)
        {
            let dir = item.path.clone().or_else(|| {
                harnesser_opencode::packages::find(&item.name).map(|package| package.dir)
            });
            let injects = dir
                .map(|dir| {
                    harnesser_opencode::adapters::injects(&dir)
                        || harnesser_opencode::packages::skill_catalog(&dir).is_some()
                        || !harnesser_opencode::packages::modes(&item.name).is_empty()
                })
                .unwrap_or(false);
            self.plugin_injects.insert(item.id.clone(), injects);
        }
    }

    fn items(&self) -> Vec<&Item> {
        let filter = self.filter.to_lowercase();
        let source: Box<dyn Iterator<Item = &Item>> = if !filter.is_empty() || self.category == 0 {
            Box::new(self.inventory.items.iter())
        } else {
            Box::new(self.inventory.of_kind(ItemKind::ALL[self.category - 1]))
        };
        source
            .filter(|item| {
                filter.is_empty()
                    || item.id.to_lowercase().contains(&filter)
                    || item.name.to_lowercase().contains(&filter)
                    || item.description.to_lowercase().contains(&filter)
                    || item.kind.singular().to_lowercase().contains(&filter)
                    || item.kind.label().to_lowercase().contains(&filter)
            })
            .collect()
    }

    fn body_rows_vec(&self) -> Vec<BodyRow> {
        let items = self.items();
        let mut rows = Vec::new();
        for kind in ItemKind::ALL.iter().copied() {
            let group: Vec<usize> = items
                .iter()
                .enumerate()
                .filter(|(_, item)| item.kind == kind)
                .map(|(index, _)| index)
                .collect();
            if group.is_empty() {
                continue;
            }
            if kind == ItemKind::Plugin {
                let (injecting, infra): (Vec<usize>, Vec<usize>) =
                    group.into_iter().partition(|index| {
                        self.plugin_injects
                            .get(&items[*index].id)
                            .copied()
                            .unwrap_or(false)
                    });
                for (label, group) in [
                    ("plugins · inject instructions", injecting),
                    ("plugins · infrastructure", infra),
                ] {
                    if group.is_empty() {
                        continue;
                    }
                    if !rows.is_empty() {
                        rows.push(BodyRow::Gap);
                    }
                    rows.push(BodyRow::Head {
                        kind,
                        count: group.len(),
                        label: Some(label.to_string()),
                    });
                    for index in group {
                        rows.push(BodyRow::Item(index));
                    }
                }
                continue;
            }
            if !rows.is_empty() {
                rows.push(BodyRow::Gap);
            }
            rows.push(BodyRow::Head {
                kind,
                count: group.len(),
                label: None,
            });
            for index in group {
                rows.push(BodyRow::Item(index));
            }
        }
        rows
    }

    fn selected_item(&self) -> Option<&Item> {
        let items = self.items();
        items.get(self.selected).copied()
    }

    fn toggle(&mut self) {
        let Some(item) = self.selected_item().cloned() else {
            return;
        };
        let disabled = self.profile.item_disabled(&item);
        self.profile.set_item_disabled(&item, !disabled);
        self.dirty = true;
        self.status = format!(
            "{} {}",
            item.id,
            if disabled { "enabled" } else { "disabled" }
        );
    }

    fn sync_plugins_from_disk(&mut self) -> Result<()> {
        let disk = self.core.profile(&self.profile_id)?;
        self.profile.plugins = disk.plugins;
        Ok(())
    }

    fn apply_overlay_change(&mut self) -> Result<()> {
        if self.dirty {
            self.save()?;
        }
        let mode = if self.core.running_for(&self.profile_id)?.is_some() {
            ApplyMode::Live
        } else {
            ApplyMode::Full
        };
        self.core.apply(&self.profile_id, None, mode)?;
        self.reload();
        Ok(())
    }

    fn open_install_form(&mut self, return_to: Mode) {
        self.install_form = Some(InstallForm {
            kind: 0,
            source: String::new(),
            name: String::new(),
            replace: false,
            field: 0,
            return_to,
            error: None,
        });
        self.mode = Mode::InstallOverlay;
    }

    fn submit_install_form(&mut self) {
        let Some(form) = self.install_form.clone() else {
            self.mode = Mode::Normal;
            return;
        };
        let kind = INSTALL_KINDS[form.kind.min(INSTALL_KINDS.len() - 1)];
        let source = form.source.trim().to_string();
        let name = form.name.trim().to_string();
        let fail = |this: &mut Self, form: &InstallForm, message: String| {
            if let Some(current) = this.install_form.as_mut() {
                current.error = Some(message.clone());
            }
            this.status = message;
            let _ = form;
        };
        if source.is_empty() {
            fail(
                self,
                &form,
                match kind {
                    OverlayKind::Config => {
                        "config install needs a source file and a config filename".to_string()
                    }
                    OverlayKind::Mcp => {
                        "MCP install needs a name and a JSON file (or inline JSON)".to_string()
                    }
                    _ => format!("{} install needs a source path or spec", kind.singular()),
                },
            );
            return;
        }
        if matches!(kind, OverlayKind::Config | OverlayKind::Mcp) && name.is_empty() {
            fail(
                self,
                &form,
                match kind {
                    OverlayKind::Config => {
                        "config filename required: opencode.json, opencode.jsonc, cli.json or tui.json"
                            .to_string()
                    }
                    _ => "MCP server name required".to_string(),
                },
            );
            return;
        }
        if self.dirty {
            if let Err(err) = self.save() {
                fail(self, &form, err.to_string());
                return;
            }
        }
        let result = match kind {
            OverlayKind::Config => harnesser_opencode::overlay::install(
                self.core,
                &self.profile_id,
                kind,
                &source,
                Some(&name),
                form.replace,
                false,
            ),
            OverlayKind::Mcp => harnesser_opencode::overlay::install_mcp(
                self.core,
                &self.profile_id,
                &name,
                &source,
                form.replace,
            ),
            OverlayKind::Instructions => harnesser_opencode::overlay::install(
                self.core,
                &self.profile_id,
                kind,
                &source,
                None,
                form.replace,
                false,
            ),
            _ => {
                let name = if name.is_empty() {
                    None
                } else {
                    Some(name.as_str())
                };
                harnesser_opencode::overlay::install(
                    self.core,
                    &self.profile_id,
                    kind,
                    &source,
                    name,
                    form.replace,
                    false,
                )
            }
        };
        match result {
            Ok(report) => {
                self.install_form = None;
                let applied = self.apply_overlay_change();
                self.refresh_overlay();
                self.overlay_cursor = self
                    .overlay_entries
                    .iter()
                    .position(|item| item.kind == report.kind && item.id == report.id)
                    .unwrap_or(0);
                self.mode = Mode::Overlay;
                match applied {
                    Ok(()) => {
                        self.status = format!(
                            "installed overlay {} {} in profile {}",
                            report.kind.singular(),
                            report.id,
                            self.profile_id
                        );
                    }
                    Err(err) => self.status = err.to_string(),
                }
            }
            Err(err) => {
                fail(self, &form, err.to_string());
            }
        }
    }

    fn open_overlay_source(&mut self) {
        let Some(entry) = self.overlay_entries.get(self.overlay_cursor).cloned() else {
            return;
        };
        if !entry.exists {
            self.status = format!(
                "overlay {} {} is missing at {}",
                entry.kind.singular(),
                entry.id,
                entry.path.display()
            );
            return;
        }
        let files = if entry.path.is_file() {
            vec![entry.path.clone()]
        } else {
            source_files(&entry.path)
        };
        if files.is_empty() {
            self.status = format!("no readable source at {}", entry.path.display());
            return;
        }
        let mut view = SourceView {
            title: format!("{} · {}", entry.kind.singular(), entry.id),
            files,
            index: 0,
            lines: Vec::new(),
            scroll: 0,
            note: Some(format!(
                "profile {} overlay · source {} · {}",
                self.profile_id, entry.source, entry.spec
            )),
            text: None,
        };
        view.load();
        self.source = Some(view);
        self.mode = Mode::Source;
    }

    fn catalog_setting_value(&self, key: &str) -> Option<serde_json::Value> {
        let root = self.core.roots().opencode_config_dir.clone();
        let mut found = None;
        for name in ["opencode.json", "opencode.jsonc"] {
            let path = root.join(name);
            if !path.is_file() {
                continue;
            }
            if let Ok(document) = harnesser_core::jsonc::read_jsonc(&path) {
                if let Some(value) = lookup_json_path(&document, key) {
                    found = Some(value);
                }
            }
        }
        found
    }

    fn request_remove_selected(&mut self) {
        let Some(item) = self.selected_item().cloned() else {
            return;
        };
        if item.source == Source::Profile {
            let kind = match item.kind {
                ItemKind::Agent => Some(OverlayKind::Agent),
                ItemKind::Command => Some(OverlayKind::Command),
                ItemKind::Skill => Some(OverlayKind::Skill),
                ItemKind::Plugin => Some(OverlayKind::Plugin),
                ItemKind::Mcp => Some(OverlayKind::Mcp),
                ItemKind::Tool => None,
            };
            if let Some(kind) = kind {
                self.pending_overlay_remove = Some((kind, item.id));
                self.pending_remove = None;
                self.pending_remove_return = Mode::Normal;
                self.mode = Mode::ConfirmRemove;
            }
            return;
        }
        if matches!(item.kind, ItemKind::Plugin | ItemKind::Mcp) {
            self.pending_remove = Some((item.kind, item.id));
            self.pending_overlay_remove = None;
            self.pending_remove_return = Mode::Normal;
            self.mode = Mode::ConfirmRemove;
        } else {
            self.status = "only plugins and MCP servers can be removed; disable others per profile"
                .to_string();
        }
    }

    fn permission_rows(&self) -> Vec<PermissionRow> {
        let mut actions: Vec<(String, String, String)> = KNOWN_PERMISSION_ACTIONS
            .iter()
            .map(|entry| {
                (
                    entry.action.to_string(),
                    entry.label.to_string(),
                    entry.description.to_string(),
                )
            })
            .collect();
        let mut extras: Vec<String> = self
            .profile
            .permissions
            .iter()
            .map(|rule| rule.action.clone())
            .filter(|action| !actions.iter().any(|(known, _, _)| known == action))
            .collect();
        extras.sort();
        extras.dedup();
        for action in extras {
            actions.push((action.clone(), action, "custom action".to_string()));
        }
        actions.sort_by(|left, right| left.0.cmp(&right.0));

        let mut rows = Vec::new();
        for (action, label, description) in actions {
            rows.push(PermissionRow::Action {
                action: action.clone(),
                label,
                description,
            });
            let mut seen = BTreeSet::new();
            for rule in &self.profile.permissions {
                if rule.action != action
                    || rule.resource == "*"
                    || !seen.insert(rule.resource.clone())
                {
                    continue;
                }
                rows.push(PermissionRow::Rule {
                    action: action.clone(),
                    resource: rule.resource.clone(),
                    effect: rule.effect,
                });
            }
        }
        rows
    }

    fn next_effect(effect: PermissionEffect) -> PermissionEffect {
        match effect {
            PermissionEffect::Allow => PermissionEffect::Ask,
            PermissionEffect::Ask => PermissionEffect::Deny,
            PermissionEffect::Deny => PermissionEffect::Allow,
        }
    }

    fn cycle_permission(&mut self) {
        let Some(row) = self.permission_rows().get(self.permission_cursor).cloned() else {
            return;
        };
        match row {
            PermissionRow::Action { action, .. } => {
                let next = match self.profile.permission_wildcard(&action) {
                    None => Some(PermissionEffect::Ask),
                    Some(PermissionEffect::Ask) => Some(PermissionEffect::Deny),
                    Some(PermissionEffect::Deny) => Some(PermissionEffect::Allow),
                    Some(PermissionEffect::Allow) => None,
                };
                self.profile.set_permission(&action, "*", next);
                self.dirty = true;
                self.status = format!(
                    "{action} {}",
                    next.map(PermissionEffect::label).unwrap_or("inherited")
                );
            }
            PermissionRow::Rule {
                action,
                resource,
                effect,
            } => {
                let next = Self::next_effect(effect);
                self.profile.set_permission(&action, &resource, Some(next));
                self.dirty = true;
                self.status = format!("{action} {resource} {}", next.label());
            }
        }
    }

    fn delete_permission_row(&mut self) {
        let Some(row) = self.permission_rows().get(self.permission_cursor).cloned() else {
            return;
        };
        match row {
            PermissionRow::Action { action, .. } => {
                self.profile.clear_permission_action(&action);
                self.dirty = true;
                self.status = format!("{action} permissions cleared");
            }
            PermissionRow::Rule {
                action, resource, ..
            } => {
                self.profile.set_permission(&action, &resource, None);
                self.dirty = true;
                self.status = format!("removed {action} {resource}");
            }
        }
    }

    fn open_permission_form_add(&mut self) {
        let selected = self.permission_rows().get(self.permission_cursor).cloned();
        let (action, field) = match selected {
            Some(PermissionRow::Action { action, .. }) => (action, 1),
            Some(PermissionRow::Rule { action, .. }) => (action, 0),
            None => ("shell".to_string(), 0),
        };
        self.permission_form = Some(PermissionForm {
            action,
            resource: String::new(),
            effect: PermissionEffect::Deny,
            field,
            original: None,
        });
        self.mode = Mode::PermissionForm;
    }

    fn open_permission_form_edit(&mut self) {
        let Some(row) = self.permission_rows().get(self.permission_cursor).cloned() else {
            return;
        };
        let form = match row {
            PermissionRow::Action { action, .. } => {
                let Some(effect) = self.profile.permission_wildcard(&action) else {
                    self.status = "no profile rule on this row; press a to add".to_string();
                    return;
                };
                PermissionForm {
                    original: Some((action.clone(), "*".to_string())),
                    action,
                    resource: "*".to_string(),
                    effect,
                    field: 2,
                }
            }
            PermissionRow::Rule {
                action,
                resource,
                effect,
            } => PermissionForm {
                original: Some((action.clone(), resource.clone())),
                action,
                resource,
                effect,
                field: 2,
            },
        };
        self.permission_form = Some(form);
        self.mode = Mode::PermissionForm;
    }

    fn submit_permission_form(&mut self) {
        let Some(form) = self.permission_form.clone() else {
            self.mode = Mode::Permissions;
            return;
        };
        let action = form.action.trim().to_string();
        let resource = form.resource.trim().to_string();
        if action.is_empty() {
            self.status = "action cannot be empty".to_string();
            return;
        }
        if resource.is_empty() {
            self.status = "resource cannot be empty (use * for all)".to_string();
            return;
        }
        if let Some((old_action, old_resource)) = &form.original {
            if old_action != &action || old_resource != &resource {
                self.profile.set_permission(old_action, old_resource, None);
            }
        }
        self.profile
            .set_permission(&action, &resource, Some(form.effect));
        self.dirty = true;
        self.status = format!("{action} {resource} {}", form.effect.label());
        self.permission_form = None;
        self.mode = Mode::Permissions;
        let rows = self.permission_rows();
        self.permission_cursor = rows
            .iter()
            .position(|row| match row {
                PermissionRow::Rule {
                    action: a,
                    resource: r,
                    ..
                } => a == &action && r == &resource,
                PermissionRow::Action { action: a, .. } => a == &action && resource == "*",
            })
            .unwrap_or(0);
    }

    fn setting_rows(&self) -> Vec<SettingRow> {
        let mut rows: Vec<SettingRow> = SETTING_DEFS
            .iter()
            .map(|(key, label, description)| SettingRow {
                key: (*key).to_string(),
                label: (*label).to_string(),
                description: (*description).to_string(),
                value: self.profile.settings.get(*key).cloned(),
                custom: false,
            })
            .collect();
        let mut custom: Vec<SettingRow> = self
            .profile
            .settings
            .iter()
            .filter(|(key, _)| {
                !SETTING_DEFS.iter().any(|(known, _, _)| known == key)
                    && !matches!(
                        key.as_str(),
                        "$schema" | "permissions" | "policies" | "agents"
                    )
            })
            .map(|(key, value)| SettingRow {
                key: key.clone(),
                label: key.clone(),
                description: "custom config override".to_string(),
                value: Some(value.clone()),
                custom: true,
            })
            .collect();
        custom.sort_by(|left, right| left.key.cmp(&right.key));
        rows.extend(custom);
        rows
    }

    fn agent_setting_rows(&self, agent: &str) -> Vec<SettingRow> {
        let current = self
            .profile
            .agents
            .get(agent)
            .and_then(|value| value.as_object());
        let mut rows: Vec<SettingRow> = AGENT_SETTING_DEFS
            .iter()
            .map(|(key, label, description)| SettingRow {
                key: (*key).to_string(),
                label: (*label).to_string(),
                description: (*description).to_string(),
                value: current.and_then(|map| map.get(*key)).cloned(),
                custom: false,
            })
            .collect();
        let mut custom: Vec<SettingRow> = current
            .map(|map| {
                map.iter()
                    .filter(|(key, _)| !AGENT_SETTING_DEFS.iter().any(|(known, _, _)| known == key))
                    .map(|(key, value)| SettingRow {
                        key: key.clone(),
                        label: key.clone(),
                        description: "custom agent override".to_string(),
                        value: Some(value.clone()),
                        custom: true,
                    })
                    .collect()
            })
            .unwrap_or_default();
        custom.sort_by(|left, right| left.key.cmp(&right.key));
        rows.extend(custom);
        rows
    }

    fn open_setting_form(&mut self, row: Option<&SettingRow>, add: bool) {
        let form = if add {
            JsonForm {
                kind: JsonFormKind::Setting,
                agent: None,
                key: String::new(),
                key_editable: true,
                value: String::new(),
                field: 0,
                original_key: None,
            }
        } else if let Some(row) = row {
            let existing = row.value.is_some();
            JsonForm {
                kind: JsonFormKind::Setting,
                agent: None,
                key: row.key.clone(),
                key_editable: row.custom,
                value: row
                    .value
                    .as_ref()
                    .map(format_json_value)
                    .unwrap_or_default(),
                field: 1,
                original_key: existing.then(|| row.key.clone()),
            }
        } else {
            return;
        };
        self.json_form = Some(form);
        self.mode = Mode::SettingForm;
    }

    fn open_agent_setting_form(&mut self, agent: &str, row: Option<&SettingRow>, add: bool) {
        let form = if add {
            JsonForm {
                kind: JsonFormKind::Agent,
                agent: Some(agent.to_string()),
                key: String::new(),
                key_editable: true,
                value: String::new(),
                field: 0,
                original_key: None,
            }
        } else if let Some(row) = row {
            let existing = row.value.is_some();
            JsonForm {
                kind: JsonFormKind::Agent,
                agent: Some(agent.to_string()),
                key: row.key.clone(),
                key_editable: row.custom,
                value: row
                    .value
                    .as_ref()
                    .map(format_json_value)
                    .unwrap_or_default(),
                field: 1,
                original_key: existing.then(|| row.key.clone()),
            }
        } else {
            return;
        };
        self.json_form = Some(form);
        self.mode = Mode::AgentSettingsForm;
    }

    fn submit_json_form(&mut self) {
        let Some(form) = self.json_form.clone() else {
            self.mode = Mode::Normal;
            return;
        };
        let key = form.key.trim().to_string();
        if key.is_empty() {
            self.status = "key cannot be empty".to_string();
            return;
        }
        let value_text = form.value.trim();
        if value_text.is_empty() && form.original_key.is_none() {
            self.status = "value cannot be empty".to_string();
            return;
        }
        let parsed = if value_text.is_empty() {
            None
        } else {
            match parse_json_value(&form.value) {
                Ok(value) => Some(value),
                Err(err) => {
                    self.status = err;
                    return;
                }
            }
        };
        match form.kind {
            JsonFormKind::Setting => {
                if let Some(original) = &form.original_key {
                    if parsed.is_none() || original != &key {
                        remove_setting_path(&mut self.profile.settings, original);
                    }
                }
                match parsed {
                    Some(value) => {
                        match set_setting_path(&mut self.profile.settings, &key, value) {
                            Ok(()) => self.status = format!("setting {key} set"),
                            Err(err) => {
                                self.status = err;
                                return;
                            }
                        }
                    }
                    None => self.status = format!("setting {key} inherited"),
                }
                self.dirty = true;
                self.json_form = None;
                self.mode = Mode::Settings;
                let rows = self.setting_rows();
                self.setting_cursor = rows
                    .iter()
                    .position(|row| key == row.key || key.starts_with(&format!("{}.", row.key)))
                    .unwrap_or(0);
            }
            JsonFormKind::Agent => {
                let Some(agent) = form.agent.clone() else {
                    self.json_form = None;
                    self.mode = Mode::Normal;
                    return;
                };
                let remove_agent = {
                    let entry = self
                        .profile
                        .agents
                        .entry(agent.clone())
                        .or_insert_with(|| serde_json::Value::Object(serde_json::Map::new()));
                    let serde_json::Value::Object(map) = entry else {
                        self.status = format!("agent {agent} override is not an object");
                        return;
                    };
                    if let Some(original) = &form.original_key {
                        if parsed.is_none() || original != &key {
                            remove_setting_path(map, original);
                        }
                    }
                    match parsed {
                        Some(value) => match set_setting_path(map, &key, value) {
                            Ok(()) => self.status = format!("{agent} {key} set"),
                            Err(err) => {
                                self.status = err;
                                return;
                            }
                        },
                        None => self.status = format!("{agent} {key} inherited"),
                    }
                    map.is_empty()
                };
                if remove_agent {
                    self.profile.agents.remove(&agent);
                }
                self.dirty = true;
                self.json_form = None;
                self.mode = Mode::AgentSettings;
                let rows = self.agent_setting_rows(&agent);
                self.agent_setting_cursor = rows
                    .iter()
                    .position(|row| key == row.key || key.starts_with(&format!("{}.", row.key)))
                    .unwrap_or(0);
            }
        }
    }

    fn save(&mut self) -> Result<()> {
        let running = self.core.running_for(&self.profile_id)?.is_some();
        let mode = if running {
            ApplyMode::Live
        } else {
            ApplyMode::Full
        };
        let report = self
            .core
            .apply_profile(&self.profile_id, &self.profile, mode)?;
        self.dirty = false;
        self.status = format!(
            "saved {}: {} changes{}",
            self.profile_id,
            report.changed.len(),
            if running { " (live)" } else { "" }
        );
        Ok(())
    }

    fn switch_profile(&mut self) {
        let _ = self.switch_profile_to(self.profile_cursor);
    }

    fn switch_profile_to(&mut self, index: usize) -> Result<()> {
        if self.dirty {
            self.save()?;
        }
        let Some(summary) = self.profiles.get(index) else {
            return Ok(());
        };
        self.profile = self.core.profile(&summary.id)?;
        self.inventory = self.core.inventory_for(&summary.id)?;
        self.profile_id = summary.id.clone();
        self.profile_cursor = index;
        self.dirty = false;
        self.selected = 0;
        self.list_offset = 0;
        self.filter.clear();
        self.overlay_cursor = 0;
        self.overlay_top = 0;
        self.refresh_plugin_injects();
        self.refresh_overlay();
        self.status.clear();
        Ok(())
    }

    fn handle(&mut self, code: KeyCode) -> Result<Action> {
        if matches!(
            self.mode,
            Mode::Normal
                | Mode::Settings
                | Mode::AgentSettings
                | Mode::Overlay
                | Mode::Permissions
                | Mode::Harness
        ) {
            match code {
                KeyCode::Tab => {
                    self.cycle_page(true);
                    return Ok(Action::None);
                }
                KeyCode::BackTab => {
                    self.cycle_page(false);
                    return Ok(Action::None);
                }
                KeyCode::Left | KeyCode::Right if self.mode != Mode::Normal => {
                    self.cycle_page(code == KeyCode::Right);
                    return Ok(Action::None);
                }
                _ => {}
            }
        }
        match self.mode {
            Mode::Overlay => {
                let len = self.overlay_entries.len();
                match code {
                    KeyCode::Esc | KeyCode::Char('q') => self.mode = Mode::Normal,
                    KeyCode::Up | KeyCode::Char('k') => {
                        self.overlay_cursor = self.overlay_cursor.saturating_sub(1);
                    }
                    KeyCode::Down | KeyCode::Char('j') => {
                        if self.overlay_cursor + 1 < len {
                            self.overlay_cursor += 1;
                        }
                    }
                    KeyCode::Enter | KeyCode::Char('v') => self.open_overlay_source(),
                    KeyCode::Char('e') => {
                        if let Some(entry) = self.overlay_entries.get(self.overlay_cursor).cloned()
                        {
                            match overlay_edit_path(&entry) {
                                Some(path) => return Ok(Action::Edit(path)),
                                None => {
                                    self.status = format!(
                                        "no editable file for overlay {} {}",
                                        entry.kind.singular(),
                                        entry.id
                                    )
                                }
                            }
                        }
                    }
                    KeyCode::Char('u') => {
                        if let Some(entry) = self.overlay_entries.get(self.overlay_cursor).cloned()
                        {
                            match harnesser_opencode::overlay::update(
                                self.core,
                                &self.profile_id,
                                Some(entry.kind),
                                Some(&entry.id),
                            ) {
                                Ok(updated) if !updated.is_empty() => {
                                    match self.apply_overlay_change() {
                                        Ok(()) => {
                                            self.refresh_overlay();
                                            self.overlay_cursor = self
                                                .overlay_entries
                                                .iter()
                                                .position(|item| {
                                                    item.kind == entry.kind && item.id == entry.id
                                                })
                                                .unwrap_or(0);
                                            self.status = format!(
                                                "updated overlay {} {}",
                                                entry.kind.singular(),
                                                entry.id
                                            );
                                        }
                                        Err(err) => self.status = err.to_string(),
                                    }
                                }
                                Ok(_) => {
                                    self.status = format!(
                                        "overlay {} {} has no refreshable source",
                                        entry.kind.singular(),
                                        entry.id
                                    )
                                }
                                Err(err) => self.status = err.to_string(),
                            }
                        }
                    }
                    KeyCode::Char('x') => {
                        if let Some(entry) = self.overlay_entries.get(self.overlay_cursor).cloned()
                        {
                            self.pending_overlay_remove = Some((entry.kind, entry.id));
                            self.pending_remove = None;
                            self.pending_remove_return = Mode::Overlay;
                            self.mode = Mode::ConfirmRemove;
                        }
                    }
                    KeyCode::Char('I') => self.open_install_form(Mode::Overlay),
                    KeyCode::Char('s') => match self.apply_overlay_change() {
                        Ok(()) => self.status = "profile applied".to_string(),
                        Err(err) => self.status = err.to_string(),
                    },
                    KeyCode::Char('?') => self.mode = Mode::Help,
                    _ => {}
                }
                return Ok(Action::None);
            }
            Mode::InstallOverlay => {
                let Some(form) = self.install_form.as_mut() else {
                    self.mode = Mode::Normal;
                    return Ok(Action::None);
                };
                match code {
                    KeyCode::Esc => {
                        let return_to = form.return_to;
                        self.install_form = None;
                        self.mode = return_to;
                    }
                    KeyCode::Enter => self.submit_install_form(),
                    KeyCode::Tab | KeyCode::Down | KeyCode::Char('j') => {
                        form.field = (form.field + 1) % 4;
                    }
                    KeyCode::BackTab | KeyCode::Up | KeyCode::Char('k') => {
                        form.field = (form.field + 3) % 4;
                    }
                    KeyCode::Left => match form.field {
                        0 => {
                            form.kind = (form.kind + INSTALL_KINDS.len() - 1) % INSTALL_KINDS.len();
                        }
                        3 => form.replace = !form.replace,
                        _ => {}
                    },
                    KeyCode::Right => match form.field {
                        0 => form.kind = (form.kind + 1) % INSTALL_KINDS.len(),
                        3 => form.replace = !form.replace,
                        _ => {}
                    },
                    KeyCode::Backspace => match form.field {
                        1 => {
                            form.source.pop();
                        }
                        2 => {
                            form.name.pop();
                        }
                        _ => {}
                    },
                    KeyCode::Char(' ') if form.field == 0 => {
                        form.kind = (form.kind + 1) % INSTALL_KINDS.len();
                    }
                    KeyCode::Char(' ') if form.field == 3 => {
                        form.replace = !form.replace;
                    }
                    KeyCode::Char(ch) if !ch.is_control() => match form.field {
                        1 => form.source.push(ch),
                        2 => form.name.push(ch),
                        _ => {}
                    },
                    _ => {}
                }
                return Ok(Action::None);
            }
            Mode::NewProfile => {
                match code {
                    KeyCode::Esc => self.mode = Mode::Normal,
                    KeyCode::Enter => self.create_profile(),
                    KeyCode::Backspace => {
                        self.new_name.pop();
                    }
                    KeyCode::Char(ch) if !ch.is_control() => self.new_name.push(ch),
                    _ => {}
                }
                return Ok(Action::None);
            }
            Mode::Harness => {
                let entries = self.harness_entries();
                match code {
                    KeyCode::Esc | KeyCode::Char('q') => self.mode = Mode::Normal,
                    KeyCode::Up => {
                        self.harness_cursor = self.harness_cursor.saturating_sub(1);
                    }
                    KeyCode::Down => {
                        if self.harness_cursor + 1 < entries.len() {
                            self.harness_cursor += 1;
                        }
                    }
                    KeyCode::Enter | KeyCode::Char('e') => {
                        if let Some(entry) = entries.get(self.harness_cursor) {
                            if let Some(path) = &entry.path {
                                return Ok(Action::Edit(path.clone()));
                            }
                            self.open_built_in_prompt(entry.name == "Full prompt assembly");
                        }
                    }
                    KeyCode::Char('v') => {
                        if let Some(entry) = entries.get(self.harness_cursor).cloned() {
                            if let Some(path) = &entry.path {
                                self.open_source_path(path);
                            } else if entry.name == "Base system prompt"
                                || entry.name == "Full prompt assembly"
                            {
                                self.open_built_in_prompt(entry.name == "Full prompt assembly");
                            }
                        }
                    }
                    KeyCode::Char('V') => {
                        self.verify_assembly();
                    }
                    _ => {}
                }
                return Ok(Action::None);
            }
            Mode::Permissions => {
                let rows = self.permission_rows();
                match code {
                    KeyCode::Esc | KeyCode::Char('q') => self.mode = Mode::Normal,
                    KeyCode::Up | KeyCode::Char('k') => {
                        self.permission_cursor = self.permission_cursor.saturating_sub(1);
                    }
                    KeyCode::Down | KeyCode::Char('j') => {
                        if self.permission_cursor + 1 < rows.len() {
                            self.permission_cursor += 1;
                        }
                    }
                    KeyCode::Char(' ') | KeyCode::Enter => self.cycle_permission(),
                    KeyCode::Char('a') => self.open_permission_form_add(),
                    KeyCode::Char('e') => self.open_permission_form_edit(),
                    KeyCode::Char('x') => self.delete_permission_row(),
                    KeyCode::Char('r') => {
                        self.profile.reset_permissions();
                        self.dirty = true;
                        self.status = "all profile permission rules cleared".to_string();
                    }
                    KeyCode::Char('s') => {
                        if let Err(err) = self.save() {
                            self.status = err.to_string();
                        }
                    }
                    _ => {}
                }
                return Ok(Action::None);
            }
            Mode::PermissionForm => {
                let Some(form) = self.permission_form.as_mut() else {
                    self.mode = Mode::Permissions;
                    return Ok(Action::None);
                };
                match code {
                    KeyCode::Esc => {
                        self.permission_form = None;
                        self.mode = Mode::Permissions;
                    }
                    KeyCode::Enter => self.submit_permission_form(),
                    KeyCode::Tab | KeyCode::Down | KeyCode::Char('j') => {
                        form.field = (form.field + 1) % 3;
                    }
                    KeyCode::BackTab | KeyCode::Up | KeyCode::Char('k') => {
                        form.field = (form.field + 2) % 3;
                    }
                    KeyCode::Backspace => match form.field {
                        0 => {
                            form.action.pop();
                        }
                        1 => {
                            form.resource.pop();
                        }
                        _ => {}
                    },
                    KeyCode::Char(' ') if form.field == 2 => {
                        form.effect = Self::next_effect(form.effect);
                    }
                    KeyCode::Left if form.field == 2 => {
                        form.effect = match form.effect {
                            PermissionEffect::Allow => PermissionEffect::Deny,
                            PermissionEffect::Ask => PermissionEffect::Allow,
                            PermissionEffect::Deny => PermissionEffect::Ask,
                        };
                    }
                    KeyCode::Right if form.field == 2 => {
                        form.effect = Self::next_effect(form.effect);
                    }
                    KeyCode::Char(ch) if !ch.is_control() => match form.field {
                        0 => form.action.push(ch),
                        1 => form.resource.push(ch),
                        _ => {}
                    },
                    _ => {}
                }
                return Ok(Action::None);
            }
            Mode::Settings => {
                let rows = self.setting_rows();
                match code {
                    KeyCode::Esc | KeyCode::Char('q') => self.mode = Mode::Normal,
                    KeyCode::Up | KeyCode::Char('k') => {
                        self.setting_cursor = self.setting_cursor.saturating_sub(1);
                    }
                    KeyCode::Down | KeyCode::Char('j') => {
                        if self.setting_cursor + 1 < rows.len() {
                            self.setting_cursor += 1;
                        }
                    }
                    KeyCode::Enter | KeyCode::Char('e') => {
                        if let Some(row) = rows.get(self.setting_cursor).cloned() {
                            self.open_setting_form(Some(&row), false);
                        }
                    }
                    KeyCode::Char('a') => self.open_setting_form(None, true),
                    KeyCode::Char('x') => {
                        if let Some(row) = rows.get(self.setting_cursor).cloned() {
                            if self.profile.settings.remove(&row.key).is_some() {
                                self.dirty = true;
                                self.status = format!("setting {} inherited", row.key);
                            } else {
                                self.status = format!("{} has no override", row.key);
                            }
                        }
                    }
                    KeyCode::Char('s') => {
                        if let Err(err) = self.save() {
                            self.status = err.to_string();
                        }
                    }
                    _ => {}
                }
                return Ok(Action::None);
            }
            Mode::AgentSettings => {
                let Some(agent) = self.agent_setting_id.clone() else {
                    self.mode = Mode::Normal;
                    return Ok(Action::None);
                };
                let rows = self.agent_setting_rows(&agent);
                match code {
                    KeyCode::Esc | KeyCode::Char('q') => self.mode = Mode::Normal,
                    KeyCode::Up | KeyCode::Char('k') => {
                        self.agent_setting_cursor = self.agent_setting_cursor.saturating_sub(1);
                    }
                    KeyCode::Down | KeyCode::Char('j') => {
                        if self.agent_setting_cursor + 1 < rows.len() {
                            self.agent_setting_cursor += 1;
                        }
                    }
                    KeyCode::Enter | KeyCode::Char('e') => {
                        if let Some(row) = rows.get(self.agent_setting_cursor).cloned() {
                            self.open_agent_setting_form(&agent, Some(&row), false);
                        }
                    }
                    KeyCode::Char('a') => self.open_agent_setting_form(&agent, None, true),
                    KeyCode::Char('x') => {
                        if let Some(row) = rows.get(self.agent_setting_cursor).cloned() {
                            let mut empty = false;
                            let removed = match self.profile.agents.get_mut(&agent) {
                                Some(serde_json::Value::Object(map)) => {
                                    let removed = map.remove(&row.key).is_some();
                                    empty = map.is_empty();
                                    removed
                                }
                                _ => false,
                            };
                            if removed {
                                if empty {
                                    self.profile.agents.remove(&agent);
                                }
                                self.dirty = true;
                                self.status = format!("{agent} {} inherited", row.key);
                            } else {
                                self.status = format!("{agent} {} has no override", row.key);
                            }
                        }
                    }
                    KeyCode::Char('s') => {
                        if let Err(err) = self.save() {
                            self.status = err.to_string();
                        }
                    }
                    _ => {}
                }
                return Ok(Action::None);
            }
            Mode::SettingForm | Mode::AgentSettingsForm => {
                let Some(form) = self.json_form.as_mut() else {
                    self.mode = Mode::Normal;
                    return Ok(Action::None);
                };
                match code {
                    KeyCode::Esc => {
                        let parent = match form.kind {
                            JsonFormKind::Setting => Mode::Settings,
                            JsonFormKind::Agent => Mode::AgentSettings,
                        };
                        self.json_form = None;
                        self.mode = parent;
                    }
                    KeyCode::Enter => self.submit_json_form(),
                    KeyCode::Tab
                    | KeyCode::Down
                    | KeyCode::Char('j')
                    | KeyCode::BackTab
                    | KeyCode::Up
                    | KeyCode::Char('k') => {
                        if form.key_editable {
                            form.field = (form.field + 1) % 2;
                        } else {
                            form.field = 1;
                        }
                    }
                    KeyCode::Backspace => match form.field {
                        0 => {
                            form.key.pop();
                        }
                        _ => {
                            form.value.pop();
                        }
                    },
                    KeyCode::Char(ch) if !ch.is_control() => match form.field {
                        0 => form.key.push(ch),
                        _ => form.value.push(ch),
                    },
                    _ => {}
                }
                return Ok(Action::None);
            }
            Mode::RenameProfile => {
                match code {
                    KeyCode::Esc => self.mode = Mode::Normal,
                    KeyCode::Enter => self.rename_profile(),
                    KeyCode::Backspace => {
                        self.rename_name.pop();
                    }
                    KeyCode::Char(ch) if !ch.is_control() => self.rename_name.push(ch),
                    _ => {}
                }
                return Ok(Action::None);
            }
            Mode::ConfirmClone => {
                match code {
                    KeyCode::Char('y') => {
                        if let Some(id) = self.pending_clone.take() {
                            let run = std::sync::Arc::new(std::sync::Mutex::new(CloneRun {
                                message: "cloning [░░░░░░░░░░░░░░░░░░░░░░░░] …".to_string(),
                                finished: false,
                                error: None,
                                tool: Some(id.clone()),
                                tick: 0,
                            }));
                            let cancel =
                                std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
                            let thread_run = run.clone();
                            let thread_cancel = cancel.clone();
                            std::thread::spawn(move || {
                                let mut report = |line: String| {
                                    if let Ok(mut state) = thread_run.lock() {
                                        let pct = line.split_whitespace().rev().find_map(|token| {
                                            token
                                                .strip_suffix('%')
                                                .and_then(|number| number.parse::<usize>().ok())
                                        });
                                        let bar = |filled: usize, dot: Option<usize>| {
                                            let cells: String = (0..24)
                                                .map(|cell| {
                                                    if Some(cell) == dot {
                                                        '·'
                                                    } else if cell < filled {
                                                        '▓'
                                                    } else {
                                                        '░'
                                                    }
                                                })
                                                .collect();
                                            format!("[{cells}]")
                                        };
                                        state.tick += 1;
                                        state.message = match pct {
                                            Some(pct) => format!(
                                                "cloning {} {}%",
                                                bar(pct * 24 / 100, None),
                                                pct.min(100)
                                            ),
                                            None => {
                                                let dot = state.tick % 24;
                                                format!("cloning {} …", bar(0, Some(dot)))
                                            }
                                        };
                                    }
                                };
                                let result = harnesser_opencode::implsrc::clone_upstream_with(
                                    &mut report,
                                    &thread_cancel,
                                );
                                if let Ok(mut state) = thread_run.lock() {
                                    state.finished = true;
                                    state.error = result.err();
                                }
                            });
                            self.clone_run = Some(run);
                            self.clone_cancel = Some(cancel);
                            self.mode = Mode::Normal;
                        }
                    }
                    KeyCode::Char('n') | KeyCode::Esc | KeyCode::Char('q') => {
                        self.pending_clone = None;
                        self.mode = Mode::Normal;
                        self.status =
                            "clone cancelled; the implementation stays opaque".to_string();
                    }
                    _ => {}
                }
                return Ok(Action::None);
            }
            Mode::ConfirmDeleteProfile => {
                match code {
                    KeyCode::Char('y') => self.delete_profile(),
                    KeyCode::Char('n') | KeyCode::Esc | KeyCode::Char('q') => {
                        self.delete_target.clear();
                        self.mode = Mode::Normal;
                        self.status = "delete cancelled".to_string();
                    }
                    _ => {}
                }
                return Ok(Action::None);
            }
            Mode::Help | Mode::Doctor | Mode::Warnings => {
                self.mode = Mode::Normal;
                return Ok(Action::None);
            }
            Mode::ConfirmRemove => {
                match code {
                    KeyCode::Char('y') => self.remove_pending(),
                    KeyCode::Char('n') | KeyCode::Esc | KeyCode::Char('q') => {
                        self.pending_remove = None;
                        self.pending_overlay_remove = None;
                        self.mode = self.pending_remove_return;
                        self.status = "removal cancelled".to_string();
                    }
                    _ => {}
                }
                return Ok(Action::None);
            }
            Mode::Palette => {
                match code {
                    KeyCode::Esc => self.mode = Mode::Normal,
                    KeyCode::Up => {
                        self.palette_cursor = self.palette_cursor.saturating_sub(1);
                    }
                    KeyCode::Down => {
                        if self.palette_cursor + 1 < self.palette_actions().len() {
                            self.palette_cursor += 1;
                        }
                    }
                    KeyCode::Backspace => {
                        self.palette_filter.pop();
                        self.palette_cursor = 0;
                    }
                    KeyCode::Char(ch) => {
                        self.palette_filter.push(ch);
                        self.palette_cursor = 0;
                    }
                    KeyCode::Enter => {
                        let actions = self.palette_actions();
                        if let Some(action) = actions.get(self.palette_cursor).copied() {
                            return self.run_palette(action);
                        }
                    }
                    _ => {}
                }
                return Ok(Action::None);
            }
            Mode::Themes => {
                match code {
                    KeyCode::Esc | KeyCode::Char('q') => self.mode = Mode::Normal,
                    KeyCode::Up => {
                        self.theme_cursor = self.theme_cursor.saturating_sub(1);
                    }
                    KeyCode::Down => {
                        if self.theme_cursor + 1 < theme::ALL.len() {
                            self.theme_cursor += 1;
                        }
                    }
                    KeyCode::Enter => {
                        let selected = &theme::ALL[self.theme_cursor];
                        self.theme = selected;
                        match theme::save(&self.core.roots().config_dir, selected.name) {
                            Ok(()) => {
                                self.status = format!("theme {}", selected.label);
                                self.mode = Mode::Normal;
                            }
                            Err(err) => self.status = err.to_string(),
                        }
                    }
                    _ => {}
                }
                return Ok(Action::None);
            }
            Mode::Source => {
                let Some(view) = self.source.as_mut() else {
                    self.mode = Mode::Normal;
                    return Ok(Action::None);
                };
                match code {
                    KeyCode::Char('e') => {
                        if let Some(file) = view.files.get(view.index).cloned() {
                            return Ok(Action::Edit(file));
                        }
                        self.status = "no source file to edit".to_string();
                    }
                    KeyCode::Esc | KeyCode::Char('q') | KeyCode::Char('v') => {
                        self.source = None;
                        self.mode = Mode::Normal;
                    }
                    KeyCode::Down | KeyCode::Char('j') => {
                        view.scroll = view.scroll.saturating_add(1);
                    }
                    KeyCode::Up | KeyCode::Char('k') => {
                        view.scroll = view.scroll.saturating_sub(1);
                    }
                    KeyCode::PageDown | KeyCode::Char(' ') => {
                        view.scroll = view.scroll.saturating_add(10);
                    }
                    KeyCode::PageUp | KeyCode::Char('b') => {
                        view.scroll = view.scroll.saturating_sub(10);
                    }
                    KeyCode::Char('g') => view.scroll = 0,
                    KeyCode::Char('G') => view.scroll = view.lines.len().saturating_sub(1),
                    KeyCode::Right | KeyCode::Char(']') if !view.files.is_empty() => {
                        view.index = (view.index + 1) % view.files.len();
                        view.load();
                    }
                    KeyCode::Left | KeyCode::Char('[') if !view.files.is_empty() => {
                        view.index = (view.index + view.files.len() - 1) % view.files.len();
                        view.load();
                    }
                    _ => {}
                }
                return Ok(Action::None);
            }
            Mode::Filter => {
                match code {
                    KeyCode::Esc => {
                        self.filter.clear();
                        self.mode = Mode::Normal;
                    }
                    KeyCode::Enter => {
                        if !self.filter.is_empty() {
                            if let Some(item) = self.selected_item().cloned() {
                                self.jump_to_item(&item);
                            } else {
                                self.mode = Mode::Normal;
                            }
                        } else {
                            self.mode = Mode::Normal;
                        }
                    }
                    KeyCode::Backspace => {
                        self.filter.pop();
                    }
                    KeyCode::Char(ch) => self.filter.push(ch),
                    _ => {}
                }
                self.selected = 0;
                return Ok(Action::None);
            }
            Mode::Normal => {}
        }
        match code {
            KeyCode::Char(ch @ '1'..='9') => {
                let index = ch as usize - '1' as usize;
                if index < self.profiles.len() {
                    if let Err(err) = self.switch_profile_to(index) {
                        self.status = err.to_string();
                    }
                }
                Ok(Action::None)
            }
            KeyCode::Char('p') => {
                if !self.profiles.is_empty() {
                    let next = (self.profile_cursor + 1) % self.profiles.len();
                    if let Err(err) = self.switch_profile_to(next) {
                        self.status = err.to_string();
                    }
                }
                Ok(Action::None)
            }
            KeyCode::Char('P') => {
                if !self.profiles.is_empty() {
                    let prev =
                        (self.profile_cursor + self.profiles.len() - 1) % self.profiles.len();
                    if let Err(err) = self.switch_profile_to(prev) {
                        self.status = err.to_string();
                    }
                }
                Ok(Action::None)
            }
            KeyCode::Char('n') => {
                self.open_new_profile();
                Ok(Action::None)
            }
            KeyCode::Char('r') => {
                self.open_rename_profile();
                Ok(Action::None)
            }
            KeyCode::Char('H') => {
                self.go_page(Page::Prompt);
                Ok(Action::None)
            }
            KeyCode::Char('o') => {
                self.go_page(Page::Overlay);
                Ok(Action::None)
            }
            KeyCode::Char('I') => {
                self.open_install_form(Mode::Normal);
                Ok(Action::None)
            }
            KeyCode::Char('S') => {
                self.mode = Mode::Settings;
                self.setting_cursor = 0;
                self.setting_top = 0;
                Ok(Action::None)
            }
            KeyCode::Char('c') => {
                match self
                    .selected_item()
                    .filter(|item| item.kind == ItemKind::Agent)
                    .map(|item| item.id.clone())
                {
                    Some(agent) => {
                        self.agent_setting_id = Some(agent);
                        self.agent_setting_cursor = 0;
                        self.agent_setting_top = 0;
                        self.mode = Mode::AgentSettings;
                    }
                    None => self.status = "select an agent to configure".to_string(),
                }
                Ok(Action::None)
            }
            KeyCode::Char('a') => {
                self.mode = Mode::Permissions;
                self.permission_cursor = 0;
                self.permission_top = 0;
                Ok(Action::None)
            }
            KeyCode::Char('X') => {
                self.open_delete_profile();
                Ok(Action::None)
            }
            KeyCode::Char('E') => {
                let path = self
                    .core
                    .roots()
                    .profiles_dir
                    .join(format!("{}.json", self.profile_id));
                Ok(Action::Edit(path))
            }
            KeyCode::Char('q') => {
                if self.dirty && !self.quit_armed {
                    self.quit_armed = true;
                    self.status = "unsaved changes; q again to quit, s saves".to_string();
                    Ok(Action::None)
                } else {
                    Ok(Action::Quit)
                }
            }
            KeyCode::Char('?') => {
                self.mode = Mode::Help;
                Ok(Action::None)
            }
            KeyCode::Char('/') => {
                self.mode = Mode::Filter;
                self.filter.clear();
                Ok(Action::None)
            }
            KeyCode::Char('s') => {
                if let Err(err) = self.save() {
                    self.status = err.to_string();
                }
                Ok(Action::None)
            }
            KeyCode::Char('l') => {
                if let Err(err) = self.save() {
                    self.status = err.to_string();
                    return Ok(Action::None);
                }
                Ok(Action::Launch)
            }
            KeyCode::Char('v') => {
                self.open_source();
                Ok(Action::None)
            }
            KeyCode::Char(':') => {
                self.open_palette();
                Ok(Action::None)
            }
            KeyCode::Char('w') => {
                if self.inventory.warnings.is_empty() {
                    self.status = "no warnings".to_string();
                } else {
                    self.mode = Mode::Warnings;
                }
                Ok(Action::None)
            }
            KeyCode::Char('t') => {
                self.mode = Mode::Themes;
                self.theme_cursor = theme::ALL
                    .iter()
                    .position(|entry| entry.name == self.theme.name)
                    .unwrap_or(0);
                Ok(Action::None)
            }
            KeyCode::Char('e') => {
                if let Some(item) = self
                    .selected_item()
                    .filter(|item| item.kind == ItemKind::Plugin)
                    .cloned()
                {
                    match plugin_code_file(&item) {
                        Some(path) => return Ok(Action::Edit(path)),
                        None => {
                            self.status = format!("no code file found for {}", item.name);
                            return Ok(Action::None);
                        }
                    }
                }
                match self.edit_target() {
                    Some(path) => Ok(Action::Edit(path)),
                    None => {
                        self.status = "no local source or config to edit for this item".to_string();
                        Ok(Action::None)
                    }
                }
            }
            KeyCode::Char('i') => {
                let plugin = self
                    .selected_item()
                    .filter(|item| item.kind == ItemKind::Plugin)
                    .map(|item| item.name.clone());
                match plugin {
                    Some(name) => {
                        match harnesser_opencode::packages::pin_profile(
                            self.core,
                            &self.profile_id,
                            Some(&name),
                        ) {
                            Ok(messages) => match self.sync_plugins_from_disk() {
                                Ok(()) => {
                                    if let Err(err) = self.save() {
                                        self.status = err.to_string();
                                    } else {
                                        self.reload();
                                        // Keep the cursor on the plugin we just pinned.
                                        if let Some(index) = self.items().iter().position(|item| {
                                            item.kind == ItemKind::Plugin && item.name == name
                                        }) {
                                            self.selected = index;
                                        }
                                        self.status = messages.join(" · ");
                                    }
                                }
                                Err(err) => self.status = err.to_string(),
                            },
                            Err(err) => self.status = err.to_string(),
                        }
                    }
                    None => self.status = "select a plugin to pin".to_string(),
                }
                Ok(Action::None)
            }
            KeyCode::Char('u') => {
                let plugin = self
                    .selected_item()
                    .filter(|item| item.kind == ItemKind::Plugin)
                    .map(|item| item.name.clone());
                match plugin {
                    Some(name) => {
                        let mut profile = match self.core.profile(&self.profile_id) {
                            Ok(profile) => profile,
                            Err(err) => {
                                self.status = err.to_string();
                                return Ok(Action::None);
                            }
                        };
                        let before = profile.plugins.len();
                        profile.plugins.retain(|pin| pin.name != name);
                        if profile.plugins.len() == before {
                            self.status = format!("{name} is not pinned");
                        } else {
                            if let Err(err) = self.core.save_profile(&self.profile_id, &profile) {
                                self.status = err.to_string();
                            } else {
                                self.profile.plugins = profile.plugins;
                                if let Err(err) = self.save() {
                                    self.status = err.to_string();
                                } else {
                                    self.reload();
                                    self.status =
                                        format!("{name} unpinned; follows installed version");
                                }
                            }
                        }
                    }
                    None => self.status = "select a plugin to unpin".to_string(),
                }
                Ok(Action::None)
            }
            KeyCode::Char('x') => {
                self.request_remove_selected();
                Ok(Action::None)
            }
            KeyCode::Char('d') => {
                self.run_doctor();
                Ok(Action::None)
            }
            KeyCode::Char(' ') | KeyCode::Enter => {
                self.toggle();
                Ok(Action::None)
            }
            KeyCode::Right | KeyCode::Left => {
                // Arrows switch sections, skipping empty ones so focus never
                // lands on a blank pane.
                let total = ItemKind::ALL.len() + 1;
                let step = if code == KeyCode::Right { 1 } else { total - 1 };
                for offset in 1..=total {
                    let candidate = (self.category + offset * step) % total;
                    let populated =
                        candidate == 0 || self.inventory.count(ItemKind::ALL[candidate - 1]) > 0;
                    if populated {
                        self.category = candidate;
                        self.selected = 0;
                        self.list_offset = 0;
                        break;
                    }
                }
                Ok(Action::None)
            }
            KeyCode::Down | KeyCode::Up => {
                // Move through the visible rows, so grouped sections (e.g.
                // plugins split into injecting/infrastructure) stay in order.
                let rows = self.body_rows_vec();
                let entries: Vec<usize> = rows
                    .iter()
                    .filter_map(|row| match row {
                        BodyRow::Item(index) => Some(*index),
                        _ => None,
                    })
                    .collect();
                let position = entries.iter().position(|index| *index == self.selected);
                let next = match (code, position) {
                    (KeyCode::Down, Some(position)) => entries.get(position + 1).copied(),
                    (KeyCode::Up, Some(position)) => position
                        .checked_sub(1)
                        .and_then(|previous| entries.get(previous).copied()),
                    (KeyCode::Down, None) => entries.first().copied(),
                    (KeyCode::Up, None) => None,
                    _ => None,
                };
                if let Some(index) = next {
                    self.selected = index;
                }
                Ok(Action::None)
            }
            KeyCode::Esc => {
                if let Some(cancel) = &self.clone_cancel {
                    cancel.store(true, std::sync::atomic::Ordering::Relaxed);
                    self.status = "cancelling the clone…".to_string();
                    return Ok(Action::None);
                }
                if !self.filter.is_empty() {
                    self.filter.clear();
                }
                self.quit_armed = false;
                Ok(Action::None)
            }
            _ => Ok(Action::None),
        }
    }
    fn render(&mut self, frame: &mut ratatui::Frame<'_>) {
        let t = self.theme;
        let full = frame.area();
        frame.render_widget(
            Block::default().style(Style::default().bg(t.bg).fg(t.text)),
            full,
        );
        let area = inner_area(full);
        let warnings = self.inventory.warnings.len();
        let v = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(1), // header
                Constraint::Length(1), // filter row, blank when idle
                Constraint::Min(6),    // body
                Constraint::Length(1), // breathing room above the footer
                Constraint::Length(2), // key hints and status
            ])
            .split(area);

        // r0 - workspace header: brand and page tabs.
        let version = env!("CARGO_PKG_VERSION");
        let active_page = self.active_page();
        let mut header = vec![
            Span::styled(
                " harn",
                Style::default().fg(t.accent).add_modifier(Modifier::BOLD),
            ),
            Span::styled(format!(" {version}"), Style::default().fg(t.muted)),
            Span::styled("  │ ", Style::default().fg(t.border)),
        ];
        self.layout.pages = v[0];
        self.page_hits.clear();
        let mut page_x = v[0].x + format!(" harn {version}  │ ").chars().count() as u16;
        for (page, label) in PAGES {
            let text = format!(" {label} ");
            let width = text.chars().count() as u16;
            self.page_hits.push((page_x, page_x + width, *page));
            if *page == active_page {
                header.push(Span::styled(
                    text,
                    Style::default()
                        .fg(t.bg)
                        .bg(t.accent)
                        .add_modifier(Modifier::BOLD),
                ));
            } else {
                header.push(Span::styled(text, Style::default().fg(t.muted)));
            }
            page_x += width;
        }
        frame.render_widget(Paragraph::new(Line::from(header)), v[0]);

        // r1 - context bar: asset section tabs, filter input, or page breadcrumb.
        self.layout.tabs = v[1];
        self.kind_tabs = v[1];
        self.tab_hits.clear();
        if self.mode == Mode::Filter || !self.filter.is_empty() {
            let items_now = self.items();
            frame.render_widget(
                Paragraph::new(Line::from(vec![
                    Span::styled(" ▸ ", Style::default().fg(t.accent)),
                    Span::styled(
                        self.filter.clone(),
                        Style::default().fg(t.text).add_modifier(Modifier::BOLD),
                    ),
                    Span::styled("█", Style::default().fg(t.accent)),
                    Span::styled("   esc clears", Style::default().fg(t.border)),
                ])),
                v[1],
            );
            frame.render_widget(
                Paragraph::new(Line::from(vec![
                    Span::styled("match ", Style::default().fg(t.muted)),
                    Span::styled(
                        format!("{}/{}", items_now.len(), self.inventory.items.len()),
                        Style::default().fg(t.text),
                    ),
                ]))
                .alignment(ratatui::layout::Alignment::Right),
                v[1],
            );
        } else if active_page == Page::Assets {
            let sections: Vec<(String, usize, bool)> = std::iter::once((
                "all".to_string(),
                self.inventory.items.len(),
                self.category == 0,
            ))
            .chain(ItemKind::ALL.iter().enumerate().map(|(index, kind)| {
                (
                    kind.label().to_lowercase(),
                    self.inventory.count(*kind),
                    self.category == index + 1,
                )
            }))
            .collect();
            let with_counts_total: usize = sections
                .iter()
                .map(|(label, count, _)| {
                    label.chars().count() + count.to_string().chars().count() + 3
                })
                .sum::<usize>()
                + sections.len().saturating_sub(1);
            let with_counts = with_counts_total <= (v[1].width as usize).saturating_sub(1);
            let mut line = Vec::new();
            let mut tab_x = v[1].x + 1;
            for (index, (label, count, active)) in sections.into_iter().enumerate() {
                if index > 0 {
                    line.push(Span::styled("│", Style::default().fg(t.border)));
                    tab_x += 1;
                }
                let text = if with_counts {
                    format!(" {label} {count} ")
                } else {
                    format!(" {label} ")
                };
                let width = text.chars().count() as u16;
                self.tab_hits.push((tab_x, tab_x + width, index));
                if active {
                    line.push(Span::styled(
                        text,
                        Style::default()
                            .fg(t.bg)
                            .bg(t.accent)
                            .add_modifier(Modifier::BOLD),
                    ));
                } else {
                    let dim = count == 0;
                    line.push(Span::styled(
                        format!(" {label} "),
                        Style::default().fg(if dim { t.border } else { t.muted }),
                    ));
                    if with_counts {
                        line.push(Span::styled(
                            format!("{count} "),
                            Style::default().fg(if dim { t.border } else { t.muted }),
                        ));
                    }
                }
                tab_x += width;
            }
            frame.render_widget(Paragraph::new(Line::from(line)), v[1]);
        } else {
            let crumb = match active_page {
                Page::Settings => match self.mode {
                    Mode::AgentSettings | Mode::AgentSettingsForm => format!(
                        " profile {} · settings · agent {}",
                        self.profile_id,
                        self.agent_setting_id.clone().unwrap_or_default()
                    ),
                    _ => format!(
                        " profile {} · settings overrides · {} custom keys",
                        self.profile_id,
                        self.profile.settings.len()
                    ),
                },
                Page::Overlay => format!(
                    " profile {} · overlay · {} entries",
                    self.profile_id,
                    self.overlay_entries.len()
                ),
                Page::Rules => format!(
                    " profile {} · permissions · {} rules",
                    self.profile_id,
                    self.profile.permissions.len()
                ),
                Page::Prompt => format!(
                    " profile {} · harness, config and prompt assembly",
                    self.profile_id
                ),
                Page::Assets => String::new(),
            };
            frame.render_widget(
                Paragraph::new(Line::from(Span::styled(
                    crumb,
                    Style::default().fg(t.muted),
                ))),
                v[1],
            );
        }

        // body — grouped list left, detail page right; hairline corners, no boxes.
        // The sidebar grows with the longest profile id, within bounds.
        let name_cap = self
            .profiles
            .iter()
            .map(|summary| summary.id.chars().count())
            .max()
            .unwrap_or(12)
            .clamp(12, 20);
        let sidebar_width = (name_cap as u16 + 14).clamp(26, 34);
        let columns = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Length(sidebar_width), Constraint::Min(40)])
            .split(v[2]);
        self.sidebar_rect = columns[0];
        self.sidebar_rows.clear();
        let mut sidebar = vec![Line::from(Span::styled(
            "profiles",
            Style::default().fg(t.muted),
        ))];
        for (index, summary) in self.profiles.iter().enumerate() {
            let active = summary.id == self.profile_id;
            let tokens = self
                .profile_sizes
                .iter()
                .find(|(id, _)| id == &summary.id)
                .and_then(|(_, tokens)| *tokens)
                .map(|tokens| {
                    if tokens >= 1000 {
                        format!("{:.1}k", tokens as f64 / 1000.0)
                    } else {
                        format!("{tokens}")
                    }
                })
                .unwrap_or_else(|| "-".to_string());
            let name: String = if summary.id.chars().count() > name_cap {
                summary.id.chars().take(name_cap - 1).chain(['…']).collect()
            } else {
                summary.id.clone()
            };
            let text = format!(
                "{}  {:<name_cap$} {:>6}",
                if active { "▍" } else { " " },
                name,
                tokens
            );
            if let Some(y) = columns[0]
                .y
                .checked_add(sidebar.len() as u16)
                .filter(|y| *y < columns[0].y + columns[0].height)
            {
                self.sidebar_rows.push((y, index));
            }
            sidebar.push(Line::from(Span::styled(
                text,
                if active {
                    Style::default().bg(t.panel).fg(t.text)
                } else {
                    Style::default().fg(t.muted)
                },
            )));
        }
        frame.render_widget(
            Paragraph::new(sidebar).block(
                Block::default()
                    .borders(Borders::RIGHT)
                    .border_style(Style::default().fg(t.border))
                    .padding(Padding::new(1, 2, 0, 0)),
            ),
            columns[0],
        );
        let frame_rect = columns[1];
        let page_mode = matches!(
            self.mode,
            Mode::Overlay
                | Mode::Permissions
                | Mode::PermissionForm
                | Mode::Settings
                | Mode::SettingForm
                | Mode::AgentSettings
                | Mode::AgentSettingsForm
                | Mode::Harness
        );
        if page_mode {
            match self.mode {
                Mode::Overlay => self.render_overlay(frame, frame_rect),
                Mode::Permissions | Mode::PermissionForm => {
                    self.render_permissions(frame, frame_rect)
                }
                Mode::Settings | Mode::SettingForm => {
                    self.render_settings(frame, frame_rect, false)
                }
                Mode::AgentSettings | Mode::AgentSettingsForm => {
                    self.render_settings(frame, frame_rect, true)
                }
                Mode::Harness => self.render_harness(frame, frame_rect),
                _ => {}
            }
        } else {
            let inner = Rect {
                x: frame_rect.x + 2,
                y: frame_rect.y + 1,
                width: frame_rect.width.saturating_sub(4),
                height: frame_rect.height.saturating_sub(2),
            };
            let wide = inner.width >= 84;
            let [left, right] = if wide {
                Layout::default()
                    .direction(Direction::Horizontal)
                    .constraints([Constraint::Percentage(55), Constraint::Percentage(45)])
                    .spacing(2)
                    .areas(inner)
            } else {
                let rows = Layout::default()
                    .direction(Direction::Vertical)
                    .constraints([Constraint::Min(8), Constraint::Min(6)])
                    .split(inner);
                [rows[0], rows[1]]
            };
            // hairline corners around the body, status-style.
            for (dx, dy, mark) in [
                (0, 0, "┌─"),
                (inner.width.saturating_sub(2), 0, "─┐"),
                (0, inner.height.saturating_sub(1), "└─"),
                (
                    inner.width.saturating_sub(2),
                    inner.height.saturating_sub(1),
                    "─┘",
                ),
            ] {
                frame.render_widget(
                    Paragraph::new(Span::styled(mark, Style::default().fg(t.border))),
                    Rect {
                        x: inner.x + dx,
                        y: inner.y + dy,
                        width: 2,
                        height: 1,
                    },
                );
            }

            // grouped rows: one heading per kind, entries selectable, status anatomy.
            let items = self.items();
            let mut rows = self.body_rows_vec();
            if rows.is_empty() {
                rows.push(BodyRow::Head {
                    kind: ItemKind::Agent,
                    count: 0,
                    label: None,
                });
            }
            let sel_row = rows
                .iter()
                .position(|row| matches!(row, BodyRow::Item(index) if *index == self.selected))
                .unwrap_or(0);
            let mut list_items: Vec<ratatui::widgets::ListItem> = Vec::new();
            let name_w = items
                .iter()
                .map(|item| item.name.chars().count())
                .max()
                .unwrap_or(10)
                .min(24);
            for row in rows.iter() {
                match row {
                    BodyRow::Gap => {
                        list_items.push(ratatui::widgets::ListItem::new(Line::from("")));
                    }
                    BodyRow::Head { kind, count, label } => {
                        let title = format!(
                            "// {} ",
                            label.clone().unwrap_or_else(|| kind.label().to_lowercase())
                        );
                        let rest = (left.width as usize)
                            .saturating_sub(title.chars().count() + count.to_string().len() + 3);
                        list_items.push(ratatui::widgets::ListItem::new(Line::from(vec![
                            Span::styled(
                                title,
                                Style::default().fg(t.accent).add_modifier(Modifier::BOLD),
                            ),
                            Span::styled("─".repeat(rest), Style::default().fg(t.border)),
                            Span::styled(format!(" {count}"), Style::default().fg(t.muted)),
                        ])));
                    }
                    BodyRow::Item(index) => {
                        let item = items[*index];
                        let on = *index == self.selected;
                        let disabled = self.profile.item_disabled(item);
                        let mark = if on {
                            Span::styled("▍", Style::default().fg(t.accent))
                        } else {
                            Span::raw(" ")
                        };
                        let name: String = if item.name.chars().count() > name_w {
                            item.name.chars().take(name_w - 1).chain(['…']).collect()
                        } else {
                            format!(
                                "{}{}",
                                item.name,
                                " ".repeat(name_w - item.name.chars().count())
                            )
                        };
                        list_items.push(
                            ratatui::widgets::ListItem::new(Line::from(vec![
                                mark,
                                Span::styled(
                                    if disabled { "○ " } else { "● " },
                                    Style::default()
                                        .fg(if disabled { t.danger } else { t.accent })
                                        .add_modifier(Modifier::BOLD),
                                ),
                                Span::styled(
                                    name,
                                    Style::default()
                                        .fg(if on {
                                            t.text
                                        } else if disabled {
                                            t.danger
                                        } else {
                                            t.muted
                                        })
                                        .add_modifier(if on {
                                            Modifier::BOLD
                                        } else {
                                            Modifier::empty()
                                        }),
                                ),
                                Span::styled(
                                    if item.source == Source::Profile && item.shadows_catalog {
                                        "  profile·shadows".to_string()
                                    } else if item.source == Source::Profile {
                                        "  ◆ profile".to_string()
                                    } else {
                                        format!("  {}", source_label(item.source))
                                    },
                                    Style::default().fg(t.border),
                                ),
                                Span::styled(
                                    if disabled { "  [off]" } else { "  [on]" },
                                    Style::default()
                                        .fg(if disabled { t.danger } else { t.accent })
                                        .add_modifier(Modifier::BOLD),
                                ),
                            ]))
                            .style(if on {
                                Style::default().bg(t.panel)
                            } else {
                                Style::default()
                            }),
                        );
                    }
                }
            }
            let mut state = ratatui::widgets::ListState::default();
            if !list_items.is_empty() {
                state.select(Some(sel_row));
            }
            frame.render_stateful_widget(
                List::new(list_items).style(Style::default().bg(t.bg)),
                left,
                &mut state,
            );
            self.layout.list = left;
            self.list_top = left.y;

            // detail page: one hairline edge, no box.
            let mut detail = vec![Line::from(Span::styled(
                "// details",
                Style::default().fg(t.accent).add_modifier(Modifier::BOLD),
            ))];
            if let Some(item) = self.selected_item() {
                let disabled = self.profile.item_disabled(item);
                detail.push(Line::from(""));
                detail.push(Line::from(Span::styled(
                    item.name.clone(),
                    Style::default().fg(t.text).add_modifier(Modifier::BOLD),
                )));
                detail.push(Line::from(vec![
                    Span::styled(
                        format!("{} · {}  ", item.kind.singular(), source_label(item.source)),
                        Style::default().fg(t.muted),
                    ),
                    Span::styled(
                        if disabled { " disabled " } else { " enabled " },
                        Style::default()
                            .fg(t.bg)
                            .bg(if disabled { t.danger } else { t.accent })
                            .add_modifier(Modifier::BOLD),
                    ),
                ]));
                detail.push(Line::from(Span::styled(
                    "────────────────",
                    Style::default().fg(t.border),
                )));
                detail.push(Line::from(""));
                detail.push(Line::from(vec![
                    Span::styled("path     ", Style::default().fg(t.muted)),
                    Span::styled(
                        match (&item.path, item.source) {
                            (Some(path), _) => path.display().to_string(),
                            (None, Source::Builtin) => {
                                "compiled into OpenCode — press v for its schema".to_string()
                            }
                            (None, _) => "not recorded".to_string(),
                        },
                        Style::default().fg(t.text),
                    ),
                ]));
                if item.source == Source::Profile {
                    detail.push(Line::from(vec![
                        Span::styled("scope    ", Style::default().fg(t.muted)),
                        Span::styled(
                            if item.shadows_catalog {
                                "profile overlay (shadows catalog)".to_string()
                            } else {
                                "profile overlay only".to_string()
                            },
                            Style::default().fg(t.text),
                        ),
                    ]));
                }
                if item.kind == ItemKind::Plugin {
                    let injects = self.plugin_injects.get(&item.id).copied().unwrap_or(false);
                    detail.push(Line::from(vec![
                        Span::styled("injects  ", Style::default().fg(t.muted)),
                        Span::styled(
                            if injects {
                                "instructions into the prompt".to_string()
                            } else {
                                "nothing — infrastructure plugin; no prompt to view".to_string()
                            },
                            Style::default().fg(t.text),
                        ),
                    ]));
                    let pin = self
                        .profile
                        .plugins
                        .iter()
                        .find(|pin| pin.name == item.name);
                    detail.push(Line::from(vec![
                        Span::styled("pinned   ", Style::default().fg(t.muted)),
                        Span::styled(
                            pin.map(|pin| format!("{} ({})", pin.version, pin.dir.display()))
                                .unwrap_or_else(|| "no · follows installed version".to_string()),
                            Style::default().fg(t.text),
                        ),
                    ]));
                }
                if let Some(policy) = &item.policy {
                    detail.push(Line::from(vec![
                        Span::styled("policy   ", Style::default().fg(t.muted)),
                        Span::styled(policy.clone(), Style::default().fg(t.text)),
                    ]));
                }
                if let Some(info) = &item.detail {
                    detail.push(Line::from(vec![
                        Span::styled("detail   ", Style::default().fg(t.muted)),
                        Span::styled(info.clone(), Style::default().fg(t.text)),
                    ]));
                }
                if !item.description.is_empty() {
                    detail.push(Line::from(""));
                    detail.push(Line::from(Span::styled(
                        item.description.clone(),
                        Style::default().fg(t.text),
                    )));
                }
            } else {
                detail.push(Line::from(""));
                detail.push(Line::from(Span::styled(
                    "choose an item; / searches everything",
                    Style::default().fg(t.muted),
                )));
            }
            if wide {
                let inner = right.width.saturating_sub(3) as usize;
                let wrapped = wrap_lines(&detail, inner, right.height.saturating_sub(1) as usize);
                frame.render_widget(
                    Paragraph::new(wrapped).block(
                        Block::default()
                            .borders(Borders::LEFT)
                            .border_style(Style::default().fg(t.border))
                            .padding(Padding::new(2, 0, 0, 0)),
                    ),
                    right,
                );
            } else {
                let inner = right.width.saturating_sub(1) as usize;
                let wrapped = wrap_lines(&detail, inner, right.height.saturating_sub(1) as usize);
                frame.render_widget(
                    Paragraph::new(wrapped).block(
                        Block::default()
                            .borders(Borders::TOP)
                            .border_style(Style::default().fg(t.border)),
                    ),
                    right,
                );
            }
        }

        // footer: one hint row, then status left and run state right.
        self.layout.actions = Rect {
            x: v[4].x + 1,
            y: v[4].y,
            width: v[4].width.saturating_sub(2),
            height: 1,
        };
        let key_line = match self.mode {
            Mode::Filter => Line::from(Span::styled(
                "type to filter   enter selects   esc clears",
                Style::default().fg(t.muted),
            )),
            Mode::Palette => Line::from(Span::styled(
                "type to filter   ↑↓ choose   enter run   esc close",
                Style::default().fg(t.muted),
            )),
            Mode::Themes => Line::from(Span::styled(
                "↑↓ theme   enter apply   esc cancel",
                Style::default().fg(t.muted),
            )),
            Mode::Source => Line::from(Span::styled(
                "↑↓ scroll   pgup/pgdn   [ ] file   e edit   v/esc close",
                Style::default().fg(t.muted),
            )),
            Mode::Permissions => Line::from(Span::styled(
                "↑↓ move   space cycle   a add   e edit   x delete/clear   r reset   s save   Tab/←→ pages   esc",
                Style::default().fg(t.muted),
            )),
            Mode::PermissionForm => Line::from(Span::styled(
                "Tab/↑↓ field   type to edit   space cycle effect   Enter save   Esc cancel",
                Style::default().fg(t.muted),
            )),
            Mode::Settings => Line::from(Span::styled(
                "↑↓ move   Enter/e edit   a add   x inherit   s save   Tab/←→ pages   Esc",
                Style::default().fg(t.muted),
            )),
            Mode::AgentSettings => Line::from(Span::styled(
                "↑↓ move   Enter/e edit   a add   x inherit   s save   Tab/←→ pages   Esc",
                Style::default().fg(t.muted),
            )),
            Mode::SettingForm | Mode::AgentSettingsForm => Line::from(Span::styled(
                "Tab/↑↓ field   type JSON or bare text   Enter save   Esc cancel",
                Style::default().fg(t.muted),
            )),
            Mode::Harness => Line::from(Span::styled(
                "↑↓ move   Enter/e open   v view   V verify live   Tab/←→ pages   Esc",
                Style::default().fg(t.muted),
            )),
            Mode::Overlay => Line::from(Span::styled(
                "↑↓ move   Enter/v view   e edit   u update   x remove   I install   Tab/←→ pages   Esc",
                Style::default().fg(t.muted),
            )),
            Mode::InstallOverlay => Line::from(Span::styled(
                "Tab/↑↓ field   ←→/space kind or replace   type source/name   Enter install   Esc cancel",
                Style::default().fg(t.muted),
            )),
            _ => {
                let mut row = Vec::new();
                self.action_hits.clear();
                let mut action_x = self.layout.actions.x;
                for (key, label, action) in [
                    ("space", "toggle", Some(ActionButton::Toggle)),
                    ("/", "search", None),
                    ("e", "edit", Some(ActionButton::Edit)),
                    ("a", "permissions", None),
                    ("v", "view", Some(ActionButton::View)),
                    ("x", "remove", Some(ActionButton::Remove)),
                    ("s", "save", None),
                    ("l", "launch", None),
                    ("?", "keys", None),
                    ("q", "quit", None),
                ] {
                    let enabled = action.map(|a| self.action_enabled(a)).unwrap_or(true);
                    let text = format!("[{key}] {label} ");
                    if let Some(a) = action {
                        let width = text.chars().count() as u16;
                        self.action_hits.push((action_x, action_x + width, a));
                        action_x += width;
                    }
                    row.push(Span::styled("[", Style::default().fg(t.border)));
                    row.push(Span::styled(
                        key.to_string(),
                        Style::default().fg(if enabled { t.accent } else { t.border }),
                    ));
                    row.push(Span::styled("] ", Style::default().fg(t.border)));
                    row.push(Span::styled(
                        format!("{label} "),
                        Style::default().fg(if enabled { t.muted } else { t.border }),
                    ));
                }
                Line::from(row)
            }
        };
        frame.render_widget(Paragraph::new(key_line), self.layout.actions);

        // Run state sits at the right of the status line.
        let running_viewed = self.core.running_for(&self.profile_id).ok().flatten();
        let mut run_state = Vec::new();
        if running_viewed.is_some() {
            run_state.push(Span::styled(
                "● running",
                Style::default().fg(t.accent).add_modifier(Modifier::BOLD),
            ));
        } else {
            run_state.push(Span::styled("○ stopped", Style::default().fg(t.muted)));
        }
        run_state.push(Span::styled("  ·  ", Style::default().fg(t.border)));
        if self.dirty {
            run_state.push(Span::styled("● unsaved", Style::default().fg(t.warn)));
        } else {
            run_state.push(Span::styled("saved", Style::default().fg(t.muted)));
        }
        if warnings > 0 {
            run_state.push(Span::styled("  ·  ", Style::default().fg(t.border)));
            run_state.push(Span::styled(
                format!("⚠ {warnings}"),
                Style::default().fg(t.warn),
            ));
        }
        let run_width: usize = run_state
            .iter()
            .map(|span| span.content.chars().count())
            .sum();
        let footer_rect = Rect {
            x: v[4].x + 1,
            y: v[4].y + 1,
            width: v[4].width.saturating_sub(2),
            height: 1,
        };
        frame.render_widget(
            Paragraph::new(Line::from(run_state)).alignment(ratatui::layout::Alignment::Right),
            footer_rect,
        );
        let idle = self.status.is_empty();
        let message = if idle {
            self.profile.description.clone()
        } else {
            self.status.clone()
        };
        let status_style = if idle {
            Style::default().fg(t.muted)
        } else if self.status.contains("error")
            || self.status.contains("cannot")
            || self.status.contains("no local")
        {
            Style::default().fg(t.danger)
        } else {
            Style::default().fg(t.text)
        };
        let room = (footer_rect.width as usize).saturating_sub(run_width + 2);
        let shown: String = if message.chars().count() > room && room > 1 {
            message.chars().take(room - 1).chain(['…']).collect()
        } else {
            message
        };
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(shown, status_style))),
            footer_rect,
        );
        match self.mode {
            Mode::Help => self.render_modal(
                frame,
                "keys",
                vec![
                    "quick start".to_string(),
                    "1. Tab / Shift-Tab cycle workspace pages: assets, settings, overlay,"
                        .to_string(),
                    "   rules, prompt. Page tabs and the profile sidebar are clickable."
                        .to_string(),
                    "2. p / P or 1-9 switch profiles; ←→ cycles pages outside assets.".to_string(),
                    "3. On assets, ←→ switch sections; ↑↓ choose an item; Space toggles."
                        .to_string(),
                    "4. Press o for profile overlays and I to install an asset into this profile."
                        .to_string(),
                    "5. Press l to launch OpenCode with this profile; : opens the palette."
                        .to_string(),
                    "".to_string(),
                    "keys".to_string(),
                    "1-9 / p / P     switch profile (sidebar clickable)".to_string(),
                    "Tab / Shift-Tab cycle workspace pages".to_string(),
                    "←→              switch asset section (or page outside assets)".to_string(),
                    "Space / Enter   toggle selected".to_string(),
                    "e               edit plugin code / item source in $EDITOR".to_string(),
                    "v               view injected prompt (plugin), source, or agent prompt"
                        .to_string(),
                    "S               profile settings overrides (OpenCode config)".to_string(),
                    "c               selected agent's profile config overrides".to_string(),
                    "i               pin plugin: copy installed version into this profile"
                        .to_string(),
                    "u               unpin plugin: follow the installed version again".to_string(),
                    "V (harness)     verify full assembly with one live session".to_string(),
                    "s               save and generate".to_string(),
                    "l               save, launch, return".to_string(),
                    "o               profile overlay entries (install/edit/update/remove)"
                        .to_string(),
                    "I               install plugin/agent/command/skill/mcp/instructions/config"
                        .to_string(),
                    "x               remove profile overlay asset or catalog plugin/MCP"
                        .to_string(),
                    "d               doctor".to_string(),
                    "w               warnings".to_string(),
                    "H               harness config, prompt assembly, verify".to_string(),
                    "a               permissions: rules per action (add/edit/delete)".to_string(),
                    "E               edit current profile JSON".to_string(),
                    "t               change theme".to_string(),
                    "/               search across all kinds".to_string(),
                    ":               command palette".to_string(),
                    "q               quit; twice if unsaved".to_string(),
                ],
            ),
            Mode::Doctor => self.render_modal(frame, "doctor", self.doctor.clone()),
            Mode::Warnings => {
                let lines = self
                    .inventory
                    .warnings
                    .iter()
                    .map(|warning| {
                        format!(
                            "{}\n{}",
                            warning.code,
                            explain_warning(&warning.code, &warning.message)
                        )
                    })
                    .collect::<Vec<_>>();
                self.render_modal(frame, "warnings", lines);
            }
            Mode::Source => {
                if let Some(view) = &self.source {
                    self.render_source(frame, view);
                }
            }
            Mode::Themes => {
                let rows = theme::ALL
                    .iter()
                    .enumerate()
                    .map(|(index, entry)| {
                        format!(
                            "{} {:<24} {}",
                            if index == self.theme_cursor {
                                "▸"
                            } else {
                                " "
                            },
                            entry.label,
                            if entry.name == self.theme.name {
                                "current"
                            } else {
                                ""
                            }
                        )
                    })
                    .collect();
                self.render_modal(frame, "themes", rows);
            }
            Mode::Palette => {
                let actions = self.palette_actions();
                let mut rows = vec![format!("type: {}", self.palette_filter), "".to_string()];
                for (index, action) in actions.iter().enumerate() {
                    rows.push(format!(
                        "{} {}",
                        if index == self.palette_cursor {
                            "▸"
                        } else {
                            " "
                        },
                        action.label()
                    ));
                }
                self.render_modal(frame, "commands", rows);
            }
            Mode::Overlay | Mode::Harness => {}
            Mode::Permissions => {}
            Mode::PermissionForm => self.render_permission_form(frame),
            Mode::Settings | Mode::AgentSettings => {}
            Mode::SettingForm | Mode::AgentSettingsForm => self.render_setting_form(frame),
            Mode::InstallOverlay => self.render_install_overlay_modal(frame),
            Mode::NewProfile => self.render_new_profile_modal(frame),
            Mode::RenameProfile => self.render_modal(
                frame,
                "rename profile",
                vec![
                    format!("Name: {}█", self.rename_name),
                    String::new(),
                    format!("From: {}", self.rename_old),
                    "Enter rename · Esc cancel".to_string(),
                ],
            ),
            Mode::ConfirmClone => {
                let target = self.pending_clone.clone().unwrap_or_default();
                self.render_modal(
                    frame,
                    "clone source",
                    vec![
                        format!(
                            "clone anomalyco/opencode to inspect the builtin {}?",
                            target
                        ),
                        format!(
                            "destination: {}",
                            harnesser_opencode::implsrc::clone_dir().display()
                        ),
                        "shallow clone of upstream main; the binary has no version tags,"
                            .to_string(),
                        "so the code may differ slightly from your installed v2.5.1.".to_string(),
                        String::new(),
                        "y clone · n or esc cancel".to_string(),
                    ],
                );
            }
            Mode::ConfirmDeleteProfile => self.render_modal(
                frame,
                "delete profile",
                vec![
                    format!("Delete {}?", self.delete_target),
                    "The profile file moves to ~/.local/state/harnesser/removed/profiles."
                        .to_string(),
                    "y confirms · n or Esc cancels".to_string(),
                ],
            ),
            Mode::ConfirmRemove => {
                let lines = if let Some((kind, id)) = &self.pending_overlay_remove {
                    vec![
                        format!(
                            "Remove profile overlay {} {id} from {}?",
                            kind.singular(),
                            self.profile_id
                        ),
                        "Only this profile's overlay copy is removed; the catalog is untouched."
                            .to_string(),
                        "A backup is written under ~/.local/state/harnesser/removed.".to_string(),
                        "y confirms · n or Esc cancels".to_string(),
                    ]
                } else {
                    self.pending_remove
                        .as_ref()
                        .map(|(kind, id)| {
                            vec![
                                format!("Remove {} {id} from the catalog?", kind.singular()),
                                "A backup is written under ~/.local/state/harnesser/removed."
                                    .to_string(),
                                "y confirms · n or Esc cancels".to_string(),
                            ]
                        })
                        .unwrap_or_else(|| vec!["nothing selected".to_string()])
                };
                self.render_modal(frame, "remove", lines);
            }
            Mode::Filter | Mode::Normal => {}
        }
    }

    fn action_enabled(&self, action: ActionButton) -> bool {
        match action {
            ActionButton::Toggle => self.selected_item().is_some(),
            ActionButton::Edit => self.edit_target().is_some(),
            ActionButton::View => self.selected_item().is_some(),
            ActionButton::Remove => self
                .selected_item()
                .map(|item| {
                    item.source == Source::Profile
                        || matches!(item.kind, ItemKind::Plugin | ItemKind::Mcp)
                })
                .unwrap_or(false),
        }
    }

    fn jump_to_item(&mut self, item: &Item) {
        if let Some(index) = ItemKind::ALL.iter().position(|kind| *kind == item.kind) {
            self.category = index + 1;
        }
        self.filter.clear();
        self.mode = Mode::Normal;
        self.list_offset = 0;
        let items = self.items();
        self.selected = items
            .iter()
            .position(|candidate| candidate.id == item.id && candidate.kind == item.kind)
            .unwrap_or(0);
        self.status = format!("{} {}", item.kind.singular(), item.id);
    }

    fn handle_mouse(&mut self, mouse: MouseEvent) -> Result<Action> {
        if self.mode == Mode::Source {
            if let Some(view) = self.source.as_mut() {
                match mouse.kind {
                    MouseEventKind::ScrollUp => {
                        view.scroll = view.scroll.saturating_sub(3);
                    }
                    MouseEventKind::ScrollDown => {
                        view.scroll = view.scroll.saturating_add(3);
                    }
                    _ => {}
                }
            }
            return Ok(Action::None);
        }
        if mouse.kind == MouseEventKind::Down(MouseButton::Left) && mouse.row == self.layout.pages.y
        {
            if let Some((_, _, page)) = self
                .page_hits
                .iter()
                .find(|(start, end, _)| mouse.column >= *start && mouse.column < *end)
                .copied()
            {
                self.go_page(page);
                return Ok(Action::None);
            }
        }
        if mouse.kind == MouseEventKind::Down(MouseButton::Left)
            && mouse.column >= self.sidebar_rect.x
            && mouse.column < self.sidebar_rect.x + self.sidebar_rect.width
        {
            if let Some((_, index)) = self.sidebar_rows.iter().find(|(row, _)| *row == mouse.row) {
                if let Err(err) = self.switch_profile_to(*index) {
                    self.status = err.to_string();
                }
                return Ok(Action::None);
            }
        }
        if self.mode == Mode::Overlay {
            match mouse.kind {
                MouseEventKind::ScrollDown => {
                    if self.overlay_cursor + 1 < self.overlay_entries.len() {
                        self.overlay_cursor += 1;
                    }
                }
                MouseEventKind::ScrollUp => {
                    self.overlay_cursor = self.overlay_cursor.saturating_sub(1);
                }
                MouseEventKind::Down(MouseButton::Left)
                    if mouse.column >= self.overlay_area.x
                        && mouse.column < self.overlay_area.x + self.overlay_area.width
                        && mouse.row >= self.overlay_area.y
                        && mouse.row < self.overlay_area.y + self.overlay_area.height =>
                {
                    if let Some((_, index)) =
                        self.overlay_rows.iter().find(|(row, _)| *row == mouse.row)
                    {
                        self.overlay_cursor = *index;
                    }
                }
                _ => {}
            }
            return Ok(Action::None);
        }
        if matches!(
            self.mode,
            Mode::Settings | Mode::AgentSettings | Mode::Permissions
        ) {
            let down = match mouse.kind {
                MouseEventKind::ScrollDown => Some(true),
                MouseEventKind::ScrollUp => Some(false),
                _ => None,
            };
            if let Some(down) = down {
                match self.mode {
                    Mode::Settings => {
                        let len = self.setting_rows().len();
                        if down {
                            if self.setting_cursor + 1 < len {
                                self.setting_cursor += 1;
                            }
                        } else {
                            self.setting_cursor = self.setting_cursor.saturating_sub(1);
                        }
                    }
                    Mode::AgentSettings => {
                        if let Some(agent) = self.agent_setting_id.clone() {
                            let len = self.agent_setting_rows(&agent).len();
                            if down {
                                if self.agent_setting_cursor + 1 < len {
                                    self.agent_setting_cursor += 1;
                                }
                            } else {
                                self.agent_setting_cursor =
                                    self.agent_setting_cursor.saturating_sub(1);
                            }
                        }
                    }
                    Mode::Permissions => {
                        let len = self.permission_rows().len();
                        if down {
                            if self.permission_cursor + 1 < len {
                                self.permission_cursor += 1;
                            }
                        } else {
                            self.permission_cursor = self.permission_cursor.saturating_sub(1);
                        }
                    }
                    _ => {}
                }
            }
            return Ok(Action::None);
        }
        if self.mode == Mode::Harness {
            match mouse.kind {
                MouseEventKind::ScrollDown => {
                    let len = self.harness_entries().len();
                    if self.harness_cursor + 1 < len {
                        self.harness_cursor += 1;
                    }
                }
                MouseEventKind::ScrollUp => {
                    self.harness_cursor = self.harness_cursor.saturating_sub(1);
                }
                MouseEventKind::Down(MouseButton::Left)
                    if mouse.column >= self.harness_area.x
                        && mouse.column < self.harness_area.x + self.harness_area.width
                        && mouse.row >= self.harness_area.y
                        && mouse.row < self.harness_area.y + self.harness_area.height =>
                {
                    for (row, entry) in &self.harness_rows {
                        if *row == mouse.row {
                            if let Some(index) = entry {
                                self.harness_cursor = *index;
                            }
                            break;
                        }
                    }
                }
                _ => {}
            }
            return Ok(Action::None);
        }
        if !matches!(self.mode, Mode::Normal | Mode::Filter) {
            return Ok(Action::None);
        }
        if mouse.kind == MouseEventKind::Down(MouseButton::Left) {
            if mouse.row == self.kind_tabs.y {
                if let Some((_, _, slot)) = self
                    .tab_hits
                    .iter()
                    .find(|(start, end, _)| mouse.column >= *start && mouse.column < *end)
                {
                    self.category = *slot;
                    self.selected = self.items().first().map(|_| 0).unwrap_or(0);
                    self.list_offset = 0;
                    return Ok(Action::None);
                }
                return Ok(Action::None);
            }
            if self.mode == Mode::Harness {
                if mouse.kind == MouseEventKind::Down(MouseButton::Left) {
                    if let Some((_, Some(index))) =
                        self.harness_rows.iter().find(|(row, _)| *row == mouse.row)
                    {
                        if self.harness_cursor == *index {
                            let full =
                                self.harness_entries()[*index].name == "Full prompt assembly";
                            self.open_built_in_prompt(full);
                        } else {
                            self.harness_cursor = *index;
                        }
                    }
                }
                return Ok(Action::None);
            }
            if mouse.column >= self.sidebar_rect.x
                && mouse.column < self.sidebar_rect.x + self.sidebar_rect.width
            {
                if let Some((_, index)) =
                    self.sidebar_rows.iter().find(|(row, _)| *row == mouse.row)
                {
                    if let Err(err) = self.switch_profile_to(*index) {
                        self.status = err.to_string();
                    }
                }
                return Ok(Action::None);
            }
            if mouse.row == self.layout.tabs.y {
                if let Some((_, _, index)) = self
                    .tab_hits
                    .iter()
                    .find(|(start, end, _)| mouse.column >= *start && mouse.column < *end)
                {
                    self.category = *index;
                    self.selected = 0;
                    self.list_offset = 0;
                    return Ok(Action::None);
                }
            }
        }
        match mouse.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                let x = mouse.column;
                let y = mouse.row;
                let rows = self.body_rows_vec();
                if y >= self.list_top && y < self.list_top + rows.len() as u16 {
                    let row = (y - self.list_top) as usize;
                    if let Some(BodyRow::Item(index)) = rows.get(row) {
                        self.selected = *index;
                    }
                    return Ok(Action::None);
                }
                if let Some(delta) = match mouse.kind {
                    MouseEventKind::ScrollDown => Some(3),
                    MouseEventKind::ScrollUp => Some(-3),
                    _ => None,
                } {
                    let count = self.items().len();
                    let next = (self.selected as i32 + delta).clamp(0, count.max(1) as i32 - 1);
                    self.selected = next as usize;
                    return Ok(Action::None);
                }
                if y == self.layout.actions.y {
                    if let Some((_, _, action)) = self
                        .action_hits
                        .iter()
                        .find(|(start, end, _)| x >= *start && x < *end)
                    {
                        return self.run_action_button(*action);
                    }
                }
                Ok(Action::None)
            }
            MouseEventKind::ScrollDown => {
                let count = self.items().len();
                if self.selected + 1 < count {
                    self.selected += 1;
                }
                Ok(Action::None)
            }
            MouseEventKind::ScrollUp => {
                self.selected = self.selected.saturating_sub(1);
                Ok(Action::None)
            }
            _ => Ok(Action::None),
        }
    }

    fn run_action_button(&mut self, action: ActionButton) -> Result<Action> {
        if !self.action_enabled(action) {
            self.status = "action unavailable for this item".to_string();
            return Ok(Action::None);
        }
        match action {
            ActionButton::Toggle => {
                self.toggle();
                Ok(Action::None)
            }
            ActionButton::Edit => match self.edit_target() {
                Some(path) => Ok(Action::Edit(path)),
                None => Ok(Action::None),
            },
            ActionButton::View => {
                self.open_source();
                Ok(Action::None)
            }
            ActionButton::Remove => {
                self.request_remove_selected();
                Ok(Action::None)
            }
        }
    }

    fn open_palette(&mut self) {
        self.mode = Mode::Palette;
        self.palette_filter.clear();
        self.palette_cursor = 0;
    }

    fn palette_actions(&self) -> Vec<PaletteAction> {
        let mut actions = vec![PaletteAction::Toggle];
        if self.edit_target().is_some() {
            actions.push(PaletteAction::Edit);
        }
        if self.selected_item().is_some() {
            actions.push(PaletteAction::View);
        }
        actions.extend([
            PaletteAction::Save,
            PaletteAction::Launch,
            PaletteAction::Profile,
            PaletteAction::Doctor,
            PaletteAction::Theme,
            PaletteAction::DeleteClone,
        ]);
        if self
            .selected_item()
            .map(|item| {
                item.source == Source::Profile
                    || matches!(item.kind, ItemKind::Plugin | ItemKind::Mcp)
            })
            .unwrap_or(false)
        {
            actions.push(PaletteAction::Remove);
        }
        if !self.inventory.items.is_empty() {
            actions.push(PaletteAction::EnableAll);
            actions.push(PaletteAction::DisableAll);
        }
        if !self.inventory.warnings.is_empty() {
            actions.push(PaletteAction::Warnings);
        }
        actions.push(PaletteAction::Harness);
        actions.push(PaletteAction::Permissions);
        actions.push(PaletteAction::Overlay);
        actions.push(PaletteAction::InstallOverlay);
        actions.extend([PaletteAction::Help, PaletteAction::Quit]);
        let filter = self.palette_filter.to_lowercase();
        actions
            .into_iter()
            .filter(|action| filter.is_empty() || action.label().to_lowercase().contains(&filter))
            .collect()
    }

    fn run_palette(&mut self, action: PaletteAction) -> Result<Action> {
        match action {
            PaletteAction::Toggle => self.toggle(),
            PaletteAction::Edit => match self.edit_target() {
                Some(path) => return Ok(Action::Edit(path)),
                None => self.status = "nothing to edit for this item".to_string(),
            },
            PaletteAction::View => self.open_source(),
            PaletteAction::Save => {
                if let Err(err) = self.save() {
                    self.status = err.to_string();
                }
            }
            PaletteAction::Launch => {
                if let Err(err) = self.save() {
                    self.status = err.to_string();
                    return Ok(Action::None);
                }
                self.mode = Mode::Normal;
                return Ok(Action::Launch);
            }
            PaletteAction::Profile => {
                self.mode = Mode::Normal;
                self.profile_cursor = self
                    .profiles
                    .iter()
                    .position(|profile| profile.id == self.profile_id)
                    .unwrap_or(0);
            }
            PaletteAction::Doctor => self.run_doctor(),
            PaletteAction::Theme => {
                self.mode = Mode::Themes;
                self.theme_cursor = theme::ALL
                    .iter()
                    .position(|entry| entry.name == self.theme.name)
                    .unwrap_or(0);
            }
            PaletteAction::Remove => self.request_remove_selected(),
            PaletteAction::EnableAll | PaletteAction::DisableAll => {
                let kind = self
                    .selected_item()
                    .map(|item| item.kind)
                    .unwrap_or(ItemKind::Agent);
                let enabled = action == PaletteAction::EnableAll;
                let ids: Vec<String> = self
                    .inventory
                    .of_kind(kind)
                    .map(|item| item.id.clone())
                    .collect();
                for id in ids {
                    self.profile.disabled.set(kind, &id, !enabled);
                }
                self.dirty = true;
                self.status = format!(
                    "{} all {}",
                    if enabled { "enabled" } else { "disabled" },
                    kind.label().to_lowercase()
                );
            }
            PaletteAction::DeleteClone => match harnesser_opencode::implsrc::delete_clone() {
                Ok(info) => self.status = info,
                Err(err) => self.status = err,
            },
            PaletteAction::Warnings => self.mode = Mode::Warnings,
            PaletteAction::Harness => {
                self.mode = Mode::Harness;
                self.harness_cursor = 0;
            }
            PaletteAction::Permissions => {
                self.mode = Mode::Permissions;
                self.permission_cursor = 0;
                self.permission_top = 0;
            }
            PaletteAction::Overlay => {
                self.mode = Mode::Palette;
                self.go_page(Page::Overlay);
            }
            PaletteAction::InstallOverlay => {
                self.open_install_form(Mode::Normal);
            }
            PaletteAction::Help => self.mode = Mode::Help,
            PaletteAction::Quit => return Ok(Action::Quit),
        }
        if self.mode == Mode::Palette {
            self.mode = Mode::Normal;
        }
        Ok(Action::None)
    }

    fn run_doctor(&mut self) {
        match self.core.doctor(Some(&self.profile_id)) {
            Ok(report) => {
                self.doctor = report
                    .issues
                    .iter()
                    .map(|issue| format!("{} {}: {}", issue.severity, issue.code, issue.message))
                    .collect();
                if self.doctor.is_empty() {
                    self.doctor.push("ok, no issues".to_string());
                }
                self.mode = Mode::Doctor;
            }
            Err(err) => self.status = err.to_string(),
        }
    }

    fn harness_entries(&self) -> Vec<HarnessEntry> {
        let roots = self.core.roots();
        let mut entries = Vec::new();
        entries.push(HarnessEntry {
            section: "BUILT-IN",
            name: "Base system prompt".to_string(),
            note: "compiled into OpenCode · Enter shows the assembled prompt".to_string(),
            path: None,
            tokens: None,
        });
        entries.push(HarnessEntry {
            section: "BUILT-IN",
            name: "Full prompt assembly".to_string(),
            note: "every slice OpenCode sends, labelled · Enter shows all".to_string(),
            path: None,
            tokens: None,
        });
        let mut seen = BTreeSet::new();
        let mut add = |section: &'static str, name: &str, note: &str, path: PathBuf| {
            let path = expand_home(&path);
            if path.is_file() && seen.insert(path.clone()) {
                // rough context cost: ~4 bytes per token, capped like the viewer
                let tokens = std::fs::metadata(&path)
                    .ok()
                    .map(|meta| meta.len().min(256 * 1024) / 4);
                entries.push(HarnessEntry {
                    section,
                    name: name.to_string(),
                    note: note.to_string(),
                    path: Some(path),
                    tokens,
                });
            }
        };
        add(
            "INSTRUCTIONS",
            "AGENTS.md",
            "shared instructions",
            roots.home.join(".claude/AGENTS.md"),
        );
        add(
            "INSTRUCTIONS",
            "AGENTS.md",
            "home instructions",
            roots.home.join("AGENTS.md"),
        );
        add(
            "INSTRUCTIONS",
            "CLAUDE.md",
            "Claude instructions",
            roots.home.join(".claude/CLAUDE.md"),
        );
        let mut dir = std::env::current_dir().ok();
        while let Some(path) = dir {
            if path.join("AGENTS.md").is_file() {
                add(
                    "INSTRUCTIONS",
                    "AGENTS.md",
                    "project instructions",
                    path.join("AGENTS.md"),
                );
                break;
            }
            dir = path.parent().map(Path::to_path_buf);
        }
        add(
            "INSTRUCTIONS",
            "AGENTS.md",
            "catalog instructions (shared by profiles)",
            roots.opencode_config_dir.join("AGENTS.md"),
        );
        for file in ["opencode.json", "opencode.jsonc"] {
            let path = roots.opencode_config_dir.join(file);
            let Ok(value) = harnesser_core::jsonc::read_jsonc(&path) else {
                continue;
            };
            if let Some(list) = value
                .get("instructions")
                .and_then(serde_json::Value::as_array)
            {
                for item in list {
                    if let Some(raw) = item.as_str() {
                        if raw.starts_with("http://") || raw.starts_with("https://") {
                            continue;
                        }
                        add(
                            "INSTRUCTIONS",
                            "instruction",
                            "configured by opencode.json",
                            PathBuf::from(raw),
                        );
                    }
                }
            }
        }
        for (file, note) in [
            ("opencode.json", "shared config"),
            ("opencode.jsonc", "machine config"),
            ("cli.json", "terminal config"),
            ("tui.json", "TUI plugins"),
        ] {
            add("CONFIG", file, note, roots.opencode_config_dir.join(file));
        }
        let overlay = roots.overlay_dir(&self.profile_id);
        if overlay.is_dir() {
            for (file, note) in [
                ("manifest.json", "overlay manifest and sources"),
                ("AGENTS.md", "profile instructions override"),
                ("opencode.json", "profile config patch"),
                ("opencode.jsonc", "profile config patch"),
                ("cli.json", "profile terminal patch"),
                ("tui.json", "profile TUI patch"),
                ("mcp.json", "profile MCP servers"),
            ] {
                add("OVERLAY", file, note, overlay.join(file));
            }
        }
        add(
            "PROFILE",
            "profile.json",
            "current profile",
            roots.profiles_dir.join(format!("{}.json", self.profile_id)),
        );
        add(
            "PROFILE",
            "overrides.json",
            "generated overrides",
            roots
                .generated_dir(self.core.harness_id(), &self.profile_id)
                .join("overrides.json"),
        );
        entries
    }

    /// Removes disabled skills, MCP servers and tools from the assembled
    /// parts, so the "full assembly" view reflects this profile.
    fn filter_assembly(&self, data: &mut serde_json::Value) {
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
                for item in self
                    .inventory
                    .items
                    .iter()
                    .filter(|item| item.kind == ItemKind::Skill)
                {
                    if self.profile.item_disabled(item) {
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
                                    .map(|name| {
                                        !self.profile.disabled.is_disabled(ItemKind::Tool, name)
                                    })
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
                                    .map(|name| {
                                        !self.profile.disabled.is_disabled(ItemKind::Mcp, name)
                                    })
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

    fn injected_blocks(&self) -> String {
        let mut out = String::new();
        for item in self
            .inventory
            .items
            .iter()
            .filter(|item| item.kind == ItemKind::Plugin)
        {
            if self.profile.item_disabled(item) {
                continue;
            }
            if !self.plugin_injects.get(&item.id).copied().unwrap_or(false) {
                continue;
            }
            let pin = self
                .profile
                .plugins
                .iter()
                .find(|pin| pin.name == item.name)
                .cloned();
            let dir = pin
                .as_ref()
                .map(|pin| pin.dir.clone())
                .or_else(|| item.path.clone())
                .or_else(|| {
                    harnesser_opencode::packages::find(&item.name).map(|package| package.dir)
                });
            let text = pin
                .as_ref()
                .and_then(|pin| {
                    let mode = harnesser_opencode::packages::current_mode(&pin.name);
                    match mode {
                        Some(mode) if mode != "off" => {
                            harnesser_opencode::packages::preview_mode(&pin.dir, &pin.name, &mode)
                        }
                        Some(_) => None,
                        None => harnesser_opencode::packages::preview(&pin.dir, &pin.name)
                            .map(|(text, _)| text),
                    }
                })
                .or_else(|| {
                    dir.as_ref().and_then(|dir| {
                        harnesser_opencode::adapters::offline(
                            self.core,
                            &self.profile_id,
                            &item.name,
                            dir,
                        )
                        .map(|(text, _)| text)
                    })
                })
                .or_else(|| {
                    dir.as_ref()
                        .and_then(|dir| harnesser_opencode::packages::skill_catalog(dir))
                });
            if let Some(text) = text {
                if !text.trim().is_empty() {
                    out.push_str(&format!(
                        "\n===== injected by {} =====\n{text}\n",
                        item.name
                    ));
                }
            }
        }
        out
    }

    fn verify_assembly(&mut self) {
        let text = match harnesser_opencode::verify::report(self.core, &self.profile_id) {
            Ok(report) => report,
            Err(err) => format!("verification failed: {err}"),
        };
        let mut view = SourceView {
            title: "verify assembly".to_string(),
            files: Vec::new(),
            index: 0,
            lines: Vec::new(),
            scroll: 0,
            note: Some("one live session · temporary probe removed afterwards".to_string()),
            text: Some(text),
        };
        view.load();
        self.source = Some(view);
        self.mode = Mode::Source;
    }

    fn open_built_in_prompt(&mut self, full: bool) {
        let session = match prompt::resolve(None) {
            Ok(session) => session,
            Err(err) => {
                self.status = format!("cannot resolve a session: {err}");
                return;
            }
        };
        let data = match prompt::fetch(&session) {
            Ok(data) => data,
            Err(err) => {
                self.status = format!("cannot read the prompt: {err}");
                return;
            }
        };
        let (title, note, text) = if full {
            let mut data = data.clone();
            self.filter_assembly(&mut data);
            let mut text = prompt::full(&data);
            let injected = self.injected_blocks();
            if !injected.is_empty() {
                text.push_str("\n\n===== plugin injections =====\n");
                text.push_str(
                    "(not exposed by OpenCode's context API; taken from each plugin's own code)\n",
                );
                text.push_str(&injected);
            }
            (
                "Full prompt assembly",
                format!("assembled by OpenCode · session {session} · includes plugin injections"),
                text,
            )
        } else {
            match prompt::base(&data) {
                Some(text) => (
                    "Base system prompt",
                    format!("assembled by OpenCode · session {session}"),
                    text.to_string(),
                ),
                None => {
                    self.status = "session has no assembled prompt yet".to_string();
                    return;
                }
            }
        };
        let mut view = SourceView {
            title: title.into(),
            files: Vec::new(),
            index: 0,
            lines: Vec::new(),
            scroll: 0,
            note: Some(note),
            text: Some(text),
        };
        view.load();
        self.source = Some(view);
        self.mode = Mode::Source;
    }

    fn open_source_path(&mut self, path: &Path) {
        let files = source_files(path);
        if files.is_empty() {
            self.status = format!("no readable source at {}", path.display());
            return;
        }
        let mut view = SourceView {
            title: path
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("source")
                .to_string(),
            files,
            index: 0,
            lines: Vec::new(),
            scroll: 0,
            note: None,
            text: None,
        };
        view.load();
        self.source = Some(view);
        self.mode = Mode::Source;
    }

    fn open_new_profile(&mut self) {
        let source = self
            .profiles
            .get(self.profile_cursor)
            .map(|profile| profile.id.clone())
            .unwrap_or_else(|| "default".to_string());
        let mut name = format!("{source}-copy");
        let mut suffix = 2;
        while self.profiles.iter().any(|profile| profile.id == name) {
            name = format!("{source}-copy-{suffix}");
            suffix += 1;
        }
        self.new_source = source;
        self.new_name = name;
        self.mode = Mode::NewProfile;
    }

    fn create_profile(&mut self) {
        let id = self.new_name.trim().to_string();
        if harnesser_core::validate_id(&id).is_err() {
            self.status = "profile id: lowercase letters, digits, hyphens".to_string();
            return;
        }
        if self.profiles.iter().any(|profile| profile.id == id) {
            self.status = format!("profile {id} already exists");
            return;
        }
        if let Err(err) = self.core.clone_profile(&self.new_source, &id) {
            self.status = err.to_string();
            return;
        }
        if let Ok(profiles) = self.core.profiles() {
            self.profiles = profiles;
            self.profile_cursor = self
                .profiles
                .iter()
                .position(|profile| profile.id == id)
                .unwrap_or(0);
        }
        self.mode = Mode::Normal;
        self.status = format!("created {id} from {}", self.new_source);
    }

    fn render_new_profile_modal(&self, frame: &mut ratatui::Frame<'_>) {
        self.render_modal(
            frame,
            "new profile",
            vec![
                format!("Name: {}█", self.new_name),
                String::new(),
                format!("Copy from: {}", self.new_source),
                String::new(),
                "lowercase letters, digits, hyphens".to_string(),
                "Enter create · Esc cancel".to_string(),
            ],
        );
    }

    fn open_rename_profile(&mut self) {
        if let Some(profile) = self.profiles.get(self.profile_cursor) {
            self.rename_old = profile.id.clone();
            self.rename_name = profile.id.clone();
            self.mode = Mode::RenameProfile;
        }
    }

    fn rename_profile(&mut self) {
        let new_id = self.rename_name.trim().to_string();
        let old_id = self.rename_old.clone();
        if new_id == old_id {
            self.mode = Mode::Normal;
            return;
        }
        if harnesser_core::validate_id(&new_id).is_err() {
            self.status = "profile id: lowercase letters, digits, hyphens".to_string();
            return;
        }
        if self.profiles.iter().any(|profile| profile.id == new_id) {
            self.status = format!("profile {new_id} already exists");
            return;
        }
        if self.profile_id == old_id && self.dirty {
            if let Err(err) = self.save() {
                self.status = err.to_string();
                return;
            }
        }
        if let Err(err) = self.core.rename_profile(&old_id, &new_id) {
            self.status = err.to_string();
            return;
        }
        if self.profile_id == old_id {
            self.profile_id = new_id.clone();
        }
        if let Ok(profiles) = self.core.profiles() {
            self.profiles = profiles;
            self.profile_cursor = self
                .profiles
                .iter()
                .position(|profile| profile.id == self.profile_id)
                .unwrap_or(0);
        }
        if let Ok(inventory) = self.core.inventory_for(&self.profile_id) {
            self.inventory = inventory;
        }
        self.refresh_overlay();
        self.mode = Mode::Normal;
        self.status = format!("renamed {old_id} to {new_id}");
    }

    fn open_delete_profile(&mut self) {
        if self.profiles.len() <= 1 {
            self.status = "cannot delete the last profile".to_string();
            return;
        }
        if let Some(profile) = self.profiles.get(self.profile_cursor) {
            self.delete_target = profile.id.clone();
            self.mode = Mode::ConfirmDeleteProfile;
        }
    }

    fn delete_profile(&mut self) {
        let id = self.delete_target.clone();
        if self.profiles.len() <= 1 {
            self.status = "cannot delete the last profile".to_string();
            self.mode = Mode::Normal;
            return;
        }
        if self.profile_id == id && self.dirty {
            if let Err(err) = self.save() {
                self.status = err.to_string();
                return;
            }
        }
        let backup = match self.core.delete_profile(&id) {
            Ok(backup) => backup,
            Err(err) => {
                self.status = err.to_string();
                self.mode = Mode::Normal;
                return;
            }
        };
        if let Ok(profiles) = self.core.profiles() {
            self.profiles = profiles;
            self.profile_cursor = 0;
            if let Err(err) = self.switch_profile_to(0) {
                self.status = err.to_string();
            }
        }
        self.mode = Mode::Normal;
        self.status = format!("deleted {id}; backup {}", backup.display());
    }

    fn edit_target(&self) -> Option<PathBuf> {
        let item = self.selected_item()?;
        item.path.clone().or_else(|| match item.kind {
            ItemKind::Mcp | ItemKind::Plugin => {
                Some(self.core.roots().opencode_config_dir.join("opencode.jsonc"))
            }
            _ => None,
        })
    }

    fn poll_clone(&mut self) {
        let Some(run) = self.clone_run.clone() else {
            return;
        };
        let (message, finished, error, tool) = {
            let mut state = run.lock().unwrap();
            (
                state.message.clone(),
                state.finished,
                state.error.take(),
                state.tool.clone(),
            )
        };
        if !message.is_empty() {
            self.status = message;
        }
        if finished {
            self.clone_run = None;
            self.clone_cancel = None;
            match (error, tool) {
                (None, Some(tool)) => {
                    self.mode = Mode::Normal;
                    self.open_tool_implementation(&tool);
                }
                (Some(err), _) => self.status = err,
                _ => {}
            }
        }
    }

    fn open_tool_implementation(&mut self, id: &str) {
        match harnesser_opencode::implsrc::read_local(id) {
            Ok(code) => {
                let mut view = SourceView {
                    title: format!("implementation · {id}"),
                    files: Vec::new(),
                    index: 0,
                    lines: Vec::new(),
                    scroll: 0,
                    note: Some(format!(
                        "from {} · upstream main, may differ from the installed version",
                        harnesser_opencode::implsrc::clone_dir().display()
                    )),
                    text: Some(code),
                };
                view.load();
                self.source = Some(view);
                self.mode = Mode::Source;
            }
            Err(err) => self.status = format!("cannot read the implementation: {err}"),
        }
    }

    fn open_agent_prompt(&mut self, agent: &str) {
        if self.dirty {
            if let Err(err) = self.save() {
                self.status = err.to_string();
                return;
            }
        }
        self.status = format!("capturing exact assembled prompt for agent {agent}…");
        match harnesser_opencode::preview::capture(self.core, &self.profile_id, agent) {
            Ok(prompt) => {
                let text = prompt.render(false);
                let mut view = SourceView {
                    title: format!("assembled prompt · agent {agent}"),
                    files: Vec::new(),
                    index: 0,
                    lines: Vec::new(),
                    scroll: 0,
                    note: Some(format!(
                        "profile {} · exact OpenCode system + tool definitions · provider call aborted before sending",
                        self.profile_id
                    )),
                    text: Some(text),
                };
                view.load();
                self.source = Some(view);
                self.mode = Mode::Source;
                self.status = format!("captured exact prompt for agent {agent}");
            }
            Err(err) => self.status = format!("cannot capture agent prompt: {err}"),
        }
    }

    fn open_source(&mut self) {
        let Some(item) = self.selected_item().cloned() else {
            return;
        };
        if item.kind == ItemKind::Agent {
            self.open_agent_prompt(&item.id);
            return;
        }
        // Package plugins: show only the block this plugin injects, not the
        // whole system. Attribution diffs a run with it enabled against one
        // with it disabled.
        if item.kind == ItemKind::Plugin {
            if !self.plugin_injects.get(&item.id).copied().unwrap_or(false) {
                // Infrastructure plugins have no prompt to show: open their code.
                let dir = item.path.clone().or_else(|| {
                    harnesser_opencode::packages::find(&item.name).map(|package| package.dir)
                });
                match dir {
                    Some(dir) => self.open_source_path(&dir),
                    None => self.status = format!("no source recorded for {}", item.name),
                }
                return;
            }
            self.status = format!("capturing {}'s injected prompt…", item.name);
            let pin = self
                .profile
                .plugins
                .iter()
                .find(|pin| pin.name == item.name)
                .cloned();
            if let Some(pin) = pin.clone() {
                let modes = harnesser_opencode::packages::modes(&item.name);
                if !modes.is_empty() {
                    // Show only the mode the plugin is configured with.
                    let mode = harnesser_opencode::packages::current_mode(&item.name)
                        .unwrap_or_else(|| "full".to_string());
                    if mode == "off" {
                        self.status =
                            format!("{} is configured off; nothing is injected", item.name);
                        return;
                    }
                    let text =
                        harnesser_opencode::packages::preview_mode(&pin.dir, &item.name, &mode);
                    match text {
                        Some(text) => {
                            let mut view = SourceView {
                                title: format!("injected prompt · {} · {mode}", item.name),
                                files: Vec::new(),
                                index: 0,
                                lines: Vec::new(),
                                scroll: 0,
                                note: Some(format!(
                                    "profile {} · configured mode {mode} · from the pinned copy",
                                    self.profile_id
                                )),
                                text: Some(text),
                            };
                            view.load();
                            self.source = Some(view);
                            self.mode = Mode::Source;
                        }
                        None => self.status = format!("cannot build mode {mode}"),
                    }
                    return;
                }
            }
            let preview = pin
                .as_ref()
                .and_then(|pin| harnesser_opencode::packages::preview(&pin.dir, &pin.name))
                .or_else(|| {
                    // Unpinned package: run its own code offline.
                    harnesser_opencode::packages::find(&item.name).and_then(|package| {
                        harnesser_opencode::adapters::offline(
                            self.core,
                            &self.profile_id,
                            &item.name,
                            &package.dir,
                        )
                        .or_else(|| {
                            harnesser_opencode::packages::skill_catalog(&package.dir).map(|text| {
                                (
                                    text,
                                    "skill catalog entries injected by this plugin".to_string(),
                                )
                            })
                        })
                        .or_else(|| harnesser_opencode::packages::preview(&package.dir, &item.name))
                    })
                })
                .or_else(|| {
                    // Any plugin with local code: run its own injection code
                    // offline (fast, cached). No session, no probe.
                    item.path.as_ref().and_then(|dir| {
                        harnesser_opencode::adapters::offline(
                            self.core,
                            &self.profile_id,
                            &item.name,
                            dir,
                        )
                    })
                });
            match preview {
                Some((text, note)) if !text.trim().is_empty() => {
                    let mut view = SourceView {
                        title: format!("injected prompt · {}", item.name),
                        files: Vec::new(),
                        index: 0,
                        lines: Vec::new(),
                        scroll: 0,
                        note: Some(format!(
                            "profile {} · {} · {}",
                            self.profile_id, item.name, note
                        )),
                        text: Some(text),
                    };
                    view.load();
                    self.source = Some(view);
                    self.mode = Mode::Source;
                    self.status = format!("{} injected block captured", item.name);
                }
                None if pin.is_none() => {
                    self.status = format!("{} is not pinned — press i to pin it", item.name)
                }
                _ => {
                    let text = format!(
                        "No runtime injection was detected for {} in profile {}.\n\n\
Local plugins often only add a short status line or read a ruleset that lives\n\
elsewhere. For example, caveman's style rules are in the global instructions\n\
file (~/.harnesser/catalog/AGENTS.md), not in the plugin's per-turn text.\n\n\
Open H -> AGENTS.md to read and edit that ruleset.",
                        item.name, self.profile_id
                    );
                    let mut view = SourceView {
                        title: format!("injected prompt · {}", item.name),
                        files: Vec::new(),
                        index: 0,
                        lines: Vec::new(),
                        scroll: 0,
                        note: Some("no runtime injection detected".to_string()),
                        text: Some(text),
                    };
                    view.load();
                    self.source = Some(view);
                    self.mode = Mode::Source;
                    self.status = format!("{}: no runtime injection", item.name);
                }
            }
            return;
        }
        // Built-in tools live inside the OpenCode binary; their implementation
        // comes from a local clone of the upstream source, which the user is
        // asked to create on first view.
        if item.source == Source::Builtin && matches!(item.kind, ItemKind::Tool) {
            if !harnesser_opencode::implsrc::has_clone() {
                self.pending_clone = Some(item.id.clone());
                self.mode = Mode::ConfirmClone;
                self.status = format!(
                    "the implementation of {} lives in the opencode source; clone it to inspect",
                    item.id
                );
                return;
            }
            self.open_tool_implementation(&item.id);
            return;
        }
        if false {
            match prompt::resolve(None)
                .and_then(|session| prompt::fetch(&session).map(|data| (session, data)))
            {
                Ok((session, data)) => {
                    let in_session = prompt::tool_def(&data, &item.id);
                    let mut text = String::new();
                    text.push_str(&format!(
                        "{} · builtin tool · {} in this profile\n\n",
                        item.id,
                        if self.profile.item_disabled(&item) {
                            "disabled"
                        } else {
                            "enabled"
                        }
                    ));
                    text.push_str(&format!("{}\n\n", item.description));
                    match in_session {
                        Some(def) => {
                            if let Some(schema) = prompt::tool_schema(&data, &item.id) {
                                text.push_str(&schema);
                                text.push_str("\n\n");
                            }
                            text.push_str("full definition sent to the model\n");
                            if let Ok(pretty) = serde_json::to_string_pretty(&def) {
                                text.push_str(&pretty);
                            }
                        }
                        None => {
                            let names = prompt::tool_names(&data);
                            let why = match item.id.as_str() {
                                "browser" => "sent only in sessions attached to an IDE or browser.",
                                "list_mcp_resources" | "read_mcp_resource" => {
                                    "sent only when an MCP server is connected in the session."
                                }
                                "generate_image" => {
                                    "sent only with an image-capable provider or agent."
                                }
                                _ => {
                                    "this session did not send it; relaunch the profile \
and try again."
                                }
                            };
                            text.push_str(&format!(
                                "not in this session's tool definitions — {why}\n\n"
                            ));
                            if names.is_empty() {
                                text.push_str("this session carries no tool definitions.");
                            } else {
                                text.push_str(&format!(
                                    "tools in this session: {}",
                                    names.join(", ")
                                ));
                            }
                        }
                    }
                    text.push_str("\n\n── implementation ──────────────\n");
                    match harnesser_opencode::implsrc::fetch(&item.id) {
                        Ok(code) => text.push_str(&format!(
                            "fetched from anomalyco/opencode (main — may differ from \
your installed version)\n\n{code}"
                        )),
                        Err(err) => text.push_str(&format!(
                            "cannot fetch the implementation: {err}\n\nthe implementation \
lives at anomalyco/opencode · {}",
                            files_hint(&item.id)
                        )),
                    }
                    let title = format!("tool · {} · {}", item.id, item.name);
                    let mut view = SourceView {
                        title,
                        files: Vec::new(),
                        index: 0,
                        lines: Vec::new(),
                        scroll: 0,
                        note: Some(format!("from the assembled prompt · session {session}")),
                        text: Some(text),
                    };
                    view.load();
                    self.source = Some(view);
                    self.mode = Mode::Source;
                }
                Err(err) => self.status = format!("cannot read the schema: {err}"),
            }
            return;
        }
        let mut view = SourceView {
            title: item.name.clone(),
            files: Vec::new(),
            index: 0,
            lines: Vec::new(),
            scroll: 0,
            note: None,
            text: None,
        };
        match item.path {
            Some(path) => {
                view.files = source_files(&path);
                if view.files.is_empty() {
                    view.note = Some(format!("No readable source files under {}", path.display()));
                } else {
                    view.load();
                }
            }
            None if item.kind == ItemKind::Tool => {
                view.note = Some(format!(
                    "Built into OpenCode; no local source file. Policy: {}",
                    item.policy.as_deref().unwrap_or("-")
                ));
            }
            None if item.kind == ItemKind::Mcp => {
                view.note = Some(
                    "MCP server source lives in its package or command; no local path recorded."
                        .to_string(),
                );
            }
            None => {
                view.note = Some("No source path recorded for this item.".to_string());
            }
        }
        self.source = Some(view);
        self.mode = Mode::Source;
    }

    fn render_source(&self, frame: &mut ratatui::Frame<'_>, view: &SourceView) {
        let t = self.theme;
        let area = frame.area();
        let mut lines = Vec::new();
        let file = view.files.get(view.index);
        lines.push(Line::from(vec![
            Span::styled(
                " // source ",
                Style::default()
                    .fg(t.bg)
                    .bg(t.accent)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!(
                    " {} ",
                    view.title
                        .chars()
                        .take(area.width.saturating_sub(8) as usize)
                        .collect::<String>()
                ),
                Style::default().fg(t.text).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                match file {
                    Some(path) => format!(
                        "{}/{}  {}",
                        view.index + 1,
                        view.files.len(),
                        path.display()
                    ),
                    None => String::new(),
                },
                Style::default().fg(t.muted),
            ),
        ]));
        lines.push(Line::from(""));
        if let Some(note) = &view.note {
            lines.push(Line::from(Span::styled(
                note.clone(),
                Style::default().fg(t.warn),
            )));
        }
        let height = area.height.saturating_sub(7) as usize;
        let inner = area.width.saturating_sub(9) as usize;
        for (offset, text) in view.lines.iter().skip(view.scroll).take(height).enumerate() {
            let text = text.replace('\t', "    ");
            let text: String = text.chars().take(inner).collect();
            lines.push(Line::from(vec![
                Span::styled(
                    format!("{:>5}  ", view.scroll + offset + 1),
                    Style::default().fg(t.muted),
                ),
                Span::styled(text, Style::default().fg(t.text)),
            ]));
        }
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            "↑↓ scroll  PgUp/PgDn page  [ ] file  g/G top/bottom  e edit  v/Esc close",
            Style::default().fg(t.muted),
        )));
        frame.render_widget(Clear, area);
        frame.render_widget(
            Paragraph::new(lines).block(
                Block::default()
                    .title("")
                    .borders(Borders::ALL)
                    .border_style(Style::default().fg(t.accent))
                    .style(Style::default().bg(t.bg).fg(t.text)),
            ),
            area,
        );
    }

    fn remove_pending(&mut self) {
        let return_to = self.pending_remove_return;
        if let Some((kind, id)) = self.pending_overlay_remove.take() {
            match harnesser_opencode::overlay::remove(self.core, &self.profile_id, kind, &id) {
                Ok(report) => match self.apply_overlay_change() {
                    Ok(()) => {
                        self.refresh_overlay();
                        self.status = format!(
                            "removed overlay {} {id}; backup {}",
                            kind.singular(),
                            report.backup.display()
                        );
                    }
                    Err(err) => self.status = err.to_string(),
                },
                Err(err) => self.status = err.to_string(),
            }
            self.mode = return_to;
            return;
        }
        let Some((kind, id)) = self.pending_remove.take() else {
            self.mode = Mode::Normal;
            return;
        };
        match self.core.remove(kind, &id) {
            Ok(report) => {
                let running = self
                    .core
                    .running_for(&self.profile_id)
                    .ok()
                    .flatten()
                    .is_some();
                let mode = if running {
                    ApplyMode::Live
                } else {
                    ApplyMode::Full
                };
                let _ = self.core.apply(&self.profile_id, None, mode);
                self.reload();
                self.status = format!(
                    "removed {} {id}; backup {}",
                    kind.singular(),
                    report.backup.display()
                );
            }
            Err(err) => self.status = err.to_string(),
        }
        self.mode = Mode::Normal;
    }

    fn harness_visual(&self, entries: &[HarnessEntry]) -> Vec<(Option<usize>, &'static str)> {
        let mut rows = Vec::new();
        let mut last_section = "";
        for (index, entry) in entries.iter().enumerate() {
            if entry.section != last_section {
                rows.push((None, entry.section));
                last_section = entry.section;
            }
            rows.push((Some(index), ""));
        }
        rows
    }

    fn render_harness(&mut self, frame: &mut ratatui::Frame<'_>, area: Rect) {
        let t = self.theme;
        self.harness_area = area;
        let entries = self.harness_entries();
        let visual = self.harness_visual(&entries);
        let outer = Block::default()
            .title(format!(" // harness · {} ", self.profile_id))
            .title_style(Style::default().fg(t.accent).add_modifier(Modifier::BOLD))
            .borders(Borders::ALL)
            .border_style(Style::default().fg(t.accent))
            .style(Style::default().bg(t.bg).fg(t.text));
        frame.render_widget(outer, area);
        let body = area.inner(Margin::new(1, 1));
        let vertical = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Min(1), Constraint::Length(1)])
            .split(body);
        let columns = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Percentage(42), Constraint::Min(0)])
            .split(vertical[0]);
        let height = columns[0].height as usize;
        if height == 0 {
            return;
        }
        let cursor_row = visual
            .iter()
            .position(|(entry, _)| *entry == Some(self.harness_cursor))
            .unwrap_or(0);
        let mut top = self.harness_top.min(visual.len().saturating_sub(1));
        if cursor_row < top {
            top = cursor_row;
        }
        if cursor_row >= top + height {
            top = cursor_row + 1 - height;
        }
        self.harness_top = top;
        let mut lines = Vec::new();
        self.harness_rows.clear();
        for (offset, (entry, section)) in visual.iter().enumerate().skip(top) {
            if lines.len() >= height {
                break;
            }
            let mut y = columns[0].y + lines.len() as u16;
            if let Some(index) = entry {
                let entry = &entries[*index];
                let selected = *index == self.harness_cursor;
                let style = if selected {
                    Style::default().bg(t.accent).fg(t.bg)
                } else {
                    Style::default().fg(t.text)
                };
                let marker = if selected { "▸ " } else { "  " };
                let estimate = entry
                    .tokens
                    .map(|tokens| format!(" ~{} tok", thousands(tokens)))
                    .unwrap_or_default();
                lines.push(Line::from(Span::styled(
                    format!("{marker}{}{estimate}", entry.name),
                    style,
                )));
            } else {
                if offset > 0 {
                    lines.push(Line::default());
                    self.harness_rows.push((y, None));
                    if lines.len() >= height {
                        break;
                    }
                    y = columns[0].y + lines.len() as u16;
                }
                lines.push(Line::from(Span::styled(
                    section.to_string(),
                    Style::default().fg(t.accent).add_modifier(Modifier::BOLD),
                )));
            }
            self.harness_rows.push((y, *entry));
        }
        let list = Paragraph::new(lines).style(Style::default().bg(t.bg));
        frame.render_widget(list, columns[0]);
        let mut detail = Vec::new();
        if let Some(entry) = entries.get(self.harness_cursor) {
            detail.push(Line::from(Span::styled(
                entry.name.clone(),
                Style::default().fg(t.text).add_modifier(Modifier::BOLD),
            )));
            detail.push(Line::from(Span::styled(
                match entry.tokens {
                    Some(tokens) => format!(
                        "{} · ~{} tokens of context",
                        entry.section,
                        thousands(tokens)
                    ),
                    None => entry.section.to_string(),
                },
                Style::default().fg(t.muted),
            )));
            detail.push(Line::default());
            detail.push(Line::from(Span::styled(
                entry.note.clone(),
                Style::default().fg(t.text),
            )));
            detail.push(Line::default());
            detail.push(Line::from(Span::styled(
                "PATH",
                Style::default().fg(t.accent).add_modifier(Modifier::BOLD),
            )));
            detail.push(Line::from(Span::styled(
                entry
                    .path
                    .as_ref()
                    .map(|path| path.display().to_string())
                    .unwrap_or_else(|| "compiled into OpenCode — no local file".to_string()),
                Style::default().fg(t.muted),
            )));
        } else {
            detail.push(Line::from(Span::styled(
                "nothing to show",
                Style::default().fg(t.muted),
            )));
        }
        frame.render_widget(
            Paragraph::new(detail)
                .wrap(Wrap { trim: true })
                .style(Style::default().bg(t.bg)),
            columns[1],
        );
        frame.render_widget(
            Paragraph::new(Span::styled(
                "↑↓ move · Enter/e open · v view · V verify live · Esc close",
                Style::default().fg(t.muted),
            ))
            .style(Style::default().bg(t.bg)),
            vertical[1],
        );
    }

    fn render_permissions(&mut self, frame: &mut ratatui::Frame<'_>, area: Rect) {
        let t = self.theme;
        let rows = self.permission_rows();
        if rows.is_empty() {
            self.permission_cursor = 0;
        } else {
            self.permission_cursor = self.permission_cursor.min(rows.len() - 1);
        }
        let outer = Block::default()
            .title(format!(" // permissions · {} ", self.profile_id))
            .title_style(Style::default().fg(t.accent).add_modifier(Modifier::BOLD))
            .borders(Borders::ALL)
            .border_style(Style::default().fg(t.accent))
            .style(Style::default().bg(t.bg).fg(t.text));
        frame.render_widget(outer, area);
        let body = area.inner(Margin::new(2, 1));
        let vertical = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Min(1), Constraint::Length(1)])
            .split(body);
        let columns = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Percentage(52), Constraint::Min(0)])
            .spacing(1)
            .split(vertical[0]);
        let height = columns[0].height as usize;
        if height == 0 {
            return;
        }
        let left_width = columns[0].width as usize;
        let mut top = self.permission_top.min(rows.len().saturating_sub(height));
        if self.permission_cursor < top {
            top = self.permission_cursor;
        }
        if self.permission_cursor >= top + height {
            top = self.permission_cursor + 1 - height;
        }
        self.permission_top = top;
        let mut lines = Vec::new();
        for (index, row) in rows.iter().enumerate().skip(top).take(height) {
            let selected = index == self.permission_cursor;
            let style = if selected {
                Style::default().bg(t.accent).fg(t.bg)
            } else {
                Style::default().fg(t.text)
            };
            let marker = if selected { "▸ " } else { "  " };
            match row {
                PermissionRow::Action { action, .. } => {
                    let effect = self
                        .profile
                        .permission_wildcard(action)
                        .map(PermissionEffect::label)
                        .unwrap_or("inherited");
                    let specifics = self.profile.permission_custom_count(action);
                    let extra = if specifics > 0 {
                        format!(" +{specifics}")
                    } else {
                        String::new()
                    };
                    let action_w = left_width
                        .saturating_sub(2 + 1 + effect.chars().count() + extra.chars().count())
                        .max(6);
                    let action = truncate_chars(action, action_w);
                    lines.push(Line::from(Span::styled(
                        format!("{marker}{action:<action_w$} {effect}{extra}"),
                        style,
                    )));
                }
                PermissionRow::Rule {
                    resource, effect, ..
                } => {
                    let resource_w = left_width
                        .saturating_sub(4 + 1 + effect.label().chars().count())
                        .max(6);
                    let resource = truncate_chars(resource, resource_w);
                    lines.push(Line::from(Span::styled(
                        format!("  {marker}{resource:<resource_w$} {}", effect.label()),
                        style,
                    )));
                }
            }
        }
        frame.render_widget(
            Paragraph::new(lines).style(Style::default().bg(t.bg)),
            columns[0],
        );
        let mut detail = Vec::new();
        if let Some(row) = rows.get(self.permission_cursor) {
            let (action, effect_text, description, note, instructions) = match row {
                PermissionRow::Action {
                    action,
                    label,
                    description,
                } => {
                    let effect_text = match self.profile.permission_wildcard(action) {
                        Some(effect) => format!("{} (profile wildcard rule)", effect.label()),
                        None => "inherited (shared config decides)".to_string(),
                    };
                    (
                        action.clone(),
                        effect_text,
                        format!("{label}: {description}"),
                        "Wildcard rule for this action. Specific rules below run after it.",
                        "Space cycles inherited → ask → deny → allow → inherited. a adds a rule, x clears this action.",
                    )
                }
                PermissionRow::Rule {
                    action,
                    resource,
                    effect,
                } => (
                    action.clone(),
                    format!("{} (specific rule)", effect.label()),
                    format!("Resource pattern: {resource}"),
                    "Specific rules run after the action's wildcard; last match wins.",
                    "Space cycles allow → ask → deny → allow. e edits this rule, x deletes it.",
                ),
            };
            detail.push(Line::from(Span::styled(
                format!("action: {action}"),
                Style::default().fg(t.text).add_modifier(Modifier::BOLD),
            )));
            detail.push(Line::from(Span::styled(
                description,
                Style::default().fg(t.text),
            )));
            detail.push(Line::default());
            detail.push(Line::from(Span::styled(
                "PROFILE EFFECT",
                Style::default().fg(t.accent).add_modifier(Modifier::BOLD),
            )));
            detail.push(Line::from(Span::styled(
                effect_text,
                Style::default().fg(t.text),
            )));
            detail.push(Line::default());
            detail.push(Line::from(Span::styled(note, Style::default().fg(t.muted))));
            detail.push(Line::from(Span::styled(
                "Profile rules are appended after the shared OpenCode config; last match wins. Hard deny policies still apply.",
                Style::default().fg(t.muted),
            )));
            detail.push(Line::default());
            detail.push(Line::from(Span::styled(
                instructions,
                Style::default().fg(t.muted),
            )));
        }
        frame.render_widget(
            Paragraph::new(detail)
                .wrap(Wrap { trim: true })
                .block(
                    Block::default()
                        .borders(Borders::LEFT)
                        .border_style(Style::default().fg(t.border))
                        .padding(Padding::new(1, 0, 0, 0)),
                )
                .style(Style::default().bg(t.bg)),
            columns[1],
        );
        frame.render_widget(
            Paragraph::new(Span::styled(
                "space cycle · a add rule · e edit · x delete/clear · r reset all · s save · Esc close",
                Style::default().fg(t.muted),
            ))
            .style(Style::default().bg(t.bg)),
            vertical[1],
        );
    }

    fn render_permission_form(&self, frame: &mut ratatui::Frame<'_>) {
        let Some(form) = &self.permission_form else {
            return;
        };
        let cursor = |field: usize| if form.field == field { "█" } else { "" };
        let mut lines = Vec::new();
        if let Some((old_action, old_resource)) = &form.original {
            lines.push(format!("editing: {old_action} {old_resource}"));
            lines.push(String::new());
        }
        lines.push("Action".to_string());
        lines.push(format!("{}{}", form.action, cursor(0)));
        lines.push(String::new());
        lines.push("Resource (pattern; * = all; e.g. git push *)".to_string());
        lines.push(format!("{}{}", form.resource, cursor(1)));
        lines.push(String::new());
        lines.push("Effect".to_string());
        lines.push(format!("‹ {} ›{}", form.effect.label(), cursor(2)));
        lines.push(String::new());
        lines.push(
            "Tab/↑↓ field · type to edit · Space cycle effect · Enter save · Esc cancel"
                .to_string(),
        );
        self.render_modal(frame, "permission rule", lines);
    }

    fn render_overlay(&mut self, frame: &mut ratatui::Frame<'_>, area: Rect) {
        let t = self.theme;
        self.overlay_area = area;
        let entries = self.overlay_entries.clone();
        if entries.is_empty() {
            self.overlay_cursor = 0;
        } else {
            self.overlay_cursor = self.overlay_cursor.min(entries.len() - 1);
        }
        let outer = Block::default()
            .title(format!(
                " // overlay · {} · {} entries · ↑ shadows · ! missing ",
                self.profile_id,
                entries.len()
            ))
            .title_style(Style::default().fg(t.accent).add_modifier(Modifier::BOLD))
            .borders(Borders::ALL)
            .border_style(Style::default().fg(t.accent))
            .style(Style::default().bg(t.bg).fg(t.text));
        frame.render_widget(outer, area);
        let body = area.inner(Margin::new(2, 1));
        let vertical = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Min(1), Constraint::Length(1)])
            .split(body);
        let columns = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Percentage(48), Constraint::Min(0)])
            .spacing(1)
            .split(vertical[0]);
        let height = columns[0].height as usize;
        if height == 0 {
            return;
        }
        let left_width = columns[0].width as usize;
        let mut top = self.overlay_top.min(entries.len().saturating_sub(height));
        if self.overlay_cursor < top {
            top = self.overlay_cursor;
        }
        if self.overlay_cursor >= top + height {
            top = self.overlay_cursor + 1 - height;
        }
        self.overlay_top = top;
        let mut lines = Vec::new();
        self.overlay_rows.clear();
        if entries.is_empty() {
            lines.push(Line::from(Span::styled(
                "no overlay entries for this profile",
                Style::default().fg(t.muted),
            )));
            lines.push(Line::from(Span::styled(
                "press I to install a plugin, agent, command, skill, MCP server,",
                Style::default().fg(t.muted),
            )));
            lines.push(Line::from(Span::styled(
                "instructions file, or config patch into this profile only.",
                Style::default().fg(t.muted),
            )));
        }
        for (index, entry) in entries.iter().enumerate().skip(top).take(height) {
            let selected = index == self.overlay_cursor;
            let style = if selected {
                Style::default().bg(t.accent).fg(t.bg)
            } else {
                Style::default().fg(t.text)
            };
            let marker = if selected { "▸ " } else { "  " };
            let kind_label = match entry.kind {
                OverlayKind::Plugin => "plugin",
                OverlayKind::Agent => "agent",
                OverlayKind::Command => "command",
                OverlayKind::Skill => "skill",
                OverlayKind::Mcp => "mcp",
                OverlayKind::Instructions => "rules",
                OverlayKind::Config => "config",
            };
            let kind = truncate_chars(kind_label, 8);
            let source = truncate_chars(&entry.source, 7);
            let mut flags = String::new();
            if entry.shadows_catalog {
                flags.push('↑');
            }
            if !entry.exists {
                flags.push('!');
            }
            let used = 2 + 8 + 1 + 1 + 7 + 1 + flags.chars().count();
            let id_w = left_width.saturating_sub(used).max(6);
            let id = truncate_chars(&entry.id, id_w);
            let row = format!("{marker}{kind:<8} {id:<id_w$} {source:<7} {flags}");
            let y = columns[0].y + lines.len() as u16;
            self.overlay_rows.push((y, index));
            lines.push(Line::from(Span::styled(row, style)));
        }
        frame.render_widget(
            Paragraph::new(lines).style(Style::default().bg(t.bg)),
            columns[0],
        );
        let mut detail = Vec::new();
        if let Some(entry) = entries.get(self.overlay_cursor) {
            detail.push(Line::from(Span::styled(
                format!("{} {}", entry.kind.singular(), entry.id),
                Style::default().fg(t.text).add_modifier(Modifier::BOLD),
            )));
            detail.push(Line::from(Span::styled(
                format!(
                    "{} · {} · {}",
                    entry.kind.label(),
                    if entry.exists { "present" } else { "MISSING" },
                    if entry.shadows_catalog {
                        "shadows catalog"
                    } else {
                        "profile-only"
                    }
                ),
                Style::default().fg(t.muted),
            )));
            detail.push(Line::default());
            let mut field = |label: &str, value: String| {
                detail.push(Line::from(vec![
                    Span::styled(format!("{label:<10}"), Style::default().fg(t.muted)),
                    Span::styled(value, Style::default().fg(t.text)),
                ]));
            };
            field("path", entry.path.display().to_string());
            field("source", entry.source.clone());
            field("spec", entry.spec.clone());
            if !entry.version.is_empty() {
                field("version", entry.version.clone());
            }
            if !entry.hash.is_empty() {
                field("hash", entry.hash.clone());
            }
            if entry.installed_at > 0 {
                field("installed", format!("unix {}", entry.installed_at));
            }
            field(
                "scope",
                if entry.shadows_catalog {
                    format!(
                        "profile {} only; replaces the catalog asset of the same id",
                        self.profile_id
                    )
                } else {
                    format!("profile {} only", self.profile_id)
                },
            );
            detail.push(Line::default());
            detail.push(Line::from(Span::styled(
                "Overlay entries live in ~/.harnesser/profiles/<id>/ with manifest.json.",
                Style::default().fg(t.muted),
            )));
            detail.push(Line::from(Span::styled(
                "The catalog remains unchanged for every other profile.",
                Style::default().fg(t.muted),
            )));
        } else {
            detail.push(Line::from(Span::styled(
                "Installing into a profile keeps the asset private to that profile.",
                Style::default().fg(t.muted),
            )));
            detail.push(Line::default());
            detail.push(Line::from(Span::styled(
                "Use --from-catalog semantics for assets copied from the shared catalog.",
                Style::default().fg(t.muted),
            )));
        }
        frame.render_widget(
            Paragraph::new(detail)
                .wrap(Wrap { trim: true })
                .block(
                    Block::default()
                        .borders(Borders::LEFT)
                        .border_style(Style::default().fg(t.border))
                        .padding(Padding::new(1, 0, 0, 0)),
                )
                .style(Style::default().bg(t.bg)),
            columns[1],
        );
        frame.render_widget(
            Paragraph::new(Span::styled(
                "↑↓ move · Enter/v view · e edit · u update · I install · x remove · Esc assets",
                Style::default().fg(t.muted),
            ))
            .style(Style::default().bg(t.bg)),
            vertical[1],
        );
    }

    fn render_install_overlay_modal(&self, frame: &mut ratatui::Frame<'_>) {
        let Some(form) = &self.install_form else {
            return;
        };
        let kind = INSTALL_KINDS[form.kind.min(INSTALL_KINDS.len() - 1)];
        let cursor = |field: usize| if form.field == field { "█" } else { "" };
        let mut lines = vec![format!(
            "profile {} · install into profile overlay only",
            self.profile_id
        )];
        if let Some(error) = &form.error {
            lines.push(format!("error: {error}"));
        }
        lines.push(String::new());
        lines.push("Kind".to_string());
        lines.push(format!("‹ {} ›{}", kind.singular(), cursor(0)));
        lines.push(String::new());
        lines.push(
            "Source (path, github:owner/repo#ref, npm spec, inline JSON for mcp)".to_string(),
        );
        lines.push(format!("{}{}", form.source, cursor(1)));
        lines.push(String::new());
        lines.push(
            match kind {
                OverlayKind::Config => {
                    "Config filename (opencode.json | opencode.jsonc | cli.json | tui.json)"
                }
                OverlayKind::Mcp => "MCP server name",
                OverlayKind::Instructions => "Name (ignored; stored as AGENTS.md)",
                _ => "Name override (optional)",
            }
            .to_string(),
        );
        lines.push(format!("{}{}", form.name, cursor(2)));
        lines.push(String::new());
        lines.push(format!(
            "Replace existing / shadow catalog: {}{}",
            if form.replace { "[x]" } else { "[ ]" },
            cursor(3)
        ));
        lines.push(String::new());
        lines.push(
            "Tab/↑↓ field · ←→ change kind/replace · type to edit · Enter install · Esc cancel"
                .to_string(),
        );
        self.render_modal(frame, "install overlay", lines);
    }

    fn render_settings(&mut self, frame: &mut ratatui::Frame<'_>, area: Rect, agent_mode: bool) {
        let t = self.theme;
        let agent = self.agent_setting_id.clone().unwrap_or_default();
        let rows = if agent_mode {
            self.agent_setting_rows(&agent)
        } else {
            self.setting_rows()
        };
        let (cursor, top_field) = if agent_mode {
            (&mut self.agent_setting_cursor, &mut self.agent_setting_top)
        } else {
            (&mut self.setting_cursor, &mut self.setting_top)
        };
        if rows.is_empty() {
            *cursor = 0;
        } else {
            *cursor = (*cursor).min(rows.len() - 1);
        }
        let title = if agent_mode {
            format!(" // agent · {} · {} ", agent, self.profile_id)
        } else {
            format!(" // settings · {} ", self.profile_id)
        };
        let outer = Block::default()
            .title(title)
            .title_style(Style::default().fg(t.accent).add_modifier(Modifier::BOLD))
            .borders(Borders::ALL)
            .border_style(Style::default().fg(t.accent))
            .style(Style::default().bg(t.bg).fg(t.text));
        frame.render_widget(outer, area);
        let body = area.inner(Margin::new(2, 1));
        let vertical = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Min(1), Constraint::Length(1)])
            .split(body);
        let columns = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Percentage(52), Constraint::Min(0)])
            .spacing(1)
            .split(vertical[0]);
        let height = columns[0].height as usize;
        if height == 0 {
            return;
        }
        let left_width = columns[0].width as usize;
        let key_w = 18.min(left_width / 2).max(6);
        let value_w = left_width.saturating_sub(3 + key_w).max(6);
        let mut top = (*top_field).min(rows.len().saturating_sub(height));
        if *cursor < top {
            top = *cursor;
        }
        if *cursor >= top + height {
            top = *cursor + 1 - height;
        }
        *top_field = top;
        let mut lines = Vec::new();
        for (index, row) in rows.iter().enumerate().skip(top).take(height) {
            let selected = index == *cursor;
            let style = if selected {
                Style::default().bg(t.accent).fg(t.bg)
            } else {
                Style::default().fg(t.text)
            };
            let marker = if selected { "▸ " } else { "  " };
            let key = truncate_chars(&row.key, key_w);
            let value = row
                .value
                .as_ref()
                .map(format_json_value)
                .unwrap_or_else(|| "(inherited)".to_string());
            let value = truncate_chars(&value, value_w);
            lines.push(Line::from(Span::styled(
                format!("{marker}{key:<key_w$} {value}"),
                style,
            )));
        }
        frame.render_widget(
            Paragraph::new(lines).style(Style::default().bg(t.bg)),
            columns[0],
        );
        let mut detail = Vec::new();
        if let Some(row) = rows.get(*cursor) {
            detail.push(Line::from(Span::styled(
                format!("{}  ({})", row.label, row.key),
                Style::default().fg(t.text).add_modifier(Modifier::BOLD),
            )));
            detail.push(Line::from(Span::styled(
                row.description.clone(),
                Style::default().fg(t.text),
            )));
            detail.push(Line::default());
            detail.push(Line::from(Span::styled(
                "PROFILE OVERRIDE",
                Style::default().fg(t.accent).add_modifier(Modifier::BOLD),
            )));
            match &row.value {
                Some(value) => match serde_json::to_string_pretty(value) {
                    Ok(text) => {
                        for line in text.lines() {
                            detail.push(Line::from(Span::styled(
                                line.to_string(),
                                Style::default().fg(t.text),
                            )));
                        }
                    }
                    Err(_) => detail.push(Line::from(Span::styled(
                        format_json_value(value),
                        Style::default().fg(t.text),
                    ))),
                },
                None => detail.push(Line::from(Span::styled(
                    "inherited from the catalog config",
                    Style::default().fg(t.muted),
                ))),
            }
            if !agent_mode {
                let catalog = self.catalog_setting_value(&row.key);
                let effective = row.value.clone().or_else(|| catalog.clone());
                detail.push(Line::default());
                detail.push(Line::from(Span::styled(
                    "EFFECTIVE VALUE",
                    Style::default().fg(t.accent).add_modifier(Modifier::BOLD),
                )));
                match &effective {
                    Some(value) => match serde_json::to_string_pretty(value) {
                        Ok(text) => {
                            for line in text.lines().take(12) {
                                detail.push(Line::from(Span::styled(
                                    line.to_string(),
                                    Style::default().fg(t.text),
                                )));
                            }
                        }
                        Err(_) => detail.push(Line::from(Span::styled(
                            format_json_value(value),
                            Style::default().fg(t.text),
                        ))),
                    },
                    None => detail.push(Line::from(Span::styled(
                        "(unset; OpenCode default applies)",
                        Style::default().fg(t.muted),
                    ))),
                }
                detail.push(Line::default());
                detail.push(Line::from(Span::styled(
                    "SOURCE",
                    Style::default().fg(t.accent).add_modifier(Modifier::BOLD),
                )));
                let source = match (&row.value, &catalog) {
                    (Some(_), _) => "profile override · written to overrides.json",
                    (None, Some(_)) => "catalog config · inherited",
                    (None, None) => "OpenCode default · not set in catalog or profile",
                };
                detail.push(Line::from(Span::styled(
                    source.to_string(),
                    Style::default().fg(t.text),
                )));
                let overlay = self.core.roots().overlay_dir(&self.profile_id);
                let patches: Vec<&str> = ["opencode.json", "opencode.jsonc"]
                    .into_iter()
                    .filter(|name| overlay.join(name).is_file())
                    .collect();
                if !patches.is_empty() {
                    detail.push(Line::from(Span::styled(
                        format!("overlay config patch: {}", patches.join(", ")),
                        Style::default().fg(t.muted),
                    )));
                }
            } else {
                detail.push(Line::default());
                detail.push(Line::from(Span::styled(
                    "EFFECTIVE AGENT",
                    Style::default().fg(t.accent).add_modifier(Modifier::BOLD),
                )));
                detail.push(Line::from(Span::styled(
                    "profile agent override merges over the agent definition when applied",
                    Style::default().fg(t.text),
                )));
            }
            detail.push(Line::default());
            detail.push(Line::from(Span::styled(
                if agent_mode {
                    format!(
                        "Saved into profile agents.{agent}; written to overrides.json and overrides the agent definition when applied."
                    )
                } else {
                    "Saved into profile settings; written to overrides.json and overrides the catalog config when applied."
                        .to_string()
                },
                Style::default().fg(t.muted),
            )));
        }
        frame.render_widget(
            Paragraph::new(detail)
                .wrap(Wrap { trim: true })
                .block(
                    Block::default()
                        .borders(Borders::LEFT)
                        .border_style(Style::default().fg(t.border))
                        .padding(Padding::new(1, 0, 0, 0)),
                )
                .style(Style::default().bg(t.bg)),
            columns[1],
        );
        let footer = if agent_mode {
            "↑↓ move · Enter/e edit · a add field · x remove override · s save · Esc close"
        } else {
            "↑↓ move · Enter/e edit · a add custom key · x inherit · s save · Esc close"
        };
        frame.render_widget(
            Paragraph::new(Span::styled(footer, Style::default().fg(t.muted)))
                .style(Style::default().bg(t.bg)),
            vertical[1],
        );
    }

    fn render_setting_form(&self, frame: &mut ratatui::Frame<'_>) {
        let Some(form) = &self.json_form else {
            return;
        };
        let cursor = |field: usize| if form.field == field { "█" } else { "" };
        let mut lines = Vec::new();
        match form.kind {
            JsonFormKind::Setting => {
                lines.push(format!("profile {} · settings", self.profile_id));
                lines.push(String::new());
                lines.push("Key (dot paths allowed; a.b.c)".to_string());
                if form.key_editable {
                    lines.push(format!("{}{}", form.key, cursor(0)));
                } else {
                    lines.push(form.key.clone());
                }
                lines.push(String::new());
                lines.push("Value (JSON; bare text becomes a string; empty = inherit)".to_string());
                lines.push(format!("{}{}", form.value, cursor(1)));
            }
            JsonFormKind::Agent => {
                lines.push(format!(
                    "profile {} · agent {}",
                    self.profile_id,
                    form.agent.clone().unwrap_or_default()
                ));
                lines.push(String::new());
                lines.push("Field".to_string());
                if form.key_editable {
                    lines.push(format!("{}{}", form.key, cursor(0)));
                } else {
                    lines.push(form.key.clone());
                }
                lines.push(String::new());
                lines.push("Value (JSON; bare text becomes a string; empty = inherit)".to_string());
                lines.push(format!("{}{}", form.value, cursor(1)));
            }
        }
        lines.push(String::new());
        lines.push("Tab/↑↓ field · type to edit · Enter save · Esc cancel".to_string());
        self.render_modal(frame, "profile override", lines);
    }

    fn render_modal(&self, frame: &mut ratatui::Frame<'_>, title: &str, lines: Vec<String>) {
        let t = self.theme;
        let area = centered(frame.area(), 72, 62);
        frame.render_widget(Clear, area);
        let border = if title == "remove" {
            t.danger
        } else {
            t.accent
        };
        let body = Paragraph::new(lines.join("\n"))
            .block(
                Block::default()
                    .title(format!(" {title} "))
                    .title_style(Style::default().fg(border).add_modifier(Modifier::BOLD))
                    .borders(Borders::ALL)
                    .border_style(Style::default().fg(border))
                    .style(Style::default().bg(t.panel).fg(t.text)),
            )
            .wrap(Wrap { trim: true });
        frame.render_widget(body, area);
    }
}

fn centered(area: Rect, percent_x: u16, percent_y: u16) -> Rect {
    let width = (area.width * percent_x / 100).min(110);
    let height = (area.height * percent_y / 100).min(34);
    Rect {
        x: area.x + (area.width.saturating_sub(width)) / 2,
        y: area.y + (area.height.saturating_sub(height)) / 2,
        width,
        height,
    }
}

fn format_json_value(value: &serde_json::Value) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| value.to_string())
}

fn set_setting_path(
    map: &mut serde_json::Map<String, serde_json::Value>,
    key: &str,
    value: serde_json::Value,
) -> std::result::Result<(), String> {
    let parts: Vec<&str> = key.split('.').filter(|part| !part.is_empty()).collect();
    if parts.is_empty() {
        return Err("key cannot be empty".to_string());
    }
    set_value_path(map, &parts, value)
}

fn set_value_path(
    map: &mut serde_json::Map<String, serde_json::Value>,
    parts: &[&str],
    value: serde_json::Value,
) -> std::result::Result<(), String> {
    let Some((head, rest)) = parts.split_first() else {
        return Err("key cannot be empty".to_string());
    };
    if rest.is_empty() {
        map.insert((*head).to_string(), value);
        return Ok(());
    }
    let entry = map
        .entry((*head).to_string())
        .or_insert_with(|| serde_json::Value::Object(serde_json::Map::new()));
    let serde_json::Value::Object(child) = entry else {
        return Err(format!("{head} is not an object"));
    };
    set_value_path(child, rest, value)
}

fn remove_setting_path(map: &mut serde_json::Map<String, serde_json::Value>, key: &str) -> bool {
    let parts: Vec<&str> = key.split('.').filter(|part| !part.is_empty()).collect();
    if parts.is_empty() {
        return false;
    }
    remove_value_path(map, &parts)
}

fn remove_value_path(map: &mut serde_json::Map<String, serde_json::Value>, parts: &[&str]) -> bool {
    let Some((head, rest)) = parts.split_first() else {
        return false;
    };
    if rest.is_empty() {
        return map.remove(*head).is_some();
    }
    let Some(serde_json::Value::Object(child)) = map.get_mut(*head) else {
        return false;
    };
    let removed = remove_value_path(child, rest);
    if removed && child.is_empty() {
        map.remove(*head);
    }
    removed
}

fn parse_json_value(raw: &str) -> std::result::Result<serde_json::Value, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("value cannot be empty".to_string());
    }
    Ok(serde_json::from_str(trimmed)
        .unwrap_or_else(|_| serde_json::Value::String(trimmed.to_string())))
}

fn edit_path(path: &Path) -> Result<()> {
    let editor = std::env::var("VISUAL")
        .or_else(|_| std::env::var("EDITOR"))
        .unwrap_or_else(|_| "vi".to_string());
    let mut parts = editor.split_whitespace();
    let program = parts.next().unwrap_or("vi");
    let status = std::process::Command::new(program)
        .args(parts)
        .arg(path)
        .status()
        .map_err(|err| Error::io(format!("start editor {editor}"), err))?;
    if status.success() {
        Ok(())
    } else {
        Err(Error::InvalidInput(format!(
            "editor {editor} exited with {}",
            status.code().unwrap_or(1)
        )))
    }
}

fn setup() -> Result<Term> {
    enable_raw_mode().map_err(|err| Error::io("enable raw mode", err))?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen, EnableMouseCapture)
        .map_err(|err| Error::io("enter alternate screen", err))?;
    Terminal::new(CrosstermBackend::new(stdout)).map_err(|err| Error::io("terminal", err))
}

fn restore() -> Result<()> {
    disable_raw_mode().map_err(|err| Error::io("disable raw mode", err))?;
    execute!(io::stdout(), LeaveAlternateScreen, DisableMouseCapture)
        .map_err(|err| Error::io("leave alternate screen", err))
}

#[cfg(test)]
mod tests {
    use super::*;
    use harnesser_core::domain::RemovalReport;
    use harnesser_core::domain::{Inventory, Item, Source, Warning};
    use harnesser_core::ports::{
        ApplyReport, Change, Harness, LaunchRequest, LaunchSpec, Plan, ReloadHint, ScanContext,
    };
    use harnesser_core::Roots;
    use ratatui::backend::TestBackend;
    use std::collections::BTreeMap;
    use std::path::{Path, PathBuf};

    struct FakeHarness;

    impl Harness for FakeHarness {
        fn id(&self) -> &'static str {
            "opencode"
        }

        fn scan(&self, _ctx: &ScanContext) -> Result<Inventory> {
            Ok(Inventory {
                harness: "opencode".into(),
                source_dir: PathBuf::from("/tmp"),
                items: vec![
                    Item {
                        id: "build".into(),
                        kind: ItemKind::Agent,
                        name: "Build".into(),
                        description: "Default agent".into(),
                        source: Source::Builtin,
                        path: None,
                        policy: None,
                        detail: Some("built-in".into()),
                        shadows_catalog: false,
                    },
                    Item {
                        id: "plug".into(),
                        kind: ItemKind::Plugin,
                        name: "plug".into(),
                        description: "Test plugin".into(),
                        source: Source::Global,
                        path: Some(PathBuf::from("/tmp/harnesser-source-view.ts")),
                        policy: None,
                        detail: None,
                        shadows_catalog: false,
                    },
                ],
                warnings: vec![Warning::new("test", "warning")],
            })
        }

        fn plan(
            &self,
            _p: &Profile,
            _i: &Inventory,
            dest: &Path,
            _overlay_dir: Option<&Path>,
        ) -> Result<Plan> {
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

        fn apply(&self, _plan: &Plan, _mode: ApplyMode) -> Result<ApplyReport> {
            Ok(ApplyReport {
                changed: vec![Change {
                    action: harnesser_core::ports::ChangeAction::Create,
                    path: PathBuf::from("/tmp/x"),
                }],
                warnings: vec![],
                reload: ReloadHint::None,
            })
        }

        fn launch_spec(&self, _plan: &Plan, _request: &LaunchRequest) -> Result<LaunchSpec> {
            Ok(LaunchSpec {
                program: "true".into(),
                args: vec![],
                env: BTreeMap::new(),
                cwd: None,
            })
        }

        fn remove(&self, _config_dir: &Path, item: &Item, backup: &Path) -> Result<RemovalReport> {
            Ok(RemovalReport {
                kind: item.kind,
                id: item.id.clone(),
                backup: backup.to_path_buf(),
                removed: vec![],
                config_files: vec![],
                warnings: vec![],
            })
        }
    }

    pub(super) fn core() -> (Core, PathBuf) {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|value| value.as_nanos())
            .unwrap_or(0);
        let temp =
            std::env::temp_dir().join(format!("harnesser-tui-{}-{nanos}", std::process::id()));
        let _ = std::fs::remove_dir_all(&temp);
        let roots = Roots::for_home(&temp);
        let core = Core::new(roots, Box::new(FakeHarness));
        core.save_profile("default", &Profile::default()).unwrap();
        (core, temp)
    }

    fn browser<'a>(core: &'a Core) -> App<'a> {
        App::new(core).unwrap()
    }

    fn permission_action_index(rows: &[PermissionRow], action: &str) -> usize {
        rows.iter()
            .position(|row| {
                matches!(row, PermissionRow::Action { action: candidate, .. } if candidate == action)
            })
            .unwrap()
    }

    #[test]
    fn categories_cover_every_kind() {
        assert_eq!(ItemKind::ALL.len(), 6);
    }

    #[test]
    fn centered_stays_inside() {
        let area = Rect::new(0, 0, 80, 24);
        let modal = centered(area, 70, 60);
        assert!(modal.x + modal.width <= area.width);
        assert!(modal.y + modal.height <= area.height);
    }

    #[test]
    fn source_files_skip_secrets_and_prefer_readme() {
        let temp = std::env::temp_dir().join(format!("harnesser-source-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&temp);
        std::fs::create_dir_all(&temp).unwrap();
        std::fs::write(temp.join("index.ts"), "export const x = 1\n").unwrap();
        std::fs::write(temp.join("README.md"), "# plugin\n").unwrap();
        std::fs::write(temp.join(".env"), "TOKEN=secret\n").unwrap();
        let files = source_files(&temp);
        assert!(files.iter().any(|path| path.ends_with("README.md")));
        assert!(files.iter().any(|path| path.ends_with("index.ts")));
        assert!(!files.iter().any(|path| path.ends_with(".env")));
        let mut view = SourceView {
            title: "test".into(),
            files,
            index: 0,
            lines: vec![],
            scroll: 0,
            note: None,
            text: None,
        };
        view.load();
        assert!(!view.lines.is_empty());
        let _ = std::fs::remove_dir_all(&temp);
    }

    #[test]
    fn source_view_shows_literal_prompt_text() {
        let mut view = SourceView {
            title: "base".into(),
            files: vec![],
            index: 0,
            lines: vec![],
            scroll: 0,
            note: None,
            text: Some("You are opencode\nSecond line".into()),
        };
        view.load();
        assert_eq!(view.lines, vec!["You are opencode", "Second line"]);
    }

    #[test]
    fn renders_palette_and_theme_picker() {
        let (core, temp) = core();
        let mut app = browser(&core);
        app.open_palette();
        let mut terminal = Terminal::new(TestBackend::new(100, 30)).unwrap();
        terminal.draw(|frame| app.render(frame)).unwrap();
        let content: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        assert!(content.contains("commands"));
        assert!(content.contains("Change theme"));
        app.mode = Mode::Themes;
        terminal.draw(|frame| app.render(frame)).unwrap();
        let content: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        assert!(content.contains("Catppuccin Mocha"));
        let _ = std::fs::remove_dir_all(&temp);
    }

    #[test]
    fn global_search_finds_other_kinds() {
        let (core, temp) = core();
        let mut app = browser(&core);
        app.filter = "plug".to_string();
        let results = app.items();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].kind, ItemKind::Plugin);
        let item = results[0].clone();
        app.jump_to_item(&item);
        assert!(app.filter.is_empty());
        assert_eq!(
            app.selected_item().map(|item| item.id.as_str()),
            Some("plug")
        );
        let _ = std::fs::remove_dir_all(&temp);
    }

    #[test]
    fn profile_sidebar_shows_all_profiles() {
        let (core, temp) = core();
        core.save_profile("other", &Profile::default()).unwrap();
        let mut app = App::new(&core).unwrap();
        let mut terminal = Terminal::new(TestBackend::new(100, 30)).unwrap();
        terminal.draw(|frame| app.render(frame)).unwrap();
        let content: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        assert!(content.contains("default"));
        assert!(content.contains("other"));
        assert_eq!(app.profiles.len(), 2);
        let _ = std::fs::remove_dir_all(&temp);
    }

    #[test]
    fn profile_home_creates_copy() {
        let (core, temp) = core();
        let mut defaults = core.profile("default").unwrap();
        defaults.description = "source description".to_string();
        core.save_profile("default", &defaults).unwrap();
        let mut app = App::new(&core).unwrap();
        app.handle(KeyCode::Char('n')).unwrap();
        assert_eq!(app.mode, Mode::NewProfile);
        app.new_name = "work".to_string();
        app.handle(KeyCode::Enter).unwrap();
        assert_eq!(app.mode, Mode::Normal);
        assert!(app.profiles.iter().any(|profile| profile.id == "work"));
        assert_eq!(
            core.profile("work").unwrap().description,
            "source description"
        );
        let _ = std::fs::remove_dir_all(&temp);
    }

    #[test]
    fn profile_home_renames_and_deletes_with_backup() {
        let (core, temp) = core();
        core.save_profile("other", &Profile::default()).unwrap();
        let mut app = App::new(&core).unwrap();
        app.profile_cursor = 1;
        app.handle(KeyCode::Char('r')).unwrap();
        app.rename_name = "renamed".to_string();
        app.handle(KeyCode::Enter).unwrap();
        assert!(app.profiles.iter().any(|profile| profile.id == "renamed"));
        assert!(!app.profiles.iter().any(|profile| profile.id == "other"));

        app.profile_cursor = app
            .profiles
            .iter()
            .position(|profile| profile.id == "renamed")
            .unwrap();
        app.handle(KeyCode::Char('X')).unwrap();
        app.handle(KeyCode::Char('y')).unwrap();
        assert!(!app.profiles.iter().any(|profile| profile.id == "renamed"));
        let backup_dir = core.roots().state_dir.join("removed/profiles");
        assert!(fs::read_dir(&backup_dir).unwrap().next().is_some());
        let _ = std::fs::remove_dir_all(&temp);
    }

    #[test]
    fn renders_browser_after_profile_choice() {
        let (core, temp) = core();
        let mut app = browser(&core);
        let mut terminal = Terminal::new(TestBackend::new(100, 30)).unwrap();
        terminal.draw(|frame| app.render(frame)).unwrap();
        let content: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        assert!(content.contains("agents"));

        assert!(content.contains("details"));
        assert!(content.contains("[space] toggle"));
        assert!(content.contains("[a] permissions"));
        let _ = std::fs::remove_dir_all(&temp);
    }

    #[test]
    fn renders_at_80x24() {
        let (core, temp) = core();
        let mut app = browser(&core);
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
        terminal.draw(|frame| app.render(frame)).unwrap();
        let content: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        assert!(content.contains("[space]"));
        assert!(content.contains("toggle"));
        assert!(content.contains("details"));
        let _ = std::fs::remove_dir_all(&temp);
    }

    #[test]
    fn mouse_selects_profile_sidebar() {
        let (core, temp) = core();
        core.save_profile("other", &Profile::default()).unwrap();
        let mut app = App::new(&core).unwrap();
        let mut terminal = Terminal::new(TestBackend::new(100, 30)).unwrap();
        terminal.draw(|frame| app.render(frame)).unwrap();
        let (row, _) = app.sidebar_rows[1];
        app.handle_mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: app.sidebar_rect.x + 2,
            row,
            modifiers: crossterm::event::KeyModifiers::NONE,
        })
        .unwrap();
        assert_eq!(app.profile_cursor, 1);
        let _ = std::fs::remove_dir_all(&temp);
    }

    #[test]
    fn mouse_clicks_category_list_and_actions() {
        let (core, temp) = core();
        let mut app = browser(&core);
        let mut terminal = Terminal::new(TestBackend::new(100, 30)).unwrap();
        terminal.draw(|frame| app.render(frame)).unwrap();
        app.handle_mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: app.layout.list.x + 1,
            row: app.layout.list.y + 1,
            modifiers: crossterm::event::KeyModifiers::NONE,
        })
        .unwrap();
        assert_eq!(app.selected, 0);
        let actions = app.action_hits.clone();
        assert!(!actions.is_empty());
        app.handle_mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: actions[0].0,
            row: app.layout.actions.y,
            modifiers: crossterm::event::KeyModifiers::NONE,
        })
        .unwrap();
        let _ = std::fs::remove_dir_all(&temp);
    }

    #[test]
    fn p_key_switches_profile() {
        let (core, temp) = core();
        core.save_profile("other", &Profile::default()).unwrap();
        let mut app = App::new(&core).unwrap();
        assert_eq!(app.profile_id, "default");
        app.handle(KeyCode::Char('p')).unwrap();
        assert_eq!(app.profile_id, "other");
        app.handle(KeyCode::Char('p')).unwrap();
        assert_eq!(app.profile_id, "default");
        let _ = std::fs::remove_dir_all(&temp);
    }

    #[test]
    fn digits_switch_profile() {
        let (core, temp) = core();
        core.save_profile("other", &Profile::default()).unwrap();
        let mut app = App::new(&core).unwrap();
        app.handle(KeyCode::Char('2')).unwrap();
        assert_eq!(app.profile_id, "other");
        let _ = std::fs::remove_dir_all(&temp);
    }

    #[test]
    fn p_p_cycle_profiles() {
        let (core, temp) = core();
        core.save_profile("other", &Profile::default()).unwrap();
        let mut app = App::new(&core).unwrap();
        app.handle(KeyCode::Char('p')).unwrap();
        assert_eq!(app.profile_id, "other");
        app.handle(KeyCode::Char('P')).unwrap();
        assert_eq!(app.profile_id, "default", "p then P returns to start");
        let _ = std::fs::remove_dir_all(&temp);
    }

    #[test]
    fn digits_go_to_filter_not_profiles() {
        let (core, temp) = core();
        core.save_profile("other", &Profile::default()).unwrap();
        let mut app = App::new(&core).unwrap();
        app.mode = Mode::Filter;
        app.handle(KeyCode::Char('1')).unwrap();
        assert_eq!(app.filter, "1");
        assert_eq!(app.profile_id, "default");
        let _ = std::fs::remove_dir_all(&temp);
    }

    #[test]
    fn digit_beyond_profiles_is_noop() {
        let (core, temp) = core();
        let mut app = App::new(&core).unwrap();
        app.handle(KeyCode::Char('7')).unwrap();
        assert_eq!(app.profile_id, "default");
        assert_eq!(app.category, 0);
        let _ = std::fs::remove_dir_all(&temp);
    }

    #[test]
    fn tab_cycles_workspace_pages_without_switching_profiles() {
        let (core, temp) = core();
        core.save_profile("other", &Profile::default()).unwrap();
        let mut app = App::new(&core).unwrap();
        assert_eq!(app.profile_id, "default");
        assert_eq!(app.mode, Mode::Normal);
        app.handle(KeyCode::Tab).unwrap();
        assert_eq!(app.mode, Mode::Settings);
        app.handle(KeyCode::Down).unwrap();
        assert_eq!(app.setting_cursor, 1);
        app.handle(KeyCode::Tab).unwrap();
        assert_eq!(app.mode, Mode::Overlay);
        app.handle(KeyCode::Right).unwrap();
        assert_eq!(app.mode, Mode::Permissions);
        app.handle(KeyCode::Tab).unwrap();
        assert_eq!(app.mode, Mode::Harness);
        app.handle(KeyCode::Tab).unwrap();
        assert_eq!(app.mode, Mode::Normal);
        app.handle(KeyCode::BackTab).unwrap();
        assert_eq!(app.mode, Mode::Harness);
        app.handle(KeyCode::Right).unwrap();
        assert_eq!(app.mode, Mode::Normal);
        app.handle(KeyCode::Tab).unwrap();
        assert_eq!(app.mode, Mode::Settings);
        app.handle(KeyCode::Right).unwrap();
        assert_eq!(app.mode, Mode::Overlay);
        app.handle(KeyCode::Left).unwrap();
        assert_eq!(app.mode, Mode::Settings);
        app.handle(KeyCode::BackTab).unwrap();
        assert_eq!(app.mode, Mode::Normal);
        assert_eq!(app.profile_id, "default");
        let _ = std::fs::remove_dir_all(&temp);
    }

    #[test]
    fn wheel_scrolls_settings_and_permissions_pages() {
        let (core, temp) = core();
        let mut app = browser(&core);
        app.handle(KeyCode::Char('S')).unwrap();
        app.handle_mouse(MouseEvent {
            kind: MouseEventKind::ScrollDown,
            column: 50,
            row: 10,
            modifiers: crossterm::event::KeyModifiers::NONE,
        })
        .unwrap();
        assert_eq!(app.setting_cursor, 1);
        app.handle(KeyCode::Tab).unwrap();
        assert_eq!(app.mode, Mode::Overlay);
        app.handle(KeyCode::Tab).unwrap();
        assert_eq!(app.mode, Mode::Permissions);
        app.handle_mouse(MouseEvent {
            kind: MouseEventKind::ScrollDown,
            column: 50,
            row: 10,
            modifiers: crossterm::event::KeyModifiers::NONE,
        })
        .unwrap();
        assert_eq!(app.permission_cursor, 1);
        let _ = std::fs::remove_dir_all(&temp);
    }
    #[test]
    fn arrows_switch_sections() {
        let (core, temp) = core();
        let mut app = App::new(&core).unwrap();
        assert_eq!(app.category, 0);
        app.handle(KeyCode::Right).unwrap();
        assert_eq!(app.category, 1);
        app.handle(KeyCode::Left).unwrap();
        assert_eq!(app.category, 0);
        let _ = std::fs::remove_dir_all(&temp);
    }

    #[test]
    fn all_sections_have_a_blank_line_between_them() {
        let (core, temp) = core();
        let app = browser(&core);
        let rows = app.body_rows_vec();
        assert!(rows.iter().any(|row| matches!(row, BodyRow::Gap)));
        for pair in rows.windows(2) {
            assert!(
                !matches!(
                    (&pair[0], &pair[1]),
                    (BodyRow::Item(_), BodyRow::Head { .. })
                ),
                "sections should be separated by a blank row"
            );
        }
        let _ = std::fs::remove_dir_all(&temp);
    }

    #[test]
    fn wrap_keeps_words_intact_and_breaks_long_tokens() {
        let lines = vec![Line::from("path     compiled into OpenCode — press v")];
        let wrapped = wrap_lines(&lines, 20, 10);
        let text: Vec<String> = wrapped
            .iter()
            .map(|line| {
                line.spans
                    .iter()
                    .map(|span| span.content.as_ref())
                    .collect()
            })
            .collect();
        assert!(text.iter().all(|line| line.chars().count() <= 20));
        assert!(text.iter().any(|line| line.contains("press v")));

        let spaced = vec![Line::from("one"), Line::from(""), Line::from("two")];
        let wrapped = wrap_lines(&spaced, 20, 10);
        assert_eq!(wrapped.len(), 3);
        assert!(wrapped[1].spans.is_empty());

        let long = vec![Line::from("x".repeat(45))];
        let wrapped = wrap_lines(&long, 10, 10);
        let lengths: Vec<usize> = wrapped
            .iter()
            .map(|line| {
                line.spans
                    .iter()
                    .map(|span| span.content.chars().count())
                    .sum()
            })
            .collect();
        assert_eq!(lengths, vec![10, 10, 10, 10, 5]);
    }

    #[test]
    fn info_bar_shows_description() {
        let (core, temp) = core();
        let mut defaults = core.profile("default").unwrap();
        defaults.description = "review only".to_string();
        core.save_profile("default", &defaults).unwrap();
        let mut app = App::new(&core).unwrap();
        let mut terminal = Terminal::new(TestBackend::new(100, 30)).unwrap();
        terminal.draw(|frame| app.render(frame)).unwrap();
        let content: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        assert!(content.contains("review only"));
        assert!(content.contains(&format!("harn {}", env!("CARGO_PKG_VERSION"))));
        let _ = std::fs::remove_dir_all(&temp);
    }

    #[test]
    fn running_profile_renamed_tab_follows() {
        let (core, temp) = core();
        let mut app = App::new(&core).unwrap();
        app.handle(KeyCode::Char('r')).unwrap();
        app.rename_name = "renamed".to_string();
        app.handle(KeyCode::Enter).unwrap();
        assert!(app.profiles.iter().any(|profile| profile.id == "renamed"));
        assert_eq!(app.profile_id, "renamed");
        let mut terminal = Terminal::new(TestBackend::new(100, 30)).unwrap();
        let draw = terminal.draw(|frame| app.render(frame));
        assert!(draw.is_ok());
        let _ = std::fs::remove_dir_all(&temp);
    }

    #[test]
    fn many_profiles_render_80x24() {
        let (core, temp) = core();
        for index in 0..12 {
            core.save_profile(&format!("p{index:02}"), &Profile::default())
                .unwrap();
        }
        let mut app = App::new(&core).unwrap();
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
        let draw = terminal.draw(|frame| app.render(frame));
        assert!(draw.is_ok());
        assert!(app.sidebar_rows.len() >= 2);
        let _ = std::fs::remove_dir_all(&temp);
    }

    #[test]
    fn narrow_stack_panes() {
        let (core, temp) = core();
        let mut app = App::new(&core).unwrap();
        let mut narrow = Terminal::new(TestBackend::new(80, 24)).unwrap();
        narrow.draw(|frame| app.render(frame)).unwrap();
        let buf = narrow.backend().buffer();
        let list_y = app.layout.list.y;
        let detail = details_row(buf);
        assert!(detail > list_y, "detail renders below the list when narrow");
        let _ = list_y;
        let mut wide = Terminal::new(TestBackend::new(120, 35)).unwrap();
        wide.draw(|frame| app.render(frame)).unwrap();
        let wbuf = wide.backend().buffer();
        let detail_wide = details_row(wbuf);
        assert!(detail_wide <= list_y, "detail beside the list when wide");
        let _ = std::fs::remove_dir_all(&temp);
    }

    fn details_row(buf: &ratatui::buffer::Buffer) -> u16 {
        for y in 0..buf.area.height {
            for x in 0..buf.area.width.saturating_sub(7) {
                let word: String = (0..7).map(|k| buf[(x + k, y)].symbol()).collect();
                if word == "details" {
                    return y;
                }
            }
        }
        u16::MAX
    }

    #[test]
    fn wheel_scrolls_the_list() {
        let (core, temp) = core();
        let mut app = App::new(&core).unwrap();
        app.refresh_sizes();
        app.refresh_plugin_injects();
        let count = app.items().len();
        assert!(count >= 2);
        app.handle_mouse(MouseEvent {
            kind: MouseEventKind::ScrollDown,
            column: 10,
            row: app.layout.list.y + 1,
            modifiers: crossterm::event::KeyModifiers::NONE,
        })
        .unwrap();
        assert_eq!(app.selected, 3.min(count - 1));
        app.handle_mouse(MouseEvent {
            kind: MouseEventKind::ScrollUp,
            column: 10,
            row: app.layout.list.y + 1,
            modifiers: crossterm::event::KeyModifiers::NONE,
        })
        .unwrap();
        assert_eq!(app.selected, 0);
        let _ = std::fs::remove_dir_all(&temp);
    }

    #[test]
    fn builtin_tool_view_shows_schema_slice() {
        let (core, temp) = core();
        let mut app = App::new(&core).unwrap();
        app.inventory.items.push(Item {
            kind: ItemKind::Tool,
            id: "shell".into(),
            name: "Shell".into(),
            description: "Run commands".into(),
            source: Source::Builtin,
            path: None,
            policy: None,
            detail: None,
            shadows_catalog: false,
        });
        app.selected = app.items().len() - 1;
        app.open_source();
        if let Some(view) = app.source.as_ref() {
            assert!(view.title.starts_with("tool · shell"));
            let text = view.text.clone().unwrap_or_default();
            if view.note.as_deref().unwrap_or_default().contains("session") {
                assert!(
                    text.contains("shell") || text.contains("Tool definitions"),
                    "slice text should mention the tool"
                );
            }
        }
        let _ = std::fs::remove_dir_all(&temp);
    }

    #[test]
    fn builtin_tool_view_opens_prompt_assembly() {
        let (core, temp) = core();
        let mut app = App::new(&core).unwrap();
        app.inventory.items.push(Item {
            kind: ItemKind::Tool,
            id: "shell".into(),
            name: "Shell".into(),
            description: "Run commands".into(),
            source: Source::Builtin,
            path: None,
            policy: Some("shell:*".into()),
            detail: None,
            shadows_catalog: false,
        });
        app.selected = app.items().len() - 1;
        app.open_source();
        assert_eq!(app.mode, Mode::ConfirmClone);
        assert_eq!(app.pending_clone.as_deref(), Some("shell"));
        let _ = std::fs::remove_dir_all(&temp);
    }

    #[test]
    fn palette_deletes_the_clone() {
        use harnesser_opencode::implsrc;
        let dir = implsrc::clone_dir();
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(".git")).unwrap();
        std::fs::write(dir.join(".git/HEAD"), "ref").unwrap();
        assert!(implsrc::has_clone());
        let (core, temp) = core();
        let mut app = browser(&core);
        let actions = app.palette_actions();
        assert!(actions.contains(&PaletteAction::DeleteClone));
        app.run_palette(PaletteAction::DeleteClone).unwrap();
        assert!(!dir.exists());
        let _ = std::fs::remove_dir_all(&temp);
    }

    #[test]
    fn full_assembly_includes_plugin_injections() {
        let (core, temp) = core();
        let plugin = temp.join("plugin");
        std::fs::create_dir_all(plugin.join(".opencode/plugins")).unwrap();
        std::fs::write(
            plugin.join(".opencode/plugins/sample.mjs"),
            r#"export default {
  async server() {
    return {
      'experimental.chat.system.transform': async (_input, output) => {
        output.system[output.system.length - 1] += 'INJECTED SAMPLE TEXT'
      },
    }
  },
}
"#,
        )
        .unwrap();
        let mut app = App::new(&core).unwrap();
        app.inventory.items.push(Item {
            kind: ItemKind::Plugin,
            id: plugin.display().to_string(),
            name: "sample".into(),
            description: String::new(),
            source: Source::Global,
            path: Some(plugin.clone()),
            policy: None,
            detail: None,
            shadows_catalog: false,
        });
        app.refresh_plugin_injects();
        let blocks = app.injected_blocks();
        assert!(blocks.contains("injected by sample"), "{blocks}");
        assert!(blocks.contains("INJECTED SAMPLE TEXT"), "{blocks}");
        let _ = std::fs::remove_dir_all(&temp);
    }

    #[test]
    fn full_assembly_filters_disabled_items() {
        let (core, temp) = core();
        let mut app = App::new(&core).unwrap();
        app.inventory.items.push(Item {
            kind: ItemKind::Skill,
            id: "pptx".into(),
            name: "pptx".into(),
            description: "slides".into(),
            source: Source::Global,
            path: None,
            policy: None,
            detail: None,
            shadows_catalog: false,
        });
        app.profile.disabled.set(ItemKind::Skill, "pptx", true);
        let mut data = serde_json::json!({
            "parts": [
                {"title": "skill-guidance", "tokens": 1, "text": "<old catalog>"},
                {"title": "Tool definitions (2)", "tokens": 1,
                 "text": "[{\"name\":\"shell\"},{\"name\":\"edit\"}]"},
                {"title": "mcp-guidance", "tokens": 1,
                 "text": "[{\"server\":\"claude-mem\"},{\"server\":\"other\"}]"}
            ]
        });
        app.profile.disabled.set(ItemKind::Tool, "shell", true);
        app.profile.disabled.set(ItemKind::Mcp, "claude-mem", true);
        app.filter_assembly(&mut data);
        let parts = data["parts"].as_array().unwrap();
        let skills = parts[0]["text"].as_str().unwrap();
        assert!(!skills.contains("pptx"), "{skills}");
        let tools = parts[1]["text"].as_str().unwrap();
        assert!(!tools.contains("shell"), "{tools}");
        assert!(tools.contains("edit"), "{tools}");
        let mcp = parts[2]["text"].as_str().unwrap();
        assert!(!mcp.contains("claude-mem"), "{mcp}");
        assert!(mcp.contains("other"), "{mcp}");
        let _ = std::fs::remove_dir_all(&temp);
    }

    fn entries_contain(app: &App<'_>, name: &str) -> bool {
        app.harness_entries().iter().any(|entry| entry.name == name)
    }

    #[test]
    fn source_view_scrolls_with_wheel() {
        let (core, temp) = core();
        let mut app = browser(&core);
        app.source = Some(SourceView {
            title: "t".into(),
            files: vec![],
            index: 0,
            lines: (0..50).map(|i| i.to_string()).collect(),
            scroll: 0,
            note: None,
            text: None,
        });
        app.mode = Mode::Source;
        app.handle_mouse(MouseEvent {
            kind: MouseEventKind::ScrollDown,
            column: 10,
            row: 10,
            modifiers: crossterm::event::KeyModifiers::NONE,
        })
        .unwrap();
        assert_eq!(app.source.as_ref().unwrap().scroll, 3);
        app.handle_mouse(MouseEvent {
            kind: MouseEventKind::ScrollUp,
            column: 10,
            row: 10,
            modifiers: crossterm::event::KeyModifiers::NONE,
        })
        .unwrap();
        assert_eq!(app.source.as_ref().unwrap().scroll, 0);
        let _ = std::fs::remove_dir_all(&temp);
    }

    #[test]
    fn harness_modal_renders_panes_and_click_selects() {
        let (core, temp) = core();
        let mut app = browser(&core);
        app.mode = Mode::Harness;
        let mut terminal = Terminal::new(TestBackend::new(120, 35)).unwrap();
        terminal.draw(|frame| app.render(frame)).unwrap();
        assert!(!app.harness_rows.is_empty());
        let (first_row, first_entry) = app.harness_rows[0];
        assert!(
            first_entry.is_none(),
            "first visible row is a section header"
        );
        let target = app
            .harness_rows
            .iter()
            .find(|(_, entry)| entry.is_some())
            .cloned()
            .unwrap();
        app.handle_mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: app.harness_area.x + 2,
            row: target.0,
            modifiers: crossterm::event::KeyModifiers::NONE,
        })
        .unwrap();
        assert_eq!(app.harness_cursor, target.1.unwrap());
        assert!(entries_contain(&app, "Full prompt assembly"));
        assert_ne!(app.harness_cursor, usize::MAX);
        let _ = first_row;
        let _ = std::fs::remove_dir_all(&temp);
    }

    #[test]
    fn harness_entries_include_instructions_and_config() {
        let (core, temp) = core();
        let claude = temp.join(".claude");
        fs::create_dir_all(&claude).unwrap();
        fs::write(
            claude.join("AGENTS.md"),
            "# rules
",
        )
        .unwrap();
        let config = temp.join(".harnesser/catalog");
        fs::create_dir_all(&config).unwrap();
        fs::write(config.join("opencode.jsonc"), "{\"instructions\":[]}").unwrap();
        let mut app = App::new(&core).unwrap();
        let entries = app.harness_entries();
        assert!(entries.iter().any(|entry| entry
            .path
            .as_ref()
            .is_some_and(|path| path.ends_with(".claude/AGENTS.md"))));
        assert!(entries.iter().any(|entry| entry
            .path
            .as_ref()
            .is_some_and(|path| path.ends_with("opencode.jsonc"))));
        app.mode = Mode::Harness;
        let mut terminal = Terminal::new(TestBackend::new(120, 35)).unwrap();
        terminal.draw(|frame| app.render(frame)).unwrap();
        let content: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        assert!(content.contains("harness"));
        assert!(content.contains("Base system prompt"));
        let _ = std::fs::remove_dir_all(&temp);
    }

    #[test]
    fn renders_warning_explanations() {
        let (core, temp) = core();
        let mut app = browser(&core);
        app.inventory.warnings.push(Warning::new(
            "legacy_mcp",
            "top-level MCP names are V1; V2 uses mcp.servers",
        ));
        app.mode = Mode::Warnings;
        let mut terminal = Terminal::new(TestBackend::new(100, 30)).unwrap();
        terminal.draw(|frame| app.render(frame)).unwrap();
        let content: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        assert!(content.contains("legacy_mcp"));
        assert!(content.contains("No action needed"));
        let _ = std::fs::remove_dir_all(&temp);
    }

    #[test]
    fn renders_source_view() {
        std::fs::write(
            "/tmp/harnesser-source-view.ts",
            "export const answer = 42\n",
        )
        .unwrap();
        let (core, temp) = core();
        let mut app = browser(&core);
        app.open_source_path(Path::new("/tmp/harnesser-source-view.ts"));
        let mut terminal = Terminal::new(TestBackend::new(100, 30)).unwrap();
        terminal.draw(|frame| app.render(frame)).unwrap();
        let content: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        assert!(content.contains("export const answer = 42"));
        assert!(content.contains("source"));
        std::fs::remove_file("/tmp/harnesser-source-view.ts").unwrap();
        let _ = std::fs::remove_dir_all(&temp);
    }

    #[test]
    fn renders_the_main_panel() {
        let (core, temp) = core();
        let mut app = App::new(&core).unwrap();
        let mut terminal = Terminal::new(TestBackend::new(100, 30)).unwrap();
        terminal.draw(|frame| app.render(frame)).unwrap();
        let content: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        assert!(content.contains("harn"));
        assert!(content.contains("default"));
        assert!(content.contains("default"));
        assert!(content.contains("agents"));

        let _ = std::fs::remove_dir_all(&temp);
    }

    #[test]
    fn permissions_overlay_cycles_and_renders() {
        let (core, temp) = core();
        let mut profile = core.profile("default").unwrap();
        profile.set_permission("shell", "git status *", Some(PermissionEffect::Allow));
        core.save_profile("default", &profile).unwrap();
        let mut app = browser(&core);
        app.handle(KeyCode::Char('a')).unwrap();
        assert_eq!(app.mode, Mode::Permissions);
        let rows = app.permission_rows();
        app.permission_cursor = permission_action_index(&rows, "shell");
        app.handle(KeyCode::Char(' ')).unwrap();
        assert_eq!(
            app.profile.permission_wildcard("shell"),
            Some(PermissionEffect::Ask)
        );
        let wildcard = app
            .profile
            .permissions
            .iter()
            .position(|rule| rule.action == "shell" && rule.resource == "*")
            .unwrap();
        let specific = app
            .profile
            .permissions
            .iter()
            .position(|rule| rule.action == "shell" && rule.resource == "git status *")
            .unwrap();
        assert!(
            wildcard < specific,
            "specific rules must stay after the wildcard"
        );
        app.handle(KeyCode::Char(' ')).unwrap();
        assert_eq!(
            app.profile.permission_wildcard("shell"),
            Some(PermissionEffect::Deny)
        );
        app.handle(KeyCode::Char(' ')).unwrap();
        assert_eq!(
            app.profile.permission_wildcard("shell"),
            Some(PermissionEffect::Allow)
        );
        app.handle(KeyCode::Char(' ')).unwrap();
        assert_eq!(app.profile.permission_wildcard("shell"), None);
        assert_eq!(app.profile.permission_custom_count("shell"), 1);
        app.handle(KeyCode::Char(' ')).unwrap();
        app.handle(KeyCode::Char('s')).unwrap();
        assert!(!app.dirty);
        let saved = core.profile("default").unwrap();
        assert_eq!(
            saved.permission_wildcard("shell"),
            Some(PermissionEffect::Ask)
        );

        let mut terminal = Terminal::new(TestBackend::new(120, 35)).unwrap();
        terminal.draw(|frame| app.render(frame)).unwrap();
        let content: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        assert!(content.contains("permissions"));
        assert!(content.contains("shell"));
        assert!(content.contains("ask"));
        let _ = std::fs::remove_dir_all(&temp);
    }

    #[test]
    fn saving_after_disk_pin_change_keeps_pins_and_permissions() {
        use harnesser_core::domain::PluginPin;
        let (core, temp) = core();
        let mut app = browser(&core);
        let pin = PluginPin {
            name: "p".into(),
            spec: "s".into(),
            version: "1".into(),
            dir: temp.join("pin"),
            hash: "h".into(),
            source: None,
        };
        let mut disk = core.profile("default").unwrap();
        disk.plugins.push(pin.clone());
        core.save_profile("default", &disk).unwrap();
        app.sync_plugins_from_disk().unwrap();
        app.profile
            .set_permission("shell", "*", Some(PermissionEffect::Ask));
        app.save().unwrap();
        let saved = core.profile("default").unwrap();
        assert_eq!(saved.plugins, vec![pin]);
        assert_eq!(
            saved.permission_wildcard("shell"),
            Some(PermissionEffect::Ask)
        );

        let mut unpinned = saved.clone();
        unpinned.plugins.clear();
        core.save_profile("default", &unpinned).unwrap();
        app.sync_plugins_from_disk().unwrap();
        app.save().unwrap();
        assert!(core.profile("default").unwrap().plugins.is_empty());
        let _ = std::fs::remove_dir_all(&temp);
    }

    #[test]
    fn permissions_overlay_clear_and_reset() {
        let (core, temp) = core();
        let mut profile = core.profile("default").unwrap();
        profile.set_permission("shell", "*", Some(PermissionEffect::Ask));
        profile.set_permission("edit", "*", Some(PermissionEffect::Deny));
        core.save_profile("default", &profile).unwrap();
        let mut app = browser(&core);
        app.handle(KeyCode::Char('a')).unwrap();
        let rows = app.permission_rows();
        app.permission_cursor = permission_action_index(&rows, "shell");
        app.handle(KeyCode::Char('x')).unwrap();
        assert!(app
            .profile
            .permissions
            .iter()
            .all(|rule| rule.action != "shell"));
        assert_eq!(app.profile.permissions.len(), 1);
        app.handle(KeyCode::Char('r')).unwrap();
        assert!(app.profile.permissions.is_empty());
        assert!(app.dirty);
        let _ = std::fs::remove_dir_all(&temp);
    }

    #[test]
    fn permissions_overlay_add_edit_delete_specific_rule() {
        let (core, temp) = core();
        let mut app = browser(&core);
        app.handle(KeyCode::Char('a')).unwrap();
        let rows = app.permission_rows();
        app.permission_cursor = permission_action_index(&rows, "shell");
        app.handle(KeyCode::Char('a')).unwrap();
        assert_eq!(app.mode, Mode::PermissionForm);
        let form = app.permission_form.as_ref().unwrap();
        assert_eq!(form.action, "shell");
        assert_eq!(form.field, 1);
        for ch in "git push *".chars() {
            app.handle(KeyCode::Char(ch)).unwrap();
        }
        app.handle(KeyCode::Enter).unwrap();
        assert_eq!(app.mode, Mode::Permissions);
        assert_eq!(
            app.profile
                .permission_rule("shell", "git push *")
                .unwrap()
                .effect,
            PermissionEffect::Deny
        );
        assert!(matches!(
            app.permission_rows().get(app.permission_cursor),
            Some(PermissionRow::Rule { action, resource, .. })
                if action == "shell" && resource == "git push *"
        ));

        // Space cycles the specific rule's effect.
        app.handle(KeyCode::Char(' ')).unwrap();
        assert_eq!(
            app.profile
                .permission_rule("shell", "git push *")
                .unwrap()
                .effect,
            PermissionEffect::Allow
        );

        // e edits the selected rule; Space cycles its effect, Enter saves it.
        app.handle(KeyCode::Char('e')).unwrap();
        assert_eq!(app.mode, Mode::PermissionForm);
        assert_eq!(app.permission_form.as_ref().unwrap().field, 2);
        app.handle(KeyCode::Char(' ')).unwrap();
        app.handle(KeyCode::Enter).unwrap();
        assert_eq!(
            app.profile
                .permission_rule("shell", "git push *")
                .unwrap()
                .effect,
            PermissionEffect::Ask
        );

        // Render shows the specific rule before deleting it.
        let mut terminal = Terminal::new(TestBackend::new(120, 35)).unwrap();
        terminal.draw(|frame| app.render(frame)).unwrap();
        let content: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        assert!(content.contains("git push *"));

        // x deletes only the selected specific rule.
        app.handle(KeyCode::Char('x')).unwrap();
        assert!(app.profile.permission_rule("shell", "git push *").is_none());
        assert!(app.dirty);
        let _ = std::fs::remove_dir_all(&temp);
    }

    #[test]
    fn settings_overlay_edits_profile_override() {
        let (core, temp) = core();
        let mut app = browser(&core);
        app.handle(KeyCode::Char('S')).unwrap();
        assert_eq!(app.mode, Mode::Settings);
        app.handle(KeyCode::Char('a')).unwrap();
        assert_eq!(app.mode, Mode::SettingForm);
        {
            let form = app.json_form.as_mut().unwrap();
            form.key = "tool_output.max_lines".to_string();
            form.field = 1;
            form.value = "1200".to_string();
        }
        app.handle(KeyCode::Enter).unwrap();
        assert_eq!(app.mode, Mode::Settings);
        assert_eq!(app.profile.settings["tool_output"]["max_lines"], 1200);
        assert!(app.dirty);
        let rows = app.setting_rows();
        assert!(rows.iter().any(|row| row.key == "tool_output"
            && row.value.as_ref().and_then(|value| value.get("max_lines"))
                == Some(&serde_json::json!(1200))));
        let mut terminal = Terminal::new(TestBackend::new(100, 30)).unwrap();
        terminal.draw(|frame| app.render(frame)).unwrap();
        let content: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        assert!(content.contains("settings"));
        let _ = std::fs::remove_dir_all(&temp);
    }

    #[test]
    fn agent_settings_overlay_edits_profile_agent_override() {
        let (core, temp) = core();
        let mut app = browser(&core);
        app.agent_setting_id = Some("coder".to_string());
        app.mode = Mode::AgentSettings;
        app.handle(KeyCode::Char('a')).unwrap();
        assert_eq!(app.mode, Mode::AgentSettingsForm);
        {
            let form = app.json_form.as_mut().unwrap();
            form.key = "steps".to_string();
            form.field = 1;
            form.value = "12".to_string();
        }
        app.handle(KeyCode::Enter).unwrap();
        assert_eq!(app.mode, Mode::AgentSettings);
        assert_eq!(app.profile.agents["coder"]["steps"], 12);
        app.agent_setting_cursor = app
            .agent_setting_rows("coder")
            .iter()
            .position(|row| row.key == "steps")
            .unwrap();
        app.handle(KeyCode::Char('x')).unwrap();
        let rows = app.agent_setting_rows("coder");
        assert!(rows
            .iter()
            .find(|row| row.key == "steps")
            .map(|row| row.value.is_none())
            .unwrap_or(true));
        assert!(app.profile.agents.get("coder").is_none());
        let _ = std::fs::remove_dir_all(&temp);
    }

    #[test]
    fn overlay_page_lists_installs_and_removes_with_page_tab_click() {
        let (core, temp) = core();
        let rules = temp.join("rules.md");
        std::fs::write(&rules, "profile rules\n").unwrap();
        harnesser_opencode::overlay::install(
            &core,
            "default",
            OverlayKind::Instructions,
            rules.to_str().unwrap(),
            None,
            false,
            false,
        )
        .unwrap();
        let agent_source = temp.join("reviewer.md");
        std::fs::write(
            &agent_source,
            "---\nname: Reviewer\ndescription: Reviews\n---\nbody\n",
        )
        .unwrap();
        let mut app = browser(&core);
        let mut terminal = Terminal::new(TestBackend::new(120, 35)).unwrap();
        terminal.draw(|frame| app.render(frame)).unwrap();
        let (start, end, _) = app
            .page_hits
            .iter()
            .find(|(_, _, page)| *page == Page::Overlay)
            .cloned()
            .unwrap();
        app.handle_mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: start + 1,
            row: app.layout.pages.y,
            modifiers: crossterm::event::KeyModifiers::NONE,
        })
        .unwrap();
        let _ = end;
        assert_eq!(app.mode, Mode::Overlay);
        assert_eq!(app.overlay_entries.len(), 1);
        terminal.draw(|frame| app.render(frame)).unwrap();
        let content: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        assert!(content.contains("overlay"));
        assert!(content.contains("AGENTS.md"));
        assert!(content.contains("profile-only"));

        app.handle(KeyCode::Char('I')).unwrap();
        assert_eq!(app.mode, Mode::InstallOverlay);
        {
            let form = app.install_form.as_mut().unwrap();
            form.kind = 1; // agent
            form.source = agent_source.to_str().unwrap().to_string();
            form.name = "reviewer".to_string();
        }
        app.handle(KeyCode::Enter).unwrap();
        assert_eq!(app.mode, Mode::Overlay);
        assert!(app
            .overlay_entries
            .iter()
            .any(|entry| entry.kind == OverlayKind::Agent && entry.id == "reviewer"));
        assert!(core
            .roots()
            .overlay_dir("default")
            .join("agents/reviewer.md")
            .is_file());

        let index = app
            .overlay_entries
            .iter()
            .position(|entry| entry.kind == OverlayKind::Agent && entry.id == "reviewer")
            .unwrap();
        app.overlay_cursor = index;
        app.handle(KeyCode::Char('x')).unwrap();
        assert_eq!(app.mode, Mode::ConfirmRemove);
        app.handle(KeyCode::Char('y')).unwrap();
        assert_eq!(app.mode, Mode::Overlay);
        assert!(!app
            .overlay_entries
            .iter()
            .any(|entry| entry.id == "reviewer"));
        let _ = std::fs::remove_dir_all(&temp);
    }
}
