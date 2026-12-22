use super::*;
use crate::view::Hit;
use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
use harnesser_core::domain::{Item, PluginPin, RemovalReport};
use harnesser_core::ports::{
    ApplyReport, Change, Harness, LaunchRequest, LaunchSpec, Plan, ReloadHint, ScanContext,
};
use harnesser_core::Roots;
use harnesser_opencode::usage::{Count, Owned, ProfileUsage, Usage};
use ratatui::backend::TestBackend;
use std::collections::BTreeMap;

struct FakeHarness;

fn item(kind: ItemKind, id: &str, description: &str) -> Item {
    Item {
        id: id.into(),
        kind,
        name: id.into(),
        description: description.into(),
        source: Source::Global,
        path: None,
        policy: None,
        detail: None,
        shadows_catalog: false,
    }
}

impl Harness for FakeHarness {
    fn id(&self) -> &'static str {
        "opencode"
    }

    fn scan(&self, _ctx: &ScanContext) -> Result<Inventory> {
        let mut build = item(ItemKind::Agent, "build", "Default agent");
        build.source = Source::Builtin;
        let mut coder = item(ItemKind::Agent, "coder", "Writes code");
        coder.detail = Some("mode subagent · model local/qwen4".into());
        let mut shell = item(ItemKind::Tool, "shell", "Run commands");
        shell.source = Source::Builtin;
        Ok(Inventory {
            harness: "opencode".into(),
            source_dir: PathBuf::from("/tmp"),
            items: vec![
                build,
                coder,
                item(ItemKind::Command, "review", "Review the diff"),
                item(ItemKind::Skill, "small", "Short one"),
                item(ItemKind::Skill, "big", &"Long description ".repeat(40)),
                item(ItemKind::Skill, "文言文", "Wide characters in a name"),
                item(ItemKind::Plugin, "plug", "Test plugin"),
                item(ItemKind::Mcp, "memory", ""),
                shell,
            ],
            warnings: vec![],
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
            unset_env: vec![],
            config_dir: None,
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

    fn supports(&self, _capability: harnesser_core::ports::Capability) -> bool {
        true
    }
}

fn core() -> (Core, PathBuf) {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let temp = std::env::temp_dir().join(format!(
        "harnesser-tui-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&temp);
    let core = Core::new(Roots::for_home(&temp), Box::new(FakeHarness));
    core.save_profile("alpha", &Profile::default()).unwrap();
    core.save_profile("beta", &Profile::default()).unwrap();
    (core, temp)
}

fn measure(core: &Core, profile: &str, total: u64) {
    context::save(
        core,
        &Measurement {
            profile: profile.into(),
            measured_prompt: total,
            parts: vec![
                ("Base harness prompt".into(), 200),
                ("/home/me/llm/AGENTS.md".into(), 300),
                ("mcp-guidance".into(), 400),
                ("skill-guidance".into(), 500),
            ],
            measured_at: harnesser_core::util::now_unix(),
            disabled: Some(Disabled::default()),
        },
    )
    .unwrap();
}

/// Draws one frame and returns it as text lines.
fn draw(app: &mut App, cols: u16, lines: u16) -> Vec<String> {
    let mut terminal = Terminal::new(TestBackend::new(cols, lines)).unwrap();
    terminal.draw(|frame| app.render(frame)).unwrap();
    let buffer = terminal.backend().buffer();
    buffer
        .content
        .chunks(cols as usize)
        .map(|row| row.iter().map(|cell| cell.symbol()).collect())
        .collect()
}

fn screen(app: &mut App) -> String {
    draw(app, 140, 40).join("\n")
}

fn press(app: &mut App, keys: &str) {
    for key in keys.chars() {
        app.handle(match key {
            '\n' => KeyCode::Enter,
            '\t' => KeyCode::Tab,
            '\x1b' => KeyCode::Esc,
            key => KeyCode::Char(key),
        });
    }
}

fn click(app: &mut App, hit: &Hit) {
    let (column, row) = app.hits.find(hit).unwrap_or_else(|| panic!("no {hit:?}"));
    app.handle_mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column,
        row,
        modifiers: KeyModifiers::NONE,
    });
}

fn on(app: &App, kind: ItemKind, id: &str) -> bool {
    !app.profile
        .item_disabled(app.inventory.find(kind, id).unwrap())
}

#[test]
fn every_section_draws_at_every_size() {
    let (core, temp) = core();
    measure(&core, "alpha", 2000);
    let mut app = App::new(&core).unwrap();
    for (cols, lines) in [
        (200, 60),
        (140, 40),
        (108, 30),
        (80, 24),
        (56, 22),
        (40, 12),
        (12, 4),
    ] {
        for section in Section::ALL {
            app.go(section);
            for detail in [false, true] {
                app.detail = detail;
                let text = draw(&mut app, cols, lines).join("\n");
                if cols >= 108 {
                    assert!(
                        text.contains(section.label()),
                        "{section:?} at {cols}x{lines}"
                    );
                }
            }
        }
    }
    let _ = std::fs::remove_dir_all(&temp);
}

#[test]
fn random_keys_and_clicks_never_break_the_screen() {
    let (core, temp) = core();
    measure(&core, "alpha", 2000);
    let mut seed = 7u64;
    let mut random = move |below: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % below as u64) as usize
    };
    // Left out: keys that start OpenCode or download something.
    let keys = "jkhgGpP123 /:?tsacixuIoSHnrXdEelqfUAK[]\\\"{.*-";
    let special = [
        KeyCode::Up,
        KeyCode::Down,
        KeyCode::Left,
        KeyCode::Right,
        KeyCode::Tab,
        KeyCode::BackTab,
        KeyCode::Enter,
        KeyCode::Esc,
        KeyCode::Backspace,
        KeyCode::PageDown,
        KeyCode::PageUp,
        KeyCode::Home,
        KeyCode::End,
    ];
    for (cols, lines) in [(140, 40), (80, 24), (50, 16)] {
        let mut app = App::new(&core).unwrap();
        app.folder = temp.clone();
        with_usage(&mut app);
        for _ in 0..600 {
            let reads = matches!(app.section, Section::Prompt | Section::Usage);
            let prompt = reads && app.mode == Mode::Normal;
            let code = if random(2) == 0 {
                special[random(special.len())]
            } else {
                KeyCode::Char(keys.chars().nth(random(keys.len())).unwrap())
            };
            let starts_work = code == KeyCode::Enter && (prompt || app.mode == Mode::Install);
            if starts_work || app.mode == Mode::Find && code == KeyCode::Enter {
                app.handle(KeyCode::Esc);
            } else if random(5) == 0 && !prompt && app.mode == Mode::Normal {
                let (column, row) = (random(cols as usize) as u16, random(lines as usize) as u16);
                let hit = app.hits.at(column, row);
                if !matches!(hit, Some(Hit::Key(KeyCode::Char('m' | 'v' | 'V')))) {
                    app.handle_mouse(MouseEvent {
                        kind: MouseEventKind::Down(MouseButton::Left),
                        column,
                        row,
                        modifiers: KeyModifiers::NONE,
                    });
                }
            } else {
                app.handle(code);
            }
            assert!(app.job.is_none() && app.clone_run.is_none());
            draw(&mut app, cols, lines);
        }
    }
    let _ = std::fs::remove_dir_all(&temp);
}

