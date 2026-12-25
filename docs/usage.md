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
- The Usage section lists tools, MCP servers, agents (subagent launches), Code
  Mode calls, and skills, with how many calls failed and a chart by day. `A`
  switches between this profile, all profiles, and sessions no profile ran. `v`
  shows the latest calls. OpenCode records which agent ran subagent work, not
  which primary agent ran ordinary calls; MCP server counts include direct
  calls and calls made through Code Mode.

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
assets, prompt views, background jobs and an in-browser editor. Its styles and
DM Sans / JetBrains Mono fonts are embedded (SIL OFL, see `docs/fonts/`), so it
makes no external requests.

![harn board overview](screenshots/board-overview.png)

![Usage & Activity with frequent shell commands](screenshots/board-activity.png)

![Breakdown tabs and the collapsible trim alert](screenshots/board-breakdown.png)

![Changes with category filters and revert actions](screenshots/board-changes.png)

![Drafting an overlay command from a shell cluster](screenshots/board-command.png)

- **Overview:** prompt cost with the full token split, calls, failures, active
  days, live calls, recent sessions, and latest calls with a stacked time
  graph and table toggled between functions, agents and MCP calls. When
  nothing is running, **Running now** collapses to a slim live-status line.
  Profiles live in the sidebar under **Profiles**, with views divided into
  **Workspace** and **Configure**; the needs-attention warning sits in the
  header where the profile picker used to be. Agent toggles live in Assets.
- **Assets:** every agent, command, skill, plugin, MCP server and tool in one
  profile. Toggle anything on or off, inspect its description, source and
  30-day usage, edit a file-backed source, pin or unpin a plugin, and remove
  plugins, MCP servers or profile overlay assets (a backup is kept). Shared
  overlay MCP definitions in `mcp.json` stay in the terminal editor.
- **Usage & Activity:** one combined view with the profile/scope selector
  (this profile, all profiles, no profile), a compact call/session/failure
  summary strip, the daily activity carpet, **Frequent shell commands**,
  filterable/searchable function calls, and a **Breakdown** card with tabs for
  tools, MCP servers, agents, and Code Mode/skills. **Frequent shell commands**
  groups recorded shell tool calls by command head (for example `cargo test`,
  `git status`, `npm run build`), showing runs, failures, sessions, last use
  and sample variants. **Draft command…** opens an editable profile overlay
  command prefilled from the cluster; saving writes `commands/<name>.md`
  through the guarded overlay API and applies the profile, and nothing is
  executed by the board. Commands are already redacted, never guessed, and
  only the latest 5,000 shell calls are sampled. The trim/pruning alert is
  collapsible and stays closed when there is nothing to trim, open when there
  are candidates or it is firing. Failed calls show the error message OpenCode
  recorded (redacted), along with a plain category such as permission/denial,
  timeout or tool error; failed counts jump to those failed calls. When
  OpenCode recorded no error message, the detail says so instead of guessing.
- **Prompt:** the measured prompt breakdown and the instruction and config
  files behind it. Click a prompt part to open it: instruction parts open
  their file with View / Edit when it is readable, built-in parts (base
  prompt, model identity, date, environment, Code Mode) explain what OpenCode
  supplies and link to the settings or tools that change them, and generated
  parts list the enabled MCP servers, skills, tools and plugins with a
  shortcut to Assets. Instruction files in
  harn's catalog or this profile's overlay can be edited in the browser
  editor; the profile JSON opens in the profile editor; other prompt files
  are viewable read-only with secrets masked or blocked and paths outside
  harn's folders stay terminal-only. Measure and verify with one live turn,
  and read the latest session's base or assembled prompt with paths shortened
  and secret-looking text blocked. Assets also expose an agent's exact
  captured prompt and the text a plugin adds to the prompt.
- **Policies:** edit profile permission rules and see each action's inherited
  default from the overlay or catalog. Click Cycle on an action to change its
  wildcard rule between allow, ask, deny and inherit.
- **Changes:** everything customized in the profile compared with defaults and
  the catalog — disabled assets, setting overrides, permission rules, kept
  skills and the alert threshold, overlay assets, pinned plugins and a folder
  link. Category chips filter the list. Every row can be reverted in place
  (re-enable, reset override, remove rule, unkeep, reset alert, remove overlay
  asset, unpin or unlink), keeping backups where harn normally does, and the
  profile is applied immediately.
- **Settings:** profile and per-agent overrides with provenance from the
  profile, overlay, catalog or agent file. Toggle booleans, cycle choices,
  edit or add dotted keys and remove overrides. Values that look like secrets
  stay hidden and cannot be saved from the browser.
- **Overlay:** list profile-only assets with kind chips and a filter, edit
  their text files, update recorded sources and remove them with a backup. The
  **Install asset…** button opens a compact form (kind, source, optional name,
  catalog copy / replace) and **Terminal commands** shows the matching CLI. The
  browser installs git/npm plugin specs, inline JSON MCP definitions, or
  catalog copies; local file paths are not accepted as install sources. An
  inline MCP definition is saved as normal profile MCP config and its command
  runs as your user when OpenCode connects. MCP servers share `mcp.json`, so
  edit that file in a terminal.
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

