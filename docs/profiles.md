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
- Built-in and custom agents also get `agents.<id>.disabled` in the override
  file, which blocks project-level definitions too.
- Skills, plugins, MCP servers, and built-in tools get hard `deny` policies.
- Override policies are deny-only. A profile cannot grant access.

## Live changes

Inside a managed session, `/profiles` opens the panel. Saving rewrites the
override file and symlinks; OpenCode applies them at the next model step.

A profile switch is not live: quit and run `harn launch <other> -- --continue`
to resume the session under the new profile.

## Source view

`v` in the standalone panel shows a read-only file browser for the selected
item. Directories list readable source files; `[` and `]` switch files. Secret
names and binary files are skipped. Built-in tools have no local source;
local MCP server scripts are detected from their command path. `e` opens the
selected path (or the machine-local config for a pathless plugin/MCP) in
`$VISUAL`/`$EDITOR`. In the `/profiles` panel, `e` and `v` open the path in the
editor.

## Files

```
profiles/<id>.json
~/.cache/harnesser/opencode/<id>/
  opencode.json         -> shared settings
  opencode.jsonc        -> machine-local settings
  cli.json, tui.json    -> terminal settings and TUI plugins
  overrides.json        -> deny policies + disabled agents
  agents/, commands/, skills/, plugins/
```

The generated directory contains symlinks, not copies. Credentials stay in
their original files.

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