#[test]
fn unmeasured_profiles_say_so() {
    let (core, temp) = core();
    let mut app = App::new(&core).unwrap();
    let text = screen(&mut app);
    assert!(text.contains("Prompt size not measured yet"), "{text}");
    assert!(text.contains("m measure"), "{text}");
    let _ = std::fs::remove_dir_all(&temp);
}

#[test]
fn toggling_a_skill_updates_the_estimate_and_keeps_its_place() {
    let (core, temp) = core();
    measure(&core, "alpha", 2000);
    let mut app = App::new(&core).unwrap();
    let text = screen(&mut app);
    assert!(
        text.contains("2,000 tokens before your first word"),
        "{text}"
    );
    // Heaviest first.
    assert!(matches!(app.selected(), Some(Row::Item(item)) if item.id == "big"));
    let place = app.cursor(&app.rows());
    press(&mut app, " ");
    assert!(!on(&app, ItemKind::Skill, "big"));
    assert_eq!(app.cursor(&app.rows()), place);
    let weight = app.weigh("alpha").unwrap();
    assert!(weight.estimated && weight.change < -100, "{weight:?}");
    app.tween = None;
    let text = screen(&mut app);
    assert!(text.contains("from your changes"), "{text}");
    assert!(text.contains("1 unsaved"), "{text}");
    // It joins the off group once the section is opened again.
    assert!(!text.contains("Off in alpha"), "{text}");
    app.go(Section::Skills);
    assert!(screen(&mut app).contains("Off in alpha"));
    press(&mut app, " ");
    assert_eq!(app.weigh("alpha").unwrap().total(), 2000);
    let _ = std::fs::remove_dir_all(&temp);
}

#[test]
fn a_skill_cannot_take_more_than_was_measured() {
    let (core, temp) = core();
    measure(&core, "alpha", 1500);
    let mut app = App::new(&core).unwrap();
    app.run_all_off();
    let weight = app.weigh("alpha").unwrap();
    assert!(weight.segments.iter().all(|tokens| *tokens >= 0.0));
    assert!(weight.change >= -900, "{weight:?}");
    let _ = std::fs::remove_dir_all(&temp);
}

impl App<'_> {
    fn run_all_off(&mut self) {
        for item in self.inventory.items.clone() {
            self.profile.set_item_disabled(&item, true);
        }
    }
}

#[test]
fn sections_and_columns_move_with_tab_and_arrows() {
    let (core, temp) = core();
    let mut app = App::new(&core).unwrap();
    screen(&mut app);
    assert_eq!(app.section, Section::Skills);
    press(&mut app, "\t");
    assert_eq!(app.section, Section::Plugins);
    app.handle(KeyCode::BackTab);
    app.handle(KeyCode::Left);
    assert_eq!(app.focus, Focus::Rail);
    app.handle(KeyCode::Up);
    assert_eq!(app.section, Section::Commands);
    app.handle(KeyCode::Right);
    assert_eq!(app.focus, Focus::List);
    for _ in 0..Section::ALL.len() {
        press(&mut app, "\t");
    }
    assert_eq!(app.section, Section::Commands);
    assert_eq!(app.profile_id, "alpha");
    let _ = std::fs::remove_dir_all(&temp);
}

