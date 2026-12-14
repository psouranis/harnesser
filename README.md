# Harnesser

![Harnesser — TUI, Dracula theme](docs/screenshot-0.0.1.png)

Give every task an OpenCode profile: agents, commands, skills, plugins, MCP
servers, and built-in tools — toggled per profile, launched isolated. One
binary: `harn`.

## Install

```sh
git clone git@github.com:psouranis/harnesser.git
cd harnesser
make install
```

Requires Linux and Rust 1.80+. `make install` builds the release binary, puts
`harn` in `~/.local/bin`, and links this repo's `profiles/` into
`~/.config/harnesser/profiles`. To build the binary only:

```sh
cargo install --path crates/app
```

## Use

```sh
harn                  # the TUI
harn launch default   # launch OpenCode with a profile
```

One screen: profiles in the left sidebar (each with its measured context
size), capability sections across the top, the item list beside a detail pane.
Everything is a key away:

- `Tab` / `Shift-Tab` or `1`–`9` switch profile · the sidebar is clickable
- `←→` switch section (`all · agents · commands · skills · plugins · mcp · tools`)
- `Space` toggle an item · `/` search · `i` pin a plugin · `u` unpin it
- `v` view injected prompt or source · `e` edit plugin code or item source
- `n` copy · `r` rename · `X` delete (with backup) · `E` edit profile JSON
- `l` launch · `s` save · `V` verify the full assembly with one live turn
- `H` harness config and prompt assembly · `w` warnings · `d` doctor
- `:` command palette · `?` all keys · `q` quit

Mouse works on the sidebar, section chips, item rows, and action keys.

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

### Verify and measure

```sh
harn context minimal   # measure the assembled context, in tokens
harn verify minimal    # one real turn: check the profile's prompt is what it claims
```

`harn verify` writes a temporary probe plugin, runs one real turn through the
profile's generated config, and checks that disabled items are absent, enabled
plugin injections are present, and the instructions catalog matches. It prints
PASS/FAIL per check and exits 1 on failure. The same flow is in the TUI: press `H`, then `V`.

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
harn eval run evals/hard.json --profile default --model local/qwen4 --auto --sandbox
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

`--auto` needs `--sandbox`: each case runs inside `bwrap` with `/` read-only,
its own writable work directory and private `HOME` (`--unsafe` opt-outs the
guard). `harn eval compare <run-dir>...` prints a side-by-side table. Suite
format: [evals/README.md](evals/README.md).

### Hard eval — six software-engineering tasks

Suite: [`evals/hard.json`](evals/hard.json), fixtures in
`evals/fixtures/hard/`. Three runs per profile (`--repeat 3`, 18 graded cases
each), model `local/qwen4`, `--auto --sandbox`, no retries. Coding tasks are
graded by their own `unittest` suites through the `shell` check; terminal
tasks by verifying the artifacts.

| task | kind | what it checks |
|---|---|---|
| `stats` | coding | fix `mean([])` and even-length `median`; tests pass |
| `csv` | coding | semicolon parser with quoted fields and blank lines; tests pass |
| `bank` | coding | reject overdrafts/negatives, atomic transfers; tests pass |
| `logs` | terminal | `report.json`: totals, per-status counts, top path |
| `dupes` | terminal | `duplicates.txt`: every path of identical files, unique file excluded |
| `archive` | terminal | tar only `.txt` with paths preserved + valid `SHA256SUM` |

| mean over 3 runs (range) | default | lean | slim | minimal |
|---|---|---|---|---|
| pass rate | **18/18** | **17/18** | **18/18** | **18/18** |
| tool calls / run | 27.0 (22–30) | 25.3 (22–29) | 26.0 (24–28) | 27.7 (24–30) |
| wall time / run | 117.8 s (107.6–132.4) | 101.8 s (98.8–103.3) | 100.4 s (98.5–104.0) | 54.5 s (49.7–61.4) |
| input tokens / run | 67,560 (63,420–75,763) | 51,758 (51,721–51,800) | 54,622 (50,639–62,079) | 21,283 (21,079–21,544) |

```text
mean input tokens / run                     mean wall time / run
default  ████████████████████████████████ 67560   default  ████████████████████████████████ 117.8 s
lean     ██████████████████████████████▋ 51758   lean     ███████████████████████████▋     101.8 s
slim     ████████████████████████████████ 54622  slim     ███████████████████████████▎     100.4 s
minimal  ████████████▌                    21283  minimal  ███████████████▏                 54.5 s

mean tool calls / run
default  ████████████████████████████████ 27.0
lean     ██████████████████████████████▋ 25.3
slim     ███████████████████████████████ 26.0
minimal  ████████████████████████████████ 27.7
```

One run in 72 missed: `lean` archive #1 packed `skip.md` into the tarball and
the check rejected it. Run-to-run spread matters: default tokens varied from
63k to 76k, and `lean`/`slim` overlap on tokens, which matches their nearly
identical prompt sizes (`harn context`: 12,983 vs 12,817 tokens). What holds
across all three runs is the big gap: `minimal` takes **about half the time
and a third of the input tokens** of `default` (54.5 s / 21.3k vs 117.8 s /
67.6k), and `lean` still saves ~16k tokens against `default` while disabling
nothing. Tool-call counts stay in the same 25–28 range, so the saving is
context, not effort.

Still caveats: six tasks, one small local model, no capability test that only
one profile can pass, and cost is zero because the model is local (the runner
records `cost` for paid providers). Treat this as a smoke test and a cost
signal, not a benchmark. Repeat runs and a discriminating suite remain on the
roadmap.

Raw reports and per-case traces (three runs each):
[default](evals/results/hard-default-r3/report.json),
[lean](evals/results/hard-lean-r3/report.json),
[slim](evals/results/hard-slim-r3/report.json),
[minimal](evals/results/hard-minimal-r3/report.json).

### Context diet — from where we started to `minimal`

Measured with `harn context <profile>` (one trivial turn; OpenCode's own
`measuredPrompt`). The starting stack carried 26 skills (13 of them from
plugin packages), 10 plugins, claude-mem, 15 tools, and two AGENTS.md files.

| step | profile | tokens | what changed |
|---|---|---|---|
| start | — | 15,561 | original AGENTS.md, everything on |
| AGENTS rewritten | `default` | 14,911 | caveman block moved to the plugin/skill, workflow compressed |
| descriptions cut | `lean` | 12,983 | every item still enabled; all 26 skills copied with one-line catalog descriptions |
| plugin skills off | `slim` | 12,817 | 11 plugin-provided skills disabled (office docs, browser/computer-use, morning, …) |
| everything trimmed | `minimal` | 7,479 | 15 skills, 4 plugins, claude-mem, and 11 tools disabled |

**`lean`** (`profiles/lean.json`) is the “no capability lost” option: nothing is
disabled, MCP and tools stay on, but every skill (own and plugin-provided) is
copied into the profile with its catalog description cut to one sentence
(resources and bodies untouched, via `short_skills`). It saves ~1.9k tokens
against `default` without disabling anything.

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

### Plugin pinning

`i` on a plugin copies its installed version into the profile's own store
(`~/.cache/harnesser/plugin-store/<profile>/<name>/<version>`) and points the
generated config at that copy; the profile stops following upstream updates.
`u` unpins it and returns to the installed version. Pins are machine-local
(they contain absolute paths): they live in
`~/.local/state/harnesser/profile-extras/`, not in the portable profile JSON.
`harn doctor` warns when a pinned copy is missing or upstream moved on.
