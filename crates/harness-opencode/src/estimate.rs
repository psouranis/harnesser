//! What a profile's prompt costs, estimated from its last measurement and
//! what changed since. The TUI and the CLI use the same numbers.

use crate::context::Measurement;
use crate::usage::{Count, Usage};
use harnesser_core::domain::{Disabled, Inventory, Item, ItemKind, Profile, Source};
use std::collections::HashMap;
use std::path::PathBuf;

pub const HARNESS: usize = 0;
pub const INSTRUCTIONS: usize = 1;
pub const MCP: usize = 2;
pub const SKILLS: usize = 3;
pub const OTHER: usize = 4;

/// The skills each plugin adds to the prompt, and their tokens.
pub type PluginSkills = HashMap<String, (Vec<String>, u64)>;

/// Tokens of one skill list entry. OpenCode counts four characters per token
/// of `{"id":…,"name":…,"description":…},`.
pub fn entry_tokens(id: &str, name: &str, description: &str) -> u64 {
    const WRAPPING: usize = 36;
    let length = |text: &str| text.chars().count();
    (WRAPPING + length(id) + length(name) + length(description)).div_ceil(4) as u64
}

/// Shortened skills send at most 180 characters of description.
pub fn skill_weight(item: &Item, profile: &Profile) -> u64 {
    let mut text = item
        .description
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if profile.short_skills.contains(&item.id)
        && matches!(item.source, Source::Global | Source::Profile)
    {
        text = text.chars().take(180).collect();
    }
    entry_tokens(&item.id, &item.name, &text)
}

/// Splits a measurement into the five bar segments.
pub fn split(measured: &Measurement) -> [f64; 5] {
    let mut out = [0.0; 5];
    for (title, tokens) in &measured.parts {
        if let Some(segment) = segment_of(title) {
            out[segment] += *tokens as f64;
        }
    }
    let known: f64 = out.iter().sum();
    out[OTHER] = (measured.measured_prompt as f64 - known).max(0.0);
    out
}