#[test]
fn narrow_windows_open_details_over_the_list() {
    let (core, temp) = core();
    let mut app = App::new(&core).unwrap();
    let text = draw(&mut app, 80, 24).join("\n");
    assert!(!text.contains("Turn off"), "{text}");
    press(&mut app, "\n");
    let text = draw(&mut app, 80, 24).join("\n");
    assert!(
        text.contains("Turn off") && text.contains("back to the list"),
        "{text}"
    );
    press(&mut app, "\x1b");
    assert!(!app.detail);
    // Without a rail, left and right switch sections.
    draw(&mut app, 56, 22);
    app.handle(KeyCode::Left);
    assert_eq!(app.section, Section::Commands);
    let _ = std::fs::remove_dir_all(&temp);
}

#[test]
fn switching_profiles_keeps_unsaved_work() {
    let (core, temp) = core();
    let mut app = App::new(&core).unwrap();
    press(&mut app, " 2");
    assert_eq!(app.profile_id, "beta");
    assert!(on(&app, ItemKind::Skill, "big"));
    assert!(screen(&mut app).contains("alpha*"));
    press(&mut app, "9");
    assert_eq!(app.profile_id, "beta");
    press(&mut app, "p");
    assert_eq!(app.profile_id, "alpha");
    assert!(!on(&app, ItemKind::Skill, "big"));
    press(&mut app, "s");
    assert!(
        app.status.contains("Saved alpha, 1 change"),
        "{}",
        app.status
    );
    assert!(core
        .profile("alpha")
        .unwrap()
        .disabled
        .skills
        .contains("big"));
    assert!(core.profile("beta").unwrap().disabled.skills.is_empty());
    let _ = std::fs::remove_dir_all(&temp);
}

#[test]
fn quitting_with_unsaved_work_asks_once() {
    let (core, temp) = core();
    let mut app = App::new(&core).unwrap();
    assert!(matches!(app.handle(KeyCode::Char('q')), Action::Quit));
    press(&mut app, " 2");
    assert!(matches!(app.handle(KeyCode::Char('q')), Action::None));
    assert!(app.status.contains("Unsaved changes in alpha"));
    app.handle(KeyCode::Down);
    assert!(matches!(app.handle(KeyCode::Char('q')), Action::None));
    assert!(matches!(app.handle(KeyCode::Char('q')), Action::Quit));
    let _ = std::fs::remove_dir_all(&temp);
}

#[test]
fn permissions_cycle_and_take_exceptions() {
    let (core, temp) = core();
    let mut app = App::new(&core).unwrap();
    press(&mut app, "a");
    assert_eq!(app.section, Section::Permissions);
    assert!(screen(&mut app).contains("OpenCode decides"));
    app.select_key("shell");
    press(&mut app, " ");
    assert_eq!(app.effect("shell"), Some(PermissionEffect::Ask));
    press(&mut app, "agit push *\n");
    let rule = |app: &App, action: &str| {
        app.profile
            .permission_rule(action, "git push *")
            .map(|rule| rule.effect)
    };
    assert_eq!(rule(&app, "shell"), Some(PermissionEffect::Ask));
    assert!(matches!(app.selected(), Some(Row::Rule { .. })));
    // Click straight on a column.
    screen(&mut app);
    let index = app.cursor(&app.rows()).unwrap();
    click(&mut app, &Hit::Effect(index, PermissionEffect::Deny));
    assert_eq!(rule(&app, "shell"), Some(PermissionEffect::Deny));
    // Move it to the next action; the old rule must go.
    app.handle(KeyCode::Char('e'));
    app.handle(KeyCode::BackTab);
    app.handle(KeyCode::Right);
    press(&mut app, "\n");
    assert_eq!(rule(&app, "shell"), None);
    assert_eq!(rule(&app, "execute"), Some(PermissionEffect::Deny));
    assert!(screen(&mut app).contains("looks like a shell command"));
    press(&mut app, "x");
    assert_eq!(rule(&app, "execute"), None);
    press(&mut app, "s");
    let saved = core.profile("alpha").unwrap();
    assert_eq!(
        saved.permission_wildcard("shell"),
        Some(PermissionEffect::Ask)
    );
    let _ = std::fs::remove_dir_all(&temp);
}

#[test]
fn settings_show_where_values_come_from() {
    let (core, temp) = core();
    let catalog = &core.roots().catalog_dir;
    std::fs::create_dir_all(catalog).unwrap();
    std::fs::write(
        catalog.join("opencode.jsonc"),
        "{ // shared\n \"model\": \"local/shared\", \"lsp\": true }",
    )
    .unwrap();
    let mut app = App::new(&core).unwrap();
    press(&mut app, "S");
    let text = screen(&mut app);
    assert!(
        text.contains("local/shared") && text.contains("Catalog"),
        "{text}"
    );
    app.select_key("model");
    press(&mut app, "\n");
    assert_eq!(
        (app.mode.clone(), app.edit.as_str()),
        (Mode::Edit, "local/shared")
    );
    app.edit.clear();
    press(&mut app, "local/mine\n");
    assert_eq!(app.profile.settings["model"], "local/mine");
    press(&mut app, "x");
    assert!(app.profile.settings.is_empty());
    // Switching back to the inherited value drops the override.
    app.select_key("lsp");
    press(&mut app, " ");
    assert_eq!(app.profile.settings["lsp"], false);
    press(&mut app, " ");
    assert!(app.profile.settings.is_empty());
    // Anything else goes in by name, nested or not.
    press(&mut app, "atool_output.max_lines\n1200\n");
    assert_eq!(app.mode, Mode::Normal);
    assert_eq!(app.profile.settings["tool_output"]["max_lines"], 1200);
    let _ = std::fs::remove_dir_all(&temp);
}

