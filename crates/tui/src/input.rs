//! Keys and mouse.

use crate::model::{Row, Section, Values};
use crate::popup::Find;
use crate::view::{Hit, EFFECTS};
use crate::{
    theme, Action, AddForm, App, Confirm, FindState, Focus, InstallForm, Mode, INSTALL_KINDS,
};
use crossterm::event::{KeyCode, MouseButton, MouseEvent, MouseEventKind};
use harnesser_core::domain::ItemKind;
use std::sync::atomic::Ordering;

const PAGE: isize = 10;

/// Edits a line of text. Returns false for keys it does not use.
fn type_into(text: &mut String, code: KeyCode) -> bool {
    match code {
        KeyCode::Char(ch) => text.push(ch),
        KeyCode::Backspace => {
            text.pop();
        }
        _ => return false,
    }
    true
}

fn turn(now: usize, count: usize, forward: bool) -> usize {
    (if forward { now + 1 } else { now + count - 1 }) % count
}

impl App<'_> {
    pub fn handle(&mut self, code: KeyCode) -> Action {
        if self.clone_run.is_none() {
            self.status.clear();
            self.failed = false;
        }
        if code != KeyCode::Char('q') {
            self.quit_armed = false;
        }
        match self.mode.clone() {
            Mode::Normal => return self.handle_normal(code),
            Mode::Edit => self.handle_edit(code),
            Mode::Find => return self.handle_find(code),
            Mode::Help | Mode::Report => self.mode = Mode::Normal,
            Mode::Source => return self.handle_reader(code),
            Mode::Themes => self.handle_themes(code),
            Mode::NewProfile | Mode::RenameProfile => match code {
                KeyCode::Esc => self.mode = Mode::Normal,
                KeyCode::Enter => self.submit_profile_name(),
                code => {
                    type_into(&mut self.input, code);
                }
            },
            Mode::Install => self.handle_install(code),
            Mode::Rule => self.handle_rule(code),
            Mode::AddSetting => self.handle_add(code),
            Mode::Trim => self.handle_trim(code),
            Mode::Confirm(what) => match code {
                KeyCode::Char('y') => self.confirm(what),
                KeyCode::Esc | KeyCode::Char('n' | 'q') => self.mode = Mode::Normal,
                _ => {}
            },
        }
        Action::None
    }

    pub fn is_running(&self) -> bool {
        matches!(self.core.running_for(&self.profile_id), Ok(Some(_)))
    }

    fn on_rail(&self) -> bool {
        self.focus == Focus::Rail && self.has_rail()
    }

    fn handle_normal(&mut self, code: KeyCode) -> Action {
        match code {
            KeyCode::Up | KeyCode::Char('k') if self.on_rail() => self.step_section(false),
            KeyCode::Down | KeyCode::Char('j') if self.on_rail() => self.step_section(true),
            KeyCode::Up | KeyCode::Char('k') => self.move_by(-1),
            KeyCode::Down | KeyCode::Char('j') => self.move_by(1),
            KeyCode::PageUp => self.move_by(-PAGE),
            KeyCode::PageDown => self.move_by(PAGE),
            KeyCode::Home | KeyCode::Char('g') => self.move_by(-(isize::MAX / 2)),
            KeyCode::End | KeyCode::Char('G') => self.move_by(isize::MAX / 2),
            KeyCode::Left | KeyCode::Char('h') => {
                if self.narrow() && self.detail {
                    self.detail = false;
                } else if self.agent.is_some() {
                    self.close_agent();
                } else if self.has_rail() {
                    self.focus = Focus::Rail;
                } else {
                    self.step_section(false);
                }
            }
            KeyCode::Right => {
                if self.on_rail() {
                    self.focus = Focus::List;
                } else if self.narrow() {
                    self.detail = true;
                }
            }
            KeyCode::Tab => self.step_section(true),
            KeyCode::BackTab => self.step_section(false),
            KeyCode::Enter if self.on_rail() => self.focus = Focus::List,
            KeyCode::Enter => return self.open_selected(),
            KeyCode::Esc => {
                if let Some(cancel) = &self.clone_cancel {
                    cancel.store(true, Ordering::Relaxed);
                } else if self.narrow() && self.detail {
                    self.detail = false;
                } else if self.agent.is_some() {
                    self.close_agent();
                }
            }
            KeyCode::Char(digit @ '1'..='9') => {
                self.switch_profile(digit as usize - '1' as usize);
            }
            KeyCode::Char(' ') => {
                self.focus = Focus::List;
                self.toggle();
            }
            KeyCode::Char('p') => self.step_profile(true),
            KeyCode::Char('P') => self.step_profile(false),
            KeyCode::Char('/' | ':') => {
                self.find = FindState::default();
                self.mode = Mode::Find;
            }
            KeyCode::Char('?') => self.mode = Mode::Help,
            KeyCode::Char('t') => {
                self.theme_cursor = theme::ALL
                    .iter()
                    .position(|one| one.name == self.theme.name)
                    .unwrap_or(0);
                self.mode = Mode::Themes;
            }
            KeyCode::Char('s') => {
                self.save();
            }
            KeyCode::Char('l') => return self.launch(),
            KeyCode::Char('m') => self.start_measure(),
            KeyCode::Char('V') => self.start_verify(),
            KeyCode::Char('v') => self.view_selected(),
            KeyCode::Char('e') => return self.edit_selected(),
            KeyCode::Char('E') => {
                // Saved first, or the editor would show an older profile.
                if self.save_if_changed() {
                    let name = format!("{}.json", self.profile_id);
                    return Action::Edit(self.core.roots().profiles_dir.join(name));
                }
            }
            KeyCode::Char('c') => match self.selected() {
                Some(Row::Item(item)) if item.kind == ItemKind::Agent => {
                    self.agent = Some(item.id);
                    self.detail = false;
                    self.focus = Focus::List;
                }
                _ => self.say("Select an agent to change its settings"),
            },
            KeyCode::Char('a') => {
                if self.agent.is_some() || self.section == Section::Settings {
                    self.add = AddForm::default();
                    self.mode = Mode::AddSetting;
                } else if self.section == Section::Permissions {
                    self.open_rule(None);
                } else {
                    self.go(Section::Permissions);
                }
            }
            KeyCode::Char('x') => self.clear_selected(),
            KeyCode::Char('i') => self.pin_selected(true),
            KeyCode::Char('u') => match self.selected() {
                Some(Row::Overlay(index)) => self.update_overlay(index),
                _ => self.pin_selected(false),
            },
            KeyCode::Char('I') => {
                let kind = self.section.kind().and_then(crate::overlay_kind);
                self.install = InstallForm {
                    kind: INSTALL_KINDS
                        .iter()
                        .position(|one| Some(*one) == kind)
                        .unwrap_or(0),
                    field: 1,
                    ..Default::default()
                };
                self.mode = Mode::Install;
            }
            KeyCode::Char('f') => self.toggle_folder(),
            KeyCode::Char('U') => self.open_trim(),
            KeyCode::Char('K') => self.toggle_keep(),
            KeyCode::Char('A') if self.section == Section::Usage => {
                self.scope = self.scope.next();
            }
            KeyCode::Char('o') => self.go(Section::Overlay),
            KeyCode::Char('S') => self.go(Section::Settings),
            KeyCode::Char('H') => self.go(Section::Prompt),
            KeyCode::Char('n') => {
                self.input.clear();
                self.mode = Mode::NewProfile;
            }
            KeyCode::Char('r' | 'X') if self.is_running() => {
                let id = self.profile_id.clone();
                self.say(format!("{id} is running. Close OpenCode first"));
            }
            KeyCode::Char('r') => {
                self.input = self.profile_id.clone();
                self.mode = Mode::RenameProfile;
            }
            KeyCode::Char('X') => {
                if self.profiles.len() < 2 {
                    self.say("This is the only profile. Create another one first");
                } else {
                    self.mode = Mode::Confirm(Confirm::DeleteProfile(self.profile_id.clone()));
                }
            }
            KeyCode::Char('d') => self.run_doctor(),
            KeyCode::Char('q') => return self.quit(),
            _ => {}
        }
        Action::None
    }

    fn close_agent(&mut self) {
        self.agent = None;
        self.detail = false;
    }

    /// Enter: edit a value, or open what the row stands for.
    fn open_selected(&mut self) -> Action {
        match self.selected() {
            Some(Row::Setting(row)) => match row.values {
                Values::Free => self.start_edit(&row),
                _ => self.toggle(),
            },
            Some(Row::Action { .. } | Row::Rule { .. }) => self.toggle(),
            Some(_) if self.narrow() && !self.detail => self.detail = true,
            Some(Row::Item(_)) => self.toggle(),
            Some(_) => self.view_selected(),
            None if self.section == Section::Overlay => {
                return self.handle_normal(KeyCode::Char('I'));
            }
            None => {}
        }
        Action::None
    }

    fn edit_selected(&mut self) -> Action {
        match self.selected() {
            Some(Row::Setting(row)) => self.start_edit(&row),
            Some(Row::Rule {
                action, resource, ..
            }) => self.open_rule(Some((action, resource))),
            Some(Row::Action { .. }) => self.toggle(),
            _ => match self.edit_target() {
                Some(path) => return Action::Edit(path),
                None => self.say("There is no local file behind this"),
            },
        }
        Action::None
    }

    fn handle_edit(&mut self, code: KeyCode) {
        match code {
            KeyCode::Esc => self.mode = Mode::Normal,
            KeyCode::Enter => {
                self.mode = Mode::Normal;
                let Some(Row::Setting(row)) = self.selected() else {
                    return;
                };
                let text = self.edit.trim().to_string();
                let value = match row.value() {
                    _ if text.is_empty() => None,
                    Some(serde_json::Value::String(now)) if *now == text => return,
                    _ => Some(crate::model::typed_value(&row.key, &text)),
                };
                let inherited = row.inherited.as_ref().map(|(_, value)| value);
                let value = value.filter(|value| row.own.is_some() || Some(value) != inherited);
                self.put_setting(&row.key, value);
            }
            code => {
                type_into(&mut self.edit, code);
            }
        }
    }

    fn handle_find(&mut self, code: KeyCode) -> Action {
        match code {
            KeyCode::Esc => self.mode = Mode::Normal,
            KeyCode::Down | KeyCode::Tab => self.find.cursor += 1,
            KeyCode::Up | KeyCode::BackTab => {
                self.find.cursor = self.find.cursor.saturating_sub(1);
            }
            KeyCode::PageDown => self.find.cursor += PAGE as usize,
            KeyCode::PageUp => {
                self.find.cursor = self.find.cursor.saturating_sub(PAGE as usize);
            }
            KeyCode::Enter => {
                let found = self.finds();
                let index = self.find.cursor.min(found.len().saturating_sub(1));
                if let Some(found) = found.into_iter().nth(index) {
                    self.mode = Mode::Normal;
                    return self.run_found(found.run);
                }
            }
            code => {
                if type_into(&mut self.find.query, code) {
                    self.find.cursor = 0;
                }
            }
        }
        Action::None
    }

    fn run_found(&mut self, run: Find) -> Action {
        match run {
            Find::Key(key) => return self.handle(KeyCode::Char(key)),
            Find::Profile(index) => self.switch_profile(index),
            Find::Section(section) => {
                self.go(section);
                self.focus = Focus::List;
            }
            Find::Row(section, key) => {
                self.go(section);
                self.focus = Focus::List;
                self.select_key(&key);
                self.detail = self.narrow();
            }
            Find::SwitchAll(kind, on) => {
                let before = self.bar();
                let items: Vec<_> = self.inventory.of_kind(kind).cloned().collect();
                for item in &items {
                    self.profile.set_item_disabled(item, !on);
                }
                self.animate(before);
            }
            Find::ReadPrompt => self.start_prompt(true),
            Find::ClearRules => self.mode = Mode::Confirm(Confirm::ClearRules),
            Find::DeleteClone => match harnesser_opencode::implsrc::delete_clone() {
                Ok(message) => self.say(message),
                Err(err) => self.fail(err),
            },
        }
        Action::None
    }

    fn handle_themes(&mut self, code: KeyCode) {
        let count = theme::ALL.len();
        match code {
            KeyCode::Down | KeyCode::Char('j' | 't') => {
                self.set_theme(turn(self.theme_cursor, count, true));
            }
            KeyCode::Up | KeyCode::Char('k') => {
                self.set_theme(turn(self.theme_cursor, count, false));
            }
            KeyCode::Enter => {
                let chosen = &theme::ALL[self.theme_cursor];
                match theme::save(&self.core.roots().config_dir, chosen.name) {
                    Ok(()) => {
                        self.theme = chosen;
                        self.mode = Mode::Normal;
                        self.say(format!("Theme: {}", chosen.label));
                    }
                    Err(err) => self.fail(err),
                }
            }
            KeyCode::Esc | KeyCode::Char('q') => {
                self.palette = theme::Palette::new(self.theme);
                self.mode = Mode::Normal;
            }
            _ => {}
        }
    }

    fn handle_trim(&mut self, code: KeyCode) {
        let count = self.trim.len();
        match code {
            KeyCode::Down | KeyCode::Char('j') => {
                self.trim_cursor = turn(self.trim_cursor, count, true);
            }
            KeyCode::Up | KeyCode::Char('k') => {
                self.trim_cursor = turn(self.trim_cursor, count, false);
            }
            KeyCode::Char(' ') => {
                let row = &mut self.trim[self.trim_cursor];
                row.off = !row.off;
            }
            KeyCode::Enter => self.apply_trim(),
            KeyCode::Esc | KeyCode::Char('q') => self.mode = Mode::Normal,
            _ => {}
        }
    }

    fn handle_install(&mut self, code: KeyCode) {
        let form = &mut self.install;
        match code {
            KeyCode::Esc => self.mode = Mode::Normal,
            KeyCode::Enter => self.submit_install(),
            KeyCode::Tab | KeyCode::Down => form.field = turn(form.field, 3, true),
            KeyCode::BackTab | KeyCode::Up => form.field = turn(form.field, 3, false),
            KeyCode::Right | KeyCode::Char(' ') if form.field == 0 => {
                form.kind = turn(form.kind, INSTALL_KINDS.len(), true);
                form.replace = false;
                form.error.clear();
            }
            KeyCode::Left if form.field == 0 => {
                form.kind = turn(form.kind, INSTALL_KINDS.len(), false);
                form.replace = false;
                form.error.clear();
            }
            code => {
                let used = match form.field {
                    1 => type_into(&mut form.source, code),
                    2 => type_into(&mut form.name, code),
                    _ => false,
                };
                if used {
                    form.replace = false;
                    form.error.clear();
                }
            }
        }
    }

    fn handle_rule(&mut self, code: KeyCode) {
        let Some(form) = self.rule.as_mut() else {
            self.mode = Mode::Normal;
            return;
        };
        let count = form.actions.len();
        match code {
            KeyCode::Esc => {
                self.rule = None;
                self.mode = Mode::Normal;
            }
            KeyCode::Enter => self.submit_rule(),
            KeyCode::Tab | KeyCode::Down => form.field = turn(form.field, 3, true),
            KeyCode::BackTab | KeyCode::Up => form.field = turn(form.field, 3, false),
            KeyCode::Right | KeyCode::Char(' ') if form.field == 0 => {
                form.action = turn(form.action, count, true);
            }
            KeyCode::Left if form.field == 0 => form.action = turn(form.action, count, false),
            KeyCode::Right | KeyCode::Left | KeyCode::Char(' ') if form.field == 2 => {
                let now = EFFECTS
                    .iter()
                    .position(|one| *one == form.effect)
                    .unwrap_or(0);
                form.effect = EFFECTS[turn(now, 3, code != KeyCode::Left)];
            }
            code if form.field == 1 => {
                type_into(&mut form.resource, code);
                form.error.clear();
            }
            _ => {}
        }
    }

    fn handle_add(&mut self, code: KeyCode) {
        let form = &mut self.add;
        match code {
            KeyCode::Esc => self.mode = Mode::Normal,
            KeyCode::Enter if form.field == 0 && form.value.is_empty() => form.field = 1,
            KeyCode::Enter => self.submit_add(),
            KeyCode::Tab | KeyCode::BackTab | KeyCode::Up | KeyCode::Down => {
                form.field = 1 - form.field;
            }
            code => {
                let text = if form.field == 0 {
                    &mut form.key
                } else {
                    &mut form.value
                };
                if type_into(text, code) {
                    form.error.clear();
                }
            }
        }
    }

    fn handle_reader(&mut self, code: KeyCode) -> Action {
        let Some(view) = self.source.as_mut() else {
            self.mode = Mode::Normal;
            return Action::None;
        };
        // Scrolling past the end is clamped when drawing.
        match code {
            KeyCode::Esc | KeyCode::Char('q' | 'v') => {
                self.source = None;
                self.mode = Mode::Normal;
            }
            KeyCode::Down | KeyCode::Char('j') => view.scroll += 1,
            KeyCode::Up | KeyCode::Char('k') => view.scroll = view.scroll.saturating_sub(1),
            KeyCode::PageDown | KeyCode::Char(' ') => view.scroll += 20,
            KeyCode::PageUp | KeyCode::Char('b') => view.scroll = view.scroll.saturating_sub(20),
            KeyCode::Home | KeyCode::Char('g') => view.scroll = 0,
            KeyCode::End | KeyCode::Char('G') => view.scroll = usize::MAX / 2,
            KeyCode::Right | KeyCode::Char(']') => view.turn(true),
            KeyCode::Left | KeyCode::Char('[') => view.turn(false),
            KeyCode::Char('e') => {
                if let Some(path) = view.files.get(view.index) {
                    return Action::Edit(path.clone());
                }
            }
            _ => {}
        }
        Action::None
    }

    pub fn handle_mouse(&mut self, mouse: MouseEvent) -> Action {
        let code = match mouse.kind {
            MouseEventKind::ScrollDown => KeyCode::Down,
            MouseEventKind::ScrollUp => KeyCode::Up,
            MouseEventKind::Down(MouseButton::Left) => {
                return match self.hits.at(mouse.column, mouse.row) {
                    Some(hit) => self.click(hit),
                    None => Action::None,
                };
            }
            _ => return Action::None,
        };
        match self.mode {
            Mode::Normal => self.move_by(if code == KeyCode::Down { 1 } else { -1 }),
            Mode::Find | Mode::Themes | Mode::Trim => return self.handle(code),
            Mode::Source => {
                for _ in 0..3 {
                    self.handle(code);
                }
            }
            _ => {}
        }
        Action::None
    }

    fn click(&mut self, hit: Hit) -> Action {
        // Clicking elsewhere while typing a value drops the edit.
        if self.mode == Mode::Edit && !matches!(hit, Hit::Key(KeyCode::Enter | KeyCode::Esc)) {
            self.mode = Mode::Normal;
        }
        match hit {
            Hit::Key(code) => return self.handle(code),
            Hit::Profile(index) => self.switch_profile(index),
            Hit::Section(section) => {
                self.go(section);
                self.focus = Focus::List;
            }
            Hit::Row(index) => {
                let rows = self.rows();
                let again = self.cursor(&rows) == Some(index) && self.focus == Focus::List;
                self.select(&rows, index);
                self.focus = Focus::List;
                if again {
                    return self.open_selected();
                }
            }
            Hit::Effect(index, effect) => {
                let rows = self.rows();
                self.select(&rows, index);
                self.focus = Focus::List;
                match rows.get(index) {
                    Some(Row::Action { action, .. }) => self.set_rule(action, "*", effect),
                    Some(Row::Rule {
                        action, resource, ..
                    }) => self.set_rule(action, resource, effect),
                    _ => {}
                }
            }
            Hit::Pick(index) if self.mode == Mode::Trim => {
                self.trim_cursor = index;
                return self.handle(KeyCode::Char(' '));
            }
            Hit::Pick(index) => {
                if self.mode == Mode::Themes {
                    self.set_theme(index);
                } else {
                    self.find.cursor = index;
                }
                return self.handle(KeyCode::Enter);
            }
            Hit::Field(index) => match self.mode {
                Mode::Install => self.install.field = index,
                Mode::AddSetting => self.add.field = index,
                Mode::Rule => {
                    if let Some(form) = self.rule.as_mut() {
                        if index == 0 && form.field == 0 {
                            form.action = turn(form.action, form.actions.len(), true);
                        }
                        form.field = index;
                    }
                }
                _ => {}
            },
            Hit::Option(field, index) => match self.mode {
                Mode::Install => {
                    self.install.field = field;
                    self.install.kind = index;
                }
                Mode::Rule => {
                    if let Some(form) = self.rule.as_mut() {
                        form.field = field;
                        form.effect = EFFECTS[index];
                    }
                }
                _ => {}
            },
            Hit::Nothing => {}
        }
        Action::None
    }
}
