# Profiles

A profile is a JSON file in `profiles/` named `<id>.json`. The id is the
filename: lowercase letters, digits, and hyphens.

```json
{
  "description": "Read-only review",
  "harness": "opencode",
  "disabled": {
    "agents": ["coder"],
    "commands": ["caveman"],
    "skills": ["ui-ux-pro-max"],
    "plugins": ["auto-router"],
    "mcps": ["claude-mem"],
    "tools": ["shell", "edit"]
  }
}
```

## Semantics

Everything installed is enabled. Only ids in `disabled` are off. New assets
default on. Unknown ids stay in the file so an asset that returns stays off;
`harn doctor` reports them.

`harness` defaults to `opencode`.

## How a profile is applied

- Agents and commands are removed by omitting their symlinks from the generated
  configuration directory.
- Built-in and custom agents also get `agents.<id>.disabled` in
  `overrides.json`, which blocks project-level definitions too.
- Skills, plugins, MCP servers, and built-in tools get hard `deny` policies.
- Plugin entries filtered out by the profile are also removed from the
  generated `plugin` / `plugins` arrays, so a relative spec cannot point at a
  file the profile does not include.
- Policies are deny-only. A profile cannot grant access.

## Live changes

Press `Space` in the TUI and save with `s`. If the profile is running, the TUI
switches to a live apply: it rewrites the managed links and policies and
OpenCode takes them at the next model step. With the profile stopped, save
rebuilds the generated directory from scratch.

A profile switch is not live: quit and run `harn launch <other> -- --continue`
to resume the session under the new profile.

## Inspecting and editing items

`v` shows a plugin's injected prompt (read from its pinned copy when one
exists) or the selected item's source. Directories list readable source files;
`[` and `]` switch files. Secret names and binary files are skipped. Built-in
tools have no local source; local MCP server scripts are detected from their
command path.

`e` edits the selected item: plugin code, item source, or the machine-local
config for a pathless plugin/MCP, in `$VISUAL`/`$EDITOR`.

## Pins (machine-local)

Pinned plugin copies (`i` to pin/update, `u` to unpin) never go into the
portable profile JSON: the pin stores absolute paths and the installed
version. Pins live in
`~/.local/state/harnesser/profile-extras/<id>.json`; the store merges them on
load and strips them on save, so renaming, deleting, or publishing a profile
does not leak paths. Pinning copies the installed plugin into
`~/.cache/harnesser/plugin-store/<profile>/<name>/<version>/` and points the
generated config at the copy; the profile stops following upstream updates
until `u` or another `i`. `harn doctor` warns when a pinned directory is
missing.

`short_skills` is different: it is a plain list of item ids, like `disabled`,
so it stays in the profile. Those skills are copied into the generated config
with a one-line catalog description (bodies and resources untouched); the
`lean` profile shortens every installed skill this way.

## Files

```
profiles/<id>.json              portable profile
~/.cache/harnesser/opencode/<id>/
  opencode.json                 filtered shared settings
  cli.json, tui.json            terminal settings
  overrides.json                deny policies + disabled agents
  AGENTS.md                     aggregated instructions
  agents/, commands/, skills/, plugins/
```

Symlinks point at the original files (or at the pinned plugin copy).
Credentials stay in their original files.

## Removing installed assets

Profiles only disable. To remove an installed plugin or MCP server, use:

```sh
harn remove plugin <id> --yes
harn remove mcp <id> --yes
```

The adapter moves local plugin files or symlinks into
`~/.local/state/harnesser/removed/<timestamp>-<kind>-<id>/assets/`, backs up
the edited config under `config/`, and writes `manifest.json`. Package plugins
and MCP entries are removed from the machine-local `opencode.jsonc`; shared
symlinked configs are refused. Nothing is permanently deleted.
