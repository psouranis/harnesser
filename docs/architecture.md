# Architecture

`Harnesser` separates the domain from every frontend so a new harness or UI
does not duplicate profile logic.

```
core  <-  store  <-  harness-opencode
core  <-  harness-opencode
core  <-  tui
core + store + harness-opencode + tui  <-  app (harn)
```

## Crates

| Crate | Owns | Must not know |
|---|---|---|
| `harnesser-core` | domain, ports, services, profile store, state, locks, boxes and their network gate | OpenCode, Ratatui |
| `harnesser-store` | harness-neutral SQLite activity store, sync upserts and usage/activity queries | OpenCode, Pi, UI, CLI |
| `harnesser-opencode` | scan, plan, apply, policy map, launch spec, packages, OpenCode-to-store activity sync | UI, CLI |
| `harnesser-pi` | Pi agent directory: shared catalog to AGENTS.md, skills, prompt templates; Pi model/settings launch; capability gate for OpenCode-only features | OpenCode, UI, CLI |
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
    fn chat(
        &self,
        request: &ChatRequest,
        on_delta: &mut dyn FnMut(ChatDelta<'_>) -> Result<()>,
    ) -> Result<ChatOutcome>;
}
```

Only OpenCode and Pi implement it today. Core holds a registry of adapters and
selects one per profile (`profile.harness`); profile-less operations use the
first registered/default adapter. A second harness is a new adapter crate
registered with `Core::with_harnesses`, not a fork of the core. OpenCode
implements all capabilities, including `Chat` (server session API + streamed
text/reasoning/diff deltas and question forms); Pi implements basic profile lifecycle
(scan/plan/apply/launch) for AGENTS.md, skills and prompt templates, and
declares the OpenCode-specific capabilities (chat, usage, context, verify,
eval, overlay, packages, source) unsupported. App/TUI commands that call those
capability modules still need to move behind adapter methods before Pi gets
the full harn UI feature set.

## Frontends

The TUI and the CLI both link `harnesser-core` directly; there is no IPC
protocol between them. Inspection commands accept `--json` as a stable
interface for scripts and automated checks (see [protocol.md](protocol.md)).
`harn board` serves its read models and serialized writes on localhost; slow
operations (measure, verify, agent prompt capture, prompt reads and overlay
install/update) run as one-at-a-time background jobs using a fresh `Core`
over the same roots, with errors redacted before reaching the browser.

`harn gateway` serves the OpenAI-compatible facade on its own listener,
delegating chat turns to the profile's adapter via `Harness::chat` so
OpenWebUI or another frontend never talks to OpenCode or model providers
directly. Its conversation→session state is persisted beside other harn
state.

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
~/.local/state/harnesser/activity/store.db
                                    private SQLite activity store (redacted calls)
~/.local/state/harnesser/running/   pid state
~/.local/state/harnesser/locks/     per-profile write lock
```

`plugins` (pins) and `short_skills` are deliberately kept out of the portable
profile JSON: they reference absolute paths and installed versions. The profile
store merges the sidecar on load and splits it on save, so profiles can be
shared between machines.

Service bindings and links live in `~/.config/harnesser/services.json` (0600):
a receiver binds a profile and listen address, a sender stores the URL and
shared token. `harn service serve` authenticates a snapshot of the catalog and
portable profiles and applies the bound profile; `harn service watch` pushes
changes from the canonical machine.

The activity store is a cache, not a source of truth. Each harness adapter
syncs its own sessions into the normalized `sessions` and `calls` tables;
OpenCode remains authoritative for OpenCode. The board reads the store, so a
refresh does not scan a large harness database. Redaction happens in the
adapter before rows are written, and the database file and folder are private
(`0600` inside `0700`).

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
