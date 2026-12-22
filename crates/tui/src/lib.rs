//! The harn terminal UI: profiles on top with what they cost, one list of
//! sections on the left, and details for the selected row on the right.

mod input;
mod job;
mod logo;
mod model;
mod popup;
mod reader;
#[cfg(test)]
mod tests;
mod text;
mod theme;
mod view;

pub use model::{
    action_label, agent_facts, agent_settings_for, inherited_effect, prompt_part_text,
    settings_for, typed_value, FileRow, SettingDef, SettingRow, Values, ACTIONS, AGENT_SETTINGS,
    SETTINGS,
};
pub use reader::{filter_assembly, injected_blocks, plugin_injects, plugin_text, prompt_files};
pub use text::{holds_secret, lookup, parse_value, safe_source};

use crossterm::event::{
    self, DisableMouseCapture, EnableMouseCapture, Event, KeyCode, KeyEventKind, KeyModifiers,
};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use harnesser_core::domain::{
    Disabled, Inventory, ItemKind, PermissionEffect, Profile, ProfileSummary, Source,
};
use harnesser_core::ports::{ApplyMode, Capability};
use harnesser_core::{folders, Core, Error, OverlayKind, Result};
use harnesser_opencode::context::{self, Measurement};
use harnesser_opencode::overlay::{self, OverlayListItem};
use harnesser_opencode::usage::Owned;
use job::{CloneRun, Job};
use model::{Row, Section, Weight};
use ratatui::backend::CrosstermBackend;
use ratatui::Terminal;
use reader::SourceView;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::io::{self, Stdout};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};
use theme::{Palette, Theme};
use view::Hits;

type Term = Terminal<CrosstermBackend<Stdout>>;

const TWEEN: Duration = Duration::from_millis(170);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Focus {
    Rail,
    List,
}

/// Popups and full-screen views on top of the sections.
#[derive(Clone, Debug, PartialEq)]
enum Mode {
    Normal,
    /// Typing a value into the selected setting row.
    Edit,
    Find,
    Help,
    Report,
    Source,
    Themes,
    NewProfile,
    RenameProfile,
    Install,
    Rule,
    AddSetting,
    /// Choosing which unused things to turn off.
    Trim,
    Confirm(Confirm),
}

#[derive(Clone, Debug, PartialEq)]
enum Confirm {
    RemoveAsset(ItemKind, String),
    RemoveOverlay(OverlayKind, String),
    DeleteProfile(String),
    ClearRules,
    CloneSource(String),
}

enum Action {
    None,
    Quit,
    Launch,
    Edit(PathBuf),
}

#[derive(Clone, Default)]
struct FindState {
    query: String,
    cursor: usize,
}

const INSTALL_KINDS: &[OverlayKind] = &[
    OverlayKind::Plugin,
    OverlayKind::Agent,
    OverlayKind::Command,
    OverlayKind::Skill,
    OverlayKind::Mcp,
    OverlayKind::Instructions,
    OverlayKind::Config,
];

#[derive(Clone, Default)]
struct InstallForm {
    kind: usize,
    source: String,
    name: String,
    field: usize,
    /// Set once harn said the asset exists; the next Enter replaces it.
    replace: bool,
    error: String,
}

#[derive(Clone)]
struct RuleForm {
    action: usize,
    actions: Vec<String>,
    resource: String,
    effect: PermissionEffect,
    field: usize,
    original: Option<(String, String)>,
    error: String,
}

#[derive(Clone, Default)]
struct AddForm {
    key: String,
    value: String,
    field: usize,
    error: String,
}

use harnesser_opencode::estimate::{plugin_dir, plugin_skills, PluginSkills};

/// What another profile can use, for its tab cost and unsaved changes.
#[derive(Default)]
struct World {
    inventory: Inventory,
    plugin_skills: PluginSkills,
}

/// Something that is on but was not used, in the trim popup.
#[derive(Clone)]
struct TrimRow {
    item: harnesser_core::domain::Item,
    tokens: u64,
    off: bool,
}

struct App<'a> {
    core: &'a Core,
    /// Where harn runs, for the folder's own profile.
    folder: PathBuf,
    /// What agents used lately. Read in the background.
    owned: Option<std::result::Result<Owned, String>>,
    usage_run: Option<mpsc::Receiver<std::result::Result<Owned, String>>>,
    /// Whose calls the Usage section shows.
    scope: model::Scope,
    trim: Vec<TrimRow>,
    trim_cursor: usize,
    profiles: Vec<ProfileSummary>,
    profile_id: String,
    /// Working copy of the current profile. `saved` is what is on disk.
    profile: Profile,
    saved: HashMap<String, Profile>,
    /// Working copies of other profiles with unsaved changes.
    drafts: HashMap<String, Profile>,
    measures: HashMap<String, Measurement>,
    /// What each profile had off when harn started, for measurements that
    /// did not record it.
    baseline: HashMap<String, Disabled>,
    mcp_weight: Option<u64>,
    /// Newest file time in the catalog, to spot stale measurements.
    catalog_changed: u64,
    inventory: Inventory,
    catalog_config: Value,
    overlay_config: Value,
    overlay_entries: Vec<OverlayListItem>,
    plugin_injects: HashMap<PathBuf, bool>,
    plugin_skills: PluginSkills,
    /// Every profile's own assets. The open profile uses the fields above.
    worlds: HashMap<String, World>,

    section: Section,
    focus: Focus,
    /// Details replace the list on terminals too narrow for both.
    detail: bool,
    /// Agent whose overrides are open inside the Agents section.
    agent: Option<String>,
    /// Items shown under "Off". Kept until you leave the section, so rows do
    /// not jump away while you toggle them.
    grouped_off: HashSet<(ItemKind, String)>,
    cursors: HashMap<(Section, bool), (String, usize)>,
    tops: HashMap<(Section, bool), usize>,

    mode: Mode,
    edit: String,
    find: FindState,
    input: String,
    install: InstallForm,
    rule: Option<RuleForm>,
    add: AddForm,
    report: (String, Vec<String>),
    source: Option<SourceView>,

    status: String,
    failed: bool,
    quit_armed: bool,
    job: Option<Job>,
    clone_run: Option<Arc<Mutex<CloneRun>>>,
    clone_cancel: Option<Arc<AtomicBool>>,
    tween: Option<(Instant, [f64; 5])>,

    theme: &'static Theme,
    palette: Palette,
    theme_cursor: usize,
    hits: Hits,
    columns: usize,
}

