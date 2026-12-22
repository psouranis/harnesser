# How to use harn

`harn` manages OpenCode profiles. A profile chooses which agents, commands,
skills, plugins, MCP servers, and built-in tools OpenCode sees, plus optional
OpenCode settings, agent overrides, and permission rules. Everything is
materialized from a machine-owned catalog into an isolated config directory.

## Install and update

Prebuilt binaries target Linux x86_64 and are statically linked. Building from
source needs Linux and Rust 1.80+ or newer.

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
runs, and replaces the current executable atomically. Homebrew no longer ships
harn: if yours came from there, `brew uninstall harn` and use the installer.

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

Run `harn`. The top of the screen answers one question: how many tokens does
this profile spend before your first word? The bar splits that number into
harness, instructions, MCP, skills, and tools and other. Every profile uses the
same scale, so the empty part of the bar is what a lighter profile saves.

Below it are three columns: sections on the left, the list in the middle, and
details for the selected row on the right, with the keys that work on it.

| Key | Does |
|---|---|
| `↑↓` | move up and down |
| `←→` | move between sections and list |
| `Tab` / `Shift-Tab` | next or previous section |
| `1-9`, `p` / `P` | switch profile |
| `/` or `:` | find anything, or run a command |
| `Space` | switch the selected item on or off |
| `Enter` | edit or open it |
| `v` / `e` | view it, or edit its file in `$VISUAL` / `$EDITOR` |
| `x` | reset or remove it |
| `s` / `l` | save, or save and launch OpenCode |
| `?` | every key |

The mouse works too: click tabs, sections, rows, and permission columns, and
scroll lists with the wheel. Below 108 columns the details open with `→` or
`Enter` instead of sitting beside the list. Below 72 columns the section list
is hidden; use `Tab`.

Changes stay in memory until you press `s`. Switching profiles keeps them, and
`q` warns you once before dropping them. Installing, removing,
measuring and checking save first. Pinning applies right away and leaves your
other changes unsaved.

### Token numbers

`m` measures the profile with one live turn. The result is saved, and the
header says when it was taken and whether the catalog changed since then.

After you change something, the total is an estimate and starts with `~`. Skill
costs are estimated from their name and description, plugin costs from the
skills they bring, and an MCP server's from a profile that was measured with
it on. Text a plugin injects in other ways is counted under tools and other
once you measure again. Skills and plugins are listed heaviest first.

### Usage

Every profile harn generates records which sessions run under it, so each
profile has its own numbers. The `used` column beside the token cost says how
often agents in this profile loaded a skill or called a server, up to 30 days
back. A skill that costs tokens and shows `0` is a candidate to turn off.

- `U` lists everything that is on but was not used in this profile, with what
  it costs. `Space` switches a line, `Enter` applies it, and nothing is saved
  until `s`. Plugins start as on, because they can do more than bring skills.
- `K` on a skill keeps it out of that count, for skills you start yourself
  with `/`, which OpenCode does not record.
- The Usage section lists tools, Code Mode calls, skills, and subagents, with
  how many calls failed and a chart by day. `A` switches between this profile,
  all profiles, and sessions no profile ran. `v` shows the latest calls.

Counting starts with the first session a profile runs after this version, so
a new profile shows no numbers at first. Older history, and sessions started
without harn, appear under all profiles and no profile. harn's own runs
(measuring, checks, previews and evals) are not counted.

The numbers come from OpenCode's own session database, which harn only reads.
Common secrets in commands are masked, but a list of commands can still be
private: look before you share a screenshot.

### The pruning alert

When too much of a profile's prompt goes to things nothing used in it, harn
says so in the header and when `harn launch` starts it, for example
`7.4% unused in 30 days. U prunes`. The default limit is 5%. A profile is
judged only once it has 7 days and 10 sessions of its own; until then the
header says how long it has been collecting.

From the CLI:

```sh
harn usage                           # every profile, last 30 days
harn usage --profile lean            # one profile, its unused share and items
harn usage --profile lean --alert 8  # warn above 8%; 0 turns it off
harn usage --days 7
harn usage webfetch                  # the latest 50 calls of one tool, skill or agent
```

### Dashboard

`harn board` starts a local dashboard in your browser with the TUI's controls:
profile management, assets, settings, permissions, usage pruning, overlay
assets, prompt views, background jobs and an in-browser editor.

- **Overview:** prompt split, unused share, live and recent calls, agents,
  latest function calls with a stacked time graph, and the call table.
