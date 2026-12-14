# Harnesser OpenCode plugin

In-session profile panel. It is a TUI-only plugin: it calls the `harn`
binary and owns no scanning, policy, or file-writing logic.

## Install

```sh
make install
```

This links the package to `~/.config/opencode/plugins/harnesser`. Restart or
`/reload` OpenCode after installing.

Run OpenCode through a managed profile:

```sh
harn launch default
```

Then open `/profiles` or the palette entry **Harnesser profiles**.

## Keys

| Key | Action |
|---|---|
| Up/Down, j/k | move item |
| Left/Right | change kind |
| Space/Enter | toggle |
| s | save + apply live |
| e / v | open the selected source path in `$VISUAL`/`$EDITOR` |
| x | remove the selected plugin or MCP |
| r | reload from disk |
| q/Esc | close |

If OpenCode needs explicit TUI registration, add the package path to
`~/.config/opencode/tui.json`:

```json
{
  "plugin": ["file:///home/you/Lab/shared/harnesser/frontends/opencode/src/tui.tsx"]
}
```
