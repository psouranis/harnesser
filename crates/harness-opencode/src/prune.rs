//! The pruning alert: how much of a profile's prompt goes to things nothing
//! used in it lately.

use crate::estimate::{self, PluginSkills};
use crate::usage::{self, ProfileUsage};
use crate::{context, tags};
use harnesser_core::domain::{Inventory, Item, ItemKind, Profile, Source};
use harnesser_core::{Core, Result};

const DAY: u64 = 86_400;
/// A profile needs this much of its own history before it is judged.
pub const READY_DAYS: u64 = 7;
pub const READY_SESSIONS: u64 = 10;
pub const WINDOW_DAYS: u64 = 30;

#[derive(Clone, Debug)]
pub struct Prune {
    pub threshold: u8,
    /// Percent of the prompt.
    pub share: f64,
    pub tokens: u64,
    /// Days the counts cover.
    pub days: u64,
    pub ready: bool,
    /// Days since the profile's first tagged session.
    pub collected_days: u64,
    /// Top-level sessions tagged with this profile inside its window.
    pub sessions: u64,
    /// Unused items, heaviest first, with their tokens.
    pub items: Vec<(Item, u64)>,
}

impl Prune {
    /// The share with one decimal, so 10.4% over a 10% limit does not read
    /// as "10%".
    pub fn percent(&self) -> String {
        format!("{:.1}%", self.share)
    }

    pub fn fires(&self) -> bool {
        self.ready && self.threshold > 0 && self.share > f64::from(self.threshold)
    }
}

/// Judges one profile. `total` is its estimated prompt size.
pub fn prune(
    profile: &Profile,
    inventory: &Inventory,
    skills: &PluginSkills,
    mcp: Option<u64>,
    total: u64,
    own: &ProfileUsage,
    now: u64,
) -> Prune {
    let mut items: Vec<(Item, u64)> = inventory
        .items
        .iter()
        .filter(|item| {
            matches!(
                item.kind,
                ItemKind::Skill | ItemKind::Mcp | ItemKind::Plugin
            ) && item.source != Source::Builtin
                && !profile.item_disabled(item)
                && !profile.usage.keep.contains(&item.id)
                && estimate::calls(item, &own.usage, inventory, skills)
                    .is_some_and(|count| count.calls == 0)
        })
        .filter_map(|item| {
            let tokens = estimate::weight(item, profile, skills, mcp)?;
            (tokens > 0).then(|| (item.clone(), tokens))
        })
        .collect();
    items.sort_by_key(|(item, tokens)| (std::cmp::Reverse(*tokens), item.id.clone()));
    let tokens: u64 = items.iter().map(|(_, tokens)| tokens).sum();
    let collected_days = now.saturating_sub(own.first_tag) / DAY;
    Prune {
        threshold: profile.usage.threshold(),
        share: tokens as f64 * 100.0 / total.max(1) as f64,
        tokens,
        days: own.usage.days,
        ready: collected_days >= READY_DAYS && own.sessions >= READY_SESSIONS,
        collected_days,
        sessions: own.sessions,
        items,
    }
}

/// The alert for a saved profile, or `None` when it was never measured.
/// `own` is the profile's own counted usage, from the activity store or a
/// direct read.
pub fn alert_with_usage(
    core: &Core,
    id: &str,
    own: &ProfileUsage,
    now: u64,
) -> Result<Option<Prune>> {
    let Some(measured) = context::load(core, id) else {
        return Ok(None);
    };
    let profile = core.profile(id)?;
    let inventory = core.inventory_for(id)?;
    // The MCP estimate looks at every measured profile, as the TUI does.
    let mut runs = Vec::new();
    for summary in core.profiles()? {
        let Some(other) = context::load(core, &summary.id) else {
            continue;
        };
        let off = match other.disabled.clone() {
            Some(off) => off,
            None => core.profile(&summary.id)?.disabled,
        };
        runs.push((other, off, core.inventory_for(&summary.id)?));
    }
    let mcp = estimate::mcp_weight(runs.iter().map(|(m, off, inv)| (m, off, inv)));
    let skills = estimate::plugin_skills(&profile, &inventory);
    let before = measured
        .disabled
        .clone()
        .unwrap_or(profile.disabled.clone());
    let total = estimate::weigh(&measured, &before, &profile, &inventory, &skills, mcp).total();
    Ok(Some(prune(
        &profile, &inventory, &skills, mcp, total, own, now,
    )))
}

