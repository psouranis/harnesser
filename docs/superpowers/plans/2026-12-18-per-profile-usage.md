# Per-profile usage and the pruning alert Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Tag every session with the profile it ran under, show usage per profile, and warn per profile when too much of its prompt goes to unused things.

**Architecture:** A harn-generated plugin in each profile appends session ids to `<state>/sessions/<profile>.jsonl`. `usage::read` assigns every tool call to an owner (a profile or "other") in one pass. The token estimate moves from the TUI into `harnesser-opencode::estimate`, so the TUI, `harn launch` and `harn usage` compute the same unused share.

**Tech Stack:** Rust workspace (core, harness-opencode, tui, app), rusqlite (read-only), ratatui, a plain ES module plugin for OpenCode.

**Spec:** `docs/superpowers/specs/2026-12-18-per-profile-usage-design.md`

## Global Constraints

- harn never writes to OpenCode's database; it opens it read-only, as `usage::open` does today.
- The plugin never throws, never awaits anything slow, and writes one line per session per process.
- harn's own runs set `HARNESSER_NO_TAG=1`: `context.rs`, `verify.rs`, `preview.rs`, `app/src/eval.rs`.
- Default threshold 5 (%). `alert_percent: 0` turns the alert off. Window 30 days, or since the first tag when shorter. Ready after 7 days since the first tag and 10 tagged top-level sessions in the window.
- New profile fields are written only when set: profiles without them serialize byte-identical to today.
- Every change in this worktree (`~/Lab/worktrees/harnesser/profile-usage`). Gate: `make check` (fmt, clippy `-D warnings`, tests).

## Review Focus

- A session continued under a second profile: calls after the second tag belong to the second profile only. Test in Task 3.
- A subagent session whose first step has not run yet: its calls inherit the parent's owner. Test in Task 3.
- A profile renamed or deleted after tagging: tag file follows or goes to backup, and old ids leave no orphan owner. Test in Task 1.
- A tag file with a broken or half-written last line (two processes, a crash): the rest still loads. Test in Task 3.
- A profile never measured, or with no tags: no alert, no panic, TUI shows the collecting note only when tagging has started. Tests in Tasks 5 and 6.

---

### Task 1: Profile prefs and tag files follow the profile

**Files:**
- Modify: `crates/core/src/domain.rs` (Profile)
- Modify: `crates/core/src/lib.rs` (`rename_profile`, `delete_profile`)
- Test: same files' `#[cfg(test)]` modules

**Interfaces:**
- Produces: `pub struct UsagePrefs { pub alert_percent: Option<u8>, pub keep: BTreeSet<String> }` (`Default`, serde `default`, `deny_unknown_fields`); `Profile.usage: UsagePrefs` with `#[serde(default, skip_serializing_if = "UsagePrefs::is_default")]`; `impl UsagePrefs { pub fn is_default(&self) -> bool; pub fn threshold(&self) -> u8 /* alert_percent.unwrap_or(5) */ }`.
- Produces: tag file path rule `<state_dir>/sessions/<profile>.jsonl`.

- [ ] **Step 1: Failing tests**
  - `profile_without_usage_round_trips_unchanged`: parse `{"description":"x","harness":"opencode"}`, serialize, assert no `"usage"` key.
  - `usage_prefs_parse_and_default`: `{"usage":{"keep":["a"]}}` gives `threshold() == 5`, `keep == {"a"}`; `{"usage":{"alert_percent":0}}` gives `threshold() == 0`.
  - `rename_moves_session_tags` / `delete_backs_up_session_tags`: write `sessions/a.jsonl`, rename `a`→`b`, assert `sessions/b.jsonl` exists and `a.jsonl` does not; delete `b`, assert a `*-b.sessions.jsonl` file in `removed/profiles`.
- [ ] **Step 2:** `cargo test -p harnesser-core` fails.
- [ ] **Step 3:** Add the types; in `rename_profile` and `delete_profile` move `sessions/<id>.jsonl` next to where `context/<id>.json` moves (same `let _ =` best-effort style).
- [ ] **Step 4:** `cargo test -p harnesser-core` passes.
- [ ] **Step 5:** Commit `feat(core): per-profile usage prefs; session tags follow the profile`.

