//! Draws the main screen: header and context bar, section rail, list, and the
//! details of the selected row. Everything clickable is recorded in `Hits`.

use crate::logo;
use crate::model::Scope;
use crate::model::{
    self, misplaced_command, Row, Section, SettingRow, Values, MCP, SEGMENTS, SKILLS,
};
use crate::text::{
    ago, brief, cut, duration, masked, safe_source, short_number, show_value, tail, thousands,
    width, wrap,
};
use crate::theme::{mix, Palette};
use crate::{App, Focus, Mode, TWEEN};
use crossterm::event::KeyCode;
use harnesser_core::domain::{Item, ItemKind, PermissionEffect, Source};
use harnesser_core::OverlayKind;
use harnesser_opencode::prune;
use harnesser_opencode::usage::{self, Count};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::Frame;
use std::path::Path;

/// Below this the details open in place of the list.
pub const WIDE: usize = 108;
/// Below this the section rail is hidden.
pub const RAIL: usize = 72;

#[derive(Clone, Debug, PartialEq)]
pub enum Hit {
    /// Same as pressing the key.
    Key(KeyCode),
    Profile(usize),
    Section(Section),
    Row(usize),
    Effect(usize, PermissionEffect),
    /// A line in a popup list.
    Pick(usize),
    Field(usize),
    /// An option of a popup field.
    Option(usize, usize),
    Nothing,
}

#[derive(Default)]
pub struct Hits(Vec<(Rect, Hit)>);

impl Hits {
    pub fn at(&self, x: u16, y: u16) -> Option<Hit> {
        self.0
            .iter()
            .rev()
            .find(|(area, _)| area.contains((x, y).into()))
            .map(|(_, hit)| hit.clone())
    }

    pub fn add(&mut self, x: usize, y: usize, w: usize, hit: Hit) {
        self.area(x, y, w, 1, hit);
    }

    pub fn area(&mut self, x: usize, y: usize, w: usize, h: usize, hit: Hit) {
        let area = Rect::new(x as u16, y as u16, w as u16, h as u16);
        self.0.push((area, hit));
    }

    pub fn clear(&mut self) {
        self.0.clear();
    }

    #[cfg(test)]
    pub fn find(&self, wanted: &Hit) -> Option<(u16, u16)> {
        self.0
            .iter()
            .find(|(_, hit)| hit == wanted)
            .map(|(area, _)| (area.x, area.y))
    }
}

pub fn ink(color: Color) -> Style {
    Style::new().fg(color)
}

pub fn strong(color: Color) -> Style {
    ink(color).add_modifier(Modifier::BOLD)
}

/// Text placed by column and row, clipped to the screen.
pub struct Pen<'b> {
    pub buf: &'b mut Buffer,
    pub p: Palette,
}

impl Pen<'_> {
    /// Returns the column after the text.
    pub fn put(&mut self, x: usize, y: usize, text: &str, style: Style) -> usize {
        let area = self.buf.area;
        if y >= area.height as usize || x >= area.width as usize {
            return x + width(text);
        }
        let room = area.width as usize - x;
        self.buf.set_stringn(x as u16, y as u16, text, room, style);
        x + width(text)
    }

    /// Ends at column `x`.
    pub fn put_right(&mut self, x: usize, y: usize, text: &str, style: Style) {
        self.put(x.saturating_sub(width(text)), y, text, style);
    }

    pub fn fill(&mut self, x: usize, y: usize, w: usize, h: usize, color: Color) {
        let area = Rect::new(x as u16, y as u16, w as u16, h as u16).intersection(self.buf.area);
        for position in area.positions() {
            let cell = &mut self.buf[position];
            cell.reset();
            cell.set_bg(color);
        }
    }

    /// Restyles one cell and keeps its text.
    pub fn tint(&mut self, x: usize, y: usize, style: Style) {
        if let Some(cell) = self.buf.cell_mut((x as u16, y as u16)) {
            cell.set_style(style);
        }
    }

    pub fn key(&mut self, x: usize, y: usize, key: &str, label: &str) -> usize {
        let x = self.put(x, y, key, strong(self.p.focus));
        self.put(x + 1, y, label, ink(self.p.muted))
    }

    pub fn button(&mut self, x: usize, y: usize, label: &str) -> usize {
        self.put(x, y, label, strong(self.p.bg).bg(self.p.focus))
    }

    /// A text box with a cursor when it has the focus.
    pub fn input(&mut self, x: usize, y: usize, w: usize, value: &str, hint: &str, active: bool) {
        let p = self.p;
        self.fill(x, y, w, 1, p.bg);
        let mut at = self.put(x + 1, y, &tail(value, w.saturating_sub(3)), ink(p.text));
        if active {
            at = self.put(at, y, " ", Style::new().bg(p.focus));
        }
        if value.is_empty() {
            let x = if active { at + 1 } else { at };
            self.put(x, y, &cut(hint, w.saturating_sub(4)), ink(p.muted));
        }
    }

    fn weight(&mut self, x: usize, y: usize, w: usize, share: f64, color: Color) {
        let halves = ((share * w as f64 * 2.0).round() as usize).max(usize::from(share > 0.0));
        let line = "━".repeat(halves / 2) + if halves % 2 == 1 { "╸" } else { "" };
        self.put(x, y, &line, ink(color));
    }

    pub fn switch(&mut self, x: usize, y: usize, on: bool) {
        let (mark, color) = if on {
            ("●", self.p.allow)
        } else {
            ("○", self.p.muted)
        };
        self.put(x, y, mark, ink(color));
    }

    pub fn effect_color(&self, effect: PermissionEffect) -> Color {
        match effect {
            PermissionEffect::Allow => self.p.allow,
            PermissionEffect::Ask => self.p.warn,
            PermissionEffect::Deny => self.p.danger,
        }
    }
}

/// Space on the screen for one column.
#[derive(Clone, Copy)]
struct Area {
    x: usize,
    y: usize,
    w: usize,
    h: usize,
}

pub const EFFECTS: [PermissionEffect; 3] = [
    PermissionEffect::Allow,
    PermissionEffect::Ask,
    PermissionEffect::Deny,
];

fn kind_name(kind: ItemKind) -> &'static str {
    match kind {
        ItemKind::Agent => "Agent",
        ItemKind::Command => "Command",
        ItemKind::Skill => "Skill",
        ItemKind::Plugin => "Plugin",
        ItemKind::Mcp => "MCP server",
        ItemKind::Tool => "Built-in tool",
    }
}

fn item_title(item: &Item) -> String {
    match item.kind {
        ItemKind::Command => format!("/{}", item.id),
        ItemKind::Plugin => item.name.clone(),
        _ => item.id.clone(),
    }
}

/// The permission action that guards a built-in tool.
fn tool_action(id: &str) -> &str {
    match id {
        "write" | "patch" | "apply_patch" | "multiedit" => "edit",
        "bash" => "shell",
        "list_mcp_resources" => "opencode_list_mcp_resources",
        "read_mcp_resource" => "opencode_read_mcp_resource",
        id => id,
    }
}

/// Columns from the right edge to the end of the failure share.
fn end_gap(w: usize) -> usize {
    w.saturating_sub(44).clamp(6, 16) + 10
}

/// Columns from the right edge to the end of the use count, if it fits.
fn used_column(w: usize) -> Option<usize> {
    (w >= 50).then(|| w.saturating_sub(48).clamp(6, 16) + 10)
}

fn days(count: u64) -> String {
    match count {
        1 => "1 day".to_string(),
        count => format!("{count} days"),
    }
}

fn used_text(kind: ItemKind, count: &Count, days: u64) -> String {
    if count.calls == 0 {
        return match kind {
            ItemKind::Skill => format!("No agent loaded it in {days} days."),
            ItemKind::Plugin => format!("No agent loaded its skills in {days} days."),
            _ => format!("Not called in {days} days."),
        };
    }
    let verb = match kind {
        ItemKind::Skill => "Loaded",
        ItemKind::Plugin => "Its skills were loaded",
        ItemKind::Agent => "Started as a subagent",
        _ => "Called",
    };
    let times = match count.calls {
        1 => "once".to_string(),
        calls => format!("{} times", thousands(calls)),
    };
    let last = ago(count.last, harnesser_core::util::now_unix());
    format!("{verb} {times} in {days} days, last {last}.")
}