#[test]
fn agents_take_their_own_settings() {
    let (core, temp) = core();
    let mut app = App::new(&core).unwrap();
    app.go(Section::Agents);
    app.select_key("coder");
    press(&mut app, "c");
    let text = screen(&mut app);
    assert!(text.contains("Agents › coder"), "{text}");
    assert!(text.contains("local/qwen4"), "{text}");
    app.select_key("steps");
    press(&mut app, "\n25\n");
    assert_eq!(app.profile.agents["coder"]["steps"], 25);
    press(&mut app, "x");
    assert!(app.profile.agents.is_empty(), "no empty object left behind");
    press(&mut app, "\x1b");
    assert!(app.agent.is_none());
    assert!(matches!(app.selected(), Some(Row::Item(item)) if item.id == "coder"));
    let _ = std::fs::remove_dir_all(&temp);
}

#[test]
fn find_jumps_to_assets_rules_and_commands() {
    let (core, temp) = core();
    let mut app = App::new(&core).unwrap();
    app.profile
        .set_permission("shell", "git push *", Some(PermissionEffect::Ask));
    press(&mut app, "/coder\n");
    assert_eq!(app.section, Section::Agents);
    assert!(matches!(app.selected(), Some(Row::Item(item)) if item.id == "coder"));
    press(&mut app, ":git push\n");
    assert!(matches!(app.selected(), Some(Row::Rule { .. })));
    press(&mut app, "/to beta\n");
    assert_eq!(app.profile_id, "beta");
    press(&mut app, "/snapshots\n");
    assert!(matches!(app.selected(), Some(Row::Setting(row)) if row.key == "snapshots"));
    press(&mut app, "/zzzz");
    assert!(screen(&mut app).contains("Nothing matches"));
    press(&mut app, "\n");
    assert_eq!(app.mode, Mode::Find);
    let _ = std::fs::remove_dir_all(&temp);
}

#[test]
fn clicks_reach_tabs_sections_and_rows() {
    let (core, temp) = core();
    let mut app = App::new(&core).unwrap();
    screen(&mut app);
    click(&mut app, &Hit::Profile(1));
    assert_eq!(app.profile_id, "beta");
    click(&mut app, &Hit::Section(Section::Agents));
    assert_eq!(app.section, Section::Agents);
    screen(&mut app);
    click(&mut app, &Hit::Row(1));
    assert!(matches!(app.selected(), Some(Row::Item(item)) if item.id == "coder"));
    assert!(
        on(&app, ItemKind::Agent, "coder"),
        "the first click selects"
    );
    click(&mut app, &Hit::Row(1));
    assert!(
        !on(&app, ItemKind::Agent, "coder"),
        "the second one switches"
    );
    app.handle_mouse(MouseEvent {
        kind: MouseEventKind::ScrollUp,
        column: 60,
        row: 20,
        modifiers: KeyModifiers::NONE,
    });
    assert!(matches!(app.selected(), Some(Row::Item(item)) if item.id == "build"));
    let _ = std::fs::remove_dir_all(&temp);
}

#[test]
fn many_profiles_keep_the_current_tab_visible() {
    let (core, temp) = core();
    for index in 0..12 {
        core.save_profile(&format!("profile-{index}"), &Profile::default())
            .unwrap();
    }
    let mut app = App::new(&core).unwrap();
    for index in 0..app.profiles.len() {
        app.switch_profile(index);
        for (cols, lines) in [(140, 40), (80, 24)] {
            let rows = draw(&mut app, cols, lines);
            let top = rows[..2].join("");
            assert!(top.contains(&app.profile_id), "{} in {top}", app.profile_id);
            assert!(top.contains("l launch"), "{top}");
        }
    }
    let _ = std::fs::remove_dir_all(&temp);
}

#[test]
fn profiles_are_created_renamed_and_deleted() {
    let (core, temp) = core();
    let mut app = App::new(&core).unwrap();
    press(&mut app, "nBad name\n");
    assert_eq!(app.mode, Mode::NewProfile);
    assert!(app.failed && screen(&mut app).contains("lowercase"));
    app.input.clear();
    press(&mut app, "gamma\n");
    assert_eq!(app.profile_id, "gamma");
    press(&mut app, "r");
    app.input.clear();
    measure(&core, "gamma", 1500);
    press(&mut app, "delta\n");
    assert_eq!(app.profile_id, "delta");
    assert_eq!(app.weigh("delta").unwrap().total(), 1500);
    press(&mut app, "Xn");
    assert!(core.profile("delta").is_ok());
    press(&mut app, "Xy");
    assert!(core.profile("delta").is_err());
    assert_eq!(app.profile_id, "alpha");
    assert!(app.status.contains("Backup in"), "{}", app.status);
    let _ = std::fs::remove_dir_all(&temp);
}

