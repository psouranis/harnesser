# Evaluate and A/B test

Profiles are the unit of measurement: the same task suite runs through any
profile, model, or (with a second adapter) harness — and the runner keeps the
evidence.

```sh
harn eval run evals/hard.json --profile default --model local/qwen4 --auto --sandbox
```

- Each case runs in its own work directory through the selected profile.
- Checks are deterministic: `contains`, `not_contains`, `equals`, `max_words`,
  `tool_used`, `tool_not_used`, `shell`.
- Every run saves `report.json`, `summary.md`, `manifest.json` (opencode
  version, profile, model, settings), raw `stdout.jsonl` traces, stderr, and
  the work directory — so results are comparable and reproducible.

That turns opinion questions into data:

- does the `minimal` profile still finish the task?
- what does the `minimal` profile save in tokens and cost?
- does skill X help, hurt, or change tool usage?
- (planned) same suite, different harness — one matrix, one verdict table.

`--auto` needs `--sandbox`: each case runs in a [box](boxes.md) that can change
only its own work directory, reaches your models and no sites, and also runs the
`shell` checks (`--unsafe` opts out). `harn eval compare <run-dir>...` prints runs, pass rate, and mean
calls/time/tokens per run across profiles. Suite format:
[evals/README.md](../evals/README.md).

## Hard eval — six software-engineering tasks

Suite: [`evals/hard.json`](../evals/hard.json), fixtures in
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
[default](../evals/results/hard-default-r3/report.json),
[lean](../evals/results/hard-lean-r3/report.json),
[slim](../evals/results/hard-slim-r3/report.json),
[minimal](../evals/results/hard-minimal-r3/report.json).

## Context diet — from where we started to `minimal`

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