### Task 2: The tagging plugin

**Files:**
- Create: `crates/harness-opencode/src/tags.rs` (plugin text, loading tags)
- Modify: `crates/core/src/ports.rs` (Harness trait), `crates/core/src/lib.rs` (`plan_for`)
- Modify: `crates/harness-opencode/src/lib.rs` (impl), `context.rs`, `verify.rs`, `preview.rs`, `crates/app/src/eval.rs` (env)

**Interfaces:**
- Produces: trait method `fn tag_sessions(&self, plan: &mut Plan, profile: &str, state_dir: &Path) {}` (default no-op) on `Harness`, called by `Core::plan_for` right after `plan.profile_id` is set.
- Produces: `pub const PLUGIN_FILE: &str = "zz-harn-session.mjs"`; `pub fn plugin(profile: &str, file: &Path) -> String` returning the module text; OpenCode's `tag_sessions` pushes `FilePlan { path: plan.dest.join("plugins").join(PLUGIN_FILE), contents }` with `file = state_dir/sessions/<profile>.jsonl`.

- [ ] **Step 1: Failing tests** in `tags.rs`:
  - `plugin_names_its_profile_and_file`: text contains the JSON-escaped profile and path, `HARNESSER_NO_TAG`, `sessionID`, and `appendFileSync`.
  - `plugin_appends_once_and_respects_no_tag` (skipped when `node` is not on PATH): write the plugin to a temp dir, run `node --input-type=module` with a small driver that calls `setup` with a fake `ctx.session.hook` and fires the hook twice for `s1` and once for `s2`; assert the file has two lines with `session` and numeric `at`. Run again with `HARNESSER_NO_TAG=1`: no file.
  - In `core` tests (FakeHarness keeps the default no-op): plans still build.
- [ ] **Step 2:** tests fail.
- [ ] **Step 3:** Plugin shape, matching how caveman and ponytail register:

```js
import fs from 'node:fs'
import path from 'node:path'
const PROFILE = <json>, FILE = <json>
const seen = new Set()
export default {
  id: 'harnesser-session-tag',
  async setup(ctx) {
    if (process.env.HARNESSER_NO_TAG) return
    await ctx.session.hook('context', (event) => {
      try {
        const id = event?.sessionID
        if (!id || seen.has(id)) return
        seen.add(id)
        fs.mkdirSync(path.dirname(FILE), { recursive: true })
        fs.appendFileSync(FILE, JSON.stringify({ session: id, at: Math.floor(Date.now() / 1000) }) + '\n')
      } catch {}
    })
  },
}
```

  Set `HARNESSER_NO_TAG=1` on the OpenCode command in the four run sites. The plugin must not be listed by `scan` (it is written into the generated dir, never the catalog) and must not appear in `plugin_skills`.
- [ ] **Step 4:** `cargo test -p harnesser-opencode -p harnesser-core` passes; `harn plan lean` in a temp HOME lists `plugins/zz-harn-session.mjs`.
- [ ] **Step 5:** Commit `feat: tag each session with the profile it ran under`.

### Task 3: Usage by owner

**Files:**
- Modify: `crates/harness-opencode/src/tags.rs`, `crates/harness-opencode/src/usage.rs`

**Interfaces:**
- Produces: `pub struct Tags(HashMap<String, Vec<(u64, String)>>)` (session → sorted `(at, profile)`), `pub fn load(state_dir: &Path) -> Tags` (reads every `sessions/*.jsonl`, skips bad lines), `impl Tags { pub fn first(&self, profile: &str) -> Option<u64> }`.
- Produces: `pub enum Owner { Profile(String), Other }`; `pub struct Owned { pub all: Usage, pub profiles: BTreeMap<String, ProfileUsage>, pub other: Usage }`; `pub struct ProfileUsage { pub usage: Usage, pub first_tag: u64, pub sessions: u64 /* tagged top-level sessions in window */ }`.
- Produces: `pub fn read_owned(database: &Path, days: u64, now: u64, tags: &Tags) -> Result<Owned>`. Keep `read` as `read_owned(..).all` for callers that want everything.
- Ownership: a call at time `t` in session `s` belongs to the profile of the latest tag of `s` at or before `t`; with none, to the owner of `s`'s parent at `t` (walk `session_v2.parent_id`, loaded once into a map); else `Other`. Each `ProfileUsage.usage.days` = `min(days, ceil((now - first_tag)/DAY))`.