#[test]
fn overlay_installs_replaces_and_removes() {
    let (core, temp) = core();
    let source = temp.join("reviewer.md");
    std::fs::write(&source, "---\ndescription: Reviews\n---\nbody\n").unwrap();
    let mut app = App::new(&core).unwrap();
    press(&mut app, "o");
    assert!(screen(&mut app).contains("Nothing is private to alpha yet."));
    press(&mut app, "I\n");
    assert!(
        app.install.error.contains("source"),
        "{}",
        app.install.error
    );
    app.install.kind = 1;
    press(&mut app, source.to_str().unwrap());
    assert_eq!(app.install_name(), "reviewer");
    press(&mut app, "\n");
    assert_eq!(app.mode, Mode::Normal, "{}", app.install.error);
    let installed = core.roots().overlay_dir("alpha").join("agents/reviewer.md");
    assert!(installed.is_file());
    assert!(matches!(app.selected(), Some(Row::Overlay(0))));
    let text = screen(&mut app);
    assert!(text.contains("agent, only in alpha"), "{text}");
    // The same name again needs a second enter.
    press(&mut app, "I");
    app.install.kind = 1;
    press(&mut app, source.to_str().unwrap());
    press(&mut app, "\n");
    assert!(app.install.error.contains("taken"), "{}", app.install.error);
    press(&mut app, "\n");
    assert_eq!(app.mode, Mode::Normal, "{}", app.install.error);
    press(&mut app, "xy");
    assert!(app.overlay_entries.is_empty(), "{}", app.status);
    assert!(!installed.exists());
    let _ = std::fs::remove_dir_all(&temp);
}

#[test]
fn pins_changed_on_disk_survive_a_save() {
    let (core, temp) = core();
    let mut app = App::new(&core).unwrap();
    press(&mut app, " ");
    let pin = PluginPin {
        name: "plug".into(),
        version: "1".into(),
        dir: temp.join("pin"),
        ..Default::default()
    };
    let mut disk = core.profile("alpha").unwrap();
    disk.plugins.push(pin.clone());
    core.save_profile("alpha", &disk).unwrap();
    app.reload();
    assert!(!on(&app, ItemKind::Skill, "big"), "unsaved work is kept");
    app.go(Section::Plugins);
    assert!(screen(&mut app).contains("pinned at 1"));
    press(&mut app, "s");
    assert_eq!(core.profile("alpha").unwrap().plugins, vec![pin]);
    app.pin_selected(false);
    assert!(core.profile("alpha").unwrap().plugins.is_empty());
    let _ = std::fs::remove_dir_all(&temp);
}

#[test]
fn themes_preview_until_accepted() {
    let (core, temp) = core();
    let mut app = App::new(&core).unwrap();
    let before = app.palette.bg;
    press(&mut app, "tj");
    assert_ne!(app.palette.bg, before);
    assert!(screen(&mut app).contains("Theme"));
    press(&mut app, "\x1b");
    assert_eq!(app.palette.bg, before);
    press(&mut app, "tj\n");
    let config = &core.roots().config_dir;
    assert_eq!(theme::load(config).name, theme::ALL[1].name);
    // A file it cannot read stays as it is, folder links included.
    std::fs::write(config.join("config.json"), "{ broken").unwrap();
    press(&mut app, "tj\n");
    assert!(app.failed);
    let text = std::fs::read_to_string(config.join("config.json")).unwrap();
    assert_eq!(text, "{ broken");
    let _ = std::fs::remove_dir_all(&temp);
}

#[test]
fn the_reader_scrolls_within_the_text_and_masks_secrets() {
    let (core, temp) = core();
    let mut app = App::new(&core).unwrap();
    let text = (0..100).map(|line| format!("line {line}\n")).collect();
    app.source = Some(SourceView::text("Notes".into(), String::new(), text));
    app.mode = Mode::Source;
    press(&mut app, "G");
    let shown = draw(&mut app, 80, 24).join("\n");
    assert!(
        shown.contains("line 99") && shown.contains("100%"),
        "{shown}"
    );
    press(&mut app, "k");
    assert!(!draw(&mut app, 80, 24).join("\n").contains("line 99"));
    press(&mut app, "\x1b");
    assert_eq!(app.mode, Mode::Normal);

    let path = temp.join("config.jsonc");
    std::fs::write(&path, "{ // c\n \"api_key\": \"hunter2\" }").unwrap();
    let view = SourceView::files("config".into(), vec![path.clone()]);
    assert!(!view.lines.join("").contains("hunter2"));
    std::fs::write(&path, "{ \"api_key\": \"hunter2\" ").unwrap();
    let view = SourceView::files("config".into(), vec![path]);
    assert!(view.lines.is_empty(), "broken JSON is not shown raw");
    let _ = std::fs::remove_dir_all(&temp);
}