- **Assets:** every agent, command, skill, plugin, MCP server and tool in one
  profile. Toggle anything on or off, inspect its description, source and
  30-day usage, edit a file-backed source, pin or unpin a plugin, and remove
  plugins, MCP servers or profile overlay assets (a backup is kept). Shared
  overlay MCP definitions in `mcp.json` stay in the terminal editor.
- **Activity:** a daily calls carpet and filterable, searchable function calls.
- **Prompt:** the measured prompt breakdown and the instruction and config
  files behind it. Measure with one live turn, verify with one live turn,
  read the latest session's base or assembled prompt with paths shortened and
  secret-looking text blocked, and view prompt files read-only with secrets
  masked or blocked. Prompt files are readable only inside harn's own folders
  and fixed AGENTS/CLAUDE instruction files; other configured paths stay
  terminal-only. Assets also expose an agent's exact captured prompt and the
  text a plugin adds to the prompt.
- **Usage:** switch between this profile, all profiles, and sessions no
  profile ran; turn off unused skills, MCP servers and plugins; mark skills
  you start yourself with `/` as kept, and set the pruning alert threshold.
- **Policies:** edit profile permission rules and see each action's inherited
  default from the overlay or catalog. Click Cycle on an action to change its
  wildcard rule between allow, ask, deny and inherit.
- **Settings:** profile and per-agent overrides with provenance from the
  profile, overlay, catalog or agent file. Toggle booleans, cycle choices,
  edit or add dotted keys and remove overrides. Values that look like secrets
  stay hidden and cannot be saved from the browser.
- **Overlay:** list profile-only assets, edit their text files, install new
  assets as background jobs, update recorded sources and remove them with a
  backup. The browser installs git/npm plugin specs, inline JSON MCP
  definitions, or catalog copies; local file paths are not accepted as
  install sources. An inline MCP definition is saved as normal profile MCP
  config and its command runs as your user when OpenCode connects. MCP
  servers share `mcp.json`, so edit that file in a terminal.
- **Profile menu:** clone, rename and delete (delete and rename require
  OpenCode closed for that profile), run doctor, link or unlink the folder
  `harn board` was started from, edit the profile JSON, and copy `harn` or
  `harn launch <id>` commands. Clone and rename never replace an existing
  profile, and warnings and doctor messages shorten home paths.
- **Editor:** edits profile JSON and file-backed overlay or catalog assets
  inside harn's own folders, up to 256 KiB. Saves check the profile revision
  and file hash, keep plugin pins in their sidecar, and apply the profile;
  asset saves leave the profile JSON untouched. Binary, oversized and
  out-of-folder files are refused, and files that look secret-bearing are
  blocked with a note to use a terminal editor. Secret detection is best
  effort; do not edit secrets through a browser.

Press `/` or use Find to search profiles, views, actions, assets, settings,
policies, overlay entries and prompt files. Assets, Activity, Policies,
Settings and Overlay have per-view filters; the Assets filter searches across
all kinds. Keyboard shortcuts are `1`-`8` for views, `r` for refresh, `t` for
the theme, `/` for Find, `?` for help and `Esc` to close a modal. Auto-refresh
pauses while a modal is open, a job is running, or you are typing.

Measure, verify, agent prompt capture, plugin prompt text and overlay
install/update run as background jobs, one at a time, while the board keeps
showing progress in the header. Measure and verify run one live turn through
OpenCode; agent prompt capture uses the same temporary probe plugin as
`harn agent-prompt` and makes no model call; plugin prompt text is computed
offline from the plugin's own code. Prompt and file reads make no model call.

Interactive OpenCode, the TUI and `$EDITOR` are not spawned by the board.
Copy their commands from Run or Profile. Local overlay installs, launching
OpenCode and opening the TUI stay in the terminal with `harn install`,
`harn launch`, `harn` or `harn overlay`.

The board listens only on `127.0.0.1` and prints a URL with a per-run token in
the fragment. Anyone with that URL can read the dashboard and change profiles
while it runs; Ctrl-C stops it. It listens on port `3000` by default; `--port <n>`
picks another port and `--port 0` picks any free port. The URL with its token is
printed in the terminal; harn does not hand the token to a browser process for you.

OpenCode does not record which permission rule matched, blocked attempts, or
which primary agent ran a call. The dashboard shows only what is recorded:
recent calls, failures, subagent launches, and live calls only when OpenCode
marks a call `running`. A browser edit during an unsaved TUI change can still
be overwritten when that TUI draft is saved.

