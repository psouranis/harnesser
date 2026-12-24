<img src="docs/icon.svg" width="72" align="left" hspace="14" alt="harn board wave icon">

# Harnesser

Give every task an OpenCode profile: agents, commands, skills, plugins, MCP
servers, and built-in tools, toggled per profile and launched isolated. One
binary: `harn`.

<br clear="left">

![harn board overview](docs/screenshots/board-overview.png)

| | |
|---|---|
| ![Usage and Activity with shell command clusters](docs/screenshots/board-activity.png) | ![Breakdown tabs and collapsible trim alert](docs/screenshots/board-breakdown.png) |
| ![Changes with category filters and revert actions](docs/screenshots/board-changes.png) | ![Drafting an overlay command from a shell cluster](docs/screenshots/board-command.png) |

## Install

```sh
curl -fsSL https://raw.githubusercontent.com/psouranis/harnesser/main/install.sh | sh
harn upgrade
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
harn board            # local browser dashboard
harn gateway          # OpenAI-compatible /v1 gateway over profile presets
harn launch lean      # launch OpenCode with a profile
harn launch lean --box fix-login   # the same, confined to its own Git worktree
harn use lean         # make this folder use that profile
harn usage            # what agents used, per profile
harn upgrade          # update harn
```

See [docs/usage.md](docs/usage.md) for the full guide, plus
[profiles](docs/profiles.md), [boxes](docs/boxes.md), [architecture](docs/architecture.md), and
[evaluation](docs/eval.md).