#[test]
fn the_assembled_prompt_drops_what_is_off() {
    let (core, temp) = core();
    let mut app = App::new(&core).unwrap();
    app.profile.disabled.set(ItemKind::Skill, "small", true);
    app.profile.disabled.set(ItemKind::Tool, "shell", true);
    app.profile.disabled.set(ItemKind::Mcp, "memory", true);
    let mut data = serde_json::json!({
        "parts": [
            {"title": "skill-guidance", "tokens": 1, "text": "<old catalog>"},
            {"title": "Tool definitions (2)", "tokens": 1,
             "text": "[{\"name\":\"shell\"},{\"name\":\"edit\"}]"},
            {"title": "mcp-guidance", "tokens": 1,
             "text": "[{\"server\":\"memory\"},{\"server\":\"other\"}]"}
        ]
    });
    app.filter_assembly(&mut data);
    let part = |index: usize| data["parts"][index]["text"].as_str().unwrap();
    assert!(part(0).contains("- big:") && !part(0).contains("small"));
    assert!(part(1).contains("edit") && !part(1).contains("shell"));
    assert!(part(2).contains("other") && !part(2).contains("memory"));
    let _ = std::fs::remove_dir_all(&temp);
}

#[test]
fn plugin_text_is_read_from_the_plugin_itself() {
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
    let mut sample = item(ItemKind::Plugin, "sample", "");
    sample.path = Some(plugin);
    app.inventory.items.push(sample);
    app.refresh_plugin_injects();
    let blocks = app.injected_blocks();
    assert!(blocks.contains("injected by sample"), "{blocks}");
    assert!(blocks.contains("INJECTED SAMPLE TEXT"), "{blocks}");
    let _ = std::fs::remove_dir_all(&temp);
}

#[test]
fn long_errors_wrap_instead_of_being_cut() {
    let (core, temp) = core();
    let mut app = App::new(&core).unwrap();
    app.fail("word ".repeat(30) + "end");
    let rows = draw(&mut app, 80, 24);
    assert!(rows.last().unwrap().contains("end"), "{rows:?}");
    let _ = std::fs::remove_dir_all(&temp);
}

#[test]
fn plugins_cost_what_their_skills_add() {
    let (core, temp) = core();
    measure(&core, "alpha", 2000);
    let plugin = temp.join("plugin");
    for (id, about) in [
        ("extra", "x".repeat(360)),
        ("small", "in the catalog too".into()),
    ] {
        let dir = plugin.join("skills").join(id);
        std::fs::create_dir_all(&dir).unwrap();
        let text = format!("---\nname: {id}\ndescription: {about}\n---\n");
        std::fs::write(dir.join("SKILL.md"), text).unwrap();
    }
    let mut app = App::new(&core).unwrap();
    for item in &mut app.inventory.items {
        if item.kind == ItemKind::Plugin {
            item.path = Some(plugin.clone());
        }
    }
    app.refresh_plugin_skills();
    let expected = harnesser_opencode::estimate::entry_tokens("extra", "extra", &"x".repeat(360));
    assert_eq!(app.plugin_skills["plug"], (vec!["extra".into()], expected));
    app.go(Section::Plugins);
    press(&mut app, " ");
    assert_eq!(app.weigh("alpha").unwrap().change, -(expected as i64));
    assert!(screen(&mut app).contains("From the 1 skill it brings."));
    let _ = std::fs::remove_dir_all(&temp);
}

#[test]
fn other_profiles_are_judged_by_their_own_assets() {
    let (core, temp) = core();
    let source = temp.join("private");
    std::fs::create_dir_all(&source).unwrap();
    let about = "y".repeat(400);
    std::fs::write(
        source.join("SKILL.md"),
        format!("---\nname: private\ndescription: {about}\n---\n"),
    )
    .unwrap();
    measure(&core, "alpha", 2000);
    measure(&core, "beta", 2000);
    let mut beta = core.profile("beta").unwrap();
    beta.short_skills.push("big".into());
    core.save_profile("beta", &beta).unwrap();
    let mut app = App::new(&core).unwrap();
    // The fake harness does not scan overlays, so add the asset by hand.
    let mut private = item(ItemKind::Skill, "private", &about);
    private.source = Source::Profile;
    app.inventory.items.push(private.clone());
    app.worlds
        .get_mut("alpha")
        .unwrap()
        .inventory
        .items
        .push(private);
    for id in ["big", "private"] {
        app.select_key(id);
        press(&mut app, " ");
    }
    let here = app.weigh("alpha").unwrap().total();
    press(&mut app, "2");
    assert_eq!(app.weigh("alpha").unwrap().total(), here);
    assert_eq!(app.changes("alpha"), 2);
    // Only the private one left: it is still unsaved work.
    app.drafts
        .get_mut("alpha")
        .unwrap()
        .disabled
        .set(ItemKind::Skill, "big", false);
    assert!(matches!(app.handle(KeyCode::Char('q')), Action::None));
    assert!(app.status.contains("Unsaved changes in alpha"));
    let _ = std::fs::remove_dir_all(&temp);
}

#[test]
fn text_settings_stay_text_and_secrets_stay_hidden() {
    let (core, temp) = core();
    let catalog = &core.roots().catalog_dir;
    std::fs::create_dir_all(catalog).unwrap();
    std::fs::write(
        catalog.join("opencode.json"),
        r#"{ "websearch": { "provider": "exa", "apiKey": "hunter2" } }"#,
    )
    .unwrap();
    let mut app = App::new(&core).unwrap();
    press(&mut app, "S");
    app.select_key("model");
    press(&mut app, "\n1\n");
    assert_eq!(app.profile.settings["model"], "1");
    app.select_key("websearch");
    let text = screen(&mut app);
    assert!(text.contains("exa") && !text.contains("hunter2"), "{text}");
    press(&mut app, "\n");
    assert_eq!(app.mode, Mode::Normal);
    assert!(app.status.contains("secret"), "{}", app.status);
    let _ = std::fs::remove_dir_all(&temp);
}

