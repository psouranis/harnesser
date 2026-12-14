use crate::domain::{DoctorIssue, DoctorReport, Inventory, ItemKind, Profile, ProfileSummary};
use crate::service::profiles::ProfileStore;
use crate::state::StateStore;
use std::collections::BTreeSet;

pub fn run(
    store: &ProfileStore,
    state: &StateStore,
    inventory: &Inventory,
    only: Option<&str>,
) -> DoctorReport {
    let mut issues = Vec::new();
    let profiles = match profiles_for(store, only, &mut issues) {
        Ok(profiles) => profiles,
        Err(message) => {
            issues.push(DoctorIssue::error("profile_list", message));
            return DoctorReport { ok: false, issues };
        }
    };

    for summary in &profiles {
        let profile = match store.load(&summary.id) {
            Ok(profile) => profile,
            Err(err) => {
                issues.push(
                    DoctorIssue::error("invalid_profile", err.to_string())
                        .with_profile(summary.id.clone()),
                );
                continue;
            }
        };
        check_unknown(&summary.id, &profile, inventory, &mut issues);
        if profile.harness != inventory.harness {
            issues.push(
                DoctorIssue::error(
                    "harness_mismatch",
                    format!(
                        "profile targets {}, current harness is {}",
                        profile.harness, inventory.harness
                    ),
                )
                .with_profile(summary.id.clone()),
            );
        }
    }

    for warning in &inventory.warnings {
        issues.push(DoctorIssue::warning(&warning.code, &warning.message));
    }

    match state.list() {
        Ok(states) => {
            for running in states {
                if !crate::util::pid_alive(running.pid) {
                    issues.push(
                        DoctorIssue::warning(
                            "stale_running_state",
                            format!(
                                "profile {} has a stale state file (pid {})",
                                running.profile, running.pid
                            ),
                        )
                        .with_profile(running.profile),
                    );
                }
            }
        }
        Err(err) => issues.push(DoctorIssue::error("state_list", err.to_string())),
    }

    let ok = !issues.iter().any(|issue| issue.severity == "error");
    DoctorReport { ok, issues }
}

fn profiles_for(
    store: &ProfileStore,
    only: Option<&str>,
    issues: &mut Vec<DoctorIssue>,
) -> std::result::Result<Vec<ProfileSummary>, String> {
    if let Some(id) = only {
        let profile = store.load(id).map_err(|err| err.to_string())?;
        return Ok(vec![ProfileSummary {
            id: id.to_string(),
            description: profile.description,
            harness: profile.harness,
            disabled: profile.disabled.count(),
        }]);
    }
    match store.list() {
        Ok(profiles) => Ok(profiles),
        Err(err) => {
            issues.push(DoctorIssue::error("profile_list", err.to_string()));
            Err(err.to_string())
        }
    }
}

fn check_unknown(
    profile_id: &str,
    profile: &Profile,
    inventory: &Inventory,
    issues: &mut Vec<DoctorIssue>,
) {
    for kind in ItemKind::ALL {
        let available: BTreeSet<&str> = inventory
            .of_kind(kind)
            .map(|item| item.id.as_str())
            .collect();
        for id in profile.disabled.get(kind) {
            if !available.contains(id.as_str()) {
                issues.push(
                    DoctorIssue::warning(
                        "unknown_disabled_id",
                        format!(
                            "{} {:?} is disabled but not in the current inventory",
                            kind.singular(),
                            id
                        ),
                    )
                    .with_profile(profile_id.to_string()),
                );
            }
        }
    }
}
