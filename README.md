# Harnesser

![Harnesser TUI in Dracula theme](docs/screenshot.png)

Give every task an OpenCode profile: agents, commands, skills, plugins, MCP
servers, and built-in tools, toggled per profile and launched isolated. One
binary: `harn`.

## Install

Homebrew:

```sh
brew install psouranis/tap/harn
brew upgrade harn
```

Shell installer:

```sh
curl -fsSL https://raw.githubusercontent.com/psouranis/harnesser/main/install.sh | sh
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
harn upgrade          # update harn from GitHub Releases
```

See [docs/usage.md](docs/usage.md) for the full usage guide.

Workspace pages run across the top (`assets`, `settings`, `overlay`, `rules`,
`prompt`), profiles live in the left sidebar with measured context sizes, and
asset items sit beside a details pane.

- `Tab` / `Shift-Tab` switch page · `p` / `P` or `1-9` switch profile
- `←→` switch asset section (or page outside assets)
- `Space` toggle · `/` search · `i` / `u` pin / unpin a plugin
- `v` view injected prompt, source, or the exact assembled prompt for an agent
- `e` edit plugin code or item source
- `a` permissions (add / edit / delete allow / ask / deny rules per action)
- `S` settings overrides · `c` selected agent's profile overrides
- `o` profile overlay · `I` install an asset into this profile
- `l` launch · `s` save · `H` then `V` verify the full assembly with one live turn
- `:` command palette · `?` all keys · `q` quit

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
catalog matches. Exits 1 on failure; the same flow is in the TUI under `H`,
then `V`.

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