#[test]
fn finished_jobs_wait_for_whatever_is_open() {
    let (core, temp) = core();
    let mut app = App::new(&core).unwrap();
    app.start_fake_job("Report", "the text");
    press(&mut app, "n");
    std::thread::sleep(Duration::from_millis(50));
    app.poll_job();
    assert_eq!(app.mode, Mode::NewProfile);
    press(&mut app, "\x1b");
    app.poll_job();
    assert_eq!(app.mode, Mode::Source);
    let _ = std::fs::remove_dir_all(&temp);
}

#[test]
fn the_logo_needs_room() {
    let (core, temp) = core();
    let mut app = App::new(&core).unwrap();
    let corner = |rows: &[String]| rows[0].contains('▄') || rows[0].contains('▀');
    let wide = draw(&mut app, 140, 40);
    assert!(corner(&wide));
    assert!(wide[1].contains("harn ") && wide[3].contains("Prompt size"));
    for (cols, lines) in [(90, 40), (140, 24)] {
        assert!(!corner(&draw(&mut app, cols, lines)));
    }
    let _ = std::fs::remove_dir_all(&temp);
}

fn count(calls: u64, failed: u64) -> Count {
    Count {
        calls,
        failed,
        sessions: 1,
        last: harnesser_core::util::now_unix() - 7200,
        days: (0..20).collect(),
        typical_ms: 1500,
    }
}

fn sample_usage() -> Usage {
    let mut usage = Usage {
        days: 20,
        calls: 120,
        sessions: 3,
        ..Default::default()
    };
    usage.tools.insert("shell".into(), count(100, 20));
    usage.code_mode.insert("memory.search".into(), count(7, 0));
    usage.skills.insert("Small".into(), count(4, 0));
    usage.agents.insert("coder".into(), count(2, 0));
    usage
}

/// `alpha` has its own history: `days_ago` since its first tag.
fn owned_for(profile: &str, usage: Usage, days_ago: u64, sessions: u64) -> Owned {
    let mut owned = Owned {
        all: sample_usage(),
        ..Default::default()
    };
    owned.other = sample_usage();
    owned.profiles.insert(
        profile.into(),
        ProfileUsage {
            usage,
            first_tag: harnesser_core::util::now_unix() - days_ago * 86_400,
            sessions,
        },
    );
    owned
}

fn with_usage(app: &mut App) {
    app.owned = Some(Ok(owned_for("alpha", sample_usage(), 20, 12)));
}

#[test]
fn used_counts_belong_to_the_open_profile() {
    let (core, temp) = core();
    let mut app = App::new(&core).unwrap();
    let mut beta = Usage::default();
    beta.skills.insert("big".into(), count(9, 0));
    let mut owned = owned_for("beta", beta, 20, 12);
    owned.profiles.insert(
        "alpha".into(),
        ProfileUsage {
            usage: Usage {
                days: 20,
                ..Default::default()
            },
            first_tag: harnesser_core::util::now_unix() - 20 * 86_400,
            sessions: 12,
        },
    );
    app.owned = Some(Ok(owned));
    let big = app.inventory.find(ItemKind::Skill, "big").unwrap().clone();
    assert_eq!(app.used(&big).unwrap().calls, 0);
    app.switch_profile(1);
    let big = app.inventory.find(ItemKind::Skill, "big").unwrap().clone();
    assert_eq!(app.used(&big).unwrap().calls, 9);
    // A profile with no tags shows no counts at all.
    app.owned = Some(Ok(owned_for("gamma", sample_usage(), 20, 12)));
    assert!(app.used(&big).is_none());
    assert!(!screen(&mut app).contains(" used "));
    app.go(Section::Usage);
    let text = screen(&mut app);
    assert!(text.contains("Nothing counted for beta yet"), "{text}");
    let _ = std::fs::remove_dir_all(&temp);
}

#[test]
fn usage_section_switches_scope_with_a() {
    let (core, temp) = core();
    let mut app = App::new(&core).unwrap();
    with_usage(&mut app);
    app.go(Section::Usage);
    assert!(screen(&mut app).contains("this profile, 20 days"));
    press(&mut app, "A");
    assert!(screen(&mut app).contains("all profiles, 20 days"));
    press(&mut app, "A");
    let text = screen(&mut app);
    assert!(
        text.contains("no profile") && text.contains("outside harn profiles"),
        "{text}"
    );
    press(&mut app, "A");
    assert!(screen(&mut app).contains("this profile"));
    let _ = std::fs::remove_dir_all(&temp);
}

#[test]
fn header_warns_when_the_profile_should_be_pruned() {
    let (core, temp) = core();
    measure(&core, "alpha", 2000);
    let mut app = App::new(&core).unwrap();
    with_usage(&mut app);
    let text = screen(&mut app);
    assert!(text.contains("U prunes"), "{text}");
    app.owned = Some(Ok(owned_for("alpha", sample_usage(), 3, 12)));
    let text = screen(&mut app);
    assert!(
        text.contains("collecting, 3 of 7 days") && !text.contains("U prunes"),
        "{text}"
    );
    app.owned = Some(Ok(owned_for("beta", sample_usage(), 20, 12)));
    let text = screen(&mut app);
    assert!(
        !text.contains("collecting") && !text.contains("U prunes"),
        "{text}"
    );
    let _ = std::fs::remove_dir_all(&temp);
}

