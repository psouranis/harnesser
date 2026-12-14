# OpenCode-like TUI design

Date: 2026-12-13
Status: proposed

## Intent

Make the standalone `harnesser` panel feel like OpenCode: tabs, visible focus,
a persistent command surface, and themes. Reduce the number of commands a user
must remember. Keep the Rust core, profile formats, and OpenCode plugin
contract unchanged.

## Goals

- One obvious path: choose a tab, choose an item, act.
- At most five visible shortcuts in the footer.
- Every action is discoverable from the UI, not only from `?`.
- Keyboard first; mouse optional later.
- Themes use only open-source palettes.

## Non-goals

- No runtime proxy.
- No live profile switching; toggles remain live, profile swap is relaunch.
- No per-tool permission matrix.
- No mouse in phase 1.
- No form-based profile creation; edit JSON with `$EDITOR`.

## Chosen direction

OpenCode-like tabs plus focus zones and an action bar. Alternatives considered:

- Guided dashboard: cards and numbered steps. Easier first run, slower daily use.
- Minimal polish: keep three panes, add palette/themes. Least work, but still
  asks the user to learn the old layout.

## Layout

```
┌ harnesser ─ default ● running ─────────────── catppuccin ┐
│ Agents 12 │ Commands 9 │ Skills 26 │ Plugins 10 │ MCP 1 │
├──────────────────────────┬───────────────────────────────┤
│ ● architect              │ architect                     │
│ ● auditor                │ agent · global · enabled      │
│ ○ coder                  │ Local-model implementer…      │
│ ● planner                │                               │
│                          │ path …                        │
├──────────────────────────┴───────────────────────────────┤
│ [Space Toggle] [e Edit] [v View] [x Remove]              │
│ ↑↓ move  Tab zone  Space toggle  / search  : commands  q │
│ Ready                                                    │
└──────────────────────────────────────────────────────────┘
```

- Tabs replace the category sidebar. Counts are visible.
- Body: item list left, details right.
- Action bar: contextual buttons, disabled when unavailable.
- Footer: one shortcut line plus status.
- Tabs and Action bar are focus zones with visible focus.

## Navigation

One focus: the item list. Tabs are switched directly.

- `Tab` / `Shift+Tab`: next / previous kind.
- `←/→`: next / previous kind.
- `↑/↓`: move item.
- `Space` / `Enter`: toggle.
- `e`, `v`, `x`: contextual actions, also shown in the action bar.
- `Esc`: clear search or close a modal.

The action bar is a visible shortcut legend, not a second focus zone. Direct
shortcuts remain: `Space`, `e`, `v`, `s`, `l`, `x`, `p`, `d`, `t`, `q`.

## Global search

- `/` opens a search line.
- Search spans every kind; results show `kind · name · source`.
- `Enter` opens the result and switches to its tab.
- `Esc` clears and restores the previous tab.

## Command palette

- `:` opens a filterable list of actions: toggle, edit, view, save, launch,
  profile, doctor, theme, remove, help, quit.
- Typing filters. `↑/↓` select. `Enter` runs. `Esc` closes.
- Actions unavailable for the selection are omitted.

## Item actions

- `Space` toggles enabled/disabled.
- `e` edits the selected file, directory, or the machine-local config for a
  pathless plugin/MCP.
- `v` opens the read-only source viewer.
- `x` removes plugins and MCP servers with backup and confirmation.
- Every action appears in the Action bar and the command palette.

## Themes

- Built-in open-source themes: Catppuccin, Dracula, Nord, Gruvbox, Tokyo Night,
  Rosé Pine, One Dark, Solarized, Everforest, Kanagawa.
- Theme picker inside the palette; saved in `~/.config/harnesser/config.json`.
- The OpenCode panel keeps OpenCode's own theme.

## Visual system

- Semantic tokens: background, panel, text, muted, accent, border, danger,
  warning.
- Dark-first; Catppuccin Latte is the light option.
- Accent for focus and enabled state; muted for disabled; symbols plus text,
  never color alone.
- Borders dim; active zone border accent.
- Empty states explain the next action.
- No emoji as icons.

## Components

- `tui::theme` — palettes, load/save.
- `tui::app` — zones, selection, modals, palette.
- `tui::ui` — header, tabs, list, details, action bar, footer, modals.
- Core and adapter unchanged.

## Phases

1. Tabs, focus zones, action bar, one-line footer.
2. Global search + command palette.
3. Themes + picker.
4. Mouse support and polish, only after keyboard flow is solid.

## Verification

- `TestBackend` renders for each tab, focus zone, palette, theme picker, source
  viewer, remove confirmation, and empty state.
- Key-transition tests for Tab, Enter, Esc, search, palette.
- `make check`, `bun test`, `bun build`.
- Manual smoke in an 80×24 terminal and a 120×40 terminal.

## Risks

- Tab/Enter semantics can conflict with existing direct shortcuts. Keep direct
  shortcuts as aliases and document them in `?`.
- Global search needs cross-kind result rendering; keep it read-only.
- Mouse support is deferred; it must not change the keyboard model.
