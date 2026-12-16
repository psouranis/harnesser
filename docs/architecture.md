# Architecture

`Harnesser` separates the domain from every frontend so a new harness or UI
does not duplicate profile logic.

```
core  <-  harness-opencode
core  <-  tui
core + harness-opencode + tui  <-  app (harn)
```

## Crates

| Crate | Owns | Must not know |
|---|---|---|
| `harnesser-core` | domain, ports, services, profile store, state, locks | OpenCode, Ratatui |
| `harnesser-opencode` | scan, plan, apply, policy map, launch spec, packages | UI, CLI |
| `harnesser-tui` | Ratatui rendering and keys | filesystem scan, policy |
| `harnesser` | CLI, composition root, process launch | rendering details |

`Harness` is the only extension point:

```rust
pub trait Harness: Send + Sync {
    fn id(&self) -> &'static str;
    fn scan(&self, ctx: &ScanContext) -> Result<Inventory>;
    fn plan(
        &self,
        profile: &Profile,
        inventory: &Inventory,
        dest: &Path,
        overlay_dir: Option<&Path>,
    ) -> Result<Plan>;
    fn apply(&self, plan: &Plan, mode: ApplyMode) -> Result<ApplyReport>;
    fn launch_spec(&self, plan: &Plan, request: &LaunchRequest) -> Result<LaunchSpec>;
}
```

Only OpenCode implements it today. A second harness is a new adapter crate, not
a fork of the core.

## Frontends

The TUI and the CLI both link `harnesser-core` directly; there is no IPC
protocol between them. Inspection commands accept `--json` as a stable
interface for scripts and automated checks (see [protocol.md](protocol.md)).

`Plan` is pure: materialized files, managed directories, filtered config values, warnings.
`apply` executes a plan; it does not decide what the plan should be. This makes
preview, tests, and live diffs deterministic.

## Data

```
profiles/<id>.json                  repo source (portable)
~/.config/harnesser/profiles/       installed symlink to repo profiles
~/.config/harnesser/config.json     theme and UI settings
~/.local/state/harnesser/profile-extras/<id>.json
                                    machine-local pins and short_skills
~/.harnesser/catalog/               source config, agents, skills, plugins
~/.harnesser/profiles/<id>/         per-profile overlay + manifest.json
~/.harnesser/opencode/<id>/         generated config dir
~/.cache/harnesser/plugin-store/<id>/<name>/
                                    pinned plugin copies
~/.local/state/harnesser/running/   pid state
~/.local/state/harnesser/locks/     per-profile write lock
```

`plugins` (pins) and `short_skills` are deliberately kept out of the portable
profile JSON: they reference absolute paths and installed versions. The profile
store merges the sidecar on load and splits it on save, so profiles can be
shared between machines.

## Apply modes

- **Full** removes and rebuilds the generated directory. Used by `harn apply`
  and by the TUI when the profile is not running.
- **Live** diffs the managed `agents/`, `commands/`, `skills/`, and `plugins/`
  directories and rewrites the config last, returning a reload hint. Used by
  the TUI while the profile is running; OpenCode picks the changes up at the
  next model step.

A per-profile lock serializes writers.

Deny `policies` are still hard denies. Profile `permissions` are ordered
OpenCode rules appended after the shared configuration; they can override
shared allow/ask/deny permission rules, while hard deny policies still apply.

## Overlay resolution

`ScanContext` optionally carries a profile overlay directory. The OpenCode
adapter scans the catalog first, then merges overlay agents, commands, skills,
plugins, and MCP servers. Overlay entries with the same kind and id replace
the catalog item and set `shadows_catalog`; `Inventory` items carry `source:
"profile"` for overlay assets.

`Plan` materializes overlay assets over catalog copies, injects overlay
plugins into that profile's config only, merges overlay config patches
(`opencode.json(c)`, `cli.json`, `tui.json`), merges `mcp.json` into
`mcp.servers`, and substitutes overlay `AGENTS.md` for the catalog copy.
Profile lifecycle methods in `Core` copy, move, or back up the overlay
directory with the profile JSON. `harnesser-core` also owns the overlay
manifest store, validation in `doctor`, and the shared JSONC lexer so the
overlay layer stays independent of the OpenCode adapter and UI.
