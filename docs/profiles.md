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
  },
  "settings": {
    "model": "local/qwen4",
    "tool_output": { "max_lines": 1200 },
    "automations": false
  },
  "agents": {
    "coder": { "model": "local/qwen4#think", "steps": 12 }
  }
}
```

## Semantics

Everything installed is enabled. Only ids in `disabled` are off. New assets
default on. Unknown ids stay in the file so an asset that returns stays off;
`harn doctor` reports them.

`harness` defaults to `opencode`.

## Permissions

OpenCode V2 permissions are ordered rules; the last matching rule wins. Add
per-profile rules (appended after the shared OpenCode config) under
`permissions`:

```json
{
  "permissions": [
    { "action": "shell", "resource": "*", "effect": "ask" },
    { "action": "shell", "resource": "git status *", "effect": "allow" },
    { "action": "edit", "resource": "*", "effect": "allow" }
  ]
}
```

`effect` is `allow`, `ask`, or `deny`. Wildcard rules bound an action while
more specific rules after them keep their exceptions. Because the profile
rules come after the shared config, they can override its permission rules;
hard deny `policies` still apply and cannot be widened.

To block only GitHub pushes while keeping other shell commands allowed:

```json
{
  "permissions": [
    { "action": "shell", "resource": "*", "effect": "allow" },
    { "action": "shell", "resource": "git push *", "effect": "deny" }
  ]
}
```

In the TUI press `a` to open the permissions overlay. Each action has a
wildcard row plus a row for every specific resource rule:

- `Space` cycles the selected wildcard (`inherited → ask → deny → allow →
  inherited`) or specific rule (`allow → ask → deny → allow`).
- `a` adds a rule (action, resource pattern such as `git push *`, effect).
- `e` edits the selected rule; `x` deletes a specific rule or clears an
  action's rules from its wildcard row.
- `r` resets all profile rules, `s` saves.

From the CLI:

```sh
harn permissions default                      # list profile rules
harn permissions default set shell ask        # resource defaults to *
harn permissions default set shell allow "git status *"
harn permissions default set shell deny "git push *"
harn permissions default reset shell "git push *"   # delete one rule
harn permissions default reset shell                # delete the action's rules
harn permissions default reset                      # delete all profile rules
```

Setting or resetting applies immediately (live when the profile is running).

## Settings and agent overrides

`settings` is a map of OpenCode config overrides for this profile; any key
from the OpenCode config schema works (`model`, `default_agent`, `update`,
`share`, `automations`, `shell`, `tool_output`, `compaction`, `watcher`,
`formatter`, `lsp`, `snapshots`, `websearch`, `references`, ...). It is
written into the profile's `overrides.json`, layered over the catalog
`opencode.json(c)`. `policies`, `permissions`, and `agents` in `settings` are
merged with the profile's managed values; harn's deny policies still win.

`agents` maps an agent id to OpenCode agent config overrides
(`agents.<id>.*`): `model`, `steps`, `mode`, `hidden`, `color`,
`description`, `temperature`, `top_p`, `permissions`, etc. Disabled agents
keep `disabled: true` in the merged override.

In the TUI:

- `S` opens profile settings: `↑↓` move, `Enter`/`e` edit JSON value
  (bare text becomes a string), `a` add a key (dot paths such as
  `tool_output.max_lines` allowed), `x` inherit/remove, `s` save.
- Select an agent and press `c` for its profile overrides: same keys, `a`
  adds any field, `x` removes; `e` still edits the agent Markdown source.
- `E` still opens the raw profile JSON in `$EDITOR`.

From the CLI:

```sh
harn settings lean                         # show profile config overrides
harn settings lean set update disable
harn settings lean set tool_output.max_lines 1200
harn settings lean reset tool_output.max_lines
harn settings lean reset --all
harn agents lean                           # show profile agent overrides
harn agents lean set coder steps 12
harn agents lean set coder model local/qwen4#think
harn agents lean reset coder steps
harn agents lean reset coder
```

Values are parsed as JSON when possible, otherwise as a string.

## Exact prompt for one agent

OpenCode assembles a different system prompt and tool set per agent. To see
exactly what one agent receives in a profile:

```sh
harn agent-prompt <profile> <agent>          # labelled system parts + tools
harn agent-prompt <profile> <agent> --raw    # system text only
harn agent-prompt <profile> <agent> --json   # structured capture
```

In the TUI select an Agent and press `v`; the prompt is captured from
OpenCode's own context hook with a temporary probe plugin in a throwaway
profile copy. The probe aborts the request before any provider call, so no
model runs, and shows the exact system parts plus tool definitions with
model/provider metadata.

## How a profile is applied

- Agents and commands are removed by omitting their copied files from the
  generated configuration directory.
- Built-in and custom agents also get `agents.<id>.disabled` in
  `overrides.json`, which blocks project-level definitions too.
- Skills, plugins, MCP servers, and built-in tools get hard `deny` policies.
- Plugin entries filtered out by the profile are also removed from the
  generated `plugin` / `plugins` arrays, so a relative spec cannot point at a
  file the profile does not include.
- Profile `permissions` are written to `overrides.json` after the shared
  config rules; deny `policies` remain hard denies.

## Live changes

Press `Space` in the TUI and save with `s`. If the profile is running, the TUI
switches to a live apply: it rewrites the managed files and policies and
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
generated profile at a copy of that directory; the profile stops following upstream updates
until `u` or another `i`. `harn doctor` warns when a pinned directory is
missing.

`short_skills` is different: it is a plain list of item ids, like `disabled`,
so it stays in the profile. Those skills are copied into the generated config
with a one-line catalog description (bodies and resources untouched); the
`lean` profile shortens every installed skill this way.

## Files

```
profiles/<id>.json              portable profile
~/.harnesser/opencode/<id>/
  opencode.json                 filtered shared settings
  cli.json, tui.json            terminal settings
  overrides.json                profile settings, agents, permissions + deny policies
  AGENTS.md                     aggregated instructions
  agents/, commands/, skills/, plugins/
```

The profile directory is a complete materialized copy of the enabled config
files, agents, commands, skills, and local plugin directories (no symlinks).
It is rebuilt from the profile and the catalog at `~/.harnesser/catalog/` on
apply/launch, so edits inside it are overwritten. Credentials stay in their
original files.

## Catalog and plugins

`~/.harnesser/catalog/` is the OpenCode source for every profile: base config
files (`opencode.json(c)`, `cli.json`, `tui.json`, `AGENTS.md`), `agents/`,
`commands/`, `skills/`, and `plugins/`. Seed it from an existing config dir
with `harn catalog import`. Local plugin directories, git specs
(`github:owner/repo#ref`, `git+https://...`) and npm specs are vendored into
`catalog/plugins/<name>` with `harn catalog add plugin <source>`; git/npm
sources are recorded in `catalog/manifest.json` and refreshed with `harn
catalog update`.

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