The board reads from a small SQLite activity store that harn keeps at
`~/.local/state/harnesser/activity/store.db` (or under `$XDG_STATE_HOME`). It caches
redacted calls and session titles copied from OpenCode, keeps about a year,
and syncs incrementally: new calls are read by row id and calls OpenCode
still marks `running` are refreshed until they finish. OpenCode's own
database stays the source of truth. Deleting the store file is safe; the next
refresh rebuilds it, which takes longer once and then returns to fast reads.
The file and its folder are private (`0600` and `0700`).

### Assets

Agents, Commands, Skills, Plugins, MCP, and Tools list what the profile can
use. Items that are off are grouped at the bottom, with what they would add.

- `v` on an agent shows its exact prompt and tool definitions. On a plugin that
  changes the prompt it shows the text it adds. On a built-in tool it shows
  OpenCode's source, after offering to download it.
- `c` on an agent opens its settings for this profile.
- `i` pins a plugin's version for this profile; `u` unpins it.
- `x` removes a plugin or MCP server from the catalog, or an overlay asset from
  this profile. It asks first and keeps a backup.

### Profiles

`n` creates a profile from the current one, including its overlay. `r` renames
it, `X` deletes it and keeps a backup (both need OpenCode closed for that
profile), `E` edits its JSON, and `d` checks it for
problems. `t` picks a theme, with a live preview.

`f` links the current folder to the open profile, and `f` again undoes it. From
then on harn opens with that profile there, and `harn launch` needs no name:

```sh
harn use lean          # link this folder
harn use               # show the link that applies here, and all others
harn launch            # launch the linked profile
harn launch ./api      # the same for another folder
harn use --clear       # unlink
```

A link also covers the folders inside it, unless one has its own. Git worktrees
follow their main checkout, wherever they are.

### Overlay section

`o` lists assets only this profile has. `I` installs one from anywhere in the
TUI: pick the kind and give a path, git repo, npm package, or catalog name. If
the name is taken, a second `Enter` replaces it. `u` updates the selected entry
from its source and `x` removes it. These changes apply immediately.

### Permissions

`a` opens Permissions. Each action shows `allow`, `ask`, or `deny`, with its
exceptions below it. Values in gray come from the catalog or OpenCode.

- `Space` goes to the next value, or click a column.
- `a` adds an exception such as `git push *`; `e` edits it.
- `x` removes a rule, so the value below it applies again.

Rules are ordered and the last matching rule wins. Profile rules are appended
after the shared catalog config, while hard deny policies still apply. harn
warns when a shell command pattern is filed under another action, where it
would never stop the command.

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

`S` opens Settings. Each row shows the value in use and where it comes from:
this profile, its overlay, the catalog, or OpenCode's default. The details show
all of them.

- `Space` switches on/off settings and cycles fixed choices.
- `Enter` edits other values. JSON is parsed, anything else is kept as text.
- `a` adds a setting by name. Dots reach nested values, as in
  `tool_output.max_lines`.
- `x` removes the override.

Keys, tokens, headers and environment values are hidden. Edit those in the file,
with `E` for the profile.

`c` on an agent opens the same list for that agent: `model`, `temperature`,
`top_p`, `steps`, `mode`, `description`, `hidden`, `color`, and anything you
add.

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

### Prompt section

`H` opens Prompt: every part of the prompt with its tokens, then the
instruction and config files behind it. `v` reads the assembled prompt from the
latest session, or the selected file with secrets masked. `V` runs one live
turn with a temporary probe plugin and shows what the profile really sends.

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

Inspection commands accept `--json` for the protocol envelope described in
[protocol.md](protocol.md); `harn board`, `harn launch` and the TUI are
interactive.

| Command | Purpose |
|---|---|
| `harn` / `harn tui` | open the terminal UI |
| `harn list` | list profiles |
| `harn inventory [--profile <id>]` | list catalog or merged profile inventory |
| `harn show <id>` | show one profile |
| `harn plan <id>` | show the files a profile will materialize |
| `harn apply <id> [--live] [--stdin-json]` | generate a profile's config directory |
| `harn launch [id] [dir] [-- args]` | apply and launch OpenCode with a profile, by default the folder's own |
| `harn use [id] [dir] [--clear]` | link a folder to a profile, or show its link |
| `harn usage [name] [--days <n>] [--profile <id>] [--alert <n>]` | what agents used, the latest calls of one thing, or a profile's pruning alert |
| `harn board [--port <n>]` | open the local browser dashboard for agents, calls and permission rules |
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
~/.config/harnesser/config.json           theme and linked folders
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
