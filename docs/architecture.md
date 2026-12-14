# Architecture

`harnesser` separates the domain from every frontend so a new harness or UI
does not duplicate profile logic.

```
core  <-  harness-opencode
core  <-  tui
core + harness-opencode + tui  <-  app (harnesser)
app  --versioned JSON-->  frontends/opencode (TSX)
```

## Crates

| Crate | Owns | Must not know |
|---|---|---|
| `harnesser-core` | domain, ports, services, protocol, state, locks | OpenCode, Ratatui, TSX |
| `harnesser-opencode` | scan, plan, apply, policy map, launch spec | UI, CLI |
| `harnesser-tui` | Ratatui rendering and keys | filesystem scan, policy |
| `harnesser` | CLI, composition root, process launch | rendering details |

`Harness` is the only extension point:

```rust
pub trait Harness: Send + Sync {
    fn id(&self) -> &'static str;
    fn scan(&self, ctx: &ScanContext) -> Result<Inventory>;
    fn plan(&self, profile: &Profile, inventory: &Inventory, dest: &PathBuf) -> Result<Plan>;
    fn apply(&self, plan: &Plan, mode: ApplyMode) -> Result<ApplyReport>;
    fn launch_spec(&self, plan: &Plan, request: &LaunchRequest) -> Result<LaunchSpec>;
}
```

Only OpenCode implements it today. A second harness is a new adapter crate, not
a fork of the core.

## Frontends

- Rust frontends link `harnesser-core` directly.
- The OpenCode plugin cannot link Rust. It calls the `harnesser` binary through
  the versioned JSON protocol and never edits profile files or policy itself.

`Plan` is pure: links, managed directories, override JSON, warnings. `apply`
executes a plan; it does not decide what the plan should be. This makes preview,
tests, and live diffs deterministic.

## Data

```
profiles/                  repo source
~/.config/harnesser/config.json  theme and UI settings
~/.config/harnesser/profiles   installed symlink to repo profiles
~/.cache/harnesser/opencode/<id>/   generated config dir
~/.local/state/harnesser/running/  pid state
~/.local/state/harnesser/locks/    per-profile write lock
```

## Live apply

Full apply wipes only the cache directory and rebuilds. Live apply diffs the
managed `agents/`, `commands/`, `skills/`, and `plugins/` directories, rewrites
`overrides.json` last, and returns a reload hint. A per-profile lock serializes
the standalone panel and the in-session panel.

Policies are deny-only. There is no `allow` path from a profile, so a profile
can never widen the shared configuration.
