# Harnesser

![Harnesser — TUI, Dracula theme](docs/screenshot.png)

Give every task an OpenCode profile: agents, commands, skills, plugins, MCP
servers, and built-in tools — toggled per profile, launched isolated. One
binary: `harn`.

## Install

Requires Linux x86_64 for the prebuilt binaries (or Linux and Rust 1.80+ to
build from source).

Homebrew:

```sh
brew install psouranis/tap/harn
brew upgrade harn
```

Shell installer (downloads the latest release, verifies `SHA256SUMS`, and seeds
default profiles in `~/.config/harnesser/profiles` if missing):

```sh
curl -fsSL https://raw.githubusercontent.com/psouranis/harnesser/main/install.sh | sh
```

Re-run the same command to update; set `HARNESSER_VERSION=vX.Y.Z` to pin a
release or `HARNESSER_INSTALL_DIR=...` to change the install folder.

From source:

```sh
git clone git@github.com:psouranis/harnesser.git
cd harnesser
make install
```

`make install` builds the release binary, puts `harn` in `~/.local/bin`, and
links `profiles/` into `~/.config/harnesser/profiles`.

## Use

```sh
harn                  # the TUI
harn launch default   # launch OpenCode with a profile
```

Profiles are in the left sidebar with each one's measured context size,
capability sections run across the top, and items sit beside a details pane.

- `Tab` / `Shift-Tab` or `1`–`9` switch profile · `←→` switch section
- `Space` toggle · `/` search · `i` / `u` pin / unpin a plugin
- `v` view injected prompt, source, or the exact assembled prompt for an agent
- `e` edit plugin code or item source
- `a` permissions (add / edit / delete allow / ask / deny rules per action)
- `S` profile settings overrides · `c` selected agent's profile overrides
- `l` launch · `s` save · `V` verify the full assembly with one live turn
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

A profile never touches OpenCode's global config: its source is the harnesser
catalog at `~/.harnesser/catalog/` (config files, agents, commands, skills,
plugins). Each profile materializes a complete copy of its enabled config and
assets into `~/.harnesser/opencode/<id>/` and launches
`opencode --standalone` against it. Manage the catalog with:

```sh
harn catalog import [dir]              # copy a config dir into the catalog
harn catalog add plugin <path|spec>    # vendor a local, git or npm plugin
harn catalog update [name]             # re-fetch recorded plugins
``` Toggles apply live at the next model step; profile switches are
relaunch + resume.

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

- [Prompt assembly](docs/prompt.md) — exact order OpenCode builds context
- [Profiles](docs/profiles.md) — semantics, pins, inspection, removal
- [Evaluate](docs/eval.md) — method, results, caveats, context diet
- [Architecture](docs/architecture.md) — crates, data, apply modes
- [Themes](docs/themes.md) — built-in color themes
- [Protocol](docs/protocol.md) — versioned JSON commands
