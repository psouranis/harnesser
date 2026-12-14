/** @jsxImportSource @opentui/solid */
import { Plugin, usePlugin } from "@opencode/plugin/tui"
import { createMemo, createSignal, For, onMount, Show } from "solid-js"
import { spawn } from "node:child_process"
import {
  applyLive,
  emptyDisabled,
  fromSets,
  loadPanel,
  profileID,
  removeItem,
  toSets,
  type Disabled,
  type Item,
  type PanelData,
} from "./protocol"

const PLUGIN_ID = "harnesser.profiles"

const KINDS = [
  { key: "agents", kind: "agent", label: "Agents" },
  { key: "commands", kind: "command", label: "Commands" },
  { key: "skills", kind: "skill", label: "Skills" },
  { key: "plugins", kind: "plugin", label: "Plugins" },
  { key: "mcps", kind: "mcp", label: "MCP" },
  { key: "tools", kind: "tool", label: "Tools" },
] as const

export default Plugin.define({
  id: "harnesser.opencode",
  setup(context) {
    const off = context.ui.slot({
      append: "session.panel",
      render: (panel: any) => (
        <Show when={panel.name === PLUGIN_ID}>
          <ProfilesPanel panel={panel} />
        </Show>
      ),
    })

    context.keymap.layer(() => ({
      mode: "global",
      commands: [
        {
          id: "harnesser.profiles.open",
          title: "Harnesser profiles",
          group: "Harnesser",
          palette: true,
          slash: { name: "profiles" },
          run: () => {
            if (!context.ui.panel.open(PLUGIN_ID, { presentation: "fullscreen" })) {
              context.ui.toast.show({ message: "Open a session first", variant: "warning" })
            }
          },
        },
      ],
    }))

    return () => off()
  },
})