- [ ] **Step 1: Failing tests** in `usage.rs`, extending the existing fixture (add `parent_id` to the `session_v2` test table):
  - `calls_go_to_the_profile_running_at_the_time`: session `a` tagged `lean` at T, `slim` at T+100; calls at T+50 and T+150 count once each under `lean` and `slim`.
  - `subagents_inherit_their_parent`: child `c` (parent `a`, no tag) calls at T+50 count for `lean`.
  - `untagged_sessions_are_other`; `all` equals today's `read` result.
  - `profile_window_starts_at_its_first_tag`: first tag 3 days ago gives `days == 3`; `sessions` counts only top-level tagged sessions.
  - In `tags.rs`: `broken_lines_are_skipped` (a file ending in `{"session":"x"` loads its good lines).
- [ ] **Step 2:** tests fail.
- [ ] **Step 3:** Implement in the existing row loop: compute the owner per row, then add to `all` and to the owner's tallies.
- [ ] **Step 4:** `cargo test -p harnesser-opencode` passes.
- [ ] **Step 5:** Commit `feat(usage): count calls per profile`.

### Task 4: Move the estimate out of the TUI

**Files:**
- Create: `crates/harness-opencode/src/estimate.rs`
- Modify: `crates/tui/src/model.rs`, `crates/tui/src/lib.rs` (callers only)

