# Profiles-First TUI Redesign — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Rebuild the `harn` TUI around profiles-as-tabs: digits 1–9 switch the profile on screen, kinds cycle with Tab, status-palette HUD throughout.

**Architecture:** Rewrite the render/key layer in `crates/tui/src/lib.rs` (single-file house style). Core, CLI, plugin, eval untouched. Overlays (source, harness, palette, themes, doctor, warnings, confirms) keep their logic; only layout-adjacent code changes.

**Tech Stack:** Rust, Ratatui 0.29, crossterm.

**Spec:** `docs/superpowers/specs/2026-12-14-tui-redesign-design.md`

## Global Constraints

- No commits: the owner says when to commit and push; the implementer never runs `git commit`.
- No version bump: stays `0.2.1`.
- No new dependencies. Ratatui 0.29 APIs only.
- Existing behavior preserved: dirty→save, backup-first removal, live toggles, `l` launch, `E` editor suspend, mouse click/wheel, warnings/doctor.
- Every task ends with `cargo test --offline -p harnesser-tui` passing; final task runs `make check` and `make install`.
- Keep helpers: `switch_profile_to(usize) -> Result<()>`, `items() -> Vec<&Item>`, `inventory.count(ItemKind)`, `running_for(&str) -> Result<Option<RunningState>>`, `open_new_profile/open_rename_profile/open_delete_profile`, `profile_hits: Vec<(u16, u16, usize)>`, `action_hits`, `tab_hits`, `harness_*` fields.

## Review Focus

1. Digits typed while `Mode::Filter` must land in the filter, never switch profile. Test: `digits_go_to_filter_not_profiles` (Task 1).
2. Digit beyond profile count (e.g. `7` with 3 profiles) does nothing and does not clear the filter. Test: `digit_beyond_profiles_is_noop` (Task 1).
3. Deleting/renaming the running profile: tab row loses/renames the `●run` dot without panic; viewed profile falls back like `reload()` does. Test: `running_profile_renamed_tab_follows` (Task 4).
4. Many profiles on an 80×24 terminal: tab row clips, no panic, first profiles remain hit-testable. Test: `many_profiles_render_80x24` (Task 4).
5. Launching an already-running profile is not blocked and shows a status hint. Test: `launch_running_profile_hints` (Task 5).

---

### Task 1: Profile tabs row + digit keys

**Files:**
- Modify: `crates/tui/src/lib.rs` — `render()` header block, `handle()` key match, `handle_mouse()` header clicks.

**Interfaces:**
- Consumes: `switch_profile_to`, `running_for`, `profiles: Vec<ProfileSummary>`, `profile_hits`.
- Produces: header row A renders profile chips `NN id ●run` with `+new` at the end; `profile_hits` maps chip x-ranges to profile index; digits `1`–`9`, `p`, `P` switch; Tab/BackTab cycle kinds (Task 2 hooks in here).

- [ ] **Step 1: Failing tests** — add to `mod tests`:
  - `digits_switch_profile`: 2 profiles, `handle(Char('2'))` → `profile_id == "other"`.
  - `p_p_cycle_profiles`: 2 profiles; `p` → other; `P` → default.
  - `digits_go_to_filter_not_profiles`: set `mode = Mode::Filter`; `handle(Char('1'))` → `filter == "1"`, `profile_id` unchanged.
  - `digit_beyond_profiles_is_noop`: 2 profiles; `handle(Char('7'))` → profile unchanged.
- [ ] **Step 2: Run** `cargo test --offline -p harnesser-tui` — new tests FAIL (old digit arm still maps to kinds).
- [ ] **Step 3: Implement** — in `handle()` replace the `'1'..='6'` arm with `'1'..='9'` → `switch_profile_to(index)` when `index < profiles.len()`, else no-op; add `'P'` arm (prev via `saturating_sub` wrap or saturating); keep `p` as next. In `render()` header: row A left = `◢ harn {version} //` + per-profile chip (`{:02}` index, id, ` ●run` suffix when `running_for` is Some) + `+new` chip (hit = `open_new_profile`); row A right (separate right-aligned Paragraph) = `● running · pid N` / `○ stopped` + saved/dirty + `⚠ n` (existing chips minus profile/kind chip).
- [ ] **Step 4: Run** — all four tests PASS, existing suite still PASS.
- [ ] **Step 5: Mouse** — header row A is `self.profile_hits` region: click chip → `switch_profile_to`; click `+new` → `open_new_profile()`. Replace the old strip-row click block (`mouse.row == self.profile_list.y`) with row A (`self.header_tabs` Rect field, new). Keep list/strip/other clicks unchanged.