#[test]
fn k_keeps_a_skill_and_u_skips_it() {
    let (core, temp) = core();
    let mut app = App::new(&core).unwrap();
    with_usage(&mut app);
    app.select_key("big");
    press(&mut app, "K");
    assert!(app.profile.usage.keep.contains("big"));
    assert_eq!(app.changes("alpha"), 1);
    assert!(screen(&mut app).contains("Kept: not counted as unused."));
    press(&mut app, "U");
    assert!(app.trim.iter().all(|row| row.item.id != "big"));
    press(&mut app, "\x1bs");
    assert!(core.profile("alpha").unwrap().usage.keep.contains("big"));
    app.go(Section::Tools);
    press(&mut app, "K");
    assert!(app.profile.usage.keep.contains("big") && app.profile.usage.keep.len() == 1);
    let _ = std::fs::remove_dir_all(&temp);
}

#[test]
fn usage_sits_next_to_cost_and_shows_failures() {
    let (core, temp) = core();
    let mut app = App::new(&core).unwrap();
    assert!(!screen(&mut app).contains("used"));
    app.go(Section::Usage);
    assert!(screen(&mut app).contains("Reading past sessions."));
    with_usage(&mut app);
    let text = screen(&mut app);
    assert!(text.contains("this profile, 20 days"), "{text}");
    assert!(
        text.contains("20%") && text.contains("20 (20.0%)"),
        "{text}"
    );
    assert!(
        text.contains("memory.search") && text.contains("today"),
        "{text}"
    );
    app.go(Section::Skills);
    app.select_key("small");
    let text = screen(&mut app);
    assert!(text.contains("used"), "{text}");
    assert!(
        text.contains("Loaded 4 times in 20 days, last 2h ago."),
        "{text}"
    );
    app.select_key("big");
    assert!(screen(&mut app).contains("No agent loaded it in 20 days."));
    app.go(Section::Mcp);
    assert!(screen(&mut app).contains("Called 7 times"));
    app.owned = Some(Err("no OpenCode sessions at /x".into()));
    app.go(Section::Usage);
    assert!(screen(&mut app).contains("no OpenCode sessions at /x"));
    for (cols, lines) in [(200, 60), (108, 30), (80, 24), (50, 16)] {
        with_usage(&mut app);
        for detail in [false, true] {
            app.detail = detail;
            draw(&mut app, cols, lines);
        }
    }
    let _ = std::fs::remove_dir_all(&temp);
}

#[test]
fn trimming_turns_off_only_what_was_ticked() {
    let (core, temp) = core();
    let mut app = App::new(&core).unwrap();
    press(&mut app, "U");
    assert_eq!(app.mode, Mode::Normal);
    assert!(app.status.contains("Still reading"));
    with_usage(&mut app);
    press(&mut app, "U");
    let names =
        |app: &App| -> Vec<String> { app.trim.iter().map(|row| row.item.id.clone()).collect() };
    // Used, built-in, and uncountable things are not offered.
    assert_eq!(names(&app), ["big", "文言文"]);
    assert!(screen(&mut app).contains("Turns off 2"));
    press(&mut app, "j \n");
    assert!(!on(&app, ItemKind::Skill, "big"));
    assert!(on(&app, ItemKind::Skill, "文言文"));
    assert!(core.profile("alpha").unwrap().disabled.skills.is_empty());
    press(&mut app, "U");
    screen(&mut app);
    click(&mut app, &Hit::Pick(0));
    assert_eq!(app.mode, Mode::Trim);
    press(&mut app, "\n");
    assert!(on(&app, ItemKind::Skill, "文言文"));
    let _ = std::fs::remove_dir_all(&temp);
}

#[test]
fn a_folder_opens_with_its_own_profile() {
    let (core, temp) = core();
    let mut app = App::new(&core).unwrap();
    assert_eq!(app.profile_id, "alpha");
    app.folder = temp.clone();
    press(&mut app, "2f");
    let config = &core.roots().config_dir;
    let linked = || folders::find(config, &temp).unwrap().map(|(_, id)| id);
    assert_eq!(linked().as_deref(), Some("beta"), "{}", app.status);
    folders::set(config, &std::env::current_dir().unwrap(), Some("beta")).unwrap();
    let opened = App::new(&core).unwrap();
    assert_eq!(opened.profile_id, "beta");
    assert!(opened.status.contains("Opened beta"), "{}", opened.status);
    press(&mut app, "f");
    assert_eq!(linked(), None);
    let _ = std::fs::remove_dir_all(&temp);
}

#[test]
fn calls_are_grouped_by_session() {
    let call = |session: &str, status: &str, input: &str| harnesser_opencode::usage::Call {
        at: 1000,
        status: status.into(),
        ms: Some(250),
        session: session.into(),
        input: input.into(),
    };
    let text = job::list_calls(
        &[
            call("Fix it", "completed", "ls"),
            call("Fix it", "error", "make"),
            call("", "completed", "pwd"),
        ],
        1060,
    );
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines[0], "# Fix it");
    assert!(lines[2].contains("250ms  failed  make"), "{text}");
    assert_eq!(lines[4], "# Untitled session");
}
