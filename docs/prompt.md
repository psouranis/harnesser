# Prompt assembly

Exactly how the prompt is assembled, step by step:
[prompt-assembly.svg](prompt-assembly.svg) — from upstream
`packages/core/src/session/context.ts`.

OpenCode builds the context in this order; Harnesser profiles act on it with
deny policies:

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

Because each agent gets a different system prompt and tool set, harnesser can
capture one agent's exact assembly with a temporary probe plugin and abort the
request before any provider call: `harn agent-prompt <profile> <agent>` (or
select an Agent in the TUI and press `v`). It prints the system parts and tool
definitions OpenCode assembled for that profile.

<img src="prompt-assembly.svg" alt="prompt assembly: sources → select → combine order → request, with the plugin-injection fat marked">