### Task 2: Kinds cycle with Tab, drop kind digits

**Files:**
- Modify: `crates/tui/src/lib.rs` — key match, kind tab row render.

**Interfaces:**
- Produces: `KeyCode::Tab` → next kind, `BackTab` → previous kind (with `selected = 0`, `list_offset = 0`); kind tabs render as `NN LABEL n` with digits as ordinal *labels only* (dim grey when count 0, same as current).

- [ ] **Step 1: Failing test** `tab_cycles_kinds`: render, `handle(KeyCode::Tab)` → `category == 1`; `handle(BackTab)` → back to 0; wrap-around at last kind → 0.
- [ ] **Step 2: Run** — FAIL.
- [ ] **Step 3: Implement** — add Tab/BackTab arms in `handle()`; confirm no `Char('1'..='6')` kind arm remains (Task 1 replaced it).
- [ ] **Step 4: Run** — PASS.

### Task 3: Profile info bar

**Files:**
- Modify: `crates/tui/src/lib.rs` — layout second row.

**Interfaces:**
- Consumes: `profile.description`, `inventory.warnings.len()`, `dirty`.
- Produces: row B under the tabs row: `description` (muted) + right side `n new copy · r rename · X delete · E edit JSON`; `dirty` shown in header right as `● unsaved` / `saved` (already exists — keep).

- [ ] **Step 1: Implement** — replace the current second header line: left = description (or `no description`), right = the four action hints. Keep the current `MATCH`/query row (Task 4 keeps it).
- [ ] **Step 2: Run** — `renders_browser_after_profile_choice` style assertions still pass; add `info_bar_shows_description`.

### Task 4: Robustness of the tab row

**Files:**
- Modify: `crates/tui/src/lib.rs` — `delete_profile()`, `reload()`.

- [ ] **Step 1: Failing tests** `running_profile_renamed_tab_follows`, `many_profiles_render_80x24` (12 profiles at 80×24, `render` must not panic; first two chips hit-testable).
- [ ] **Step 2: Run** — FAIL or panic.
- [ ] **Step 3: Implement** — after rename/delete call `reload()` (already does); ensure `profile_cursor` clamps and header right falls back to `○ stopped` when `running_for` errors. Tab row renders `min(n, width)` chips via existing `tab_hits` clipping pattern.
- [ ] **Step 4: Run** — PASS.

### Task 5: Launch hint + footer wording

**Files:**
- Modify: `crates/tui/src/lib.rs` — footer default branch, launch path.

- [ ] **Step 1: Failing test** `launch_running_profile_hints`: fake a running state (set `core` running map via a started profile in tests is not possible with FakeHarness — instead unit-test the helper `launch_hint(running: bool) -> &str` returning `"already running · pid N"`/`""`).
- [ ] **Step 2: Implement** — footer: `Space toggle  e edit  v view  x remove │ 1-9 profile  p cycle  / search  l launch  : commands  q quit`; on `Action::Launch` when `running_for(viewed)` is Some, set status hint instead of relaunching silently (still allowed to proceed per spec — hint only).
- [ ] **Step 3: Run** — PASS.

### Task 6: Narrow layout + final pass

**Files:**
- Modify: `crates/tui/src/lib.rs` — body split.

- [ ] **Step 1: Failing test** `narrow_stack_panes`: render at 80×24 → detail pane renders *below* the list (assert a DETAILS title y > list y); at 120×35 → side-by-side.
- [ ] **Step 2: Implement** — body split: `width >= 100` → horizontal 46/54 (current), else vertical `Min(8)/Min(6)`; `layout.list` set from whichever holds the list.
- [ ] **Step 3: Full suite** — `cargo test --offline -p harnesser-tui`, then `make check`, fix fallout, update `README.md` key table and the `?` help modal to the new keys (digits=profiles, Tab=kinds, p/P cycle).
- [ ] **Step 4: Install** — `make install`; report. **No commit** — the owner commits.
