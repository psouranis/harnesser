# How to use harn

`harn` manages OpenCode profiles. A profile chooses which agents, commands,
skills, plugins, MCP servers, and built-in tools OpenCode sees, plus optional
OpenCode settings, agent overrides, and permission rules. Everything is
materialized from a machine-owned catalog into an isolated config directory.

## Install and update

Prebuilt binaries target Linux x86_64 and are statically linked. Building from
source needs Linux and Rust 1.80+ or newer.

Homebrew:

```sh
brew install psouranis/tap/harn
brew upgrade harn
```

The formula installs the binary plus example profiles in its `pkgshare`. If
`~/.config/harnesser/profiles` does not exist yet, copy them:
`cp -R "$(brew --prefix)/opt/harn/share/harn/profiles" ~/.config/harnesser/profiles`.

Shell installer:

```sh
curl -fsSL https://raw.githubusercontent.com/psouranis/harnesser/main/install.sh | sh
```

It downloads the latest GitHub Release tarball for Linux x86_64, verifies the
SHA-256 checksum, installs `harn` in `~/.local/bin`, and seeds
`~/.config/harnesser/profiles` only when that path does not exist. Re-run the
same command or use `harn upgrade` to update. Set `HARNESSER_VERSION=vX.Y.Z`
to pin a release or `HARNESSER_INSTALL_DIR=/path` to change the binary folder.

Update an installed binary with `harn upgrade`:

```sh
harn upgrade                  # install the latest GitHub Release
harn upgrade --check          # report current and latest versions
harn upgrade --version v0.2.0 # install a specific release tag
harn upgrade --force          # reinstall the current version
```

`harn upgrade` verifies the release SHA-256, checks that the downloaded binary
runs, and replaces the current executable atomically. Homebrew installs remain
managed by Homebrew; use `brew upgrade harn` there.

From a checkout:

```sh
git clone git@github.com:psouranis/harnesser.git
cd harnesser
make install
```

`make install` builds the release binary, installs `~/.local/bin/harn`, and
links `profiles/` into `~/.config/harnesser/profiles`. `make check` runs
formatting, clippy, and tests.

OpenCode itself must be installed and on `PATH`; set `HARNESSER_OPENCODE_BIN`
to point at a different binary. Model providers come from OpenCode's stored
logins and config.

## Quick start

```sh
harn                    # open the TUI
harn list               # list profiles
harn launch lean        # launch OpenCode with the lean profile
harn doctor             # check profiles, state, and config warnings
```

Profiles are JSON files in `~/.config/harnesser/profiles/<id>.json`:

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
  "permissions": [
    { "action": "shell", "resource": "*", "effect": "ask" }
  ],
  "settings": {
    "model": "local/qwen4",
    "tool_output": { "max_lines": 1200 }
  },
  "agents": {
    "coder": { "model": "local/qwen4#think", "steps": 12 }
  }
}
```

Everything in the catalog is enabled unless listed in `disabled`. Unknown ids
stay in the profile so an item that reappears stays off; `harn doctor` reports
them. `harness` defaults to `opencode`.

## Catalog and generated profiles

The catalog at `~/.harnesser/catalog/` is the source for every profile. It
holds base config files (`opencode.json`, `opencode.jsonc`, `cli.json`,
`tui.json`, `AGENTS.md`), `agents/`, `commands/`, `skills/`, and `plugins/`.
Each profile is reconstructed as a complete copy in
`~/.harnesser/opencode/<id>/` on apply or launch, so the generated directory
never uses symlinks and edits inside it are overwritten.

Seed the catalog from an existing OpenCode config directory:

```sh
harn catalog import [dir]          # default ~/.config/opencode
harn catalog path                  # print the catalog path
```

Vendor plugins into the catalog:

```sh
harn catalog add plugin ./path/to/plugin
harn catalog add plugin github:owner/repo#main
harn catalog add plugin package-name@git+https://example.com/repo.git
harn catalog update                # re-fetch all recorded plugin sources
harn catalog update plugin-name    # refresh one plugin
```

Non-local sources are recorded in `catalog/manifest.json`. Local plugin
directories are copied under `catalog/plugins/<name>`.

Remove a catalog plugin or MCP server after a backup:

```sh
harn remove plugin <id> --yes
harn remove mcp <id> --yes
```

Removed assets and backups are written under
`~/.local/state/harnesser/removed/`.

## Profile overlays

The catalog is shared by every profile. A profile can also have a private
overlay that adds, patches, or shadows assets for that profile only:

```text
~/.harnesser/profiles/<id>/
  manifest.json          recorded sources, hashes, and versions
  plugins/<name>/        profile-local plugin copy
  agents/<id>.md         add or shadow an agent
  commands/<id>.md       add or shadow a command
  skills/<id>/           add or shadow a skill
  AGENTS.md              replace catalog instructions for this profile
  mcp.json               profile-local MCP server definitions
  opencode.json(c)       partial config patch merged over catalog config
  cli.json, tui.json     partial UI config patches
