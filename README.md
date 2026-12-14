# Harnesser

![Harnesser — TUI, Dracula theme](docs/screenshot-0.0.1.png)

Give every task an OpenCode profile: agents, commands, skills, plugins, MCP
servers, and built-in tools — toggled per profile, launched isolated. One
binary: `harn`.

## Install

```sh
git clone git@github.com:psouranis/harnesser.git
cd harnesser
make check && make install
```

Requires Linux, Rust 1.80+, and Bun (only for the optional in-OpenCode panel).
`make install` puts `harn` in `~/.local/bin` and links `profiles/` plus the
OpenCode panel into your config.

## Use

```sh
harn                  # the TUI
harn launch default   # launch OpenCode with a profile
```

One screen. Sections (`all · agents · commands · …`) and profiles are chip
rows; everything else is a key away:

- `1`–`9` switch the profile you are looking at · `p`/`P` cycle · clickable
- `←→`/`Tab` switch sections · clickable
- `Space` toggle an item · `/` search · `v` view source · `e` edit in `$EDITOR`
- `n` copy · `r` rename · `X` delete (with backup) · `E` edit profile JSON
- `l` launch · `s` save · `H` harness config · `w` warnings · `d` doctor
- `:` command palette · `?` all keys · `q` quit

Mouse works everywhere: chips, rows, footer keys, wheel scrolling.

Profiles are plain JSON in `profiles/<id>.json` — everything installed is
enabled unless listed under `disabled`:

```json
{
  "description": "Review only.",
  "harness": "opencode",
  "disabled": { "tools": ["shell", "edit", "generate_image"] }
}
```

A profile never touches the shared `~/.config/opencode`: it compiles into
`~/.cache/harnesser/opencode/<id>/` and launches `opencode --standalone`
against it. Toggles apply live at the next model step; profile switches are
relaunch + resume.

## How the prompt is assembled (exact order)

OpenCode builds the context in this order — from upstream
`packages/core/src/session/context.ts`; Harnesser profiles act on it with deny
policies:

1. **Sources on disk**: config dir (`opencode.json(c)`, `AGENTS.md`, `agents/`
   `commands/` `skills/` `plugins/`, `mcp{}`), plus parent/project `AGENTS.md`
   discovered by walking up, plus `instructions[]` targets.
2. **Select**: the agent is picked; instruction sources load concurrently; the
   tool snapshot is fixed with deny policies applied — a denied skill or tool
   never enters the context.