Press `/` or use the sidebar **Search everything** button to search profiles,
views, actions, assets, settings, policies, overlay entries and prompt files.
Assets, Activity, Changes, Policies, Settings and Overlay have per-view
filters; the Assets filter searches across all kinds, and Settings has group
tabs plus its own search box. Keyboard shortcuts are `1`-`8` for views (Overview, Assets,
Usage & Activity, Prompt, Changes, Policies, Settings, Overlay), `r` for
refresh, `t` for the theme, `/` for Find, `?` for help, `Esc` to close a modal,
and `Backspace` (or Alt+Left, the mouse Back button or the Back button) to
return to the previous view, profile, filter or close a modal without reloading
the page. Auto-refresh pauses while a modal is open, a job is running, or you
are typing.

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

The board listens only on `127.0.0.1` and prints `http://127.0.0.1:3000/` in the
terminal; Ctrl-C stops it. It listens on port `3000` by default; `--port <n>`
picks another port and `--port 0` picks any free port. The board checks the Host
header and requires same-origin JSON writes, but any local process or browser
tab that can reach `127.0.0.1` can use it while it runs. There is no token in
the URL.

OpenCode does not record which permission rule matched, blocked attempts, or
which primary agent ran a call. Failed calls may carry the error text OpenCode
recorded; when that text is missing the board says the reason is not recorded.
The dashboard shows only what is recorded:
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

`--auto` requires `--sandbox` (each case and its `shell` checks run in a
[box](boxes.md), without internet) or `--unsafe`. Reports include pass rate, wall time,
tool calls, tokens, and per-case stdout/stderr logs. See
[../evals/README.md](../evals/README.md) and [eval.md](eval.md) for the suite
format and methodology.

## OpenAI-compatible gateway

```sh
harn gateway --port 8091 --workspace /work --timeout 600
```

`harn gateway` (alias `harn serve-gateway`) serves an OpenAI-compatible
`GET /v1/models` and `POST /v1/chat/completions` endpoint. It lets a
ChatGPT-like frontend such as OpenWebUI pick harn presets without owning any
harness logic, model credentials or agent selection:

- each `/v1/models` entry is a `harness/profile/agent/model` preset built from
  the profiles, each profile's enabled catalog agents, and the models in the
  catalog (built-in OpenCode agents are not listed);
- a request's `model` picks the preset; `harness` is the adapter selected by
  that profile (`Harness::chat`, gated by `Capability::Chat`). The current
  OpenCode adapter uses OpenCode's server API (`POST /api/session`,
  `POST /api/session/{id}/prompt`) and follows the server's `/api/event`
  stream; it uses the running server when `OPENCODE_SERVER_PASSWORD` is set
  (or `HARNESSER_OPENCODE_SERVER_URL`/`OPENCODE_SERVER_URL` is configured) and
  otherwise starts a private loopback `opencode serve` for the turn;
- `/v1/models` includes OpenWebUI-friendly metadata: a clear `name`,
  `info.meta.description` (harness/profile, agent mode and catalog
  description, model label and known context/output limits) and
  `info.meta.tags` (harness, profile, agent, agent mode and model provider) so
  the model picker can show and filter what each preset is;
- `stream: true` returns OpenAI chat-completion chunks over SSE as OpenCode
  emits them: `delta.content` for answer text, `delta.reasoning_content` for
  live thinking/reasoning, and rendered Markdown blocks for file diffs;
  otherwise a JSON completion includes `message.reasoning_content` and any
  diff blocks when the model reasoned/changed files. Usage tokens come from
  the harness's step events;