```

Install an asset into one profile with `harn install`:

```sh
harn install plugin ./plugins/caveman --profile minimal
harn install plugin github:owner/caveman#main --profile minimal --name caveman
harn install agent coder --profile minimal --from-catalog
harn install agent ./reviewer.md --profile minimal --name reviewer
harn install command ./check.md --profile minimal
harn install skill ./my-skill --profile minimal
harn install instructions ./AGENTS.md --profile minimal
harn install mcp demo --profile minimal --from ./mcp-server.json
harn install config opencode.jsonc ./patch.jsonc --profile minimal
```

* `--from-catalog` copies a catalog asset (agent, command, skill, plugin, or
  instructions/config file) into the profile so it can be customized without
  touching other profiles.
* `--replace` is required to overwrite an existing overlay entry. Installing a
  named asset with the same id as a catalog asset also asks for `--replace`
  unless `--from-catalog` is used.
* `instructions` and `config` patches layer over the catalog by design, so
  they do not need `--replace` the first time.
* A profile-local plugin is copied into the profile overlay and injected only
  into that profile's generated `plugins` config. Other profiles, including
  profiles created later, never see it.

Inspect, update, and remove overlay entries:

```sh
harn overlay list --profile minimal
harn overlay path --profile minimal
harn update --profile minimal                 # refresh all recorded sources
harn update --profile minimal plugin caveman  # one entry
harn remove plugin caveman --profile minimal --yes
harn remove mcp demo --profile minimal --yes
harn remove instructions --profile minimal --yes
harn remove config opencode.jsonc --profile minimal --yes
```

Overlay resolution is layered in this order: catalog, profile overlay, typed
profile JSON fields (`disabled`, `permissions`, `settings`, `agents`), then
harn-managed deny policies and overrides. An overlay item with the same id as
a catalog item shadows the catalog copy for that profile only. Asset ids are
portable names; local catalog plugins use their directory/file name instead
of absolute paths, and older profiles that disabled plugins by absolute path
are still recognized.

Config patches merge objects recursively. `plugins`/`plugin` arrays combine
and deduplicate by resolved name, `permissions` and `policies` arrays append,
and other arrays replace the catalog value. `mcp.json` merges into
`mcp.servers`; an overlay `AGENTS.md` replaces the catalog instructions copy.
Profile clone, rename, and delete carry or back up the overlay directory with
the profile JSON. `harn doctor` checks overlay manifests, missing files,
unrecorded assets, config patches, and MCP/plugin JSON.

## Using the TUI

The TUI is organized into workspace pages instead of stacking every panel in
one view. The top row has clickable page tabs: `assets`, `settings`, `overlay`,
`rules`, and `prompt`. A second row holds the asset section tabs, the active
filter, or the current page breadcrumb. Profiles live in a persistent left
sidebar with measured context sizes. The selected item or page is shown in
the main pane with a detail column; the footer shows page-specific keys,
status, run state, and warnings.

Page navigation works anywhere outside a form: `Tab` / `Shift-Tab` cycle
`assets`, `settings`, `overlay`, `rules`, and `prompt`; `←→` also cycles pages
on non-asset pages; `Esc` returns to assets. Click the top page tabs or the
profile sidebar with the mouse, and use the mouse wheel to scroll the active
list. Profile switching uses `p` / `P`, `1-9`, or a click in the sidebar.

Assets page (the default):

- `p` / `P` or `1-9` switch profiles; `Tab` / `Shift-Tab` cycle pages.
- `←→` switch asset sections; `↑↓` choose an item; `Space` or `Enter` toggles it.
- `/` filters all items; `:` opens the command palette.
- `n` creates a profile (copying its overlay too), `r` renames the current one,
  `X` deletes it and backs up its overlay.
- `s` saves and applies; `l` saves and launches OpenCode, returning when it
  exits.
- `E` edits the raw profile JSON in `$EDITOR`; `t` changes the TUI theme.
- `d` runs `harn doctor`; `w` shows catalog warnings; `?` lists all keys.
- `o` opens the overlay page; `I` opens the install-into-profile form.

Asset items show their scope (`catalog`, `profile`, `package`, `builtin`) and
overlay shadowing is marked `profile·shadows`. The details pane shows whether
the asset is enabled, its path, injection status for plugins, and its overlay
scope.

Items:

- `i` pins a plugin snapshot into the profile cache; `u` unpins it.
- `e` edits plugin code or the selected item's source in `$VISUAL`/`$EDITOR`.
- `v` views a plugin's injected prompt, an item's source, or, on an Agent, the
  exact assembled prompt and tool definitions OpenCode builds for that agent.
- `x` removes a profile-overlay asset from this profile, or removes a catalog
  plugin/MCP server from the catalog, after confirmation.

Overlay page (`o`):

- `↑↓` choose an overlay entry (plugin, agent, command, skill, MCP,
  instructions, or config patch).
- `Enter`/`v` view its file or source; `e` edit the overlay file.
- `u` refresh the entry from its recorded path, git, npm, or catalog source.
- `x` remove it from this profile's overlay; the catalog is untouched.
- `I` opens the install form: choose kind, source path/spec, optional name, and
  whether to replace an existing entry. Changes apply immediately to the
  profile.

### Permissions

Press `a` or click the `rules` page tab to open the per-profile permission
rules page. Each action has a wildcard row and its specific resource rules:

- `Space` cycles inherited, ask, deny, and allow.
- `a` adds a rule; `e` edits it; `x` deletes a rule or clears the action.
- `r` clears all profile rules; `s` saves and applies.

Rules are ordered and the last matching rule wins. Profile rules are appended
after the shared catalog config, while hard deny policies still apply.

From the CLI:

```sh
harn permissions lean                                  # list rules
harn permissions lean set shell ask                    # wildcard shell rule
harn permissions lean set shell allow "git status *"
harn permissions lean set shell deny "git push *"
harn permissions lean reset shell "git push *"
harn permissions lean reset shell
harn permissions lean reset
```

### Profile settings and agent overrides

Press `S` or click the `settings` page tab to edit OpenCode config overrides
for the current profile. Rows cover common settings such as `model`,
`default_agent`, `update`, `share`, `automations`, `shell`, `snapshots`,
`warming`, `websearch`, `tool_output`, `compaction`, `watcher`, `formatter`,
`lsp`, `media`, `timezone`, and `references`. `Enter`/`e` edits a JSON value
(bare text becomes a string), `a` adds a custom key (dot paths such as
`tool_output.max_lines` are supported), `x` removes the override so it
inherits the catalog value, and `s` saves. The detail pane shows the effective
value and whether it comes from a profile override, catalog config, or
OpenCode default, and lists active overlay config patches.

Select an Agent and press `c` to edit that agent's per-profile override
fields, including `model`, `steps`, `mode`, `hidden`, `color`, `description`,
`temperature`, and `top_p` (plus custom fields with `a`). `e` on an Agent still
opens its Markdown definition source.

From the CLI:

```sh
harn settings lean                         # show profile settings overrides
harn settings lean set update disable
harn settings lean set tool_output.max_lines 1200
harn settings lean set automations false
harn settings lean reset tool_output.max_lines
harn settings lean reset --all

