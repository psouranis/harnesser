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
same command to update. Set `HARNESSER_VERSION=vX.Y.Z` to pin a release or
`HARNESSER_INSTALL_DIR=/path` to change the binary folder.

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

## Using the TUI

The main screen shows profiles in the sidebar, capability sections across the
top, and the selected item with details in the middle. The selected profile's
context size appears beside its name after it has been measured.

Navigation and profile management:

- `Tab` / `Shift-Tab` or `1-9` switch profiles; `p` / `P` cycle profiles.
- `←→` switch sections; `↑↓` choose an item; `Space` or `Enter` toggles it.
- `/` filters all items; `:` opens the command palette.
- `n` creates a profile, `r` renames the current one, `X` deletes it.
- `s` saves and applies; `l` saves and launches OpenCode, returning when it
  exits.
- `E` edits the raw profile JSON in `$EDITOR`; `t` changes the TUI theme.
- `d` runs `harn doctor`; `w` shows catalog warnings; `?` lists all keys.

Items:

- `i` pins a plugin snapshot into the profile cache; `u` unpins it.
- `e` edits plugin code or the selected item's source in `$VISUAL`/`$EDITOR`.
- `v` views a plugin's injected prompt, an item's source, or, on an Agent, the
  exact assembled prompt and tool definitions OpenCode builds for that agent.
- `x` removes a plugin or MCP server after confirmation.

### Permissions

Press `a` to open the per-profile permission rules overlay. Each action has a
wildcard row and its specific resource rules:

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

Press `S` to edit OpenCode config overrides for the current profile. Rows
cover common settings such as `model`, `default_agent`, `update`, `share`,
`automations`, `shell`, `snapshots`, `warming`, `websearch`, `tool_output`,
`compaction`, `watcher`, `formatter`, `lsp`, `media`, `timezone`, and
`references`. `Enter`/`e` edits a JSON value (bare text becomes a string), `a`
adds a custom key (dot paths such as `tool_output.max_lines` are supported),
`x` removes the override so it inherits the catalog value, and `s` saves.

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

Press `H` for the harness view. It lists built-in prompt entries, instruction
files, config files (`opencode.json`, `opencode.jsonc`, `cli.json`, `tui.json`),
and profile files. `Enter`/`e` opens config or profile files in `$EDITOR`;
`v` previews the assembled prompt; `V` runs a live verification turn with a
temporary probe plugin and removes the probe afterwards.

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
| `harn inventory` | list agents, commands, skills, plugins, MCP servers, tools |
| `harn show <id>` | show one profile |
| `harn plan <id>` | show the files a profile will materialize |
| `harn apply <id> [--live] [--stdin-json]` | generate a profile's config directory |
| `harn launch <id> [dir] [-- args]` | apply and launch OpenCode with a profile |
| `harn catalog ...` | show/import/update/add catalog plugins |
| `harn permissions <id> ...` | inspect or edit profile permission rules |
| `harn settings <id> ...` | inspect or edit profile settings overrides |
| `harn agents <id> ...` | inspect or edit profile agent overrides |
| `harn prompt [session] ...` | show a session's assembled prompt |
| `harn agent-prompt <profile> <agent>` | capture one agent's exact prompt and tools |
| `harn verify <profile>` | run one live turn and check the profile |
| `harn context <profile>` | measure assembled context tokens |
| `harn eval run` / `harn eval compare` | run or compare evaluation suites |
| `harn remove <plugin\|mcp> <id> --yes` | remove an asset into backups |
| `harn doctor [id]` | check profiles, state, and catalog warnings |
| `harn protocol` / `harn version` | print protocol version or binary version |

## Files and state

```
~/.config/harnesser/profiles/<id>.json    portable profile definitions
~/.config/harnesser/config.json           harn TUI theme/UI config
~/.harnesser/catalog/                     OpenCode source catalog for all profiles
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
  catalog edits; `harn inventory` and `harn plan <profile>` show what is found.
- Agent prompt capture fails: make sure the profile exists and the agent is
  enabled; the capture needs the `opencode` binary on `PATH` but does not call
  a model provider.
- Plugin errors or stale config: check `harn doctor`, `harn verify <profile>`,
  and reload or restart the OpenCode process using the profile.
- More detail on profiles, pins, and catalog behavior:
  [profiles.md](profiles.md). Prompt assembly:
  [prompt.md](prompt.md). Architecture: [architecture.md](architecture.md).