fn plural(count: usize, one: &str) -> String {
    format!("{count} {one}{}", if count == 1 { "" } else { "s" })
}

impl App<'_> {
    pub fn narrow(&self) -> bool {
        self.columns < WIDE
    }

    pub fn has_rail(&self) -> bool {
        self.columns >= RAIL
    }

    pub fn render(&mut self, frame: &mut Frame) {
        let buf = frame.buffer_mut();
        let (cols, lines) = (buf.area.width as usize, buf.area.height as usize);
        self.columns = cols;
        self.hits.clear();
        if self
            .tween
            .is_some_and(|(since, _)| since.elapsed() >= TWEEN)
        {
            self.tween = None;
        }
        let p = self.palette;
        let mut pen = Pen { buf, p };
        pen.fill(0, 0, cols, lines, p.bg);
        if cols < 40 || lines < 12 {
            pen.put(0, 0, "harn needs a bigger window", ink(p.text));
            return;
        }
        if self.mode == Mode::Source {
            return self.draw_reader(&mut pen, cols, lines);
        }

        let margin = if cols >= 100 { 2 } else { 1 };
        let top = self.draw_header(&mut pen, cols, lines, margin);
        let height = lines - top - if lines < 30 { 1 } else { 2 };
        let rows = self.rows();
        let cursor = self.cursor(&rows);

        let mut x = margin;
        if self.has_rail() {
            let w = if cols >= 100 { 20 } else { 17 };
            self.draw_rail(
                &mut pen,
                Area {
                    x,
                    y: top,
                    w,
                    h: height,
                },
            );
            x += w + if cols >= 100 { 3 } else { 2 };
        }
        let side = if self.narrow() {
            0
        } else {
            (cols * 33 / 100).clamp(38, 54)
        };
        let gap = if side > 0 { side + 3 } else { 0 };
        let main = Area {
            x,
            y: top,
            w: cols - margin - x - gap,
            h: height,
        };
        let row = cursor.map(|index| &rows[index]);
        if self.narrow() && self.detail {
            self.draw_details(&mut pen, main, lines, row);
        } else {
            self.draw_list(&mut pen, main, &rows, cursor);
            if side > 0 {
                let area = Area {
                    x: cols - margin - side,
                    w: side,
                    ..main
                };
                self.draw_details(&mut pen, area, lines, row);
            }
        }
        self.draw_footer(&mut pen, cols, lines, margin);
        self.draw_popup(&mut pen, cols, lines);
    }

    /// Profile tabs, the prompt size, and the bar. Returns the next free line.
    fn draw_header(&mut self, pen: &mut Pen, cols: usize, lines: usize, margin: usize) -> usize {
        let p = pen.p;
        let short = lines < 30;
        let right = cols - margin;
        let mut y = usize::from(!short);

        let launch = " l launch ";
        pen.button(right - launch.len(), y, launch);
        self.hits.add(
            right - launch.len(),
            y,
            launch.len(),
            Hit::Key(KeyCode::Char('l')),
        );
        let unsaved = self.changes(&self.profile_id);
        let mut edge = right - launch.len() - 2;
        if unsaved > 0 {
            let count = if cols >= 90 {
                format!("{unsaved} unsaved  ")
            } else {
                format!("{unsaved}* ")
            };
            let start = edge - width(&count) - 6;
            let x = pen.put(start, y, &count, ink(p.warn));
            pen.key(x, y, "s", "save");
            self.hits
                .add(start, y, edge - start, Hit::Key(KeyCode::Char('s')));
            edge = start;
        } else if cols >= 90 {
            let running = matches!(self.core.running_for(&self.profile_id), Ok(Some(_)));
            let (text, color) = if running {
                ("● running", p.allow)
            } else {
                ("○ not running", p.muted)
            };
            pen.put_right(edge, y, text, ink(color));
            edge -= width(text);
        }

        // Text beside the logo starts further in; the bar does not.
        let logo = !short && cols >= WIDE;
        let left = margin + if logo { logo::WIDTH + 2 } else { 0 };
        let mut x = pen.put(left, y, "harn", strong(p.focus)) + if cols < 90 { 2 } else { 3 };
        let tabs: Vec<(String, String)> = self
            .profiles
            .iter()
            .map(|one| {
                let cost = self
                    .weigh(&one.id)
                    .filter(|_| cols >= 64)
                    .map(|weight| format!(" {}", short_number(weight.total())))
                    .unwrap_or_default();
                let star = if one.id != self.profile_id && self.changes(&one.id) > 0 {
                    "*"
                } else {
                    ""
                };
                (format!("{}{star}", one.id), cost)
            })
            .collect();
        let current = self
            .profiles
            .iter()
            .position(|one| one.id == self.profile_id)
            .unwrap_or(0);
        let size = |tab: &(String, String)| width(&tab.0) + width(&tab.1) + 3;
        let new = if cols >= 90 { 8 } else { 0 };
        let room = edge.saturating_sub(x + new + 4);
        let mut first = 0;
        while first < current && tabs[first..=current].iter().map(size).sum::<usize>() > room {
            first += 1;
        }
        if first > 0 {
            pen.put(x, y, "‹", strong(p.focus));
            self.hits.add(x, y, 2, Hit::Key(KeyCode::Char('P')));
            x += 2;
        }
        let stop = x + room;
        for (index, tab) in tabs.iter().enumerate().skip(first) {
            let w = size(tab) - 1;
            if x + w > stop && index != current {
                pen.put(x, y, "›", strong(p.focus));
                self.hits.add(x, y, 2, Hit::Key(KeyCode::Char('p')));
                x += 2;
                break;
            }
            let name = if index == current {
                pen.fill(x, y, w, 1, p.sel);
                strong(p.text)
            } else {
                ink(p.muted)
            };
            let after = pen.put(x + 1, y, &tab.0, name);
            let cost = if index == current { p.text } else { p.muted };
            pen.put(after, y, &tab.1, ink(cost));
            self.hits.add(x, y, w, Hit::Profile(index));
            x += w + 1;
        }
        if new > 0 {
            pen.key(x + 1, y, "n", "new");
            self.hits.add(x, y, 7, Hit::Key(KeyCode::Char('n')));
        }

        y = if short { 1 } else { y + 2 };
        let weight = self.weigh(&self.profile_id);
        let bar = self.bar();
        let heaviest = self
            .profiles
            .iter()
            .filter_map(|one| Some((&one.id, self.measures.get(&one.id)?.measured_prompt)))
            .max_by_key(|(_, tokens)| *tokens);
        let action;
        let mut x;
        if let Some(weight) = weight {
            let total = thousands(bar.iter().sum::<f64>().round() as u64);
            let about = if weight.estimated { "~" } else { "" };
            x = pen.put(left, y, &format!("{about}{total}"), strong(p.text));
            x = pen.put(
                x,
                y,
                if cols >= 90 {
                    " tokens before your first word"
                } else {
                    " tokens"
                },
                ink(p.muted),
            );
            if weight.estimated {
                let (sign, color) = if weight.change < 0 {
                    ("−", p.allow)
                } else {
                    ("+", p.warn)
                };
                let change = thousands(weight.change.unsigned_abs());
                let text = format!("{sign}{change} from your changes");
                x = pen.put(
                    x + 2,
                    y,
                    &cut(&text, right.saturating_sub(x + 2)),
                    ink(color),
                );
            } else {
                // A pruning warning matters more than a comparison.
                let prune = self.prune_now();
                let note = match &prune {
                    Some(prune) if prune.fires() => Some((
                        format!(
                            "{} unused in {}. U prunes",
                            prune.percent(),
                            days(prune.days)
                        ),
                        p.warn,
                    )),
                    Some(prune) if !prune.ready => Some((
                        format!(
                            "collecting, {} of {} days",
                            prune.collected_days.min(prune::READY_DAYS),
                            prune::READY_DAYS
                        ),
                        p.muted,
                    )),
                    _ => None,
                };
                let lighter = heaviest
                    .filter(|(id, most)| **id != self.profile_id && *most > weight.total())
                    .map(|(id, most)| {
                        let share = weight.total() as f64 / most as f64;
                        let saved = (100.0 - share * 100.0).round();
                        (format!("{saved}% lighter than {id}"), p.allow)
                    });
                let warns = prune.as_ref().is_some_and(|prune| prune.fires());
                let notes: Vec<(String, Color)> = if warns {
                    note.into_iter().collect()
                } else {
                    lighter.into_iter().chain(note).collect()
                };
                for (text, color) in notes {
                    if x + 2 + width(&text) < right {
                        x = pen.put(x + 2, y, &text, ink(color));
                    }
                }
            }
            action = "remeasure";
            let when = self
                .measures
                .get(&self.profile_id)
                .map_or(0, |one| one.measured_at);
            let mut note = format!("measured {}", ago(when, harnesser_core::util::now_unix()));
            if self.catalog_changed > when {
                note.push_str(", catalog changed since");
            }
            let key = right - action.len() - 2;
            if x + 4 + width(&note) < key {
                pen.put_right(key - 2, y, &note, ink(p.muted));
            }
        } else {
            x = pen.put(left, y, "Prompt size not measured yet", strong(p.text));
            if cols >= 100 {
                x = pen.put(x + 2, y, "measuring runs one live turn", ink(p.muted));
            }
            action = "measure";
        }
        let key = right - action.len() - 2;
        if x + 2 < key {
            pen.key(key, y, "m", action);
            self.hits
                .add(key, y, action.len() + 2, Hit::Key(KeyCode::Char('m')));
        }

        // One scale for every profile, so the empty part is what you saved.
        let lit = self.section.segment().filter(|_| self.agent.is_none());
        let color = |segment: usize| match lit {
            Some(lit) if lit != segment => mix(p.seg[segment], p.bg, 0.58),
            _ => p.seg[segment],
        };
        let room = right - margin;
        let scale = bar
            .iter()
            .sum::<f64>()
            .max(heaviest.map_or(0.0, |(_, tokens)| tokens as f64))
            .max(1.0);
        let line = y + if short { 1 } else { 2 };
        let rows: &[(&str, usize)] = if short {
            &[("█", line)]
        } else {
            &[("▄", line - 1), ("█", line)]
        };
        for (block, at) in rows {
            pen.put(margin, *at, &block.repeat(room), ink(p.faint));
            let (mut sum, mut from) = (0.0, 0);
            for (segment, tokens) in bar.iter().enumerate() {
                sum += tokens;
                let to = ((sum / scale * room as f64).round() as usize).min(room);
                if to > from {
                    pen.put(
                        margin + from,
                        *at,
                        &block.repeat(to - from),
                        ink(color(segment)),
                    );
                    from = to;
                }
            }
        }
        if short {
            return line + 2;
        }
        if logo {
            logo::draw(pen, margin, 0);
        }
        let mut x = margin;
        for (segment, tokens) in bar.iter().enumerate() {
            let count = thousands(tokens.round() as u64);
            let name = SEGMENTS[segment];
            if *tokens < 1.0 || x + name.len() + count.len() + 3 > right {
                continue;
            }
            pen.put(x, line + 1, "■", ink(p.seg[segment]));
            let on = lit.is_none() || lit == Some(segment);
            let style = ink(if on { p.text } else { p.muted });
            x = pen.put(x + 2, line + 1, name, style);
            let style = if lit == Some(segment) {
                style.add_modifier(Modifier::BOLD)
            } else {
                style
            };
            x = pen.put(x + 1, line + 1, &count, style) + 3;
        }
        line + 3
    }

    fn draw_rail(&mut self, pen: &mut Pen, area: Area) {
        let p = pen.p;
        let mut y = area.y;
        let spaced = Section::ALL.len() + 2 <= area.h;
        for section in Section::ALL {
            if section.starts_group() && spaced {
                y += 1;
            }
            if y >= area.y + area.h {
                break;
            }
            let on = section == self.section;
            let color = ink(if on { p.text } else { p.muted });
            if on {
                pen.fill(area.x, y, area.w, 1, p.sel);
                if self.focus == Focus::Rail {
                    pen.put(area.x, y, "▌", ink(p.focus));
                }
            }
            let name = if on { strong(p.text) } else { color };
            pen.put(area.x + 1, y, section.label(), name);
            let number = |count: usize| match count {
                0 => String::new(),
                count => count.to_string(),
            };
            let count = match section.kind() {
                Some(kind) => {
                    let (on, all) = self.on_count(kind);
                    if on == all {
                        all.to_string()
                    } else {
                        format!("{on}/{all}")
                    }
                }
                None => match section {
                    Section::Permissions => number(self.profile.permissions.len()),
                    Section::Settings => number(self.profile.settings.len()),
                    Section::Overlay => number(self.overlay_entries.len()),
                    _ => String::new(),
                },
            };
            pen.put_right(area.x + area.w - 1, y, &count, color);
            self.hits.add(area.x, y, area.w, Hit::Section(section));
            y += 1;
        }
    }

    fn on_count(&self, kind: ItemKind) -> (usize, usize) {
        let all = self.inventory.count(kind);
        let off = self
            .inventory
            .of_kind(kind)
            .filter(|item| self.profile.item_disabled(item))
            .count();
        (all - off, all)
    }

    fn draw_list(&mut self, pen: &mut Pen, area: Area, rows: &[Row], cursor: Option<usize>) {
        let p = pen.p;
        let Area { x, y, w, h } = area;
        let end = x + w;

        // Heading
        let mut at = x + 1;
        if self.agent.is_some() {
            at = pen.put(at, y, "Agents › ", ink(p.muted));
            self.hits.add(x, y, 9, Hit::Key(KeyCode::Esc));
        } else if !self.has_rail() {
            pen.put(x, y, "‹", strong(p.focus));
            self.hits.add(x, y, 2, Hit::Key(KeyCode::BackTab));
            at += 1;
        }
        let title = self
            .agent
            .clone()
            .unwrap_or_else(|| self.section.label().to_string());
        at = pen.put(at, y, &title, strong(p.text));
        if !self.has_rail() && self.agent.is_none() {
            pen.put(at + 1, y, "›", strong(p.focus));
            self.hits.add(at, y, 3, Hit::Key(KeyCode::Tab));
            at += 2;
        }
        let changed = |count: usize| match count {
            0 => format!("nothing changed in {}", self.profile_id),
            count => format!("{count} changed in {}", self.profile_id),
        };
        let (note, right) = match (&self.agent, self.section) {
            (Some(agent), _) => {
                let own = self
                    .profile
                    .agents
                    .get(agent)
                    .and_then(|one| one.as_object());
                (changed(own.map_or(0, |one| one.len())), "")
            }
            (None, Section::Permissions) => ("last matching rule wins".to_string(), ""),
            (None, Section::Settings) => (changed(self.profile.settings.len()), "from"),
            (None, Section::Overlay) => (format!("assets only {} has", self.profile_id), ""),
            (None, Section::Prompt) => ("what the model reads".to_string(), "tokens"),
            (None, Section::Usage) => match self.shown() {
                Some(usage) => {
                    let whose = match self.scope {
                        Scope::Profile => "this profile",
                        Scope::All => "all profiles",
                        Scope::Other => "no profile",
                    };
                    (format!("{whose}, {}", days(usage.days)), "calls")
                }
                _ => (String::new(), ""),
            },
            (None, section) => {
                let (on, all) = self.on_count(section.kind().unwrap_or(ItemKind::Agent));
                let right = match section {
                    Section::Skills => "tokens",
                    Section::Mcp if self.mcp_weight.is_some() => "tokens",
                    Section::Plugins if !self.plugin_skills.is_empty() => "tokens",
                    Section::Tools => "permission",
                    Section::Agents => "model",
                    _ => "",
                };
                (format!("{on} of {all} on"), right)
            }
        };
        let columns = self.section == Section::Permissions && self.agent.is_none();
        let uses = match self.section {
            Section::Skills | Section::Mcp if right == "tokens" => used_column(w),
            Section::Usage if !right.is_empty() && w >= 50 => Some(end_gap(w)),
            _ => None,
        };
        let uses = uses.filter(|_| self.agent.is_none() && self.usage_ready());
        let reserve = match uses {
            _ if columns => 23,
            Some(gap) => gap + 8,
            None => right.len() + 2,
        };
        // A long note drops what follows its first comma before it drops out.
        let short = note.split(", ").next().unwrap_or_default().to_string();
        if let Some(note) = [note, short]
            .into_iter()
            .find(|note| at + 2 + width(note) + reserve <= end)
        {
            pen.put(at + 2, y, &note, ink(p.muted));
        }
        pen.put_right(end - 1, y, right, ink(p.muted));
        if let Some(gap) = uses {
            let label = if self.section == Section::Usage {
                "failed"
            } else {
                "used"
            };
            pen.put_right(end - gap, y, label, ink(p.muted));
        }
        if columns {
            for (effect, at) in EFFECTS.iter().zip([21, 13, 6]) {
                pen.put(end - at, y, effect.label(), ink(p.muted));
            }
        }

        let (top, height) = (y + 2, h.saturating_sub(2));
        if rows.is_empty() {
            return self.draw_empty(
                pen,
                Area {
                    y: top,
                    h: height,
                    ..area
                },
            );
        }
        let place = self.place();
        let mut first = self.tops.get(&place).copied().unwrap_or(0);
        if let Some(cursor) = cursor {
            // Keep the group title in view above its first row.
            let above = rows[..cursor]
                .iter()
                .rev()
                .take_while(|row| !row.selectable())
                .count();
            first = first.min(cursor - above.min(cursor));
            if cursor >= first + height {
                first = cursor + 1 - height;
            }
        }
        first = first.min(rows.len().saturating_sub(height));
        self.tops.insert(place, first);

        let heaviest = rows
            .iter()
            .filter_map(|row| match row {
                Row::Item(item) => self.weight(item),
                Row::Part { tokens, .. } => Some(*tokens),
                Row::Use { count, .. } => Some(count.calls),
                _ => None,
            })
            .max()
            .unwrap_or(1)
            .max(1) as f64;
        for (index, row) in rows.iter().enumerate().skip(first).take(height) {
            let y = top + index - first;
            match row {
                Row::Gap => continue,
                Row::Head(text) => {
                    pen.put(x + 1, y, text, ink(p.muted));
                    continue;
                }
                _ => {}
            }
            let selected = cursor == Some(index);
            let active = selected && self.focus == Focus::List;
            if selected {
                pen.fill(x, y, w, 1, if active { p.sel } else { p.surf });
            }
            if active {
                pen.put(x, y, "▌", ink(p.focus));
            }
            self.hits.add(x, y, w, Hit::Row(index));
            let name = if selected {
                strong(p.text)
            } else {
                ink(p.text)
            };
            let line = Area { x, y, w, h: 1 };
            match row {
                Row::Item(item) => self.draw_item(pen, line, item, name, heaviest),
                Row::Action { action, label } => {
                    pen.put(x + 2, y, &cut(label, w.saturating_sub(25)), name);
                    let own = self.profile.permission_wildcard(action);
                    let inherited = self.inherited_effect(action).map(|(_, effect)| effect);
                    self.draw_effects(pen, line, index, own, inherited);
                }
                Row::Rule {
                    resource, effect, ..
                } => {
                    pen.put(x + 3, y, "╰", ink(p.muted));
                    pen.put(x + 5, y, &cut(resource, w.saturating_sub(29)), name);
                    self.draw_effects(pen, line, index, Some(*effect), None);
                }
                Row::Setting(setting) => self.draw_setting(pen, line, setting, name, selected),
                Row::Overlay(index) => {
                    let one = &self.overlay_entries[*index];
                    pen.switch(x + 2, y, one.exists);
                    pen.put(x + 4, y, &cut(&one.entry.id, 24), name);
                    pen.put(x + 30, y, one.entry.kind.singular(), ink(p.muted));
                    if w > 70 {
                        let from = cut(&safe_source(&one.entry.spec), w - 46);
                        pen.put(x + 44, y, &from, ink(p.muted));
                    }
                }
                Row::Part {
                    title,
                    segment,
                    tokens,
                    ..
                } => {
                    let bar = w.saturating_sub(40).clamp(6, 20);
                    pen.put(x + 2, y, &cut(title, w.saturating_sub(bar + 12)), name);
                    let share = *tokens as f64 / heaviest;
                    pen.weight(end - bar - 9, y, bar, share, p.seg[*segment]);
                    pen.put_right(end - 1, y, &thousands(*tokens), ink(p.text));
                }
                Row::File(file) => {
                    let after = pen.put(x + 2, y, &cut(&file.name, 22), name).max(x + 24);
                    let note = cut(&file.note, (end - 1).saturating_sub(after + 1));
                    pen.put(after + 1, y, &note, ink(p.muted));
                }
                Row::Use {
                    name: title, count, ..
                } => {
                    let gap = end_gap(w);
                    let bar = gap.saturating_sub(10);
                    pen.put(x + 2, y, &cut(title, w.saturating_sub(gap + 8)), name);
                    if count.failed > 0 && w >= 50 {
                        let share = count.failed * 100 / count.calls.max(1);
                        let text = match share {
                            0 => "<1%".to_string(),
                            share => format!("{share}%"),
                        };
                        let color = if share >= 10 { p.warn } else { p.muted };
                        pen.put_right(end - gap, y, &text, ink(color));
                    }
                    // Square root, or one busy tool would flatten all others.
                    let share = (count.calls as f64 / heaviest).sqrt();
                    pen.weight(end - bar - 8, y, bar, share, p.seg[4]);
                    pen.put_right(end - 1, y, &thousands(count.calls), ink(p.text));
                }
                Row::Gap | Row::Head(_) => {}
            }
        }
        if rows.len() > height && height > 0 {
            let thumb = (height * height / rows.len()).max(1);
            let start = (height - thumb) * first / (rows.len() - height);
            for line in start..start + thumb {
                pen.put(end, top + line, "▐", ink(p.muted));
            }
        }
    }

    fn draw_empty(&mut self, pen: &mut Pen, area: Area) {
        let p = pen.p;
        let room = area.w.saturating_sub(2);
        if self.section != Section::Overlay {
            let text = match self.section {
                Section::Usage => match (&self.owned, self.shown()) {
                    (Some(Err(err)), _) => err.clone(),
                    (Some(Ok(_)), Some(_)) => "No tool calls yet.".to_string(),
                    (Some(Ok(_)), None) => format!(
                        "Nothing counted for {} yet. Sessions started with it count from now on. A shows all profiles.",
                        self.profile_id
                    ),
                    (None, _) => "Reading past sessions.".to_string(),
                },
                Section::Prompt => {
                    "Nothing measured yet. Press m to run one live turn.".to_string()
                }
                section => format!("No {} in the catalog.", section.label()),
            };
            pen.put(area.x + 1, area.y, &cut(&text, room), ink(p.muted));
            return;
        }
        let title = format!("Nothing is private to {} yet.", self.profile_id);
        pen.put(area.x + 1, area.y, &cut(&title, room), strong(p.text));
        let mut y = area.y + 2;
        for line in wrap(
            "Install a plugin, agent, skill, MCP server or instructions file here and only this profile gets it. The shared catalog stays untouched.",
            room,
        ) {
            pen.put(area.x + 1, y, &line, ink(p.muted));
            y += 1;
        }
        let label = " I install something ";
        pen.button(area.x + 1, y + 1, label);
        self.hits
            .add(area.x + 1, y + 1, label.len(), Hit::Key(KeyCode::Char('I')));
    }

    fn draw_item(&self, pen: &mut Pen, line: Area, item: &Item, name: Style, heaviest: f64) {
        let p = pen.p;
        let Area { x, y, w, .. } = line;
        let end = x + w;
        let on = !self.profile.item_disabled(item);
        let changed = self
            .saved
            .get(&self.profile_id)
            .is_some_and(|saved| saved.item_disabled(item) == on);
        let name = if on { name } else { name.fg(p.muted) };
        let text = ink(if on { p.text } else { p.muted });
        pen.switch(x + 2, y, on);
        let title = item_title(item);
        let label = |pen: &mut Pen, room: usize| {
            let after = pen.put(x + 4, y, &cut(&title, room), name);
            if changed {
                pen.put(after + 1, y, "*", strong(p.warn));
            }
        };
        match item.kind {
            ItemKind::Skill | ItemKind::Mcp => {
                let Some(tokens) = self.weight(item) else {
                    label(pen, 28);
                    if w > 46 {
                        let about = cut(&item.description, w - 36);
                        pen.put(x + 35, y, &about, ink(p.muted));
                    }
                    return;
                };
                let bar = w.saturating_sub(48).clamp(6, 16);
                let gap = used_column(w).filter(|_| self.usage_ready());
                label(
                    pen,
                    w.saturating_sub(bar + 15 + if gap.is_some() { 7 } else { 0 }),
                );
                if let (Some(gap), Some(count)) = (gap, self.used(item)) {
                    let (used, color) = match count.calls {
                        // Off everywhere says nothing about being useful.
                        0 if !on => (String::new(), p.muted),
                        0 => ("0".to_string(), p.warn),
                        calls => (thousands(calls), if on { p.text } else { p.muted }),
                    };
                    pen.put_right(end - gap, y, &used, ink(color));
                }
                let color = match (on, item.kind) {
                    (false, _) => mix(p.faint, p.text, 0.12),
                    (true, ItemKind::Mcp) => p.seg[MCP],
                    (true, _) => p.seg[SKILLS],
                };
                pen.weight(end - bar - 8, y, bar, tokens as f64 / heaviest, color);
                let sign = if on { "" } else { "+" };
                pen.put_right(end - 1, y, &format!("{sign}{}", thousands(tokens)), text);
            }
            ItemKind::Agent => {
                label(pen, 22);
                let (mode, model) = self.agent_now(item);
                if w > 50 {
                    pen.put(x + 29, y, mode, ink(p.muted));
                }
                let style = if model.is_some() { text } else { ink(p.muted) };
                let model = model.unwrap_or_else(|| "profile default".to_string());
                let room = w.saturating_sub(if w > 50 { 40 } else { 30 });
                let short = if width(&model) > room {
                    model.rsplit('/').next().unwrap_or(&model)
                } else {
                    &model
                };
                pen.put_right(end - 1, y, &cut(short, room), style);
            }
            ItemKind::Tool => {
                label(pen, 20);
                let effect = self.effect(tool_action(&item.id));
                let shown = effect.map_or("default", PermissionEffect::label);
                let color = match effect {
                    Some(effect) if on => pen.effect_color(effect),
                    _ => p.muted,
                };
                pen.put_right(end - 1, y, shown, ink(color));
                let about = cut(&item.description, w.saturating_sub(36));
                pen.put(x + 26, y, &about, ink(p.muted));
            }
            ItemKind::Plugin | ItemKind::Command => {
                let names = if w > 70 { 28 } else { 20 };
                label(pen, names);
                let about = if item.kind == ItemKind::Plugin {
                    self.plugin_origin(item)
                } else {
                    item.description.clone()
                };
                let from = names + 7;
                let mut room = w.saturating_sub(from + 1);
                if let Some(tokens) = self.weight(item) {
                    let sign = if on { "" } else { "+" };
                    pen.put_right(end - 1, y, &format!("{sign}{}", thousands(tokens)), text);
                    room = room.saturating_sub(8);
                }
                pen.put(x + from, y, &cut(&about, room), ink(p.muted));
            }
        }
    }

    fn plugin_origin(&self, item: &Item) -> String {
        if let Some(pin) = self
            .profile
            .plugins
            .iter()
            .find(|pin| pin.name == item.name)
        {
            return format!("pinned at {}", pin.version);
        }
        match item.detail.as_deref() {
            _ if item.source == Source::Profile => "from this profile's overlay",
            Some("discovered plugin") => "found in plugins/",
            _ => "listed in the catalog config",
        }
        .to_string()
    }

    /// Mode and model after this profile's overrides.
    fn agent_now(&self, item: &Item) -> (&'static str, Option<String>) {
        let (mut mode, mut model) = model::agent_facts(item);
        let own = |key: &str| self.profile.agents.get(&item.id)?.get(key)?.as_str();
        if let Some(set) = own("model") {
            model = Some(set.to_string());
        }
        match own("mode") {
            Some("primary") => mode = "primary",
            Some("subagent") => mode = "subagent",
            Some("all") => mode = "both",
            _ => {}
        }
        (mode, model)
    }

    /// Three columns; only the value in use is spelled out.
    fn draw_effects(
        &mut self,
        pen: &mut Pen,
        line: Area,
        index: usize,
        own: Option<PermissionEffect>,
        inherited: Option<PermissionEffect>,
    ) {
        let p = pen.p;
        let end = line.x + line.w;
        let now = own.or(inherited);
        for (effect, at) in EFFECTS.into_iter().zip([22, 14, 7]) {
            let x = end - at;
            let word = effect.label();
            if now == Some(effect) && own.is_none() {
                pen.put(x + 1, line.y, word, ink(p.muted));
            } else if now == Some(effect) && effect == PermissionEffect::Allow {
                pen.put(x + 1, line.y, word, ink(p.allow));
            } else if now == Some(effect) {
                let style = strong(p.bg).bg(pen.effect_color(effect));
                pen.put(x, line.y, &format!(" {word} "), style);
            } else if now.is_none() && effect == PermissionEffect::Allow {
                pen.put(x + 1, line.y, "default", ink(p.muted));
            } else {
                let dot = mix(p.faint, p.muted, 0.35);
                pen.put(x + 1 + word.len() / 2, line.y, "·", ink(dot));
            }
            self.hits.add(x, line.y, 7, Hit::Effect(index, effect));
        }
    }

    fn draw_setting(&self, pen: &mut Pen, line: Area, row: &SettingRow, name: Style, here: bool) {
        let p = pen.p;
        let Area { x, y, w, .. } = line;
        let at = x + 23;
        pen.put(x + 2, y, &cut(&row.label, 20), name);
        if here && self.mode == Mode::Edit {
            return pen.input(
                at - 1,
                y,
                w.saturating_sub(23),
                &self.edit,
                "type a value, empty resets it",
                true,
            );
        }
        let (from, style) = match (&row.own, &row.inherited) {
            (Some(_), _) => (self.profile_id.as_str(), strong(p.focus)),
            (None, Some((layer, _))) => (*layer, ink(p.muted)),
            (None, None) => ("", ink(p.muted)),
        };
        pen.put_right(x + w - 1, y, from, style);
        let room = w.saturating_sub(26 + width(from));
        match row.value() {
            Some(serde_json::Value::Bool(on)) => {
                pen.switch(at, y, *on);
                pen.put(at + 2, y, if *on { "on" } else { "off" }, ink(p.text));
            }
            Some(value) => {
                pen.put(
                    at,
                    y,
                    &cut(&brief(&masked(&row.key, value)), room),
                    ink(p.text),
                );
            }
            None => {
                pen.put(at, y, "default", ink(p.muted));
            }
        }
    }

    fn draw_details(&mut self, pen: &mut Pen, area: Area, lines: usize, row: Option<&Row>) {
        let p = pen.p;
        if area.y > 0 {
            pen.put(area.x, area.y - 1, &"▄".repeat(area.w), ink(p.surf));
        }
        pen.fill(area.x, area.y, area.w, area.h, p.surf);
        if area.y + area.h + 1 < lines {
            pen.put(area.x, area.y + area.h, &"▀".repeat(area.w), ink(p.surf));
        }
        let mut page = Details {
            y: area.y + usize::from(lines >= 30),
            x: area.x + 2,
            w: area.w.saturating_sub(4),
            end: area.y + area.h - 1,
            keys: Vec::new(),
        };
        match row {
            None if self.section == Section::Overlay => self.about_overlay(pen, &mut page),
            None | Some(Row::Gap | Row::Head(_)) => {}
            Some(Row::Item(item)) => self.about_item(pen, &mut page, item),
            Some(Row::Action { action, label }) => {
                self.about_rule(pen, &mut page, action, label, None)
            }
            Some(Row::Rule {
                action,
                label,
                resource,
                effect,
            }) => self.about_rule(pen, &mut page, action, label, Some((resource, *effect))),
            Some(Row::Setting(row)) => self.about_setting(pen, &mut page, row),
            Some(Row::Overlay(index)) => self.about_entry(pen, &mut page, *index),
            Some(Row::Part {
                title,
                about,
                tokens,
                ..
            }) => {
                page.keys = vec![
                    (KeyCode::Char('v'), "Read it in the latest session"),
                    (KeyCode::Char('V'), "Check with one live turn"),
                ];
                page.title(pen, title);
                let total = self
                    .weigh(&self.profile_id)
                    .map_or(1, |one| one.total())
                    .max(1);
                let share = format!(
                    "{} tokens, {}% of the prompt",
                    thousands(*tokens),
                    tokens * 100 / total
                );
                page.text(pen, &share, p.muted);
                page.gap();
                page.text(pen, about, p.text);
            }
            Some(Row::Use { kind, name, count }) => {
                page.keys = vec![(KeyCode::Char('v'), "See the latest calls")];
                self.about_use(pen, &mut page, *kind, name, count);
            }
            Some(Row::File(file)) => {
                page.keys = vec![
                    (KeyCode::Char('v'), "Read it"),
                    (KeyCode::Char('e'), "Edit in $EDITOR"),
                ];
                page.title(pen, &file.name);
                page.text(pen, &file.note, p.muted);
                page.gap();
                if file.name.ends_with(".md") {
                    let size = format!("~{} tokens", thousands(file.tokens));
                    page.pair(pen, "Size", &size, p.text);
                }
                page.pair(
                    pen,
                    "File",
                    &self.nice_path(&file.path, page.w - 12),
                    p.muted,
                );
            }
        }
        let first = page.end.saturating_sub(page.keys.len());
        for (index, (key, label)) in page.keys.iter().enumerate() {
            let y = first + index;
            let name = match key {
                KeyCode::Char(' ') => "space".to_string(),
                KeyCode::Char(key) => key.to_string(),
                _ => "enter".to_string(),
            };
            pen.put(page.x, y, &name, strong(p.focus));
            pen.put(
                page.x + 7,
                y,
                &cut(label, page.w.saturating_sub(7)),
                ink(p.text),
            );
            self.hits.add(page.x, y, page.w, Hit::Key(*key));
        }
    }

    fn usage_ready(&self) -> bool {
        self.own().is_some()
    }

    fn about_use(
        &self,
        pen: &mut Pen,
        page: &mut Details,
        kind: usage::Kind,
        name: &str,
        count: &Count,
    ) {
        let p = pen.p;
        page.title(pen, name);
        let what = match kind {
            usage::Kind::Tool => "Tool",
            usage::Kind::CodeMode => "Called from JavaScript in Code Mode",
            usage::Kind::Skill => "Skill, loaded by an agent",
            usage::Kind::Agent => "Agent, started by another agent",
            usage::Kind::Mcp => "MCP server, called directly or through Code Mode",
        };
        let whose = match self.scope {
            Scope::Profile => format!("in {}", self.profile_id),
            Scope::All => "across all profiles".to_string(),
            Scope::Other => "outside harn profiles".to_string(),
        };
        page.text(pen, &format!("{what}, {whose}"), p.muted);
        page.gap();
        let now = harnesser_core::util::now_unix();
        page.pair(pen, "Calls", &thousands(count.calls), p.text);
        let failed = match count.failed {
            0 => "none".to_string(),
            failed => format!(
                "{} ({:.1}%)",
                thousands(failed),
                failed as f64 * 100.0 / count.calls.max(1) as f64
            ),
        };
        let bad = count.failed * 10 >= count.calls.max(1);
        page.pair(pen, "Failed", &failed, if bad { p.warn } else { p.text });
        page.pair(pen, "Sessions", &thousands(count.sessions), p.text);
        page.pair(pen, "Last", &ago(count.last, now), p.text);
        if count.typical_ms > 0 {
            page.pair(pen, "Typical", &duration(count.typical_ms), p.text);
        }
        page.gap();

        // A column per day, four lines tall.
        const LINES: usize = 4;
        const BLOCKS: [&str; 9] = [" ", "▁", "▂", "▃", "▄", "▅", "▆", "▇", "█"];
        let most = count.days.iter().copied().max().unwrap_or(0).max(1) as usize;
        let days = &count.days[count.days.len().saturating_sub(page.w)..];
        if days.len() < 2 || page.left() < LINES + 1 {
            return;
        }
        for (column, calls) in days.iter().enumerate() {
            let eighths = (*calls as usize * LINES * 8).div_ceil(most);
            for line in 0..LINES {
                let fill = eighths.saturating_sub((LINES - 1 - line) * 8).min(8);
                pen.put(page.x + column, page.y + line, BLOCKS[fill], ink(p.seg[4]));
            }
        }
        page.y += LINES;
        pen.put(
            page.x,
            page.y,
            &format!("{}d ago", days.len()),
            ink(p.muted),
        );
        if days.len() >= 16 {
            pen.put_right(page.x + days.len(), page.y, "today", ink(p.muted));
        }
    }

    fn about_overlay(&self, pen: &mut Pen, page: &mut Details) {
        let p = pen.p;
        page.title(pen, "How it layers");
        page.gap();
        page.text(pen, "OpenCode defaults", p.muted);
        page.text(pen, "Shared catalog", p.muted);
        page.text(pen, &format!("Overlay for {}", self.profile_id), p.focus);
        page.text(pen, "Profile switches and settings", p.muted);
        page.gap();
        page.text(
            pen,
            "Lower lines win. When an overlay asset has the same name as a catalog one, this profile uses the overlay copy.",
            p.muted,
        );
    }

    fn about_entry(&self, pen: &mut Pen, page: &mut Details, index: usize) {
        let p = pen.p;
        let one = &self.overlay_entries[index];
        page.keys = vec![
            (KeyCode::Char('v'), "View"),
            (KeyCode::Char('e'), "Edit in $EDITOR"),
            (KeyCode::Char('u'), "Update from source"),
            (KeyCode::Char('x'), "Remove from this profile"),
            (KeyCode::Char('I'), "Install another"),
        ];
        page.title(pen, &one.entry.id);
        let what = format!("{}, only in {}", one.entry.kind.singular(), self.profile_id);
        page.text(pen, &what, p.muted);
        page.gap();
        if !one.exists {
            page.text(pen, "Its files are missing. Update or remove it.", p.warn);
            page.gap();
        }
        if one.entry.shadows_catalog {
            page.text(
                pen,
                "Used instead of the catalog asset with the same name.",
                p.text,
            );
            page.gap();
        }
        let source = if one.entry.spec.starts_with('/') {
            self.nice_path(Path::new(&one.entry.spec), page.w - 12)
        } else {
            safe_source(&one.entry.spec)
        };
        page.pair(pen, "From", &source, p.text);
        if !one.entry.version.is_empty() {
            page.pair(pen, "Version", &one.entry.version, p.text);
        }
        if one.entry.installed_at > 0 {
            let when = ago(one.entry.installed_at, harnesser_core::util::now_unix());
            page.pair(pen, "Installed", &when, p.text);
        }
        if one.entry.kind != OverlayKind::Mcp {
            page.pair(
                pen,
                "File",
                &self.nice_path(&one.path, page.w - 12),
                p.muted,
            );
        }
    }

    fn about_item(&self, pen: &mut Pen, page: &mut Details, item: &Item) {
        let p = pen.p;
        let on = !self.profile.item_disabled(item);
        let pin = self
            .profile
            .plugins
            .iter()
            .find(|pin| pin.name == item.name);
        let toggle = if on { "Turn off" } else { "Turn on" };
        page.keys.push((KeyCode::Char(' '), toggle));
        match item.kind {
            ItemKind::Agent => {
                page.keys
                    .push((KeyCode::Char('c'), "Change its settings here"));
                page.keys
                    .push((KeyCode::Char('v'), "View its exact prompt"));
            }
            ItemKind::Mcp if item.path.is_none() => {}
            _ if self.injects(item) => {
                page.keys
                    .push((KeyCode::Char('v'), "View the text it adds"));
            }
            _ => page.keys.push((KeyCode::Char('v'), "View source")),
        }
        if item.path.is_some() || matches!(item.kind, ItemKind::Mcp | ItemKind::Plugin) {
            page.keys.push((KeyCode::Char('e'), "Edit in $EDITOR"));
        }
        if item.kind == ItemKind::Plugin {
            page.keys.push(match pin {
                Some(_) => (KeyCode::Char('u'), "Unpin, follow updates"),
                None => (KeyCode::Char('i'), "Pin this version"),
            });
        }
        if item.source == Source::Profile && item.kind != ItemKind::Tool {
            page.keys
                .push((KeyCode::Char('x'), "Remove from this profile"));
        } else if matches!(item.kind, ItemKind::Plugin | ItemKind::Mcp) {
            page.keys
                .push((KeyCode::Char('x'), "Remove from the catalog"));
        }

        page.title(pen, &item_title(item));
        pen.switch(page.x, page.y, on);
        let state = if on { "on" } else { "off" };
        let what = format!("{}, {state} in {}", kind_name(item.kind), self.profile_id);
        let color = if on { p.text } else { p.muted };
        pen.put(
            page.x + 2,
            page.y,
            &cut(&what, page.w.saturating_sub(2)),
            ink(color),
        );
        page.y += 1;
        page.gap();

        if let Some(tokens) = self.weight(item) {
            let tokens = thousands(tokens);
            if on {
                let segment = if item.kind == ItemKind::Mcp {
                    MCP
                } else {
                    SKILLS
                };
                page.text(
                    pen,
                    &format!("~{tokens} tokens in every request"),
                    p.seg[segment],
                );
            } else {
                let text = format!("Would add ~{tokens} tokens to every request");
                page.text(pen, &text, p.muted);
            }
            if let Some((skills, _)) = self.plugin_skills.get(&item.id) {
                let text = format!("From the {} it brings.", plural(skills.len(), "skill"));
                page.text(pen, &text, p.muted);
            }
            page.gap();
        }
        if self.profile.usage.keep.contains(&item.id) {
            page.text(pen, "Kept: not counted as unused.", p.muted);
            page.gap();
        } else if let (Some(count), Some(own)) = (self.used(item), self.own()) {
            page.text(pen, &used_text(item.kind, &count, own.usage.days), p.text);
            if item.kind == ItemKind::Skill && count.calls == 0 {
                page.text(pen, "Starting it yourself with / is not recorded.", p.muted);
            }
            page.gap();
        }
        if item.kind == ItemKind::Plugin && self.injects(item) {
            page.text(pen, "Adds its own text to the prompt.", p.warn);
            page.gap();
        }
        if item.source == Source::Profile {
            let text = if item.shadows_catalog {
                "From this profile's overlay, used instead of the shared copy."
            } else {
                "From this profile's overlay."
            };
            page.text(pen, text, p.muted);
            page.gap();
        }

        // The description gives way to the facts and keys below it.
        let lines = wrap(&item.description, page.w);
        let facts = match item.kind {
            ItemKind::Agent | ItemKind::Tool => 7,
            ItemKind::Plugin => 5,
            _ => 4,
        };
        let room = page.left().saturating_sub(facts).max(2);
        for (index, line) in lines.iter().take(room).enumerate() {
            let last = index + 1 == room && lines.len() > room;
            let line = if last {
                cut(&format!("{line} …"), page.w)
            } else {
                line.clone()
            };
            page.line(pen, &line, ink(p.text));
        }
        if !lines.is_empty() {
            page.gap();
        }

        match item.kind {
            ItemKind::Agent => {
                let (mode, model) = self.agent_now(item);
                let mode = match mode {
                    "primary" => "primary, you pick it",
                    "subagent" => "subagent, others call it",
                    _ => "primary and subagent",
                };
                page.pair(pen, "Mode", mode, p.text);
                let color = if model.is_some() { p.text } else { p.muted };
                let model = model.unwrap_or_else(|| "profile default".to_string());
                page.pair(pen, "Model", &model, color);
                let own = self
                    .profile
                    .agents
                    .get(&item.id)
                    .and_then(|one| one.as_object());
                if let Some(own) = own.filter(|own| !own.is_empty()) {
                    let text = plural(own.len(), "override");
                    page.pair(pen, &self.profile_id, &text, p.focus);
                }
            }
            ItemKind::Tool => {
                let effect = self.effect(tool_action(&item.id));
                let color = effect.map_or(p.muted, |effect| pen.effect_color(effect));
                let shown = effect.map_or("OpenCode's default", PermissionEffect::label);
                page.pair(pen, "Permission", shown, color);
                if on && effect == Some(PermissionEffect::Deny) {
                    page.text(pen, "It is on, but that rule refuses every call.", p.warn);
                    page.gap();
                }
            }
            ItemKind::Plugin => {
                if let Some(pin) = pin {
                    let version = format!("{} in {}", pin.version, self.profile_id);
                    page.pair(pen, "Pinned", &version, p.text);
                }
            }
            _ => {}
        }
        if page.left() > 1 && self.profiles.len() > 1 {
            pen.put(page.x, page.y, "Profiles", ink(p.muted));
            let mut x = page.x + 12;
            for summary in &self.profiles {
                let Some(profile) = self.working(&summary.id) else {
                    continue;
                };
                if x + 2 + width(&summary.id) > page.x + page.w {
                    if page.left() <= 1 {
                        break;
                    }
                    page.y += 1;
                    x = page.x + 12;
                }
                let on = !profile.item_disabled(item);
                pen.switch(x, page.y, on);
                let color = if on { p.text } else { p.muted };
                let name = cut(&summary.id, page.w.saturating_sub(14));
                x = pen.put(x + 2, page.y, &name, ink(color)) + 2;
            }
            page.y += 1;
        }
        if page.left() > 1 {
            let path = match &item.path {
                Some(path) => self.nice_path(path, page.w - 12),
                None if item.source == Source::Builtin => "built into OpenCode".to_string(),
                None => return,
            };
            page.pair(pen, "File", &path, p.muted);
        }
    }

    fn about_rule(
        &self,
        pen: &mut Pen,
        page: &mut Details,
        action: &str,
        label: &str,
        rule: Option<(&str, PermissionEffect)>,
    ) {
        let p = pen.p;
        let own = match rule {
            Some((_, effect)) => Some(effect),
            None => self.profile.permission_wildcard(action),
        };
        page.keys = vec![(KeyCode::Char(' '), "Next: allow, ask, deny")];
        if rule.is_some() {
            page.keys.push((KeyCode::Char('e'), "Edit this exception"));
        }
        page.keys.push((KeyCode::Char('a'), "Add an exception"));
        if rule.is_some() {
            page.keys
                .push((KeyCode::Char('x'), "Delete this exception"));
        } else if own.is_some() {
            page.keys.push((KeyCode::Char('x'), "Remove the rule"));
        }

        match rule {
            Some((resource, _)) => {
                page.title(pen, resource);
                page.text(
                    pen,
                    &format!("Exception to: {}", label.to_lowercase()),
                    p.muted,
                );
            }
            None => {
                page.title(pen, label);
                page.text(pen, action, p.muted);
            }
        }
        page.gap();
        let inherited = self.inherited_effect(action);
        let effect = own.or(inherited.map(|(_, effect)| effect));
        let (text, color) = match effect {
            Some(PermissionEffect::Allow) => ("Runs without asking.", p.allow),
            Some(PermissionEffect::Ask) => ("Stops and asks you first.", p.warn),
            Some(PermissionEffect::Deny) => ("Always refused.", p.danger),
            None => ("No rule here, so OpenCode decides.", p.text),
        };
        page.text(pen, text, color);
        page.gap();
        if let Some((resource, _)) = rule.filter(|(one, _)| misplaced_command(action, one)) {
            let shell = self
                .effect("shell")
                .map_or("left to OpenCode".to_string(), |effect| {
                    format!("set to {}", effect.label())
                });
            page.text(
                pen,
                &format!(
                    "\"{resource}\" looks like a shell command, but this rule is for \"{action}\", so it will not stop one. Run commands is {shell}."
                ),
                p.warn,
            );
            page.gap();
        }
        let (layer, below) = match inherited {
            Some((layer, effect)) => (layer, effect.label()),
            None => ("Catalog", "no rule"),
        };
        page.pair(
            pen,
            layer,
            below,
            if own.is_some() { p.muted } else { p.text },
        );
        let mine = own.map_or("no rule", PermissionEffect::label);
        let color = if own.is_some() { p.text } else { p.muted };
        page.pair(pen, &self.profile_id, mine, color);
        page.gap();
        page.text(pen, "Deny policies in the catalog still apply.", p.muted);
    }

    fn about_setting(&self, pen: &mut Pen, page: &mut Details, row: &SettingRow) {
        let p = pen.p;
        page.keys.push(match row.values {
            Values::Free => (KeyCode::Enter, "Edit"),
            _ => (KeyCode::Char(' '), "Switch"),
        });
        if !matches!(row.values, Values::Free) {
            page.keys.push((KeyCode::Char('e'), "Type a value"));
        }
        page.keys.push((KeyCode::Char('a'), "Add another setting"));
        if row.own.is_some() {
            page.keys.push((KeyCode::Char('x'), "Remove this override"));
        }
        page.title(pen, &row.label);
        if row.label != row.key {
            page.text(pen, &row.key, p.muted);
        }
        page.gap();
        page.text(pen, &row.about, p.text);
        if let Values::Choice(all) = row.values {
            page.text(pen, &format!("One of: {}.", all.join(", ")), p.muted);
        }
        page.gap();

        let default = match row.values {
            Values::Bool(true) => "on".to_string(),
            Values::Bool(false) => "off".to_string(),
            _ => "built-in default".to_string(),
        };
        let mut layers = vec![("OpenCode".to_string(), Some(default))];
        let below = row
            .inherited
            .as_ref()
            .map(|(layer, value)| (*layer, show_value(&masked(&row.key, value))));
        match below {
            Some((layer, value)) => layers.push((layer.to_string(), Some(value))),
            None => layers.push(("Catalog".to_string(), None)),
        }
        let own = row.own.as_ref();
        let own = own.map(|value| show_value(&masked(&row.key, value)));
        layers.push((self.profile_id.clone(), own));
        let used = layers.iter().rposition(|(_, value)| value.is_some());
        for (index, (layer, value)) in layers.iter().enumerate() {
            let here = used == Some(index);
            let color = if here { p.text } else { p.muted };
            if page.left() == 0 {
                break;
            }
            if here {
                pen.put(page.x, page.y, "▸", ink(p.focus));
            }
            let name = if here { strong(color) } else { ink(color) };
            pen.put(page.x + 2, page.y, &cut(layer, 10), name);
            let value = value.as_deref().unwrap_or("not set");
            for line in wrap(value, page.w.saturating_sub(13)).iter().take(4) {
                if page.left() == 0 {
                    break;
                }
                pen.put(page.x + 13, page.y, line, ink(color));
                page.y += 1;
            }
        }
        page.gap();
        page.text(pen, "The marked value is in use.", p.muted);
    }

    fn draw_footer(&mut self, pen: &mut Pen, cols: usize, lines: usize, margin: usize) {
        let p = pen.p;
        let y = lines - 1;
        let room = cols - margin * 2;
        if !self.status.is_empty() {
            let text = wrap(&self.status, room);
            let shown = text.len().min(3);
            let color = if self.failed { p.danger } else { p.text };
            if shown > 1 {
                pen.fill(0, lines - shown, cols, shown, p.bg);
            }
            for (index, line) in text.iter().take(shown).enumerate() {
                pen.put(margin, lines - shown + index, line, ink(color));
            }
            return;
        }
        if let Some(job) = &self.job {
            const FRAMES: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
            let since = job.since.elapsed();
            let spin = FRAMES[(since.as_millis() / 100) as usize % FRAMES.len()];
            let x = pen.put(margin, y, spin, ink(p.focus));
            let text = format!("{}, {}s", job.label, since.as_secs());
            pen.put(x + 1, y, &cut(&text, room - 2), ink(p.text));
            return;
        }
        let digits = match self.profiles.len() {
            1 => String::new(),
            count => format!("1-{}", count.min(9)),
        };
        let keys: &[(&str, &str, KeyCode)] = if self.mode == Mode::Edit {
            &[
                ("enter", "keep", KeyCode::Enter),
                ("esc", "cancel", KeyCode::Esc),
            ]
        } else if self.narrow() && self.detail {
            &[
                ("←", "back to the list", KeyCode::Left),
                ("↑↓", "next item", KeyCode::Down),
                ("?", "all keys", KeyCode::Char('?')),
            ]
        } else {
            &[
                ("↑↓", "move", KeyCode::Down),
                ("←→", "column", KeyCode::Right),
                ("tab", "section", KeyCode::Tab),
                (&digits, "profile", KeyCode::Char('p')),
                ("/", "find or run", KeyCode::Char('/')),
                ("?", "all keys", KeyCode::Char('?')),
                ("t", "theme", KeyCode::Char('t')),
                ("q", "quit", KeyCode::Char('q')),
            ]
        };
        let mut x = margin;
        for (key, label, code) in keys.iter().filter(|(key, ..)| !key.is_empty()) {
            let w = width(key) + 1 + label.len();
            if x + w > cols - margin {
                break;
            }
            pen.key(x, y, key, label);
            self.hits.add(x, y, w, Hit::Key(*code));
            x += w + 3;
        }
    }
}

