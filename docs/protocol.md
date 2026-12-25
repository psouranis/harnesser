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
| `harn inventory [--profile <id>] --json` | `Inventory` (catalog or merged with profile overlay) |
| `harn show <id> --json` | `{ "profile": ..., "running": ... }` |
| `harn plan <id> --json` | `Plan` |
| `harn apply <id> --json` | `ApplyReport` |
| `harn permissions <id> --json` | `{ "profile": ..., "permissions": [...] }` |
| `harn permissions <id> set <action> <effect> [resource] --json` | `{ "profile": ..., "permissions": [...], "apply": ApplyReport }` |
| `harn permissions <id> reset [action] --json` | `{ "profile": ..., "permissions": [...], "apply": ApplyReport }` |
| `harn settings <id> --json` | `{ "profile": ..., "settings": {...} }` |
| `harn settings <id> set <key> <value> --json` | `{ "profile": ..., "settings": {...}, "apply": ApplyReport }` |
| `harn settings <id> reset <key>` / `--all --json` | `{ "profile": ..., "settings": {...}, "apply": ApplyReport }` |
| `harn agents <id> --json` | `{ "profile": ..., "agents": {...}, "disabled": [...] }` |
| `harn agents <id> set <agent> <key> <value> --json` | `{ "profile": ..., "agents": {...}, "apply": ApplyReport }` |
| `harn agents <id> reset <agent> [key] --json` | `{ "profile": ..., "agents": {...}, "apply": ApplyReport }` |
| `harn agent-prompt <profile> <agent> --json` | `AgentPrompt` (system parts + tools) |
| `harn install <kind> <source> --profile <id> [--name n] [--replace] [--from-catalog] --json` | `OverlayOperationReport` |
| `harn overlay list --profile <id> --json` | `{ "profile": ..., "overlay_dir": ..., "manifest": ..., "entries": [...] }` |
| `harn overlay path --profile <id> --json` | `{ "profile": ..., "overlay_dir": ... }` |
| `harn update --profile <id> [kind] [id] --json` | `{ "profile": ..., "updated": [OverlayOperationReport] }` |
| `harn upgrade [--check] [--version <tag>] [--force] --json` | `{ "current": ..., "target": ..., "updated": ..., "check": ..., "path": ..., "message": ... }` |
| `harn remove <plugin|mcp> <id> --yes --json` | `RemovalReport` |
| `harn remove <kind> <id> --profile <id> --yes --json` | `OverlayRemovalReport` |
| `harn doctor [id] --json` | `DoctorReport` (includes profile overlays) |
| `harn service bind <name> <profile> --listen <addr> --json` | `{ "service": ..., "profile": ..., "listen": ..., "token_created": ..., "token"?: ... }` |
| `harn service link <name> <url> --token ... --json` | `{ "service": ..., "url": ..., "linked": true }` |
| `harn service list --json` | `{ "services": [{ "name", "profile", "listen", "url", "has_token" }] }` |
| `harn service show <name> [--show-token] --json` | service fields; `token` only with `--show-token` |
| `harn service unlink <name> --json` | `{ "service": ..., "removed": ... }` |
| `harn service push <name> --json` | receiver's apply report (`{ "ok", "service", "profile", "files_changed", "changed", "warnings" }`) |

`apply` additions:

- `--live`: incremental apply to an existing generated directory.
- `--stdin-json`: read the desired disabled sets from stdin.

```json
{"disabled":{"agents":["coder"],"commands":[],"skills":[],"plugins":[],"mcps":[],"tools":["shell"]}}
```

The shorthand form with the six arrays at the top level is also accepted.

Overlay install kinds are `plugin`, `agent`, `command`, `skill`, `mcp`,
`instructions`, and `config`. For `config`, the kind is followed by the
config filename and source file (`harn install config opencode.jsonc patch.jsonc
--profile minimal`). For `mcp`, the server name is positional and the JSON
definition comes from `--from <json-file>` (or inline JSON). `--name` sets the
overlay id for named assets.

## Types

`Inventory`

```json
{
  "harness": "opencode",
  "source_dir": "/home/me/.harnesser/catalog",
  "items": [
    {
      "id": "coder",
      "kind": "agent",
      "name": "coder",
      "description": "...",
      "source": "global",
      "path": "/home/me/.harnesser/catalog/agents/coder.md",
      "policy": null,
      "detail": "mode subagent · model local/qwen4",
      "shadows_catalog": false
    }
  ],
  "warnings": []
}
```

With `--profile`, overlay items use `"source": "profile"` and
`"shadows_catalog": true` when they replace a catalog or builtin item with
the same kind and id.

`ApplyReport`

```json
{
  "changed": [{ "action": "create", "path": "/home/me/.harnesser/opencode/default/agents/coder.md" }],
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

`OverlayOperationReport`

```json
{
  "profile": "minimal",
  "kind": "plugin",
  "id": "caveman",
  "path": "/home/me/.harnesser/profiles/minimal/plugins/caveman",
  "manifest": "/home/me/.harnesser/profiles/minimal/manifest.json",
  "source": "path",
  "spec": "/home/me/src/caveman",
  "version": "local",
  "shadows_catalog": false,
  "warnings": []
}
```

`source` is one of `catalog`, `path`, `git`, `npm`, or `local`. Overlay list
entries flatten `OverlayEntry` fields (`kind`, `id`, `source`, `spec`,
`version`, `hash`, `installed_at`, `shadows_catalog`) and add `path` and
`exists`.

`OverlayRemovalReport`

```json
{
  "profile": "minimal",
  "kind": "plugin",
  "id": "caveman",
  "backup": "/home/me/.local/state/harnesser/removed/1797-profile-minimal-plugins-caveman",
  "removed": ["/home/me/.harnesser/profiles/minimal/plugins/caveman"],
  "manifest": "/home/me/.harnesser/profiles/minimal/manifest.json",
  "warnings": []
}
```