function ProfilesPanel(props: { panel: any }) {
  const context: any = usePlugin()
  const theme = context.theme?.text ?? {}
  const warning = context.theme?.feedback?.warning?.base ?? "yellow"
  const success = context.theme?.feedback?.success?.base ?? "green"
  const id = profileID()

  const [data, setData] = createSignal<PanelData>()
  const [disabled, setDisabled] = createSignal<Record<string, Set<string>>>(toSets(emptyDisabled()))
  const [kind, setKind] = createSignal(0)
  const [selected, setSelected] = createSignal(0)
  const [dirty, setDirty] = createSignal(false)
  const [busy, setBusy] = createSignal(false)
  const [error, setError] = createSignal("")
  const [status, setStatus] = createSignal("space toggle · s save · e edit · q close")

  const items = createMemo<Item[]>(() => {
    const panel = data()
    if (!panel) return []
    const wanted = KINDS[kind()].kind
    return panel.inventory.items.filter((item) => item.kind === wanted)
  })
  const current = createMemo<Item | undefined>(() => items()[selected()])

  const load = async () => {
    if (!id) {
      setError("No managed profile. Launch OpenCode with `harn launch <profile>`.")
      return
    }
    try {
      setError("")
      const panel = await loadPanel(id)
      setData(panel)
      setDisabled(toSets(panel.profile.disabled ?? emptyDisabled()))
      setDirty(false)
      const list = panel.inventory.items.filter((item) => item.kind === KINDS[kind()].kind)
      if (selected() >= list.length) setSelected(0)
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err))
    }
  }

  onMount(() => void load())

  const moveKind = (delta: number) => {
    setKind((value) => (value + delta + KINDS.length) % KINDS.length)
    setSelected(0)
  }
  const moveItem = (delta: number) => {
    const count = items().length
    if (count === 0) return
    setSelected((value) => Math.max(0, Math.min(count - 1, value + delta)))
  }
  const toggle = () => {
    const item = current()
    if (!item) return
    const next = { ...disabled() }
    const set = new Set(next[KINDS[kind()].key] ?? [])
    if (set.has(item.id)) set.delete(item.id)
    else set.add(item.id)
    next[KINDS[kind()].key] = set
    setDisabled(next)
    setDirty(true)
    setStatus(`${item.id} ${set.has(item.id) ? "disabled" : "enabled"}`)
  }
  const openSource = () => {
    const item = current()
    if (!item) return
    if (!item.path) {
      setStatus(item.kind === "tool" ? "built into OpenCode; no local source" : "no source path recorded")
      return
    }
    const editor = process.env.VISUAL || process.env.EDITOR || "vi"
    try {
      const child = spawn(editor, [item.path], { detached: true, stdio: "ignore" })
      child.unref()
      setStatus(`opened ${item.path} in ${editor}`)
    } catch (err) {
      setStatus(err instanceof Error ? err.message : String(err))
    }
  }

  const remove = async () => {
    const item = current()
    if (!item) return
    if (item.kind !== "plugin" && item.kind !== "mcp") {
      setStatus("only plugins and MCP servers can be removed")
      return
    }
    const confirmed = await context.ui.dialog.confirm({
      title: `Remove ${item.kind} ${item.id}?`,
      message: "A backup is written under ~/.local/state/harnesser/removed before removal.",
      label: { confirm: "Remove", cancel: "Cancel" },
    })
    if (!confirmed) return
    setBusy(true)
    try {
      await removeItem(item.kind, item.id)
      if (id) await applyLive(id, fromSets(disabled()) as Disabled)
      await load()
      setStatus(`removed ${item.kind} ${item.id}`)
      context.ui.toast.show({ title: "Harnesser", message: "Removed", variant: "success" })
    } catch (err) {
      setStatus(err instanceof Error ? err.message : String(err))
      context.ui.toast.show({ title: "Harnesser", message: status(), variant: "error" })
    } finally {
      setBusy(false)
    }
  }

  const save = async () => {
    if (!id || busy()) return
    setBusy(true)
    try {
      await applyLive(id, fromSets(disabled()) as Disabled)
      setDirty(false)
      setStatus("applied live · OpenCode reloads at the next step")
      await load()
      context.ui.toast.show({ title: "Harnesser", message: "Profile applied", variant: "success" })
    } catch (err) {
      setStatus(err instanceof Error ? err.message : String(err))
      context.ui.toast.show({ title: "Harnesser", message: status(), variant: "error" })
    } finally {
      setBusy(false)
    }
  }

  context.keymap.layer(() => ({
    mode: "global",
    commands: [
      { id: "harnesser.panel.down", bind: ["down", "j"], run: () => moveItem(1) },
      { id: "harnesser.panel.up", bind: ["up", "k"], run: () => moveItem(-1) },
      { id: "harnesser.panel.right", bind: "right", run: () => moveKind(1) },
      { id: "harnesser.panel.left", bind: "left", run: () => moveKind(-1) },
      { id: "harnesser.panel.toggle", bind: ["space", "enter"], run: toggle },
      { id: "harnesser.panel.save", bind: "s", run: () => void save() },
      { id: "harnesser.panel.reload", bind: "r", run: () => void load() },
      { id: "harnesser.panel.source", bind: ["e", "v"], run: openSource },
      { id: "harnesser.panel.remove", bind: "x", run: () => void remove() },
      { id: "harnesser.panel.close", bind: ["q", "escape"], run: () => props.panel.close() },
    ],
  }))

  const visibleItems = createMemo(() => {
    const list = items()
    const start = Math.max(0, Math.min(selected() - 8, Math.max(0, list.length - 18)))
    return list.slice(start, start + 18)
  })

  return (
    <box flexDirection="column" flexGrow={1} padding={1}>
      <Show
        when={!error()}
        fallback={
          <box flexDirection="column">
            <text fg={warning}>harnesser</text>
            <text fg={theme.base}>{error()}</text>
            <text fg={theme.muted}>q closes</text>
          </box>
        }
      >
        <box flexDirection="row" flexGrow={1}>
          <box flexDirection="column" width={22}>
            <text fg={theme.base}>profile {id}</text>
            <text fg={theme.muted}>{data()?.running ? `running pid ${data()?.running?.pid}` : "not running"}</text>
            <text fg={theme.muted}> </text>
            <For each={KINDS}>
              {(entry, index) => (
                <text fg={index() === kind() ? success : theme.muted}>
                  {`${index() === kind() ? ">" : " "} ${entry.label}`}
                </text>
              )}
            </For>
            <text fg={theme.muted}> </text>
            <text fg={dirty() ? warning : theme.muted}>{dirty() ? "* unsaved" : "saved"}</text>
          </box>

          <box flexDirection="column" flexGrow={1}>
            <text fg={theme.base}>{KINDS[kind()].label}</text>
            <For each={visibleItems()}>
              {(item) => {
                const off = disabled()[KINDS[kind()].key]?.has(item.id) ?? false
                const here = current()?.id === item.id
                return (
                  <text fg={off ? theme.muted : theme.base}>
                    {`${here ? ">" : " "} ${off ? "[ ]" : "[x]"} ${item.name}`}
                  </text>
                )
              }}
            </For>
            <Show when={items().length === 0}>
              <text fg={theme.muted}>no items</text>
            </Show>
            <text fg={theme.muted}> </text>
            <Show when={current()}>
              {(item) => (
                <box flexDirection="column">
                  <text fg={theme.base}>{item().id}</text>
                  <text fg={theme.muted}>{item().description || item().detail || ""}</text>
                  <text fg={theme.muted}>{item().path ?? ""}</text>
                </box>
              )}
            </Show>
          </box>
        </box>
        <text fg={busy() ? warning : theme.muted}>{status()}</text>
      </Show>
    </box>
  )
}