- when a harness asks a question (OpenCode's `question` tool/form), the
  prompt, field description and recommended options are rendered into chat
  content and the turn finishes there; the user's next chat message is
  posted back as the form answer and resumes the same harness turn;
- file changes from tool results stream as Markdown diff blocks
  (`**Written:**`, `**Added:**`, `**Changed:**`, `**Deleted:**` with
  `+N -M`); writes without diff metadata get an added-file diff from the
  tool input. Gateway rendering caps a patch at 400 lines / 20 KB;
- workspace selection is fixed by `--workspace` (default: current directory),
  and each turn is bounded by `--timeout` seconds (or
  `HARNESSER_OPENAI_TIMEOUT_SECONDS`, default 600).

A conversation maps to a harness session and the map is kept in
`~/.local/state/harnesser/openai/sessions.json`. The key uses an explicit
`conversation_id`, `chat_id`, `metadata.conversation_id` or
`metadata.chat_id` when the client sends one (scoped by `user`/`metadata.user_id`
when present); otherwise it hashes the preset, system prompt and first user
message. The first turn sends the client's system instructions and any prior
transcript to a new session; later turns send only the latest user message to
the remembered session. A turn that hits an existing OpenCode session resumes
it even after harn restarts.

A non-loopback bind requires an API key via `--api-key` or
`HARNESSER_GATEWAY_API_KEY` (or `HARNESSER_OPENAI_API_KEY` / `HARNESSER_API_KEY`) or a file via `--api-key-file` / `HARNESSER_GATEWAY_API_KEY_FILE`; requests use
`Authorization: Bearer <key>` or `X-API-KEY`. `GET /health` stays
unauthenticated. Pi currently supports the basic profile lifecycle only and
does not claim `Capability::Chat`, so Pi profiles are not exposed by the
gateway yet.

Fallback deployments can narrow and mark what the gateway exposes:
`--model-filter` (or `HARNESSER_OPENAI_MODEL_FILTER`) takes comma-separated
model-id prefixes and keeps only presets whose model matches (e.g.
`opencode-go/`); `--label-prefix` (or `HARNESSER_OPENAI_LABEL_PREFIX`)
prefixes every preset name, adds a leading tag and description line; and
`--banner` (or `HARNESSER_OPENAI_BANNER`) prepends a Markdown warning block to
every response, both streamed and non-streamed.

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
| `harn launch [id] [dir] --box <name> [-- args]` | the same, confined to its own Git worktree; see [boxes.md](boxes.md) |
| `harn use [id] [dir] [--clear]` | link a folder to a profile, or show its link |
| `harn usage [name] [--days <n>] [--profile <id>] [--alert <n>]` | tools, MCP servers, agents, skills and Code Mode calls, the latest calls of one thing, or a profile's pruning alert |
| `harn board [--port <n>]` | open the local browser dashboard for agents, calls and permission rules |
| `harn gateway [--host host] [--port 8091] [--api-key key \| --api-key-file file] [--workspace dir] [--timeout seconds] [--model-filter prefixes] [--label-prefix text] [--banner text]` | OpenAI-compatible `/v1` gateway over profile/agent/model presets |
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

## Services: syncing profiles between machines

A service links a profile to something that runs it on another machine (for
example T3 Code on the homelab server). The receiver binds a profile and a
listen address, then runs `harn service serve`; the sender stores the URL and
a shared token, and runs `harn service push` by hand or `harn service watch`
to push whenever the catalog or profiles change.

On the receiver (the machine where the service runs):

```sh
harn service bind t3code server --listen 127.0.0.1:8095
# new binding: prints the one-time pairing token; later binds keep it
harn service show t3code --show-token     # print the token again for pairing
harn service serve t3code                 # foreground listener, e.g. in the container
```

With `--json`, `bind` includes `"token"` only when it created a new token (or
with `--show-token`). Bind the listener to `127.0.0.1` and put an HTTPS
reverse proxy in front of it (Tailscale Serve, Caddy, nginx), or keep both
ends on a private encrypted network. The token travels in
`Authorization: Bearer ...`; do not expose the plain HTTP listener.

On the sender (the machine whose catalog and profiles are canonical):

```sh
harn service link t3code https://host.example:8505 --token-file ~/.config/harnesser/t3code.token
harn service push t3code                  # one sync now
harn service watch t3code --interval 2    # push on every change (foreground)
harn service list                         # bindings and links; never shows tokens
harn service unlink t3code
```

`link` reads `--token` or `--token-file`; the token is stored in
`~/.config/harnesser/services.json` (0600), never in a profile. The receiver
checks the Bearer token in constant time before accepting anything. A push
sends a snapshot of the local `~/.harnesser/catalog` and
`~/.config/harnesser/profiles`; the receiver writes the files (removing stale
ones, refusing paths that escape those folders), then runs `harn apply` on
the bound profile with `ApplyMode::Live`, so a running OpenCode picks up the
configuration at its next model step. Profiles' machine-local overlays and
credentials are not part of the snapshot.

`harn service watch` prints a line after each successful sync and keeps
retrying with the same interval if the receiver is unreachable. Run it as a
user service so edits reached through any tool (not just harn's TUI) are
pushed automatically. If the sender is off, the receiver keeps its last
applied copy.

## Files and state

```
~/.config/harnesser/profiles/<id>.json    portable profile definitions
~/.config/harnesser/config.json           theme and linked folders
~/.config/harnesser/services.json         service bindings/links and tokens (0600)
~/.harnesser/catalog/                     OpenCode source catalog for all profiles
~/.harnesser/profiles/<id>/               per-profile overlay and manifest.json
~/.harnesser/opencode/<id>/               generated complete OpenCode config copy
~/.local/state/harnesser/profile-extras/  machine-local pins and short_skills
~/.local/state/harnesser/context/         saved context measurements
~/.local/state/harnesser/openai/          OpenAI gateway conversation→session map
~/.local/state/harnesser/removed/         backups and removed assets
~/.local/state/harnesser/running/         active profile process state
~/.local/state/harnesser/locks/           per-profile apply locks
```

Environment overrides: `HARNESSER_CONFIG_DIR`, `HARNESSER_PROFILES_DIR`,
`HARNESSER_CATALOG_DIR` (legacy alias `HARNESSER_OPENCODE_CONFIG_DIR`),
`HARNESSER_CACHE_DIR`, `HARNESSER_STATE_DIR`, `HARNESSER_OPENCODE_BIN`,
`VISUAL`, and `EDITOR`.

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
