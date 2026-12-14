import { describe, expect, test } from "bun:test"
import { emptyDisabled, fromSets, parseEnvelope, toSets, type Disabled } from "../src/protocol"

describe("protocol", () => {
  test("accepts a v1 envelope", () => {
    const envelope = parseEnvelope<{ value: number }>(
      JSON.stringify({ protocol: 1, ok: true, data: { value: 3 }, warnings: [] }),
    )
    expect(envelope.ok).toBe(true)
    if (envelope.ok) expect(envelope.data.value).toBe(3)
  })

  test("rejects an unknown protocol", () => {
    expect(() => parseEnvelope(JSON.stringify({ protocol: 2, ok: true, data: {} }))).toThrow()
  })

  test("set roundtrip keeps order and empties", () => {
    const disabled: Disabled = {
      agents: ["b", "a"],
      commands: [],
      skills: ["x"],
      plugins: [],
      mcps: [],
      tools: ["shell"],
    }
    const roundtrip = fromSets(toSets(disabled))
    expect(roundtrip.agents).toEqual(["a", "b"])
    expect(roundtrip.skills).toEqual(["x"])
    expect(roundtrip.tools).toEqual(["shell"])
    expect(roundtrip.commands).toEqual([])
  })

  test("empty shape has six arrays", () => {
    expect(Object.keys(emptyDisabled()).sort()).toEqual(
      ["agents", "commands", "mcps", "plugins", "skills", "tools"].sort(),
    )
  })
})
