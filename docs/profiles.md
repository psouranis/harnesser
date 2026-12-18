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

Local plugin ids are portable names (their plugin directory or file name),
not absolute catalog paths. Profiles that still list an old absolute plugin
path under `disabled.plugins` keep working; harn matches the legacy path to
the current plugin item. Overlay assets listed under `disabled` are disabled
for that profile like catalog assets.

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

## Profile overlays

Each profile can have a private overlay under `~/.harnesser/profiles/<id>/`:

```text
manifest.json          tracked entries, sources, versions, hashes
plugins/<name>/        profile-local plugin code
agents/<id>.md         add or shadow an agent
commands/<id>.md       add or shadow a command
skills/<id>/           add or shadow a skill
AGENTS.md              profile instructions (replaces catalog copy)
mcp.json               profile-local MCP server definitions
opencode.json(c)       partial config patch merged over catalog config
cli.json, tui.json     partial UI config patches
```

Overlay entries resolve after the global catalog and before the typed profile
JSON fields. An overlay asset with the same kind and id as a catalog asset
shadows the catalog asset for that profile only. Overlay-only assets are
visible only in that profile and are never copied to another profile.

Install into one profile:

```sh
harn install plugin ./plugins/caveman --profile minimal
harn install plugin github:owner/repo#main --profile minimal --name repo
harn install agent coder --profile minimal --from-catalog
harn install agent ./reviewer.md --profile minimal --name reviewer
harn install command ./check.md --profile minimal
harn install skill ./my-skill --profile minimal
harn install instructions ./AGENTS.md --profile minimal
harn install mcp demo --profile minimal --from ./server.json
harn install config opencode.jsonc ./patch.jsonc --profile minimal
```

`--from-catalog` copies a catalog asset into the overlay so it can be
customized for one profile. `--replace` overwrites an existing overlay entry;
it is also required when a named asset would shadow a catalog asset unless
`--from-catalog` is used. Instructions and config patches layer by design and
do not need `--replace` on first install. Git/npm plugin specs are fetched with
the same mechanism as catalog plugins; origin, original spec, version, and
content hash are recorded in `manifest.json`.

Inspect and maintain overlays:

```sh
harn overlay list --profile minimal
harn overlay path --profile minimal
harn update --profile minimal
harn update --profile minimal plugin caveman
harn remove plugin caveman --profile minimal --yes
harn remove instructions --profile minimal --yes
```

Config patch merge rules:

- Objects merge recursively.
- `plugins` and `plugin` arrays combine and deduplicate by resolved plugin
  name.
- `permissions` and `policies` arrays append overlay entries after catalog
  entries; harn-managed hard denies still apply afterwards.
- Other arrays replace the catalog value.
- `mcp.json` servers merge into `mcp.servers`.
- Overlay `AGENTS.md` replaces the catalog `AGENTS.md` copy for that profile.

Profile clone copies the overlay, rename moves the profile JSON, sidecar
extras, overlay, and generated directory together, and delete moves the
overlay into the removed backup. `harn doctor` validates manifests, missing
overlay files, unrecorded files, config patches, and plugin/MCP JSON.

## How a profile is applied

- Agents and commands are removed by omitting their copied files from the
  generated configuration directory.
- Built-in and custom agents also get `agents.<id>.disabled` in
  `overrides.json`, which blocks project-level definitions too.
- Skills, plugins, MCP servers, and built-in tools get hard `deny` policies.
- Plugin entries filtered out by the profile are also removed from the
  generated `plugin` / `plugins` arrays, so a relative spec cannot point at a
  file the profile does not include.
- Profile-overlay plugins are copied into the generated `plugins/` directory
  and injected into that profile's generated config; overlay agents, commands,
  and skills replace or add to catalog copies.
- Overlay config patches are merged into the generated `opencode.json`,
  `cli.json`, and `tui.json`; overlay `mcp.json` merges into `mcp.servers`.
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

## Usage alert

```json
{ "usage": { "alert_percent": 8, "keep": ["brainstorming"] } }
```

`alert_percent` is how much of the prompt may go to unused skills, MCP servers
and plugin skills before harn warns (default 5, 0 turns it off). `keep` lists
skills started by hand with `/`; they never count as unused. Set them with
`harn usage --profile <id> --alert <n>` and `K` in the TUI. Update harn on
every machine that reads the profile first: older versions refuse fields they
do not know.

## Files

```
profiles/<id>.json              portable profile
~/.harnesser/profiles/<id>/     profile-local overlay + manifest.json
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

Profiles can disable any catalog asset. Remove a catalog plugin or MCP server
with:

```sh
harn remove plugin <id> --yes
harn remove mcp <id> --yes
```

The adapter moves local plugin files or symlinks into
`~/.local/state/harnesser/removed/<timestamp>-<kind>-<id>/assets/`, backs up
the edited config under `config/`, and writes `manifest.json`. Package plugins
and MCP entries are removed from the machine-local `opencode.jsonc`; shared
symlinked configs are refused.

To remove only a profile overlay entry, add `--profile <id>`:

```sh
harn remove plugin <id> --profile minimal --yes
harn remove agent <id> --profile minimal --yes
harn remove command <id> --profile minimal --yes
harn remove skill <id> --profile minimal --yes
harn remove mcp <id> --profile minimal --yes
harn remove instructions --profile minimal --yes
harn remove config opencode.jsonc --profile minimal --yes
```

Overlay removals move the backing file into a profile-scoped backup under
`~/.local/state/harnesser/removed/`, update `manifest.json`, clear matching
disabled state, and leave the global catalog untouched. Nothing is permanently
deleted.