/// Writes the details panel top to bottom, stopping above its keys.
struct Details {
    x: usize,
    y: usize,
    w: usize,
    end: usize,
    keys: Vec<(KeyCode, &'static str)>,
}

impl Details {
    fn left(&self) -> usize {
        (self.end.saturating_sub(self.keys.len() + 1)).saturating_sub(self.y)
    }

    fn gap(&mut self) {
        self.y += 1;
    }

    fn line(&mut self, pen: &mut Pen, text: &str, style: Style) {
        if self.left() > 0 {
            pen.put(self.x, self.y, text, style);
            self.y += 1;
        }
    }

    fn text(&mut self, pen: &mut Pen, text: &str, color: Color) {
        for line in wrap(text, self.w) {
            self.line(pen, &line, ink(color));
        }
    }

    fn title(&mut self, pen: &mut Pen, text: &str) {
        for line in wrap(text, self.w).iter().take(2) {
            self.line(pen, line, strong(pen.p.text));
        }
    }

    fn pair(&mut self, pen: &mut Pen, name: &str, value: &str, color: Color) {
        for (index, line) in wrap(value, self.w.saturating_sub(12))
            .iter()
            .take(3)
            .enumerate()
        {
            if self.left() == 0 {
                return;
            }
            if index == 0 {
                pen.put(self.x, self.y, &cut(name, 11), ink(pen.p.muted));
            }
            pen.put(self.x + 12, self.y, line, ink(color));
            self.y += 1;
        }
    }
}
