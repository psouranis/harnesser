# Protocol

Version: 1. Every JSON response carries `protocol`.

## Success

```json
{
  "protocol": 1,
  "ok": true,
  "data": {},
  "warnings": [{ "code": "unknown_disabled_id", "message": "..." }]
}
```

## Error

```json
{
  "protocol": 1,
  "ok": false,
  "error": { "code": "profile_not_found", "message": "profile not found: work" }
}
```

Exit code 0 on success, 1 on error.

## Commands

| Command | Data |
|---|---|
| `harn list --json` | `{ "profiles": [...] }` |
| `harn inventory --json` | `Inventory` |
| `harn show <id> --json` | `{ "profile": ..., "running": ... }` |
| `harn plan <id> --json` | `Plan` |
| `harn apply <id> --json` | `ApplyReport` |
| `harn permissions <id> --json` | `{ "profile": ..., "permissions": [...] }` |
| `harn permissions <id> set <action> <effect> [resource] --json` | `{ "profile": ..., "permissions": [...], "apply": ApplyReport }` |
| `harn permissions <id> reset [action] --json` | `{ "profile": ..., "permissions": [...], "apply": ApplyReport }` |
| `harn remove <plugin|mcp> <id> --yes --json` | `RemovalReport` |
| `harn doctor [id] --json` | `DoctorReport` |

`apply` additions:

- `--live`: incremental apply to an existing generated directory.
- `--stdin-json`: read the desired disabled sets from stdin.

```json
{"disabled":{"agents":["coder"],"commands":[],"skills":[],"plugins":[],"mcps":[],"tools":["shell"]}}
```

The shorthand form with the six arrays at the top level is also accepted.

## Types

`Inventory`

```json
{
  "harness": "opencode",
  "source_dir": "/home/me/.config/opencode",
  "items": [
    {
      "id": "coder",
      "kind": "agent",
      "name": "coder",
      "description": "...",
      "source": "global",
      "path": "/home/me/.config/opencode/agents/coder.md",
      "policy": null,
      "detail": "mode subagent · model local/qwen4"
    }
  ],
  "warnings": []
}
```

`ApplyReport`

```json
{
  "changed": [{ "action": "create", "path": "/home/me/.cache/harnesser/opencode/default/agents/coder.md" }],
  "warnings": [],
  "reload": "live"
}
```

`reload` is `live`, `manual`, or `none`.

`RemovalReport`

```json
{
  "kind": "plugin",
  "id": "orca",
  "backup": "/home/me/.local/state/harnesser/removed/1797-plugin-orca",
  "removed": ["/home/me/.config/opencode/plugins/orca"],
  "config_files": ["/home/me/.config/opencode/tui.json"],
  "warnings": []
}
```
