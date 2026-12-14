import { spawn } from "node:child_process"
import { basename } from "node:path"

export type Warning = { code: string; message: string }

export type Envelope<T> =
  | { protocol: number; ok: true; data: T; warnings: Warning[] }
  | { protocol: number; ok: false; error: { code: string; message: string } }

export type Disabled = {
  agents: string[]
  commands: string[]
  skills: string[]
  plugins: string[]
  mcps: string[]
  tools: string[]
}

export type Profile = {
  description: string
  harness: string
  disabled: Disabled
}

export type Item = {
  id: string
  kind: "agent" | "command" | "skill" | "plugin" | "mcp" | "tool"
  name: string
  description: string
  source: string
  path?: string
  policy?: string
  detail?: string
}

export type Inventory = {
  harness: string
  source_dir: string
  items: Item[]
  warnings: Warning[]
}

export type PanelData = {
  profile: Profile
  inventory: Inventory
  running: { profile: string; pid: number; config_dir: string; started_at_unix: number } | null
}

export function emptyDisabled(): Disabled {
  return { agents: [], commands: [], skills: [], plugins: [], mcps: [], tools: [] }
}

export function profileID(): string | undefined {
  return process.env.HARNESSER_PROFILE || (process.env.OPENCODE_CONFIG_DIR ? basename(process.env.OPENCODE_CONFIG_DIR) : undefined)
}

export function parseEnvelope<T>(raw: string): Envelope<T> {
  const value = JSON.parse(raw) as Envelope<T>
  if (!value || typeof value !== "object" || value.protocol !== 1 || typeof value.ok !== "boolean") {
    throw new Error("harnesser returned an unknown protocol")
  }
  return value
}

export async function call<T>(args: string[], input?: string): Promise<T> {
  return new Promise((resolve, reject) => {
    const child = spawn(process.env.HARNESSER_BIN || "harn", args, { stdio: ["pipe", "pipe", "pipe"] })
    let out = ""
    let err = ""
    child.stdout.setEncoding("utf8")
    child.stderr.setEncoding("utf8")
    child.stdout.on("data", (chunk) => (out += chunk))
    child.stderr.on("data", (chunk) => (err += chunk))
    child.on("error", (error) => reject(new Error(`harn not found: ${error.message}`)))
    child.on("close", (code) => {
      try {
        const envelope = parseEnvelope<T>(out)
        if (!envelope.ok) reject(new Error(envelope.error.message))
        else resolve(envelope.data)
      } catch (error) {
        reject(new Error(err.trim() || (error instanceof Error ? error.message : String(error))))
      }
    })
    if (input !== undefined) child.stdin.end(input)
    else child.stdin.end()
  })
}

export function loadPanel(id: string): Promise<PanelData> {
  return call<PanelData>(["panel", id, "--json"])
}

export function removeItem(kind: string, id: string): Promise<unknown> {
  return call<unknown>(["remove", kind, id, "--yes", "--json"])
}

export function applyLive(id: string, disabled: Disabled): Promise<unknown> {
  return call<unknown>(["apply", id, "--live", "--stdin-json", "--json"], JSON.stringify({ disabled }))
}

export function toSets(disabled: Disabled): Record<string, Set<string>> {
  return {
    agents: new Set(disabled.agents),
    commands: new Set(disabled.commands),
    skills: new Set(disabled.skills),
    plugins: new Set(disabled.plugins),
    mcps: new Set(disabled.mcps),
    tools: new Set(disabled.tools),
  }
}

export function fromSets(sets: Record<string, Set<string>>): Disabled {
  const out = emptyDisabled()
  for (const key of Object.keys(out) as (keyof Disabled)[]) {
    out[key] = [...(sets[key] ?? [])].sort()
  }
  return out
}