3. **`Instructions.combine` — literal order** (most-shared first, so the
   prompt-cache prefix survives agent switches):
   codemode catalog → codemode-agents → MCP instructions → references →
   **skill catalog** (every enabled skill's description) → machine
   instructions → discovered AGENTS.md files → builtins (`~/.claude/AGENTS.md`,
   config-dir `AGENTS.md`) → cwd instructions → secrets/entries → agent
   instructions last.
4. **Request build**: `system[0]` is the base prompt template with usage lines
   injected per active tool; `system[1]` is every combined slice; `tools` are
   the definitions of all non-denied tools (~300 tokens each — counted in
   `measuredPrompt`, never in the system text).
5. **Plugin hooks** run at prompt-prepare and on every request build — they
   can add or rewrite parts with no provenance tag. This is where
   invoked-skill rulesets (e.g. `/ponytail`) and plugin injections enter; on
   this install it measured ~4.1k tokens of invisible plugin text.

<img src="docs/prompt-assembly.svg" alt="prompt assembly: sources → select → combine order → request, with the plugin-injection fat marked">

## Evaluate and A/B test

Profiles are the unit of measurement: the same task suite runs through any
profile, model, or (with a second adapter) harness — and the runner keeps the
evidence.

```sh
harn eval run evals/hard.json --profile default --model local/qwen4 --auto
```

- Each case runs in its own work directory through the selected profile.
- Checks are deterministic: `contains`, `not_contains`, `equals`, `max_words`,
  `tool_used`, `tool_not_used`.
- Every run saves `report.json`, `summary.md`, `manifest.json` (opencode
  version, profile, model, settings), raw `stdout.jsonl` traces, stderr, and
  the work directory — so results are comparable and reproducible.

Exactly how the prompt is assembled, step by step:
[prompt-assembly.svg](docs/prompt-assembly.svg) — from upstream
`packages/core/src/session/context.ts`.

That turns opinion questions into data:

- does the `minimal` profile still finish the task?
- what does the `minimal` profile save in tokens and cost?
- does skill X help, hurt, or change tool usage?
- (planned) same suite, different harness — one matrix, one verdict table.

`--auto` is for disposable fixtures only; there is no sandbox in v1. Suite
format and limits: [evals/README.md](evals/README.md).

### Hard eval — six software-engineering tasks

Suite: [`evals/hard.json`](evals/hard.json), fixtures in
`evals/fixtures/hard/`. One run per profile, model `local/qwen4`, `--auto`, no
retries. Coding tasks are graded by their own `unittest` suites through the
`shell` check; terminal tasks by verifying the artifacts.

| task | kind | what it checks |
|---|---|---|
| `stats` | coding | fix `mean([])` and even-length `median`; tests pass |
| `csv` | coding | semicolon parser with quoted fields and blank lines; tests pass |
| `bank` | coding | reject overdrafts/negatives, atomic transfers; tests pass |
| `logs` | terminal | `report.json`: totals, per-status counts, top path |
| `dupes` | terminal | `duplicates.txt`: every path of identical files, unique file excluded |
| `archive` | terminal | tar only `.txt` with paths preserved + valid `SHA256SUM` |

| | default | lean | slim | minimal |
|---|---|---|---|---|
| pass rate | **6/6** | **6/6** | **6/6** | **6/6** |
| tool calls | 33 | 31 | 36 | 32 |
| wall time | 145.6 s | 112.1 s | 73.1 s | 51.1 s |
| input tokens | 96,462 | 80,874 | 61,274 | 26,168 |

```text
input tokens (six tasks)                     wall time (six tasks)
default  ████████████████████████ 96462     default  ██████████████████████ 145.6 s
lean     ████████████████████▏    80874     lean     █████████████████▏     112.1 s
slim     ███████████████▎         61274     slim     ███████████▏           73.1 s
minimal  ██████▌                  26168     minimal  ███████▊               51.1 s

tool calls
default  ██████████████████████ 33
lean     ████████████████████▌ 31
slim     ████████████████████████ 36
minimal  █████████████████████▎ 32
```

All four profiles pass every task. Same capability, very different bill:
`minimal` finishes in **51 s with 26k input tokens** versus `default`’s
**146 s and 96k**, while `lean` (nothing disabled) already saves 16k tokens
from the catalog rewrite and `slim` cuts the office/browser skill catalog.
Tool-call counts stay similar (31–36), so the saving is context, not effort.

Raw reports and per-case traces:
[default](evals/results/hard-default/report.json),
[lean](evals/results/hard-lean/report.json),
[slim](evals/results/hard-slim/report.json),
[minimal](evals/results/hard-minimal/report.json).

### Context diet — from where we started to `minimal`

Measured with `harn context <profile>` (one trivial turn; OpenCode's own
`measuredPrompt`). The starting stack carried 26 skills (13 of them from
plugin packages), 10 plugins, claude-mem, 15 tools, and two AGENTS.md files.

| step | profile | tokens | what changed |
|---|---|---|---|
| start | — | 15,561 | original AGENTS.md, everything on |
| AGENTS rewritten | `default` | 14,896 | caveman block moved to the plugin/skill, workflow compressed |
| descriptions cut | `lean` | 14,499 | every item still enabled; the 13 own skills copied with one-line catalog descriptions |
| plugin skills off | `slim` | 12,802 | 11 plugin-provided skills disabled (office docs, browser/computer-use, morning, …) |
| everything trimmed | `minimal` | 7,464 | 15 skills, 4 plugins, claude-mem, and 11 tools disabled |

**`lean`** (`profiles/lean.json`) is the “no capability lost” option: nothing is
disabled, MCP and tools stay on, but each own skill is copied into the profile
with its catalog description cut to one sentence (resources and bodies are
untouched via `short_skills`). It saves ~400 tokens without changing what the
model can do.

**`minimal`** is the manual trim, step by step:

- **skills (15)**: the 13 plugin/compat skills (`docs`, `docx`, `pdf`, `pptx`,
  `xlsx`, `google-workspace`, `built-in-browser`, `chrome-browser`,
  `computer-use`, `deep-research`, `import-memory`, `morning`,
  `skill-creator`), plus `ui-ux-pro-max` and `megacave`.
- **plugins (4)**: `caveman`, `opencode`, `ponytail`, `superpowers`.
- **MCP (1)**: `claude-mem` (removes its ~860-token server instructions).
- **tools (11)**: `browser`, `execute`, `generate_image`, `glob`, `grep`,
  `list_mcp_resources`, `read_mcp_resource`, `skill`, `subagent`, `webfetch`,
  `websearch` — leaving `read`, `write`, `edit`, `shell`, `question`.

Trade-offs: `slim` is the sane daily default (keeps plugins and MCP, drops the
office/browser skill catalog); `minimal` is for cost- or latency-sensitive
tasks where the model can work with five tools and no memory server.
