<img src="docs/logo.svg" width="300" alt="harn: a surfer holding a wave by a rein">

# Harnesser

Give every task an OpenCode profile: agents, commands, skills, plugins, MCP
servers, and built-in tools, toggled per profile and launched isolated. One
binary: `harn`.

![harn showing a profile's skills and what each one costs in tokens](docs/screenshots/skills.png)

## Install

```sh
curl -fsSL https://raw.githubusercontent.com/psouranis/harnesser/main/install.sh | sh
harn upgrade          # later, to update
```

From source:

```sh
git clone git@github.com:psouranis/harnesser.git
cd harnesser
make install
```

## Use

```sh
harn                  # the TUI
harn launch lean      # launch OpenCode with a profile
harn use lean         # make it this folder's profile, then just `harn launch`
harn usage            # what your agents really used, per profile
harn board            # browser dashboard: TUI controls, prompts and jobs
harn upgrade          # update harn from GitHub Releases
```

See [docs/usage.md](docs/usage.md) for the full usage guide.

The TUI shows what each profile costs in tokens before your first word, and
lets you trim it: sections on the left, the list in the middle, details on the
right. `m` measures a profile, `U` turns off what your agents never use, `/`
finds anything, and `?` lists the keys.

| | |
|---|---|
| ![Permission rules with exceptions](docs/screenshots/permissions.png) | ![Settings and where each value comes from](docs/screenshots/settings.png) |
| ![Tool calls, failures, and a chart by day](docs/screenshots/usage.png) | ![Turning off skills no agent used](docs/screenshots/trim.png) |
| ![Finding an asset or a command](docs/screenshots/find.png) | ![A light theme](docs/screenshots/light.png) |

The browser board shows the same profiles in a local dashboard, including
revertible changes and shell-command clusters you can turn into overlay
commands:

![harn board overview](docs/screenshots/board-overview.png)

| | |
|---|---|
| ![Usage and Activity with frequent shell command clusters](docs/screenshots/board-activity.png) | ![Breakdown tabs and collapsible trim alert](docs/screenshots/board-breakdown.png) |
| ![Changes with category filters and revert actions](docs/screenshots/board-changes.png) | ![Drafting an overlay command from a shell cluster](docs/screenshots/board-command.png) |

Profiles are plain JSON in `profiles/<id>.json`; everything installed is
enabled unless listed under `disabled`:

```json
{
  "description": "Review only.",
  "harness": "opencode",
  "disabled": { "tools": ["shell", "edit", "generate_image"] }
}
```

Profiles can also add OpenCode permission rules (last match wins):

```json
{ "permissions": [{ "action": "shell", "resource": "*", "effect": "ask" }] }
```

Use `a` in the TUI or `harn permissions <id> set shell ask` to change them;
add specific patterns such as `set shell deny "git push *"`. Profile rules are
appended after the shared config; hard deny policies still apply.

Per-profile OpenCode settings and agent overrides live in the same profile
file (`settings` and `agents`); edit them in the TUI with `S` / `c`, or with
`harn settings` / `harn agents`. See [docs/profiles.md](docs/profiles.md).

Each profile can also have a private overlay under `~/.harnesser/profiles/<id>/`
for profile-only plugins, agents, commands, skills, MCP servers, instructions,
and config patches. Install directly into one profile:

```sh
harn install plugin <path|git-spec|npm-spec> --profile minimal [--name caveman]
harn install agent <file|id> --profile minimal [--from-catalog]
harn overlay list --profile minimal
harn update --profile minimal
harn remove plugin <id> --profile minimal --yes
```

See [docs/usage.md](docs/usage.md) for the full overlay and CLI reference.

A profile never touches OpenCode's global config: its source is the harnesser
catalog at `~/.harnesser/catalog/` (config files, agents, commands, skills,
plugins) plus its private overlay. Each profile materializes a complete copy of
its enabled config and assets into `~/.harnesser/opencode/<id>/` and launches
`opencode --standalone` against it. Manage the catalog with:

```sh
harn catalog import [dir]              # copy a config dir into the catalog
harn catalog add plugin <path|spec>    # vendor a local, git or npm plugin
harn catalog update [name]             # re-fetch recorded plugins
```

Toggles apply live at the next model step; profile switches are relaunch + resume.

### Verify and measure

```sh
harn context minimal   # measure the assembled context, in tokens
harn verify minimal    # one real turn: check the profile's prompt
harn agent-prompt minimal coder   # exact system prompt + tools for one agent
```

`harn verify` runs one real turn with a temporary probe plugin and checks that
disabled items are absent, enabled plugin injections are present, and the
catalog matches. Exits 1 on failure; the same check is `V` in the TUI.

## Evaluate

```sh
harn eval run evals/hard.json --profile minimal --model local/qwen4 --auto --sandbox
```

`--auto` requires `--sandbox` (bubblewrap: read-only `/`, writable work
directory, private `HOME`) or `--unsafe`. `harn eval compare <run-dir>...`
prints runs, pass rate, and mean calls/time/tokens per run. Six tasks, three
runs each:

| mean per run | default | lean | slim | minimal |
|---|---|---|---|---|
| pass rate | 18/18 | 17/18 | 18/18 | 18/18 |
| wall time | 117.8 s | 101.8 s | 100.4 s | 54.5 s |
| input tokens | 67,560 | 51,758 | 54,622 | 21,283 |

Full tables, ranges, caveats, and the context-diet breakdown:
[docs/eval.md](docs/eval.md). Suite format: [evals/README.md](evals/README.md).

## Docs

- [How to use](docs/usage.md): install, TUI, CLI, profiles, catalog, prompts
- [Prompt assembly](docs/prompt.md): exact order OpenCode builds context
- [Profiles](docs/profiles.md): semantics, pins, inspection, removal
- [Evaluate](docs/eval.md): method, results, caveats, context diet
- [Architecture](docs/architecture.md): crates, data, apply modes
- [Themes](docs/themes.md): built-in color themes
- [Protocol](docs/protocol.md): versioned JSON commands
