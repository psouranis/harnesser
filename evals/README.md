# harn eval

Run a profile against a local suite and keep the raw trajectory plus a report.

```sh
harn eval run evals/hard.json --profile default --model local/qwen4 --auto --sandbox
```

`--auto` approves tool calls; it requires `--sandbox` (a
[box](../docs/boxes.md): only the work directory is writable, no internet
except your models) or an explicit `--unsafe`. `--repeat N` repeats every case; `--out DIR` chooses the output
directory. `harn eval compare <run-dir>...` prints runs, pass rate, and mean
calls/time/tokens per run across profiles.

The runner creates a work directory per case under `<out>/cases/<id>-<run>/work`,
copies the optional `fixture` there, and runs:

```sh
OPENCODE_CONFIG_DIR=... OPENCODE_CONFIG=... \
opencode run --standalone --format json --archived "<prompt>"
```

## Suites

- [`hard.json`](hard.json) — six software-engineering tasks: `stats`, `csv`,
  `bank` (coding, graded by their `unittest` suites) and `logs`, `dupes`,
  `archive` (terminal, artifacts verified).

Fixtures live under `fixtures/hard/`. Cases may set `timeout_secs`.

## Case format

```json
{
  "id": "stats",
  "prompt": "…",
  "fixture": "fixtures/hard/stats",
  "timeout_secs": 240,
  "checks": [
    { "type": "shell", "value": "python3 -m unittest -q test_stats.py" },
    { "type": "contains", "value": "done" }
  ]
}
```

Checks: `contains`, `not_contains`, `equals`, `max_words`, `tool_used`,
`tool_not_used`, `shell` (runs a command in the case work directory, in the same
box with `--sandbox`; passes on exit 0). `.jsonl` suites are accepted; each line is one case.

## Output

Per case: `result.json` (prompt, final output, tool calls and their count,
per-check results, tokens, cost, duration, exit code) plus the raw
`stdout.jsonl` trace, `stderr.log`, and the `work/` directory. Per run:
`report.json`, `summary.md`, and `manifest.json` (opencode version, profile,
model, settings, paths).

Committed results live in [`results/`](results). `harn context <profile>` is
separate: it measures the assembled context size without running a suite.
