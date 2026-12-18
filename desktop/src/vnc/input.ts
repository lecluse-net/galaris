import { setTimeout as delay } from 'node:timers/promises'
import type { Input } from './tools.ts'

// RFB button masks. The wheel is a momentary button, not a held direction.
const left = 1, right = 4, up = 8, down = 16

export interface InputClient {
  keyEvent(keysym: number, pressed: boolean): void
  pointerEvent(x: number, y: number, buttons: number): void
}

export async function sendInput(client: InputClient, keysym: (name: string) => number, input: Input, signal: AbortSignal) {
  signal.throwIfAborted()
  if (input.kind === 'type') {
    const symbols = Array.from(input.text, char => keysym(char === '\n' ? 'Return' : char === '\t' ? 'Tab' : char))
    for (const symbol of symbols) {
      signal.throwIfAborted()
      client.keyEvent(symbol, true)
      client.keyEvent(symbol, false)
      await delay(8, undefined, { signal })
    }
    return
  }
  if (input.kind === 'press') {
    const symbols = input.keys.map(keysym)
    const held: number[] = []
    try {
      for (const symbol of symbols) {
        client.keyEvent(symbol, true)
        held.push(symbol)
      }
    } finally {
      for (const symbol of held.reverse()) client.keyEvent(symbol, false)
    }
    return
  }
  const { action, x, y, endX, endY, delta } = input
  client.pointerEvent(x, y, 0)
  if (action === 'move') return
  const mask = action === 'right_click' ? right : action === 'scroll' ? (delta > 0 ? down : up) : left
  const count = action === 'double_click' ? 2 : action === 'scroll' ? Math.abs(delta) : 1
  for (let i = 0; i < count; i++) {
    if (i) await delay(40, undefined, { signal })
    let px = x, py = y
    client.pointerEvent(px, py, mask)
    try {
      if (action === 'drag') {
        for (let step = 1; step <= 16; step++) {
          await delay(12, undefined, { signal })
          px = Math.round(x + (endX - x) * step / 16)
          py = Math.round(y + (endY - y) * step / 16)
          client.pointerEvent(px, py, mask)
        }
      }
    } finally {
      client.pointerEvent(px, py, 0)
    }
  }
}
