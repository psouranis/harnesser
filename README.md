# Harnesser

![Harnesser — TUI, Dracula theme](docs/screenshot.png)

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
harn eval run evals/smoke.json --profile default --model local/qwen4
harn eval run evals/tools-smoke.json --profile default --auto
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

### Measured

The suite: 8 cases × 3 repeats each, per profile. The full run artifacts —
[default](evals/results/ab3-default/report.json),
[minimal](evals/results/ab3-minimal/report.json) — are committed with every
per-case result and the raw manifests:

| case | task | checks |
|---|---|---|
| `ok` | reply with exactly `OK` | exact match |
| `ready` | reply with exactly `ready` | exact match |
| `sum` | `cat numbers.txt`, reply with the sum (189) | shell used · exact match |
| `sum2` | same, different numbers (165) | shell used · exact match |
| `edit` | replace `hello`→`hi` in `greeting.txt` | edit used · exact match |
| `write` | create `out.txt` with content `bye` | write used · reply names the file |
| `readword` | read `codeword.txt`, reply with the code word (`ZANZIBAR`) | read used · exact match |
| `notools` | reply `OK` **without** using tools | shell+edit not used · exact match |

Model `local/qwen4-35b`, v0.0.1, single run of runs — small model, small
tasks; treat as an illustration, not a benchmark:

| | default | minimal |
|---|---|---|
| pass rate | 20/24 | 20/24 |
| input tokens per task (mean) | 11,110 | 3,989 |
| context before turn 1 | 14,518 tok | 6,989 tok |
| wall time per task (mean) | 6.9 s | 4.9 s |

Same tasks, same pass rate — **~64% fewer input tokens and ~1.4× faster** per
task. On a hosted API model the token column is the cost column. The one
failing case for both profiles (`notools`: "reply without using tools") is the
small model ignoring a constraint, not a profile difference.

```text
input tokens per task (mean, smaller is better)
default  ████████████████████▋ 11110
minimal  ███████▏              3989

wall time per task (mean, seconds)
default  ████████████▌      6.9 s
minimal  ████████▌          4.9 s

context before turn 1 (tokens)
default  ██████████████████████████▌ 14518
minimal  ████████████▌              6989

pass rate (24 runs each)
default  ████████████████████ 20/24
minimal  ████████████████████ 20/24
```
Bars are scaled to the largest value in each group.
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

| | default | minimal |
|---|---|---|
| pass rate | **6/6** | **6/6** |
| tool calls | 36 | 24 |
| wall time | 137 s | 49 s |
| input tokens | 89,331 | 28,943 |

```text
input tokens (six tasks)                wall time (six tasks)
default  ████████████████████████ 89331  default  ██████████████████████ 137 s
minimal  ████████▏                28943  minimal  ████████▏               49 s

tool calls
default  ████████████████████████ 36
minimal  ████████████████         24
```

Both profiles solve every task; `minimal` does it in **2.8× less time** with
**3× fewer input tokens** and fewer tool calls. The single red mark in the raw
run was a bogus `tool_used: edit` assertion (the model used `write` and the
tests passed); it was removed from the suite. Raw reports:
[default](evals/results/hard-default/report.json),
[minimal](evals/results/hard-minimal/report.json), with per-case results in the
same directories.