pub fn segment_of(title: &str) -> Option<usize> {
    if title.starts_with("mcp-guidance") {
        Some(MCP)
    } else if title.starts_with("skill-guidance") {
        Some(SKILLS)
    } else if title.starts_with('/') && title.ends_with(".md") {
        Some(INSTRUCTIONS)
    } else if title.starts_with("codemode")
        || [
            "Base harness prompt",
            "Model identity",
            "date",
            "environment",
        ]
        .contains(&title)
    {
        Some(HARNESS)
    } else {
        None
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Weight {
    pub segments: [f64; 5],
    /// Changed since it was measured, so the number is an estimate.
    pub estimated: bool,
    pub change: i64,
}

impl Weight {
    pub fn total(&self) -> u64 {
        self.segments.iter().sum::<f64>().round() as u64
    }
}

/// Tokens an item adds to a profile's prompt, when that can be estimated.
pub fn weight(
    item: &Item,
    profile: &Profile,
    skills: &PluginSkills,
    mcp: Option<u64>,
) -> Option<u64> {
    match item.kind {
        ItemKind::Skill => Some(skill_weight(item, profile)),
        ItemKind::Mcp => mcp,
        ItemKind::Plugin => skills.get(&item.id).map(|(_, tokens)| *tokens),
        _ => None,
    }
}

/// The measurement, adjusted for what was switched on or off since.
/// `before` is what was off when it was measured.
pub fn weigh(
    measured: &Measurement,
    before: &Disabled,
    profile: &Profile,
    inventory: &Inventory,
    skills: &PluginSkills,
    mcp: Option<u64>,
) -> Weight {
    let before = Profile {
        disabled: before.clone(),
        ..Default::default()
    };
    let mut segments = split(measured);
    let mut change = 0;
    for item in &inventory.items {
        let Some(tokens) = weight(item, profile, skills, mcp) else {
            continue;
        };
        // Plugins weigh what their bundled skills add to the skill list.
        let segment = if item.kind == ItemKind::Mcp {
            MCP
        } else {
            SKILLS
        };
        let delta = match (!before.item_disabled(item), !profile.item_disabled(item)) {
            (true, false) => -(tokens as f64),
            (false, true) => tokens as f64,
            _ => continue,
        };
        let next = (segments[segment] + delta).max(0.0);
        change += (next - segments[segment]).round() as i64;
        segments[segment] = next;
    }
    Weight {
        segments,
        estimated: change != 0,
        change,
    }
}

/// Guidance tokens of one MCP server, from the profiles that were measured
/// with servers on: `(measurement, what was off then, its assets)`.
pub fn mcp_weight<'a>(
    runs: impl Iterator<Item = (&'a Measurement, &'a Disabled, &'a Inventory)>,
) -> Option<u64> {
    runs.filter_map(|(measured, off, inventory)| {
        let on = inventory
            .of_kind(ItemKind::Mcp)
            .filter(|item| !off.is_disabled(ItemKind::Mcp, &item.id))
            .count() as f64;
        let tokens = split(measured)[MCP];
        (tokens > 0.0 && on > 0.0).then(|| (tokens / on).round() as u64)
    })
    .max()
}

pub fn plugin_dir(item: &Item) -> Option<PathBuf> {
    item.path
        .clone()
        .or_else(|| crate::packages::find(&item.name).map(|package| package.dir))
}

/// Skills each plugin adds to the prompt, and their tokens.
pub fn plugin_skills(profile: &Profile, inventory: &Inventory) -> PluginSkills {
    inventory
        .of_kind(ItemKind::Plugin)
        .filter_map(|item| {
            let pin = profile.plugins.iter().find(|pin| pin.name == item.name);
            let dir = pin
                .map(|pin| pin.dir.clone())
                .or_else(|| plugin_dir(item))?;
            // A catalog skill with the same name is already counted.
            let skills: Vec<(String, u64)> = crate::packages::skills(&dir)
                .into_iter()
                .filter(|(id, _)| inventory.find(ItemKind::Skill, id).is_none())
                .map(|(id, about)| {
                    let tokens = entry_tokens(&id, &id, &about);
                    (id, tokens)
                })
                .collect();
            let tokens = skills.iter().map(|(_, tokens)| tokens).sum();
            let ids: Vec<String> = skills.into_iter().map(|(id, _)| id).collect();
            (!ids.is_empty()).then(|| (item.id.clone(), (ids, tokens)))
        })
        .collect()
}

/// How much agents used an item. `None` when that cannot be known; zero
/// calls means it was available to count and nothing used it.
pub fn calls(
    item: &Item,
    usage: &Usage,
    inventory: &Inventory,
    skills: &PluginSkills,
) -> Option<Count> {
    let skill = |id: &str| {
        let mut all = usage.skills.iter();
        all.find(|(name, _)| name.eq_ignore_ascii_case(id))
            .map(|(_, count)| count)
    };
    let count = match item.kind {
        ItemKind::Skill => skill(&item.id).or_else(|| skill(&item.name)).cloned(),
        ItemKind::Mcp => {
            let servers: Vec<&str> = inventory
                .of_kind(ItemKind::Mcp)
                .map(|server| server.id.as_str())
                .collect();
            usage.server(&item.id, &servers)
        }
        ItemKind::Tool => usage.tools.get(&item.id).cloned(),
        // Sessions do not say which primary agent ran them.
        ItemKind::Agent => return usage.agents.get(&item.id).cloned(),
        ItemKind::Command => return None,
        ItemKind::Plugin => {
            let (skills, _) = skills.get(&item.id)?;
            skills
                .iter()
                .filter_map(|id| skill(id))
                .fold(None, |total: Option<Count>, count| {
                    let mut total = total.unwrap_or_default();
                    total.add(count);
                    Some(total)
                })
        }
    };
    Some(count.unwrap_or_default())
}
