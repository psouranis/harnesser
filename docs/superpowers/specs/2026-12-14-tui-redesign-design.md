# Harnesser TUI redesign — profiles-first HUD

Date: 2026-12-14 · Status: awaiting approval · Approach chosen: A (profiles as tabs)

## Intent

The TUI's real job is switching profiles. Make that the primary interaction:
profiles are the top row of the screen, switchable with a digit keypress,
always visible, with run state. Everything else (capabilities) belongs to the
selected profile and lives below.

The visual language is the `status` palette: HUD text, one accent colour,
hairline rules, numbered tabs with counts, one query line, list + detail,
one footer of keys. No maze, no card pages, no per-profile dashboard.

## Goals

- Switch the profile you are looking at with `1`–`9` or a click, in one step.
- See at all times: every profile, its run state (● running / ○ stopped),
  which profile the screen is showing, and what would launch.
- One screen. Any capability is ≤ 2 keys from landing (`Tab` cycles kinds,
  `/` searches, `:` palette).
- Every key hinted on screen (footer + status line).

## Non-goals / anti-goals

- No profile cards page, no Overview page, no navigation maze.
- No new backend: core, CLI, plugin, eval stay untouched.
- No theme system changes; existing themes drive the colours.

## Layout (top to bottom)

```text
◢ HS 0.2.1 // 01 default ●run  ○ 02 read-only  ○ 03 eval   +new     ● running · saved · ⚠ 2
──────────────────────────────────────────────────────────────────────────────
default · Everything installed is enabled
 01 AGENTS 12   02 COMMANDS 9   03 SKILLS 26   … (Tab cycles, click selects)
▸ query…  / to search                                              MATCH 12/59
──────────────────────────────────────────────────────────────────────────────
// AGENTS ─────────────────────────────────── 12   │  DETAILS
 ▍ architect     user config                       │  architect · user config · enabled
   auditor       user config                       │  path · policy · description
──────────────────────────────────────────────────────────────────────────────
Space toggle  e edit  v view  x remove │ 1-9 profile  / search  l launch  : commands  q
profiles: file edits to items are live; switch regenerates on save
```

## Key decisions (mine, correctable)

- **Digits 1–9 = profiles.** The primary digit row belongs to the main job.
  `p`/`P` cycle next/previous as the keyboard path for any number of profiles;
  click works too. Beyond 9, the row scrolls horizontally.
- **Kinds lose digits.** `Tab`/`Shift-Tab` cycle kinds; click selects; the kind
  tabs keep counts and dim to hairline-grey when the count is 0.
- **Tab ≠ running.** The lit tab is the profile you are *looking at* (a draft).
  The running profile shows `●run` in the row. `l` launches the tab's profile.
  Switching the tab never kills a running instance.
- **Profile info bar** under the tabs row carries the selected profile's
  description, warning count, saved/dirty state, and profile actions
  (`n` new copy · `r` rename · `X` delete with backup · `E` edit JSON).
- **Query row always visible**, `MATCH n/m` right-aligned; `/` focuses,
  typing filters, Esc clears. (Carried over from the current build.)
- **List + detail two panes** at ≥ ~100 cols; detail collapses under the list
  on narrow terminals.
- **Existing overlays stay**: source viewer, harness view, palette, themes,
  doctor, warnings, confirms — restyled only where the layout requires.
- **Mouse**: click profile tab / kind tab / list row / footer actions;
  wheel scrolls source views. Unchanged from current build.
- **Launch**: `l` saves (if dirty), launches the tab's profile with the same
  isolated config dir as today, returns to the TUI when it exits. Launching a
  profile that is already running is not blocked; the TUI shows a status hint.
- **`E` edit JSON** keeps today's behaviour: suspend the TUI into `$EDITOR`,
  reload on return.

## Constraints

- Ratatui 0.29, crossterm; workspace unchanged; `harn` binary unchanged.
- Minimum terminal 80×24 must stay usable (profile row scrolls, detail hides).
- All existing behaviour preserved: backup-first removal, live toggles,
  dirty→save, doctor, warnings, harness view, eval CLI.

## What's left to the builder

- Exact column maths for the tabs row and hit-testing.
- Footer/status exact wording within the keys above.
- How the detail pane renders each item kind (reuse existing fields).