harn agents lean                           # show profile agent overrides
harn agents lean set coder steps 12
harn agents lean set coder model local/qwen4#think
harn agents lean reset coder steps
harn agents lean reset coder
```

Values are parsed as JSON when valid, otherwise stored as strings. These
overrides are written to the profile's `overrides.json`, merged with harn's
permission and deny policies, and take effect when the profile is applied.

### Harness view and prompt assembly

Press `H` or click the `prompt` page tab for the harness view. It lists
built-in prompt entries, instruction files, catalog config files
(`opencode.json`, `opencode.jsonc`, `cli.json`, `tui.json`), profile overlay
files (`manifest.json`, `AGENTS.md`, config patches, `mcp.json`), and profile
files. `Enter`/`e` opens config or profile files in `$EDITOR`; `v` previews
the assembled prompt; `V` runs a live verification turn with a temporary probe
plugin and removes the probe afterwards.

## Inspecting prompts and contexts

```sh
harn prompt [session] [--base|--raw]   # prompt assembled for a known session
harn agent-prompt <profile> <agent>    # exact system + tools for one agent
harn agent-prompt lean coder --raw     # system text only
harn agent-prompt lean coder --json    # structured capture
harn context lean                      # measure context tokens with one turn
harn verify lean                       # live check of a profile's assembly
```

`agent-prompt` materializes a throwaway copy of the profile, installs a
temporary probe plugin, captures OpenCode's context hook, and aborts before
any provider call. The result includes the agent prompt, model block, combined
instructions, plugin injections, and tool definitions.

## Evaluating profiles

```sh
harn eval run evals/hard.json --profile minimal --model local/qwen4 --auto --sandbox
harn eval compare <run-dir> <run-dir> ...
```

`--auto` requires `--sandbox` (bubblewrap with read-only `/`, writable work
directory, private `HOME`) or `--unsafe`. Reports include pass rate, wall time,
tool calls, tokens, and per-case stdout/stderr logs. See
[../evals/README.md](../evals/README.md) and [eval.md](eval.md) for the suite
format and methodology.

## CLI reference

Every command accepts `--json` for the protocol envelope described in
[protocol.md](protocol.md).

| Command | Purpose |
|---|---|
| `harn` / `harn tui` | open the terminal UI |
| `harn list` | list profiles |
| `harn inventory [--profile <id>]` | list catalog or merged profile inventory |
| `harn show <id>` | show one profile |
| `harn plan <id>` | show the files a profile will materialize |
| `harn apply <id> [--live] [--stdin-json]` | generate a profile's config directory |
| `harn launch <id> [dir] [-- args]` | apply and launch OpenCode with a profile |
| `harn catalog ...` | show/import/update/add catalog plugins |
| `harn install <kind> <source> --profile <id> ...` | install one asset into a profile overlay |
| `harn overlay list\|path --profile <id>` | inspect a profile overlay |
| `harn update --profile <id> [kind] [id]` | refresh overlay entries from their sources |
| `harn upgrade [--check] [--version <tag>] [--force]` | update the harn binary from GitHub Releases |
| `harn permissions <id> ...` | inspect or edit profile permission rules |
| `harn settings <id> ...` | inspect or edit profile settings overrides |
| `harn agents <id> ...` | inspect or edit profile agent overrides |
| `harn prompt [session] ...` | show a session's assembled prompt |
| `harn agent-prompt <profile> <agent>` | capture one agent's exact prompt and tools |
| `harn verify <profile>` | run one live turn and check the profile |
| `harn context <profile>` | measure assembled context tokens |
| `harn eval run` / `harn eval compare` | run or compare evaluation suites |
| `harn remove <plugin\|mcp> <id> --yes` | remove a catalog asset into backups |
| `harn remove <kind> <id> --profile <id> --yes` | remove a profile overlay entry into backups |
| `harn doctor [id]` | check profiles, state, and catalog warnings |
| `harn protocol` / `harn version` | print protocol version or binary version |

## Files and state

```
~/.config/harnesser/profiles/<id>.json    portable profile definitions
~/.config/harnesser/config.json           harn TUI theme/UI config
~/.harnesser/catalog/                     OpenCode source catalog for all profiles
~/.harnesser/profiles/<id>/               per-profile overlay and manifest.json
~/.harnesser/opencode/<id>/               generated complete OpenCode config copy
~/.local/state/harnesser/profile-extras/  machine-local pins and short_skills
~/.local/state/harnesser/context/         saved context measurements
~/.local/state/harnesser/removed/         backups and removed assets
~/.local/state/harnesser/running/         active profile process state
~/.local/state/harnesser/locks/           per-profile apply locks
```

Environment overrides: `HARNESSER_CONFIG_DIR`, `HARNESSER_PROFILES_DIR`,
`HARNESSER_OPENCODE_CONFIG_DIR`, `HARNESSER_CACHE_DIR`, `HARNESSER_STATE_DIR`,
`HARNESSER_OPENCODE_BIN`, `VISUAL`, and `EDITOR`.

## Troubleshooting

- `no profiles in ...`: copy the example profiles from a release tarball or
  repository into `~/.config/harnesser/profiles`, or run `make install` from a
  checkout to link them.
- Missing models or providers: check `opencode auth list` and the provider
  policies in `~/.harnesser/catalog/opencode.json`.
- Profile does not show expected items: run `harn apply <profile>` after
  catalog or overlay edits; `harn inventory --profile <profile>` and
  `harn plan <profile>` show what is found. Use `harn overlay list --profile
  <profile>` and `harn doctor <profile>` to inspect overlay sources and shadowed
  ids.
- Agent prompt capture fails: make sure the profile exists and the agent is
  enabled; the capture needs the `opencode` binary on `PATH` but does not call
  a model provider.
- Plugin errors or stale config: check `harn doctor`, `harn verify <profile>`,
  and reload or restart the OpenCode process using the profile.
- More detail on profiles, pins, and catalog behavior:
  [profiles.md](profiles.md). Prompt assembly:
  [prompt.md](prompt.md). Architecture: [architecture.md](architecture.md).