**Interfaces:**
- Produces, moved without behavior change: `pub type PluginSkills = HashMap<String, (Vec<String>, u64)>`; `entry_tokens`, `skill_weight(item, profile) -> u64`, `split(&Measurement) -> [f64; 5]`, segment constants `HARNESS INSTRUCTIONS MCP SKILLS OTHER`, `plugin_dir(&Item) -> Option<PathBuf>`, `plugin_skills(&Profile, &Inventory) -> PluginSkills`, `pub struct Weight { segments, estimated, change }` with `total()`.
- Produces: `pub fn weigh(measured: &Measurement, before: &Disabled, profile: &Profile, inventory: &Inventory, skills: &PluginSkills, mcp: Option<u64>) -> Weight`; `pub fn mcp_weight<'a>(runs: impl Iterator<Item = (&'a Measurement, &'a Disabled, &'a Inventory)>) -> Option<u64>`; `pub fn weight(item, profile, skills, mcp) -> Option<u64>`; `pub fn calls(item: &Item, usage: &Usage, inventory: &Inventory, skills: &PluginSkills) -> Option<Count>` (today's `App::used` body).
- TUI's `App::weigh`, `weight`, `measure_mcp`, `used` become thin wrappers.

- [ ] **Step 1:** Move the code; move the unit tests that cover it with it.
- [ ] **Step 2:** `make check`: all existing TUI tests pass unchanged (this is the test for a pure move).
- [ ] **Step 3:** Commit `refactor: share the token estimate between TUI and CLI`.

### Task 5: The alert, CLI side

**Files:**
- Create: `crates/harness-opencode/src/prune.rs`
- Modify: `crates/app/src/main.rs` (`handle_usage`, `launch`, help text)

**Interfaces:**
- Consumes: Tasks 1, 3, 4.
- Produces: `pub struct Prune { pub threshold: u8, pub share: f64 /* percent */, pub tokens: u64, pub days: u64, pub ready: bool, pub collected_days: u64, pub items: Vec<(Item, u64)> }`; `pub fn prune(profile: &Profile, inventory: &Inventory, skills: &PluginSkills, mcp: Option<u64>, total: u64, own: &ProfileUsage, now: u64) -> Prune`; `impl Prune { pub fn fires(&self) -> bool /* ready && threshold > 0 && share > threshold */ }`.
- Unused item: on in `profile`, kind Skill, Mcp or Plugin (plugin = its skills' tokens), `calls(..)` is `Some` with 0 calls, id not in `profile.usage.keep`. `ready` = `now - first_tag >= 7 days && own.sessions >= 10`.
- Produces: `pub fn alert_for(core: &Core, id: &str, now: u64) -> Result<Option<Prune>>` in `prune.rs`, using the saved profile, `context::load`, `tags::load`, `usage::read_owned`; `None` when unmeasured or untagged.

- [ ] **Step 1: Failing tests** in `prune.rs`, built from in-memory `Usage`/`Inventory`:
  - `unused_share_counts_cost_not_items`: one unused 500-token skill in a 5,000 total → `share == 10.0`, fires at 5.
  - `kept_and_off_items_never_count`.
  - `not_ready_before_seven_days_or_ten_sessions` (each condition separately).
  - `zero_turns_it_off`.
  - In `app`: `harn usage --profile x --alert 8` writes `"usage": {"alert_percent": 8}` and nothing else changes in the file.
- [ ] **Step 2:** tests fail.
- [ ] **Step 3:** Implement. `harn usage --profile <id>` prints the profile's counts, then the share line and its items, or "collecting, N of 7 days". `--alert <n>` (0–100) saves the profile. `harn launch`, after resolving the id: when `alert_for` fires, one stderr line such as `harn: 11% of lean's prompt goes to things not used in 12 days. Run harn, then U.`; errors from `alert_for` are ignored.
- [ ] **Step 4:** `make check` passes; in a temp HOME with a fixture DB, `harn launch` with a stub OpenCode prints the line once and still launches.
- [ ] **Step 5:** Commit `feat: warn per profile when unused things fill the prompt`.

### Task 6: The TUI

**Files:**
- Modify: `crates/tui/src/{lib,job,model,view,input,popup}.rs`, `crates/tui/src/tests.rs`

**Interfaces:**
- Consumes: Tasks 3–5.
- App holds `owned: Option<Result<Owned, String>>` and `scope: Scope` (`Profile`, `All`, `Other`) for the Usage section only; `used()`, `U`, the `used` column and item details always use the open profile's `ProfileUsage`.
- Keys: `A` in the Usage section cycles this profile → all → other; `K` on a skill row adds or removes it from `profile.usage.keep` (working copy; counts in `changes()`).

- [ ] **Step 1: Failing tests** (extend `with_usage` to build an `Owned`):
  - `used_counts_belong_to_the_open_profile`: a skill used only under `beta` shows 0 in `alpha`.
  - `usage_section_switches_scope_with_a`: header reads `this profile`, `all profiles`, `other`.
  - `header_warns_when_the_profile_should_be_pruned`: ready `Prune` above threshold → header contains `U prunes`; not ready with tags → `collecting, 3 of 7 days`; no tags → neither.
  - `k_keeps_a_skill_and_u_skips_it`: after `K`, `U` does not list it and `changes("alpha") == 1`; `s` writes it.
  - Fuzz test: add `A` and `K` to its key list.
- [ ] **Step 2:** tests fail.
- [ ] **Step 3:** Read `Owned` in the background job (reload after launch and on `m`). Header line from `prune()`, in the warn color, in place of the "lighter than" note when both do not fit (`view.rs:482`). Details of a kept skill: "Kept: not counted as unused." Help popup gains `A` and `K`.
- [ ] **Step 4:** `make check` passes; tmux check at 140×40 and 80×24 against the demo HOME.
- [ ] **Step 5:** Commit `feat(tui): usage and pruning per profile`.

### Task 7: Docs and release notes

**Files:**
- Modify: `docs/usage.md` (Usage section, CLI table), `README.md` (one line), `docs/profiles.md` (the `usage` field)

- [ ] **Step 1:** Document: per-profile counts start when this version tags sessions; untagged history shows under "other"; `A`, `K`, `--alert`, `--profile`; update harn on every machine before setting `usage` in a profile (older versions reject unknown fields). No em dashes in README.
- [ ] **Step 2:** `make check`; commit `docs: per-profile usage and the pruning alert`.
