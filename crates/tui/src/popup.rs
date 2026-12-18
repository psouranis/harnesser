//! Popups over the main screen, and the full-screen reader.

use crate::model::{action_label, misplaced_command, Row, Section};
use crate::reader::visual_lines;
use crate::text::{cut, short_number, thousands, width, wrap};
use crate::theme::{self, mix};
use crate::view::{ink, strong, Hit, Pen, EFFECTS};
use crate::{App, Confirm, Mode, INSTALL_KINDS};
use crossterm::event::KeyCode;
use harnesser_core::domain::ItemKind;

/// What a line in the find popup does.
#[derive(Clone, Debug, PartialEq)]
pub enum Find {
    Key(char),
    Profile(usize),
    Section(Section),
    Row(Section, String),
    SwitchAll(ItemKind, bool),
    ReadPrompt,
    ClearRules,
    DeleteClone,
}

pub struct Found {
    pub label: String,
    pub note: String,
    pub run: Find,
}

struct Frame {
    x: usize,
    y: usize,
    w: usize,
    h: usize,
}

impl App<'_> {
    pub fn finds(&self) -> Vec<Found> {
        let mut out = Vec::new();
        let mut add = |label: String, note: &str, run: Find| {
            out.push(Found {
                label,
                note: note.to_string(),
                run,
            })
        };
        let id = &self.profile_id;
        for section in Section::ALL {
            add(
                format!("Go to {}", section.label()),
                "section",
                Find::Section(section),
            );
        }
        for (index, one) in self.profiles.iter().enumerate() {
            let note = self
                .weigh(&one.id)
                .map(|weight| format!("{} tokens", short_number(weight.total())))
                .unwrap_or_else(|| "profile".to_string());
            add(format!("Switch to {}", one.id), &note, Find::Profile(index));
        }
        for (label, key) in [
            (format!("Launch {id}"), 'l'),
            (format!("Save {id}"), 's'),
            (format!("Measure {id}"), 'm'),
            (format!("Check what {id} really sends"), 'V'),
            (format!("Install into {id}"), 'I'),
            (format!("New profile from {id}"), 'n'),
            (format!("Rename {id}"), 'r'),
            (format!("Delete {id}"), 'X'),
            (format!("Edit {id}.json"), 'E'),
            ("Turn off what is not used".to_string(), 'U'),
            (format!("Link {id} to this folder, or undo"), 'f'),
            ("Check for problems".to_string(), 'd'),
            ("Choose a theme".to_string(), 't'),
            ("Show all keys".to_string(), '?'),
            ("Quit".to_string(), 'q'),
        ] {
            add(label, &key.to_string(), Find::Key(key));
        }
        add(
            "Read the latest assembled prompt".to_string(),
            "prompt",
            Find::ReadPrompt,
        );
        if !self.profile.permissions.is_empty() {
            add(
                "Clear every permission rule".to_string(),
                "permissions",
                Find::ClearRules,
            );
        }
        if let Some(kind) = self.section.kind() {
            let name = match kind {
                ItemKind::Mcp => "MCP servers".to_string(),
                kind => kind.label().to_lowercase(),
            };
            add(
                format!("Turn all {name} on"),
                "section",
                Find::SwitchAll(kind, true),
            );
            add(
                format!("Turn all {name} off"),
                "section",
                Find::SwitchAll(kind, false),
            );
        }
        if harnesser_opencode::implsrc::has_clone() {
            add(
                "Delete the OpenCode source clone".to_string(),
                "cleanup",
                Find::DeleteClone,
            );
        }
        for item in &self.inventory.items {
            let off = if self.profile.item_disabled(item) {
                ", off"
            } else {
                ""
            };
            let label = match item.kind {
                ItemKind::Command => format!("/{}", item.id),
                ItemKind::Plugin => item.name.clone(),
                _ => item.id.clone(),
            };
            add(
                label,
                &format!("{}{off}", item.kind.singular()),
                Find::Row(Section::of(item.kind), item.id.clone()),
            );
        }
        for row in self.setting_rows() {
            add(row.label, "setting", Find::Row(Section::Settings, row.key));
        }
        for (action, label) in crate::model::ACTIONS {
            let run = Find::Row(Section::Permissions, action.to_string());
            add(label.to_string(), "permission", run);
        }

        for rule in &self.profile.permissions {
            if rule.resource != "*" {
                let run = Find::Row(
                    Section::Permissions,
                    format!("{}\n{}", rule.action, rule.resource),
                );
                add(rule.resource.clone(), "permission", run);
            }
        }

        let query = self.find.query.trim().to_lowercase();
        if query.is_empty() {
            return out;
        }
        let words: Vec<&str> = query.split_whitespace().collect();
        out.retain(|found| {
            let mut text = format!("{} {}", found.label, found.note).to_lowercase();
            if let Find::Row(_, key) = &found.run {
                text.push(' ');
                text.push_str(&key.to_lowercase());
            }
            words.iter().all(|word| text.contains(word))
        });
        out.sort_by_key(|found| {
            let label = found.label.to_lowercase();
            let label = label.trim_start_matches('/');
            match label {
                _ if label == query => 0,
                _ if label.starts_with(&query) => 1,
                _ if label.contains(&query) => 2,
                _ => 3,
            }
        });
        out
    }

    /// Dims the screen and draws an empty box in the middle.
    fn frame(&mut self, pen: &mut Pen, w: usize, h: usize, title: &str) -> Frame {
        let p = pen.p;
        let (cols, lines) = (pen.buf.area.width as usize, pen.buf.area.height as usize);
        for cell in &mut pen.buf.content {
            cell.bg = mix(cell.bg, p.bg, 0.5);
            cell.fg = mix(cell.fg, p.bg, 0.62);
        }
        self.hits.clear();
        self.hits.area(0, 0, cols, lines, Hit::Key(KeyCode::Esc));
        let (w, h) = (w.min(cols - 4), h.min(lines - 2));
        let x = (cols - w) / 2;
        let y = ((lines - h) / 2)
            .saturating_sub(if lines > 30 { 2 } else { 0 })
            .max(1);
        pen.fill(x, y, w, h, p.surf);
        self.hits.area(x, y, w, h, Hit::Nothing);
        let line = "─".repeat(w - 2);
        pen.put(x, y, &format!("╭{line}╮"), ink(p.muted));
        for side in y + 1..y + h - 1 {
            pen.put(x, side, "│", ink(p.muted));
            pen.put(x + w - 1, side, "│", ink(p.muted));
        }
        pen.put(x, y + h - 1, &format!("╰{line}╯"), ink(p.muted));
        if !title.is_empty() {
            let title = format!(" {} ", cut(title, w - 6));
            pen.put(x + 2, y, &title, strong(p.text));
        }
        Frame {
            x: x + 3,
            y: y + 2,
            w: w - 6,
            h: h - 4,
        }
    }

    fn popup_keys(&mut self, pen: &mut Pen, f: &Frame, keys: &[(&str, &str, KeyCode)]) {
        let y = f.y + f.h - 1;
        let mut x = f.x;
        for (key, label, code) in keys {
            let end = pen.key(x, y, key, label);
            self.hits.add(x, y, end - x, Hit::Key(*code));
            x = end + 3;
        }
    }

    fn field(
        &mut self,
        pen: &mut Pen,
        f: &Frame,
        line: usize,
        index: usize,
        label: &str,
        active: bool,
    ) {
        let p = pen.p;
        let style = if active {
            strong(p.focus)
        } else {
            ink(p.muted)
        };
        pen.put(f.x, f.y + line, label, style);
        self.hits.add(f.x, f.y + line, f.w, Hit::Field(index));
    }

    #[allow(clippy::too_many_arguments)]
    fn options(
        &mut self,
        pen: &mut Pen,
        f: &Frame,
        line: usize,
        field: usize,
        all: &[&str],
        chosen: usize,
        active: bool,
    ) {
        let p = pen.p;
        let mut x = f.x + 10;
        for (index, label) in all.iter().enumerate() {
            let style = match (index == chosen, active) {
                (true, true) => strong(p.bg).bg(p.focus),
                (true, false) => strong(p.bg).bg(p.muted),
                _ => ink(p.muted),
            };
            if x + width(label) + 2 > f.x + f.w {
                break;
            }
            let end = pen.put(x, f.y + line, &format!(" {label} "), style);
            self.hits
                .add(x, f.y + line, end - x, Hit::Option(field, index));
            x = end;
        }
    }

    fn message(&self, pen: &mut Pen, f: &Frame, line: usize, error: &str, note: &str) {
        let p = pen.p;
        let (text, color) = if error.is_empty() {
            (note, p.muted)
        } else {
            (error, p.danger)
        };
        for (index, part) in wrap(text, f.w.saturating_sub(10))
            .iter()
            .take(3)
            .enumerate()
        {
            pen.put(f.x + 10, f.y + line + index, part, ink(color));
        }
    }

    pub fn draw_popup(&mut self, pen: &mut Pen, cols: usize, lines: usize) {
        let p = pen.p;
        match self.mode.clone() {
            Mode::Normal | Mode::Edit | Mode::Source => {}
            Mode::Find => {
                let f = self.frame(pen, 66, 22, "");
                let query = self.find.query.clone();
                let x = pen.put(f.x, f.y, &query, strong(p.text));
                pen.put(x, f.y, " ", ink(p.bg).bg(p.focus));
                if query.is_empty() {
                    pen.put(x + 2, f.y, "Find an asset, or run a command", ink(p.muted));
                }
                let found = self.finds();
                let height = f.h - 2;
                if found.is_empty() {
                    let text = cut(&format!("Nothing matches \"{query}\""), f.w);
                    pen.put(f.x, f.y + 2, &text, ink(p.muted));
                }
                self.find.cursor = self.find.cursor.min(found.len().saturating_sub(1));
                let cursor = self.find.cursor;
                let first = (cursor + 1).saturating_sub(height);
                for (index, one) in found.iter().enumerate().skip(first).take(height) {
                    let y = f.y + 2 + index - first;
                    self.popup_row(pen, &f, y, index, index == cursor, &one.label, &one.note);
                }
            }
            Mode::Themes => {
                let count = theme::ALL.len();
                let f = self.frame(pen, 44, count + 6, "Theme");
                let height = f.h - 2;
                let cursor = self.theme_cursor;
                let first = (cursor + 1).saturating_sub(height);
                for (index, one) in theme::ALL.iter().enumerate().skip(first).take(height) {
                    let y = f.y + index - first;
                    let note = if one.name == self.theme.name {
                        "current"
                    } else {
                        ""
                    };
                    self.popup_row(pen, &f, y, index, index == cursor, one.label, note);
                }
                self.popup_keys(
                    pen,
                    &f,
                    &[
                        ("enter", "use it", KeyCode::Enter),
                        ("esc", "keep the old one", KeyCode::Esc),
                    ],
                );
            }
            Mode::Help => self.draw_help(pen, cols),
            Mode::Report => {
                let (title, entries) = self.report.clone();
                let room = cols.min(84) - 10;
                let text: Vec<String> = entries.iter().flat_map(|one| wrap(one, room)).collect();
                let f = self.frame(pen, 84, text.len() + 6, &title);
                let height = f.h - 2;
                for (index, line) in text.iter().take(height).enumerate() {
                    let line = if index + 1 == height && text.len() > height {
                        "More: run harn doctor in a terminal"
                    } else {
                        line
                    };
                    pen.put(f.x, f.y + index, line, ink(p.text));
                }
                self.popup_keys(pen, &f, &[("esc", "close", KeyCode::Esc)]);
            }
            Mode::NewProfile | Mode::RenameProfile => {
                let renaming = self.mode == Mode::RenameProfile;
                let title = if renaming {
                    format!("Rename {}", self.profile_id)
                } else {
                    format!("New profile from {}", self.profile_id)
                };
                let f = self.frame(pen, 60, 11, &title);
                pen.put(f.x, f.y, "Name", strong(p.focus));
                pen.input(
                    f.x + 10,
                    f.y,
                    f.w - 10,
                    &self.input,
                    "letters, digits, hyphens",
                    true,
                );
                let note = if renaming {
                    "Its overlay and measurements stay with it."
                } else {
                    "Starts with the same switches, settings and overlay."
                };
                let error = if self.failed {
                    self.status.clone()
                } else {
                    String::new()
                };
                self.message(pen, &f, 2, &error, note);
                let label = if renaming { "rename" } else { "create" };
                self.popup_keys(
                    pen,
                    &f,
                    &[
                        ("enter", label, KeyCode::Enter),
                        ("esc", "cancel", KeyCode::Esc),
                    ],
                );
            }
            Mode::Install => {
                let f = self.frame(pen, 78, 16, &format!("Install into {}", self.profile_id));
                let form = self.install.clone();
                self.field(pen, &f, 0, 0, "Kind", form.field == 0);
                let kinds: Vec<&str> = INSTALL_KINDS
                    .iter()
                    .map(|kind| match kind {
                        harnesser_core::OverlayKind::Mcp => "MCP",
                        kind => kind.singular(),
                    })
                    .collect();
                self.options(pen, &f, 0, 0, &kinds, form.kind, form.field == 0);
                self.field(pen, &f, 2, 1, "Source", form.field == 1);
                let (hint, help) = match INSTALL_KINDS[form.kind] {
                    harnesser_core::OverlayKind::Mcp => (
                        "https://host/mcp or {\"type\":\"local\", ...}",
                        "A server URL or its JSON config",
                    ),
                    harnesser_core::OverlayKind::Instructions => (
                        "./AGENTS.md",
                        "A markdown file added to this profile's prompt",
                    ),
                    harnesser_core::OverlayKind::Config => (
                        "./opencode.jsonc",
                        "A config file layered over the catalog's",
                    ),
                    _ => (
                        "./folder or github:owner/repo",
                        "A path, a git repo, an npm package, or a catalog name",
                    ),
                };
                pen.input(
                    f.x + 10,
                    f.y + 2,
                    f.w - 10,
                    &form.source,
                    hint,
                    form.field == 1,
                );
                pen.put(f.x + 11, f.y + 3, &cut(help, f.w - 11), ink(p.muted));
                self.field(pen, &f, 5, 2, "Name", form.field == 2);
                let guess = self.install_name();
                pen.input(
                    f.x + 10,
                    f.y + 5,
                    f.w - 10,
                    &form.name,
                    &guess,
                    form.field == 2,
                );
                let others: Vec<&str> = self
                    .profiles
                    .iter()
                    .map(|one| one.id.as_str())
                    .filter(|id| *id != self.profile_id)
                    .collect();
                let note = match others.len() {
                    0 => String::new(),
                    1 | 2 => format!("{} will not see it.", others.join(" and ")),
                    _ => "Other profiles will not see it.".to_string(),
                };
                self.message(pen, &f, 7, &form.error, &note);
                let label = if form.replace { "replace" } else { "install" };
                self.popup_keys(
                    pen,
                    &f,
                    &[
                        ("enter", label, KeyCode::Enter),
                        ("tab", "next field", KeyCode::Tab),
                        ("esc", "cancel", KeyCode::Esc),
                    ],
                );
            }
            Mode::Rule => {
                let Some(form) = self.rule.clone() else {
                    return;
                };
                let title = if form.original.is_some() {
                    "Edit exception"
                } else {
                    "Add an exception"
                };
                let f = self.frame(pen, 70, 15, title);
                let action = &form.actions[form.action];
                self.field(pen, &f, 0, 0, "For", form.field == 0);
                let label = format!("‹ {} ›", action_label(action));
                let style = if form.field == 0 {
                    strong(p.text)
                } else {
                    ink(p.text)
                };
                let x = pen.put(f.x + 11, f.y, &label, style);
                pen.put(x + 2, f.y, action, ink(p.muted));
                self.field(pen, &f, 2, 1, "Pattern", form.field == 1);
                let hint = match action.as_str() {
                    "shell" => "git push *",
                    "read" | "edit" | "external_directory" => "~/notes/*",
                    "webfetch" => "https://example.com/*",
                    _ => "name or pattern",
                };
                pen.input(
                    f.x + 10,
                    f.y + 2,
                    f.w - 10,
                    &form.resource,
                    hint,
                    form.field == 1,
                );
                pen.put(f.x + 11, f.y + 3, "* matches anything", ink(p.muted));
                self.field(pen, &f, 5, 2, "Then", form.field == 2);
                let words = EFFECTS.map(|effect| effect.label());
                let chosen = EFFECTS
                    .iter()
                    .position(|one| *one == form.effect)
                    .unwrap_or(1);
                self.options(pen, &f, 5, 2, &words, chosen, form.field == 2);
                if form.error.is_empty() && misplaced_command(action, &form.resource) {
                    let text = "That looks like a shell command. Pick Run commands above, or it will not stop anything.";
                    for (index, line) in wrap(text, f.w - 10).iter().enumerate() {
                        pen.put(f.x + 10, f.y + 7 + index, line, ink(p.warn));
                    }
                } else {
                    self.message(pen, &f, 7, &form.error, "");
                }
                self.popup_keys(
                    pen,
                    &f,
                    &[
                        ("enter", "keep", KeyCode::Enter),
                        ("tab", "next field", KeyCode::Tab),
                        ("esc", "cancel", KeyCode::Esc),
                    ],
                );
            }
            Mode::AddSetting => {
                let target = self
                    .agent
                    .clone()
                    .unwrap_or_else(|| self.profile_id.clone());
                let f = self.frame(pen, 70, 13, &format!("Add a setting to {target}"));
                let form = self.add.clone();
                self.field(pen, &f, 0, 0, "Name", form.field == 0);
                let hint = "tool_output.max_lines";
                pen.input(f.x + 10, f.y, f.w - 10, &form.key, hint, form.field == 0);
                self.field(pen, &f, 2, 1, "Value", form.field == 1);
                pen.input(
                    f.x + 10,
                    f.y + 2,
                    f.w - 10,
                    &form.value,
                    "text or JSON",
                    form.field == 1,
                );
                self.message(
                    pen,
                    &f,
                    4,
                    &form.error,
                    "OpenCode's own config names. Dots reach nested values.",
                );
                self.popup_keys(
                    pen,
                    &f,
                    &[
                        ("enter", "keep", KeyCode::Enter),
                        ("tab", "next field", KeyCode::Tab),
                        ("esc", "cancel", KeyCode::Esc),
                    ],
                );
            }
            Mode::Trim => {
                let days = self.own().map_or(0, |own| own.usage.days);
                let count = self.trim.len();
                let f = self.frame(pen, 72, count + 10, &format!("Not used in {days} days"));
                let height = f.h.saturating_sub(6);
                let cursor = self.trim_cursor;
                let first = (cursor + 1).saturating_sub(height);
                for (index, row) in self
                    .trim
                    .clone()
                    .iter()
                    .enumerate()
                    .skip(first)
                    .take(height)
                {
                    let y = f.y + index - first;
                    let mut note = row.item.kind.singular().to_string();
                    if row.item.kind == ItemKind::Plugin {
                        note.push_str(", may do more than its skills");
                    }
                    let label = format!("  {}", row.item.name);
                    let tokens = match row.tokens {
                        0 => String::new(),
                        tokens => thousands(tokens),
                    };
                    let note = format!("{note}{tokens:>8}");
                    self.popup_row(pen, &f, y, index, index == cursor, &label, &note);
                    pen.switch(f.x, y, !row.off);
                }
                let chosen: Vec<&crate::TrimRow> = self.trim.iter().filter(|row| row.off).collect();
                let saved: u64 = chosen.iter().map(|row| row.tokens).sum();
                let y = f.y + f.h - 5;
                let text = format!(
                    "Turns off {}, saves ~{} tokens",
                    chosen.len(),
                    thousands(saved)
                );
                pen.put(f.x, y, &text, ink(p.allow));
                let text = "Skills you start yourself with / are not recorded.";
                pen.put(f.x, y + 2, &cut(text, f.w), ink(p.muted));
                self.popup_keys(
                    pen,
                    &f,
                    &[
                        ("enter", "turn off", KeyCode::Enter),
                        ("space", "keep or turn off", KeyCode::Char(' ')),
                        ("esc", "cancel", KeyCode::Esc),
                    ],
                );
            }
            Mode::Confirm(what) => {
                let id = &self.profile_id;
                let (title, text, yes) = match &what {
                    Confirm::RemoveAsset(kind, name) => (
                        format!("Remove {name}?"),
                        format!("Deletes this {} from the catalog, so every profile loses it. A backup is kept.", kind.singular()),
                        "remove",
                    ),
                    Confirm::RemoveOverlay(kind, name) => (
                        format!("Remove {name}?"),
                        format!("Deletes this {} from {id}'s overlay. A backup is kept.", kind.singular()),
                        "remove",
                    ),
                    Confirm::DeleteProfile(name) => (
                        format!("Delete {name}?"),
                        "Deletes the profile and its overlay. A backup is kept.".to_string(),
                        "delete",
                    ),
                    Confirm::ClearRules => (
                        format!("Clear every rule in {id}?"),
                        format!("Drops {} permission rules. Nothing is written until you save.", self.profile.permissions.len()),
                        "clear",
                    ),
                    Confirm::CloneSource(_) => (
                        "Download OpenCode's source?".to_string(),
                        "Reading a built-in tool needs a shallow clone of the OpenCode repository.".to_string(),
                        "download",
                    ),
                };
                let body = wrap(&text, cols.min(62) - 10);
                let f = self.frame(pen, 62, body.len() + 6, &title);
                for (index, line) in body.iter().enumerate() {
                    pen.put(f.x, f.y + index, line, ink(p.text));
                }
                self.popup_keys(
                    pen,
                    &f,
                    &[
                        ("y", yes, KeyCode::Char('y')),
                        ("esc", "cancel", KeyCode::Esc),
                    ],
                );
            }
        }
        // The popup covers the footer's place for errors on small screens.
        if matches!(self.mode, Mode::Themes) && self.failed {
            pen.put(1, lines - 1, &cut(&self.status, cols - 2), ink(p.danger));
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn popup_row(
        &mut self,
        pen: &mut Pen,
        f: &Frame,
        y: usize,
        index: usize,
        here: bool,
        label: &str,
        note: &str,
    ) {
        let p = pen.p;
        if here {
            pen.fill(f.x - 2, y, f.w + 4, 1, p.sel);
            pen.put(f.x - 2, y, "▌", ink(p.focus));
        }
        let style = if here { strong(p.text) } else { ink(p.text) };
        let room = f.w.saturating_sub(width(note) + 2);
        pen.put(f.x, y, &cut(label, room), style);
        pen.put_right(f.x + f.w, y, note, ink(p.muted));
        self.hits.add(f.x - 2, y, f.w + 4, Hit::Pick(index));
    }

    fn draw_help(&mut self, pen: &mut Pen, cols: usize) {
        type Group<'g> = (&'g str, &'g [(&'g str, &'g str)]);
        const LEFT: &[Group] = &[
            (
                "Move",
                &[
                    ("↑↓", "up and down"),
                    ("←→", "between columns"),
                    ("tab", "next section"),
                    ("1-9", "pick a profile"),
                    ("/", "find or run anything"),
                ],
            ),
            (
                "Profile",
                &[
                    ("l", "save and launch"),
                    ("s", "save"),
                    ("m", "measure tokens"),
                    ("V", "check with a live turn"),
                    ("n r X", "new, rename, delete"),
                    ("E", "edit its JSON"),
                    ("f", "use it in this folder"),
                ],
            ),
        ];
        const RIGHT: &[Group] = &[
            (
                "Selected item",
                &[
                    ("space", "on or off"),
                    ("enter", "edit or open"),
                    ("v", "view"),
                    ("e", "edit"),
                    ("c", "agent settings"),
                    ("a", "add rule or setting"),
                    ("i u", "pin, unpin or update"),
                    ("x", "reset or remove"),
                ],
            ),
            (
                "Everywhere",
                &[
                    ("U", "turn off unused"),
                    ("K", "keep a skill you start with /"),
                    ("A", "usage: this, all, other"),
                    ("I", "install into profile"),
                    ("d", "check for problems"),
                    ("t", "theme"),
                    ("q", "quit"),
                ],
            ),
        ];
        let p = pen.p;
        let f = self.frame(pen, 74, 21, "Keys");
        let columns = if cols >= 62 { 2 } else { 1 };
        for (index, groups) in [LEFT, RIGHT].into_iter().take(columns).enumerate() {
            let x = f.x + index * (f.w / 2 + 1);
            let mut y = f.y;
            for (title, keys) in groups {
                pen.put(x, y, title, ink(p.muted));
                for (key, what) in *keys {
                    y += 1;
                    if y < f.y + f.h {
                        pen.put(x, y, key, strong(p.focus));
                        pen.put(
                            x + 7,
                            y,
                            &cut(what, (f.w / columns).saturating_sub(8)),
                            ink(p.text),
                        );
                    }
                }
                y += 2;
            }
        }
    }

    pub fn draw_reader(&mut self, pen: &mut Pen, cols: usize, lines: usize) {
        let p = pen.p;
        let margin = if cols >= 100 { 2 } else { 1 };
        let Some(view) = self.source.as_mut() else {
            return;
        };
        let numbers = view.lines.len().to_string().len().max(2);
        let text = visual_lines(view, cols - margin * 2 - numbers - 3);
        let (top, height) = (3, lines - 5);
        let last = text.len().saturating_sub(height);
        view.scroll = view.scroll.min(last);
        let (scroll, title, note) = (view.scroll, view.title.clone(), view.note.clone());
        let many = view.files.len() > 1;
        let file = view.files.get(view.index).cloned();
        let place = format!("{} of {}", view.index + 1, view.files.len());

        let x = pen.put(margin, 0, &cut(&title, cols / 2), strong(p.text));
        let size = if text.len() > height {
            format!("{}%", scroll * 100 / last.max(1))
        } else {
            String::new()
        };
        pen.put_right(cols - margin, 0, &size, ink(p.muted));
        pen.put(
            x + 2,
            0,
            &cut(&note, (cols - margin).saturating_sub(x + 8)),
            ink(p.muted),
        );
        if let Some(file) = file {
            let mut x = margin;
            if many {
                x = pen.put(x, 1, &place, ink(p.focus)) + 2;
            }
            let path = self.nice_path(&file, cols.saturating_sub(x + margin));
            pen.put(x, 1, &path, ink(p.muted));
        }
        for (row, (number, line)) in text.iter().skip(scroll).take(height).enumerate() {
            let y = top + row;
            if let Some(number) = number {
                let dim = mix(p.muted, p.bg, 0.35);
                pen.put_right(margin + numbers, y, &number.to_string(), ink(dim));
            }
            let style =
                if line.starts_with("=====") || line.starts_with("# ") || line.starts_with("## ") {
                    strong(p.focus)
                } else {
                    ink(p.text)
                };
            pen.put(margin + numbers + 2, y, line, style);
        }
        let mut keys = vec![
            ("esc", "back", KeyCode::Esc),
            ("↑↓", "scroll", KeyCode::Down),
            ("space", "next page", KeyCode::Char(' ')),
        ];
        if many {
            keys.push(("←→", "file", KeyCode::Right));
        }
        if self
            .source
            .as_ref()
            .is_some_and(|view| !view.files.is_empty())
        {
            keys.push(("e", "edit", KeyCode::Char('e')));
        }
        let mut x = margin;
        for (key, label, code) in keys {
            let end = pen.key(x, lines - 1, key, label);
            self.hits.add(x, lines - 1, end - x, Hit::Key(code));
            x = end + 3;
        }
        if let Some(Row::Item(item)) = self.selected().filter(|_| cols >= 100) {
            if let (ItemKind::Agent, Some(tokens)) =
                (item.kind, self.measures.get(&self.profile_id))
            {
                let text = format!(
                    "{} measures {}",
                    self.profile_id,
                    thousands(tokens.measured_prompt)
                );
                pen.put_right(cols - margin, lines - 1, &text, ink(p.muted));
            }
        }
    }
}