pub fn run(core: &Core) -> Result<()> {
    let hook = std::panic::take_hook();
    let ui = std::thread::current().id();
    std::panic::set_hook(Box::new(move |info| {
        // A job that panics is reported in the footer; the screen stays up.
        if std::thread::current().id() == ui {
            let _ = restore();
            hook(info);
        }
    }));
    let mut app = App::new(core)?;
    app.start_usage();
    let mut terminal = setup()?;
    let result = loop {
        app.poll_clone();
        app.poll_job();
        app.poll_usage();
        terminal
            .draw(|frame| app.render(frame))
            .map_err(|err| Error::io("draw", err))?;
        if !event::poll(app.tick()).map_err(|err| Error::io("poll terminal", err))? {
            continue;
        }
        let event = event::read().map_err(|err| Error::io("read terminal", err))?;
        let action = match event {
            Event::Key(key) if key.kind == KeyEventKind::Press => {
                if key
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
                {
                    if key.code == KeyCode::Char('c') {
                        app.quit()
                    } else {
                        continue;
                    }
                } else {
                    app.handle(key.code)
                }
            }
            Event::Mouse(mouse) => app.handle_mouse(mouse),
            _ => continue,
        };
        match action {
            Action::Quit => break Ok(()),
            Action::Launch => {
                restore()?;
                let result = core.launch(&app.profile_id, Default::default());
                terminal = setup()?;
                app.reload();
                app.start_usage();
                match result {
                    Ok(0) => app.say(format!("Back from {}", app.profile_id)),
                    Ok(code) => app.fail(format!("OpenCode exited with code {code}")),
                    Err(err) => app.fail(err),
                }
            }
            Action::Edit(path) => {
                restore()?;
                let result = text::edit_path(&path);
                terminal = setup()?;
                app.source = None;
                app.mode = Mode::Normal;
                app.reload();
                match result {
                    Ok(()) => app.say(format!("Edited {}", app.nice_path(&path, 60))),
                    Err(err) => app.fail(err),
                }
            }
            Action::None => {}
        }
    };
    restore()?;
    result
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

impl<'a> App<'a> {
    fn new(core: &'a Core) -> Result<Self> {
        let profiles = core.profiles()?;
        let Some(first) = profiles.first() else {
            return Err(Error::InvalidInput(format!(
                "no profiles in {}; add one first",
                core.roots().profiles_dir.display()
            )));
        };
        let folder = std::env::current_dir().unwrap_or_else(|_| core.roots().home.clone());
        let linked = folders::find(&core.roots().config_dir, &folder)
            .ok()
            .flatten()
            .filter(|(_, id)| profiles.iter().any(|one| one.id == *id));
        let profile_id = match &linked {
            Some((_, id)) => id.clone(),
            None => first.id.clone(),
        };
        let theme = theme::load(&core.roots().config_dir);
        let mut app = Self {
            core,
            folder,
            owned: None,
            usage_run: None,
            scope: model::Scope::Profile,
            trim: Vec::new(),
            trim_cursor: 0,
            profile: core.profile(&profile_id)?,
            inventory: core.inventory_for(&profile_id)?,
            profiles,
            profile_id,
            saved: HashMap::new(),
            drafts: HashMap::new(),
            measures: HashMap::new(),
            baseline: HashMap::new(),
            mcp_weight: None,
            catalog_changed: 0,
            catalog_config: Value::Null,
            overlay_config: Value::Null,
            overlay_entries: Vec::new(),
            plugin_injects: HashMap::new(),
            plugin_skills: HashMap::new(),
            worlds: HashMap::new(),
            section: Section::Skills,
            focus: Focus::List,
            detail: false,
            agent: None,
            grouped_off: HashSet::new(),
            cursors: HashMap::new(),
            tops: HashMap::new(),
            mode: Mode::Normal,
            edit: String::new(),
            find: FindState::default(),
            input: String::new(),
            install: InstallForm::default(),
            rule: None,
            add: AddForm::default(),
            report: (String::new(), Vec::new()),
            source: None,
            status: String::new(),
            failed: false,
            quit_armed: false,
            job: None,
            clone_run: None,
            clone_cancel: None,
            tween: None,
            theme,
            palette: Palette::new(theme),
            theme_cursor: 0,
            hits: Hits::default(),
            columns: 0,
        };
        app.load_all();
        if let Some((at, id)) = linked.filter(|_| app.status.is_empty()) {
            let at = app.nice_path(&at, 60);
            app.say(format!("Opened {id}, linked to {at}"));
        }
        Ok(app)
    }

    /// How long to wait for input: short while something moves on screen.
    fn tick(&self) -> Duration {
        if self.tween.is_some() {
            Duration::from_millis(16)
        } else if self.job.is_some() || self.usage_run.is_some() {
            Duration::from_millis(100)
        } else {
            Duration::from_millis(250)
        }
    }

    fn say(&mut self, message: impl std::fmt::Display) {
        self.status = message.to_string();
        self.failed = false;
    }

    fn supports(&self, capability: Capability) -> bool {
        self.core
            .profile(&self.profile_id)
            .ok()
            .and_then(|profile| self.core.harness_for(&profile.harness).ok())
            .map(|harness| harness.supports(capability))
            .unwrap_or(false)
    }

    fn fail(&mut self, message: impl std::fmt::Display) {
        self.status = message.to_string();
        self.failed = true;
    }

    fn nice_path(&self, path: &Path, max: usize) -> String {
        text::short_path(path, &self.core.roots().home, max)
    }

    fn load_all(&mut self) {
        self.saved.clear();
        for summary in &self.profiles {
            if let Ok(profile) = self.core.profile(&summary.id) {
                self.baseline
                    .entry(summary.id.clone())
                    .or_insert_with(|| profile.disabled.clone());
                // Pins are written to disk right away, so unsaved work never
                // holds newer ones.
                if summary.id == self.profile_id {
                    self.profile.plugins = profile.plugins.clone();
                } else if let Some(draft) = self.drafts.get_mut(&summary.id) {
                    draft.plugins = profile.plugins.clone();
                }
                self.saved.insert(summary.id.clone(), profile);
            }
        }
        self.measures = self
            .profiles
            .iter()
            .filter_map(|summary| {
                let profile = self.core.profile(&summary.id).ok()?;
                let harness = self.core.harness_for(&profile.harness).ok()?;
                if !harness.supports(Capability::Context) {
                    return None;
                }
                Some((summary.id.clone(), context::load(self.core, &summary.id)?))
            })
            .collect();
        let catalog = self.core.roots().catalog_dir.clone();
        self.catalog_changed = newest_change(&catalog, 0);
        self.catalog_config = read_configs(&catalog);
        self.worlds = self
            .profiles
            .iter()
            .filter_map(|summary| {
                let inventory = self.core.inventory_for(&summary.id).ok()?;
                let plugin_skills = plugin_skills(self.working(&summary.id)?, &inventory);
                let world = World {
                    inventory,
                    plugin_skills,
                };
                Some((summary.id.clone(), world))
            })
            .collect();
        self.plugin_injects.clear();
        self.load_profile_parts();
    }

    /// Everything that depends on which profile is open.
    fn load_profile_parts(&mut self) {
        match self.core.inventory_for(&self.profile_id) {
            Ok(inventory) => self.inventory = inventory,
            Err(err) => {
                if let Some(world) = self.worlds.get(&self.profile_id) {
                    self.inventory = world.inventory.clone();
                }
                self.fail(err);
            }
        }
        self.overlay_config = read_configs(&self.core.roots().overlay_dir(&self.profile_id));
        self.overlay_entries = match overlay::list(self.core, &self.profile_id) {
            Ok(entries) => entries,
            Err(err) => {
                self.fail(err);
                Vec::new()
            }
        };
        self.mcp_weight = self.measure_mcp();
        self.refresh_plugin_injects();
        self.refresh_plugin_skills();
        self.regroup();
    }

    /// Re-reads everything from disk. Unsaved changes are kept.
    fn reload(&mut self) {
        let unsaved = self.changes(&self.profile_id) > 0;
        match self.core.profiles() {
            Ok(profiles) if !profiles.is_empty() => self.profiles = profiles,
            Ok(_) => {
                return self.fail("Every profile is gone from disk. Save to write this one back")
            }
            Err(err) => return self.fail(err),
        }
        let known: HashSet<&String> = self.profiles.iter().map(|summary| &summary.id).collect();
        self.drafts.retain(|id, _| known.contains(id));
        if !known.contains(&self.profile_id) {
            let Some(first) = self.profiles.first() else {
                return;
            };
            self.profile_id = first.id.clone();
            self.read_profile();
        } else if !unsaved {
            self.read_profile();
        }
        self.load_all();
    }

    fn read_profile(&mut self) {
        match self.core.profile(&self.profile_id) {
            Ok(profile) => {
                self.saved.insert(self.profile_id.clone(), profile.clone());
                self.profile = profile;
            }
            Err(err) => self.fail(err),
        }
    }

    fn refresh_plugin_skills(&mut self) {
        self.plugin_skills = plugin_skills(&self.profile, &self.inventory);
    }

    fn refresh_plugin_injects(&mut self) {
        let plugins: Vec<(PathBuf, String)> = self
            .inventory
            .of_kind(ItemKind::Plugin)
            .filter_map(|item| Some((plugin_dir(item)?, item.name.clone())))
            .collect();
        for (dir, name) in plugins {
            self.plugin_injects.entry(dir).or_insert_with_key(|dir| {
                harnesser_opencode::adapters::injects(dir)
                    || harnesser_opencode::packages::skill_catalog(dir).is_some()
                    || !harnesser_opencode::packages::modes(&name).is_empty()
            });
        }
    }

    fn injects(&self, item: &harnesser_core::domain::Item) -> bool {
        item.path
            .clone()
            .or_else(|| plugin_dir(item))
            .and_then(|dir| self.plugin_injects.get(&dir).copied())
            .unwrap_or(false)
    }

    fn regroup(&mut self) {
        self.grouped_off = self
            .inventory
            .items
            .iter()
            .filter(|item| self.profile.item_disabled(item))
            .map(|item| (item.kind, item.id.clone()))
            .collect();
    }

    // Cursor

    fn place(&self) -> (Section, bool) {
        (self.section, self.agent.is_some())
    }

    fn cursor(&self, rows: &[Row]) -> Option<usize> {
        let nearest = |index: usize| {
            (index..rows.len())
                .chain((0..index.min(rows.len())).rev())
                .find(|at| rows[*at].selectable())
        };
        match self.cursors.get(&self.place()) {
            Some((key, index)) => rows
                .iter()
                .position(|row| row.selectable() && row.key() == *key)
                .or_else(|| nearest(*index)),
            None => nearest(0),
        }
    }

    fn select(&mut self, rows: &[Row], index: usize) {
        if let Some(row) = rows.get(index).filter(|row| row.selectable()) {
            self.cursors.insert(self.place(), (row.key(), index));
        }
    }

    fn select_key(&mut self, key: &str) {
        self.cursors.insert(self.place(), (key.to_string(), 0));
    }

    fn selected(&self) -> Option<Row> {
        let rows = self.rows();
        let index = self.cursor(&rows)?;
        rows.into_iter().nth(index)
    }

    fn move_by(&mut self, delta: isize) {
        let rows = self.rows();
        let Some(now) = self.cursor(&rows) else {
            return;
        };
        let last = rows.len() as isize - 1;
        let target = (now as isize + delta).clamp(0, last) as usize;
        let step = |from: usize, forward: bool| {
            if forward {
                (from..rows.len()).find(|at| rows[*at].selectable())
            } else {
                (0..=from).rev().find(|at| rows[*at].selectable())
            }
        };
        if let Some(next) = step(target, delta > 0).or_else(|| step(target, delta <= 0)) {
            self.select(&rows, next);
        }
    }

    // Moving between sections and profiles

    fn go(&mut self, section: Section) {
        self.section = section;
        self.agent = None;
        self.detail = false;
        self.regroup();
    }

    fn step_section(&mut self, forward: bool) {
        let all = Section::ALL;
        let now = all.iter().position(|one| *one == self.section).unwrap_or(0);
        let next = if forward {
            now + 1
        } else {
            now + all.len() - 1
        };
        self.go(all[next % all.len()]);
    }

    fn switch_profile(&mut self, index: usize) {
        let Some(id) = self.profiles.get(index).map(|one| one.id.clone()) else {
            return;
        };
        if id == self.profile_id {
            return;
        }
        let next = match self.drafts.remove(&id) {
            Some(draft) => draft,
            None => match self.core.profile(&id) {
                Ok(profile) => profile,
                Err(err) => return self.fail(err),
            },
        };
        let before = self.bar();
        let unsaved = self.changes(&self.profile_id) > 0;
        let left = std::mem::replace(&mut self.profile, next);
        let left_id = std::mem::replace(&mut self.profile_id, id);
        let world = World {
            inventory: std::mem::take(&mut self.inventory),
            plugin_skills: std::mem::take(&mut self.plugin_skills),
        };
        self.worlds.insert(left_id.clone(), world);
        if unsaved {
            self.drafts.insert(left_id, left);
        }
        self.agent = None;
        self.detail = false;
        self.load_profile_parts();
        self.animate(before);
    }

    fn step_profile(&mut self, forward: bool) {
        let count = self.profiles.len();
        let now = self
            .profiles
            .iter()
            .position(|one| one.id == self.profile_id)
            .unwrap_or(0);
        self.switch_profile(if forward { now + 1 } else { now + count - 1 } % count);
    }

    // The context bar

    /// Segment sizes on screen right now, including a running transition.
    fn bar(&self) -> [f64; 5] {
        let target = self
            .weigh(&self.profile_id)
            .map_or([0.0; 5], |weight: Weight| weight.segments);
        let Some((since, from)) = self.tween else {
            return target;
        };
        let part = since.elapsed().as_secs_f64() / TWEEN.as_secs_f64();
        let eased = 1.0 - (1.0 - part.min(1.0)).powi(3);
        std::array::from_fn(|i| from[i] + (target[i] - from[i]) * eased)
    }

    fn animate(&mut self, from: [f64; 5]) {
        self.tween = Some((Instant::now(), from));
    }

    // Changing things

    fn toggle(&mut self) {
        let Some(row) = self.selected() else {
            return;
        };
        self.select_key(&row.key());
        match row {
            Row::Item(item) => {
                let before = self.bar();
                let off = self.profile.item_disabled(&item);
                self.profile.set_item_disabled(&item, !off);
                self.animate(before);
            }
            Row::Action { action, .. } => {
                let next = next_effect(self.effect(&action));
                self.set_rule(&action, "*", next);
            }
            Row::Rule {
                action,
                resource,
                effect,
                ..
            } => self.set_rule(&action, &resource, next_effect(Some(effect))),
            Row::Setting(row) => self.toggle_setting(&row),
            Row::Overlay(_) | Row::File(_) | Row::Part { .. } | Row::Use { .. } => {
                self.detail = true
            }
            Row::Gap | Row::Head(_) => {}
        }
    }

    fn set_rule(&mut self, action: &str, resource: &str, effect: PermissionEffect) {
        self.profile.set_permission(action, resource, Some(effect));
    }

    fn toggle_setting(&mut self, row: &SettingRow) {
        let next = match (row.values, row.value()) {
            (Values::Bool(_), Some(Value::Bool(on))) => Value::Bool(!on),
            (Values::Bool(default), None) => Value::Bool(!default),
            (Values::Choice(all), value) => {
                let now = value.and_then(Value::as_str);
                let at = all.iter().position(|one| Some(*one) == now);
                Value::String(all[at.map_or(0, |at| (at + 1) % all.len())].to_string())
            }
            _ => return self.start_edit(row),
        };
        let inherited = row.inherited.as_ref().map(|(_, value)| value);
        let next = (inherited != Some(&next)).then_some(next);
        self.put_setting(&row.key, next);
    }

    fn start_edit(&mut self, row: &SettingRow) {
        if row
            .value()
            .is_some_and(|value| text::holds_secret(&row.key, value))
        {
            return self.say("This holds a secret, so it stays hidden. E opens the profile's file");
        }
        self.edit = match row.value() {
            Some(Value::String(text)) => text.clone(),
            Some(value) => value.to_string(),
            None => String::new(),
        };
        self.mode = Mode::Edit;
    }

    /// Sets an override for the profile, or for the open agent. `None`
    /// removes it, so the value below it applies again.
    fn put_setting(&mut self, key: &str, value: Option<Value>) -> bool {
        let result = match self.agent.clone() {
            None => put(&mut self.profile.settings, key, value),
            Some(agent) => {
                let entry = self
                    .profile
                    .agents
                    .entry(agent.clone())
                    .or_insert_with(|| Value::Object(Default::default()));
                let Value::Object(map) = entry else {
                    self.fail(format!(
                        "The {agent} override in this profile is not an object"
                    ));
                    return false;
                };
                let result = put(map, key, value);
                if map.is_empty() {
                    self.profile.agents.remove(&agent);
                }
                result
            }
        };
        match result {
            Ok(()) => true,
            Err(err) => {
                self.fail(err);
                false
            }
        }
    }

    /// `x`: undo an override, delete an exception, or ask to remove an asset.
    fn clear_selected(&mut self) {
        let Some(row) = self.selected() else {
            return;
        };
        match row {
            Row::Action { action, .. } => {
                if self.profile.permission_wildcard(&action).is_some() {
                    self.profile.set_permission(&action, "*", None);
                }
            }
            Row::Rule {
                action, resource, ..
            } => self.profile.set_permission(&action, &resource, None),
            Row::Setting(row) if row.own.is_some() => {
                self.put_setting(&row.key, None);
            }
            Row::Overlay(index) => {
                let entry = &self.overlay_entries[index].entry;
                self.mode = Mode::Confirm(Confirm::RemoveOverlay(entry.kind, entry.id.clone()));
            }
            Row::Item(item) if item.source == Source::Profile => {
                if let Some(kind) = overlay_kind(item.kind) {
                    self.mode = Mode::Confirm(Confirm::RemoveOverlay(kind, item.id));
                }
            }
            Row::Item(item) if matches!(item.kind, ItemKind::Plugin | ItemKind::Mcp) => {
                self.mode = Mode::Confirm(Confirm::RemoveAsset(item.kind, item.id));
            }
            Row::Item(_) => {
                self.say("Only plugins and MCP servers can be removed. Space turns this off.")
            }
            _ => {}
        }
    }

    fn apply_mode(&self) -> Result<ApplyMode> {
        Ok(match self.core.running_for(&self.profile_id)? {
            Some(_) => ApplyMode::Live,
            None => ApplyMode::Full,
        })
    }

    fn save(&mut self) -> bool {
        let count = self.changes(&self.profile_id);
        let result = self.apply_mode().and_then(|mode| {
            self.core
                .apply_profile(&self.profile_id, &self.profile, mode)
                .map(|_| mode)
        });
        match result {
            Ok(mode) => {
                self.saved
                    .insert(self.profile_id.clone(), self.profile.clone());
                let live = if mode == ApplyMode::Live {
                    ". OpenCode picks it up on the next step"
                } else {
                    ""
                };
                let what = match count {
                    0 => "no changes".to_string(),
                    1 => "1 change".to_string(),
                    count => format!("{count} changes"),
                };
                self.say(format!("Saved {}, {what}{live}", self.profile_id));
                true
            }
            Err(err) => {
                self.fail(err);
                false
            }
        }
    }

    /// Saves only when there is something to save.
    fn save_if_changed(&mut self) -> bool {
        self.changes(&self.profile_id) == 0 || self.save()
    }

    fn launch(&mut self) -> Action {
        if self.job.is_some() {
            self.say("Wait for the running check to finish, then launch");
            return Action::None;
        }
        match self.core.running_for(&self.profile_id) {
            Ok(Some(state)) => {
                self.say(format!(
                    "{} is already running (pid {})",
                    self.profile_id, state.pid
                ));
                return Action::None;
            }
            Ok(None) => {}
            Err(err) => {
                self.fail(err);
                return Action::None;
            }
        }
        if self.save_if_changed() {
            Action::Launch
        } else {
            Action::None
        }
    }

    fn quit(&mut self) -> Action {
        let unsaved: Vec<&str> = self
            .profiles
            .iter()
            .map(|one| one.id.as_str())
            .filter(|id| self.changes(id) > 0)
            .collect();
        let warning = if !unsaved.is_empty() {
            format!(
                "Unsaved changes in {}. Press q again to quit without them",
                unsaved.join(", ")
            )
        } else if let Some(job) = &self.job {
            format!("{} is still running. Press q again to quit", job.label)
        } else {
            return Action::Quit;
        };
        if self.quit_armed {
            return Action::Quit;
        }
        self.say(warning);
        self.quit_armed = true;
        Action::None
    }

    // Profiles

    fn submit_profile_name(&mut self) {
        let id = self.input.trim().to_string();
        let renaming = self.mode == Mode::RenameProfile;
        let from = self.profile_id.clone();
        if renaming && id == from {
            self.mode = Mode::Normal;
            return;
        }
        if harnesser_core::validate_id(&id).is_err() {
            return self.fail("Use lowercase letters, digits and hyphens");
        }
        if self.profiles.iter().any(|one| one.id == id) {
            return self.fail(format!("{id} already exists"));
        }
        if renaming && self.is_running() {
            return self.fail("It was started meanwhile. Close OpenCode first");
        }
        if !self.save_if_changed() {
            return;
        }
        let result = if renaming {
            self.core.rename_profile(&from, &id)
        } else {
            self.core.clone_profile(&from, &id)
        };
        if let Err(err) = result {
            return self.fail(err);
        }
        self.mode = Mode::Normal;
        self.profile_id = id.clone();
        self.read_profile();
        self.reload();
        self.say(if renaming {
            format!("Renamed {from} to {id}")
        } else {
            format!("Created {id} from {from}")
        });
    }

    fn confirm(&mut self, what: Confirm) {
        self.mode = Mode::Normal;
        if matches!(what, Confirm::DeleteProfile(_)) && self.is_running() {
            return self.fail("It was started meanwhile. Close OpenCode first");
        }
        match what {
            Confirm::DeleteProfile(id) => match self.core.delete_profile(&id) {
                Ok(backup) => {
                    self.drafts.remove(&id);
                    self.profile = self.saved.get(&id).cloned().unwrap_or_default();
                    self.reload();
                    let backup = self.nice_path(&backup, 60);
                    self.say(format!("Deleted {id}. Backup in {backup}"));
                }
                Err(err) => self.fail(err),
            },
            Confirm::ClearRules => {
                self.profile.reset_permissions();
                self.say("Cleared every rule. s saves, or leave without saving to undo");
            }
            Confirm::CloneSource(tool) => self.start_clone(tool),
            Confirm::RemoveOverlay(kind, id) => {
                if !self.save_if_changed() {
                    return;
                }
                match overlay::remove(self.core, &self.profile_id, kind, &id) {
                    Ok(report) => {
                        let backup = self.nice_path(&report.backup, 60);
                        self.after_overlay_change(format!(
                            "Removed {id} from {}. Backup in {backup}",
                            self.profile_id
                        ));
                    }
                    Err(err) => self.fail(err),
                }
            }
            Confirm::RemoveAsset(kind, id) => {
                if !self.save_if_changed() {
                    return;
                }
                match self.core.remove(kind, &id) {
                    Ok(report) => {
                        let backup = self.nice_path(&report.backup, 60);
                        self.after_overlay_change(format!(
                            "Removed {id} from the catalog. Backup in {backup}"
                        ));
                    }
                    Err(err) => self.fail(err),
                }
            }
        }
    }

    /// Regenerates the profile after its assets changed on disk.
    fn after_overlay_change(&mut self, message: String) {
        let applied = self
            .apply_mode()
            .and_then(|mode| self.core.apply(&self.profile_id, None, mode));
        self.read_profile();
        self.reload();
        match applied {
            Ok(_) => self.say(message),
            Err(err) => self.fail(err),
        }
    }

    fn submit_install(&mut self) {
        let form = self.install.clone();
        let kind = INSTALL_KINDS[form.kind];
        let source = form.source.trim().to_string();
        let name = self.install_name();
        if source.is_empty() {
            self.install.error = "Enter a source first.".to_string();
            self.install.field = 1;
            return;
        }
        if name.is_empty() && matches!(kind, OverlayKind::Mcp | OverlayKind::Config) {
            self.install.error = match kind {
                OverlayKind::Mcp => "Give the server a name.",
                _ => "Name it opencode.json, opencode.jsonc, cli.json or tui.json.",
            }
            .to_string();
            self.install.field = 2;
            return;
        }
        if !self.save_if_changed() {
            self.install.error = std::mem::take(&mut self.status);
            return;
        }
        let result = if kind == OverlayKind::Mcp {
            overlay::install_mcp(self.core, &self.profile_id, &name, &source, form.replace)
        } else {
            let from_catalog = !Path::new(&source).exists()
                && kind.item_kind().is_some_and(|kind| {
                    self.inventory
                        .of_kind(kind)
                        .any(|item| item.source == Source::Global && item.id == source)
                });
            let name = (kind != OverlayKind::Instructions && !name.is_empty()).then_some(&*name);
            overlay::install(
                self.core,
                &self.profile_id,
                kind,
                &source,
                name,
                form.replace,
                from_catalog,
            )
        };
        match result {
            Ok(report) => {
                self.mode = Mode::Normal;
                self.go(Section::Overlay);
                self.focus = Focus::List;
                self.after_overlay_change(format!(
                    "Installed {} into {}",
                    report.id, self.profile_id
                ));
                if let Some(index) = self
                    .overlay_entries
                    .iter()
                    .position(|one| one.entry.kind == report.kind && one.entry.id == report.id)
                {
                    self.select_key(&index.to_string());
                }
            }
            Err(err) => {
                let err = err.to_string();
                if err.contains("--replace") && !form.replace {
                    self.install.replace = true;
                    self.install.error =
                        "That name is taken. Press enter again to replace it here.".to_string();
                } else {
                    self.install.error = err;
                }
            }
        }
    }

    /// The typed name, or the one the source suggests.
    fn install_name(&self) -> String {
        let typed = self.install.name.trim();
        if !typed.is_empty() {
            return typed.to_string();
        }
        let source = self.install.source.trim();
        if source.starts_with('{') {
            return String::new();
        }
        let base = source.split('#').next().unwrap_or_default();
        let base = base.trim_end_matches('/').trim_end_matches(".git");
        let last = base.rsplit(['/', ':']).next().unwrap_or_default();
        if INSTALL_KINDS[self.install.kind] == OverlayKind::Config {
            return last.to_string();
        }
        match last.rsplit_once('.') {
            Some((stem, "md" | "js" | "mjs" | "ts" | "tsx" | "json" | "jsonc")) => stem.to_string(),
            _ => last.to_string(),
        }
    }

    fn update_overlay(&mut self, index: usize) {
        let entry = self.overlay_entries[index].entry.clone();
        if !self.save_if_changed() {
            return;
        }
        match overlay::update(
            self.core,
            &self.profile_id,
            Some(entry.kind),
            Some(&entry.id),
        ) {
            Ok(updated) if updated.is_empty() => {
                self.say(format!("{} has no source to update from", entry.id))
            }
            Ok(_) => self.after_overlay_change(format!("Updated {}", entry.id)),
            Err(err) => self.fail(err),
        }
    }

    fn open_rule(&mut self, original: Option<(String, String)>) {
        let mut actions: Vec<String> = model::ACTIONS
            .iter()
            .map(|(id, _)| id.to_string())
            .collect();
        let (at, resource, effect) = match (self.selected(), &original) {
            (
                Some(Row::Rule {
                    action,
                    resource,
                    effect,
                    ..
                }),
                Some(_),
            ) => (action, resource, effect),
            (Some(Row::Rule { action, .. } | Row::Action { action, .. }), _) => {
                (action, String::new(), PermissionEffect::Ask)
            }
            _ => ("shell".to_string(), String::new(), PermissionEffect::Ask),
        };
        if !actions.contains(&at) {
            actions.push(at.clone());
        }
        self.rule = Some(RuleForm {
            action: actions.iter().position(|one| *one == at).unwrap_or(0),
            actions,
            resource,
            effect,
            field: 1,
            original,
            error: String::new(),
        });
        self.mode = Mode::Rule;
    }

    fn submit_rule(&mut self) {
        let Some(form) = self.rule.as_mut() else {
            return;
        };
        let action = form.actions[form.action].clone();
        let resource = form.resource.trim().to_string();
        if resource.is_empty() {
            form.error = "Enter a pattern, for example git push *".to_string();
            form.field = 1;
            return;
        }
        let effect = form.effect;
        if let Some((old_action, old_resource)) = form.original.take() {
            if (&old_action, &old_resource) != (&action, &resource) {
                self.profile
                    .set_permission(&old_action, &old_resource, None);
            }
        }
        self.set_rule(&action, &resource, effect);
        self.rule = None;
        self.mode = Mode::Normal;
        self.select_key(&if resource == "*" {
            action
        } else {
            format!("{action}\n{resource}")
        });
    }

    fn submit_add(&mut self) {
        let key = self.add.key.trim().to_string();
        if key.is_empty() {
            self.add.error = "Enter a name first.".to_string();
            self.add.field = 0;
            return;
        }
        if self.add.value.trim().is_empty() {
            self.add.error = "Enter a value first.".to_string();
            self.add.field = 1;
            return;
        }
        let value = model::typed_value(&key, &self.add.value);
        if self.put_setting(&key, Some(value)) {
            self.mode = Mode::Normal;
            self.select_key(key.split('.').next().unwrap_or(&key));
        } else {
            self.add.error = std::mem::take(&mut self.status);
        }
    }

    fn pin_selected(&mut self, pin: bool) {
        let Some(Row::Item(item)) = self.selected() else {
            return self.say("Select a plugin to pin");
        };
        if item.kind != ItemKind::Plugin {
            return self.say("Only plugins can be pinned");
        }
        let result = if pin {
            harnesser_opencode::packages::pin_profile(self.core, &self.profile_id, Some(&item.name))
                .map(|messages| messages.join(", "))
        } else {
            self.core.profile(&self.profile_id).and_then(|mut saved| {
                let before = saved.plugins.len();
                saved.plugins.retain(|one| one.name != item.name);
                if saved.plugins.len() == before {
                    return Ok(format!("{} is not pinned", item.name));
                }
                self.core.save_profile(&self.profile_id, &saved)?;
                Ok(format!("{} follows the installed version again", item.name))
            })
        };
        let result = result.and_then(|message| {
            let mode = self.apply_mode()?;
            self.core.apply(&self.profile_id, None, mode)?;
            Ok((message, self.core.profile(&self.profile_id)?))
        });
        match result {
            Ok((message, disk)) => {
                // Pins live on disk; unsaved edits in the working copy stay.
                self.profile.plugins = disk.plugins.clone();
                if let Some(saved) = self.saved.get_mut(&self.profile_id) {
                    saved.plugins = disk.plugins;
                }
                self.refresh_plugin_skills();
                self.say(message);
            }
            Err(err) => self.fail(err),
        }
    }

    /// `f`: makes this profile the one harn opens here, or undoes that.
    fn toggle_folder(&mut self) {
        let config = self.core.roots().config_dir.clone();
        let here = std::fs::canonicalize(&self.folder).unwrap_or_else(|_| self.folder.clone());
        let place = self.nice_path(&here, 60);
        let id = self.profile_id.clone();
        let linked = match folders::find(&config, &here) {
            Ok(linked) => linked,
            Err(err) => return self.fail(err),
        };
        let (profile, message) = match linked {
            Some((at, now)) if now == id && at == here => {
                (None, format!("{place} is no longer linked to {id}"))
            }
            Some((at, now)) if now == id => {
                let at = self.nice_path(&at, 60);
                return self.say(format!("{place} already uses {id}, linked at {at}"));
            }
            _ => (
                Some(id.as_str()),
                format!("harn now opens and launches {id} in {place}. f undoes it"),
            ),
        };
        match folders::set(&config, &here, profile) {
            Ok(()) => self.say(message),
            Err(err) => self.fail(err),
        }
    }

    /// `U`: offers to turn off what no agent used.
    fn open_trim(&mut self) {
        let days = match (&self.owned, self.own()) {
            (_, Some(own)) => own.usage.days,
            (Some(Err(err)), _) => {
                let err = err.clone();
                return self.fail(err);
            }
            (Some(Ok(_)), None) => {
                let id = &self.profile_id;
                return self.say(format!(
                    "Nothing counted for {id} yet. Sessions started with it count from now on"
                ));
            }
            (None, None) => return self.say("Still reading past sessions. Try again in a moment"),
        };
        let mut rows: Vec<TrimRow> = self
            .inventory
            .items
            .iter()
            .filter(|item| {
                matches!(
                    item.kind,
                    ItemKind::Skill | ItemKind::Mcp | ItemKind::Plugin
                ) && item.source != Source::Builtin
                    && !self.profile.item_disabled(item)
                    && !self.profile.usage.keep.contains(&item.id)
                    && self.used(item).is_some_and(|count| count.calls == 0)
            })
            .map(|item| TrimRow {
                tokens: self.weight(item).unwrap_or(0),
                // A plugin can do more than bring skills, so it is only offered.
                off: item.kind != ItemKind::Plugin,
                item: item.clone(),
            })
            .collect();
        if rows.is_empty() {
            return self.say(format!(
                "Everything that is on was used in the last {days} days"
            ));
        }
        rows.sort_by_key(|row| (!row.off, std::cmp::Reverse(row.tokens)));
        self.trim = rows;
        self.trim_cursor = 0;
        self.mode = Mode::Trim;
    }

    /// `K`: keeps a skill out of the unused count, or puts it back.
    fn toggle_keep(&mut self) {
        let Some(Row::Item(item)) = self.selected() else {
            return;
        };
        if item.kind != ItemKind::Skill {
            return self.say("Only skills can be kept; the others are counted when called");
        }
        let keep = &mut self.profile.usage.keep;
        if !keep.remove(&item.id) {
            keep.insert(item.id.clone());
        }
    }

    fn apply_trim(&mut self) {
        let before = self.bar();
        let rows = std::mem::take(&mut self.trim);
        let mut count = 0;
        for row in rows.iter().filter(|row| row.off) {
            self.profile.set_item_disabled(&row.item, true);
            count += 1;
        }
        self.mode = Mode::Normal;
        self.regroup();
        self.animate(before);
        if count > 0 {
            self.say(format!(
                "Turned off {count}. s saves, Space brings one back"
            ));
        }
    }

    fn run_doctor(&mut self) {
        match self.core.doctor(Some(&self.profile_id)) {
            Ok(report) => {
                let mut lines: Vec<String> = report
                    .issues
                    .iter()
                    .map(|issue| format!("{}: {}", issue.severity, explain(issue)))
                    .collect();
                if lines.is_empty() {
                    lines.push("No problems found.".to_string());
                }
                self.report = (format!("Problems in {}", self.profile_id), lines);
                self.mode = Mode::Report;
            }
            Err(err) => self.fail(err),
        }
    }

    fn set_theme(&mut self, index: usize) {
        self.theme_cursor = index.min(theme::ALL.len() - 1);
        self.palette = Palette::new(&theme::ALL[self.theme_cursor]);
    }
}

fn explain(issue: &harnesser_core::domain::DoctorIssue) -> String {
    match issue.code.as_str() {
        "legacy_mcp" => {
            "MCP servers use the old config shape. It still works; mcp.servers is the new one."
                .to_string()
        }
        "legacy_plugin" => {
            "Plugins use the old `plugin` list. It still works; `plugins` is the new one."
                .to_string()
        }
        _ => issue.message.clone(),
    }
}

fn next_effect(now: Option<PermissionEffect>) -> PermissionEffect {
    match now {
        Some(PermissionEffect::Ask) => PermissionEffect::Deny,
        Some(PermissionEffect::Deny) => PermissionEffect::Allow,
        Some(PermissionEffect::Allow) | None => PermissionEffect::Ask,
    }
}

fn put(
    map: &mut serde_json::Map<String, Value>,
    key: &str,
    value: Option<Value>,
) -> std::result::Result<(), String> {
    match value {
        Some(value) => text::set_path(map, key, value),
        None => {
            map.remove(key);
            Ok(())
        }
    }
}

fn overlay_kind(kind: ItemKind) -> Option<OverlayKind> {
    match kind {
        ItemKind::Agent => Some(OverlayKind::Agent),
        ItemKind::Command => Some(OverlayKind::Command),
        ItemKind::Skill => Some(OverlayKind::Skill),
        ItemKind::Plugin => Some(OverlayKind::Plugin),
        ItemKind::Mcp => Some(OverlayKind::Mcp),
        ItemKind::Tool => None,
    }
}

/// `opencode.json` and `opencode.jsonc` as OpenCode sees them together.
pub fn read_configs(dir: &Path) -> Value {
    let mut all = serde_json::Map::new();
    for name in ["opencode.json", "opencode.jsonc"] {
        let Ok(Value::Object(config)) = harnesser_core::jsonc::read_jsonc(&dir.join(name)) else {
            continue;
        };
        for (key, value) in config {
            match (key.as_str(), all.get_mut(&key), value) {
                ("permissions", Some(Value::Array(rules)), Value::Array(more)) => {
                    rules.extend(more);
                }
                (_, _, value) => {
                    all.insert(key, value);
                }
            }
        }
    }
    Value::Object(all)
}

pub fn newest_change(dir: &Path, depth: usize) -> u64 {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    let mut newest = 0;
    for entry in entries.flatten() {
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if entry.file_name().to_string_lossy().starts_with('.') || depth > 8 {
            continue;
        }
        newest = newest.max(if meta.is_dir() {
            newest_change(&entry.path(), depth + 1)
        } else {
            meta.modified()
                .ok()
                .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0, |age| age.as_secs())
        });
    }
    newest
}
