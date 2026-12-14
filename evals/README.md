# harn eval

Run a profile against a local suite and save the raw trajectory plus a report.

```sh
harn eval run evals/smoke.json \
  --profile default \
  --model local/qwen4 \
  --out /tmp/harnesser-eval
```

Tool tasks need auto-approval inside a disposable working directory:

```sh
harn eval run evals/tools-smoke.json \
  --profile default \
  --model local/qwen4 \
  --auto
```

The runner creates a temporary working directory per case under
`<out>/cases/<id>-<run>/work`, copies the optional `fixture` there, and runs:

```sh
OPENCODE_CONFIG_DIR=... OPENCODE_CONFIG=... \
opencode run --standalone --format json --archived --title ... "<prompt>"
```

## Suite format

```json
{
  "name": "smoke",
  "cases": [
    {
      "id": "exact-ok",
      "prompt": "Reply with exactly: OK",
      "fixture": "fixtures/hello",
      "timeout_secs": 120,
      "checks": [
        { "type": "equals", "value": "OK" },
        { "type": "contains", "value": "OK" },
        { "type": "not_contains", "value": "sorry" },
        { "type": "max_words", "value": 1 },
        { "type": "tool_used", "value": "shell" },
        { "type": "tool_not_used", "value": "shell" }
      ]
    }
  ]
}
```

`fixture` is relative to the suite file. `.jsonl` suites are accepted; each
line is one case.

## Output

`<out>/report.json`, `<out>/summary.md`, and per-case `stdout.jsonl`,
`stderr.log`, `result.json`, and `work/`. The raw JSONL is the trace used for
tool checks. Nothing is deleted.

## Limits

- No sandbox. `--auto` lets the model run tools in the case work directory; use
  disposable fixtures and never point it at your home directory.
- Checks are deterministic: contains, not_contains, equals, max_words,
  tool_used, tool_not_used. Regex, JSON schema, shell tests, and LLM judges are
  not in v1.
- IFEval is not bundled. A deterministic runner and local suites come first;
  an IFEval adapter should be added separately with pinned data and checkers.