/// The alert for a saved profile, or `None` when it was never measured or
/// has no tagged sessions yet.
pub fn alert_for(core: &Core, id: &str, now: u64) -> Result<Option<Prune>> {
    if context::load(core, id).is_none() {
        return Ok(None);
    }
    let found = tags::load(&core.roots().state_dir);
    if found.first(id).is_none() {
        return Ok(None);
    }
    let database = usage::database(&core.roots().home);
    let owned = usage::read_owned(&database, WINDOW_DAYS, now, &found)?;
    let own = owned.profiles.get(id).cloned().unwrap_or_default();
    alert_with_usage(core, id, &own, now)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::usage::{Count, Usage};

    const NOW: u64 = 1_800_000_000;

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

    fn inventory() -> Inventory {
        Inventory {
            items: vec![
                // About 500 tokens each.
                item(ItemKind::Skill, "heavy", &"word ".repeat(390)),
                item(ItemKind::Skill, "used", &"word ".repeat(390)),
                item(ItemKind::Tool, "shell", "Run commands"),
            ],
            ..Default::default()
        }
    }

    fn own(days_ago: u64, sessions: u64) -> ProfileUsage {
        let mut usage = Usage {
            days: days_ago.min(WINDOW_DAYS),
            ..Default::default()
        };
        let count = Count {
            calls: 3,
            ..Default::default()
        };
        usage.skills.insert("used".into(), count);
        ProfileUsage {
            usage,
            first_tag: NOW - days_ago * DAY,
            sessions,
        }
    }

    fn judge(profile: &Profile, own: &ProfileUsage) -> Prune {
        prune(
            profile,
            &inventory(),
            &PluginSkills::new(),
            None,
            5000,
            own,
            NOW,
        )
    }

    #[test]
    fn unused_share_counts_cost_not_items() {
        let result = judge(&Profile::default(), &own(12, 20));
        assert_eq!(result.items.len(), 1);
        assert_eq!(result.items[0].0.id, "heavy");
        assert!((9.0..11.0).contains(&result.share), "{}", result.share);
        assert!(result.percent().ends_with('%'));
        assert_eq!(result.days, 12);
        assert!(result.fires());
    }

    #[test]
    fn the_shown_share_is_above_the_limit_when_it_fires() {
        let mut profile = Profile::default();
        profile.usage.alert_percent = Some(10);
        // ~10.3%: the heavy skill is unused, the total a little under 10x it.
        let mut result = judge(&profile, &own(12, 20));
        result.share = 10.4;
        assert!(result.fires());
        assert_eq!(result.percent(), "10.4%");
    }

    #[test]
    fn kept_and_off_items_never_count() {
        let mut kept = Profile::default();
        kept.usage.keep.insert("heavy".into());
        assert!(judge(&kept, &own(12, 20)).items.is_empty());
        let mut off = Profile::default();
        off.disabled.set(ItemKind::Skill, "heavy", true);
        assert!(!judge(&off, &own(12, 20)).fires());
    }

    #[test]
    fn not_ready_before_seven_days_or_ten_sessions() {
        let early = judge(&Profile::default(), &own(6, 20));
        assert!(!early.ready && !early.fires());
        assert_eq!(early.collected_days, 6);
        assert!(!judge(&Profile::default(), &own(12, 9)).fires());
        assert!(judge(&Profile::default(), &own(7, 10)).fires());
    }

    #[test]
    fn zero_turns_it_off_and_threshold_is_per_profile() {
        let mut off = Profile::default();
        off.usage.alert_percent = Some(0);
        assert!(!judge(&off, &own(12, 20)).fires());
        let mut high = Profile::default();
        high.usage.alert_percent = Some(20);
        assert!(!judge(&high, &own(12, 20)).fires());
    }
}
