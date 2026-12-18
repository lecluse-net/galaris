import { setTimeout as delay } from 'node:timers/promises'

export type Input = { kind: 'type'; text: string } | { kind: 'press'; keys: string[] }
  | { kind: 'mouse'; action: string; x: number; y: number; endX: number; endY: number; delta: number }

// RFB KeyEvent uses X11 keysyms. Printable Latin-1 maps directly to its code point.
// https://libvnc.github.io/doc/html/keysym_8h_source.html
const modifiers = { Control: 0xffe3, Alt: 0xffe9, Shift: 0xffe1 }
const special = {
  Return: 0xff0d, Tab: 0xff09, Escape: 0xff1b, BackSpace: 0xff08, Delete: 0xffff,
  Home: 0xff50, End: 0xff57, Left: 0xff51, Up: 0xff52, Right: 0xff53, Down: 0xff54,
  Page_Up: 0xff55, Page_Down: 0xff56, space: 0x20,
  ...Object.fromEntries(Array.from({ length: 12 }, (_, i) => ['F' + (i + 1), 0xffbe + i]))
}
const named = new Map(Object.entries({ ...modifiers, ...special }))
export const modifierKeys = Object.keys(modifiers)
export const actionKeys = [...Object.keys(special), ...'abcdefghijklmnopqrstuvwxyz0123456789']

function keysym(key: string): number {
  if (key === '\n') return special.Return
  if (key === '\t') return special.Tab
  if (/^[\x20-\x7e\xa0-\xff]$/.test(key)) return key.charCodeAt(0)
  const symbol = named.get(key)
  if (symbol === undefined) throw new Error('Unsupported desktop key')
  return symbol
}

// RFB button masks. The wheel is a momentary button, not a held direction.
const left = 1, right = 4, up = 8, down = 16

export interface InputClient {
  keyEvent(keysym: number, pressed: boolean): void | Promise<void>
  pointerEvent(x: number, y: number, buttons: number): void | Promise<void>
}

async function chord(client: InputClient, symbols: number[], signal: AbortSignal) {
  const held: number[] = []
  const failures: unknown[] = []
  try {
    for (const symbol of symbols) {
      if (signal.aborted) break
      // The peer can receive the press even if its acknowledgement is lost.
      held.push(symbol)
      await client.keyEvent(symbol, true)
    }
  } catch (error) { failures.push(error) }
  for (const symbol of held.reverse()) {
    try { await client.keyEvent(symbol, false) }
    catch (error) { failures.push(error) }
  }
  if (failures.length) throw new AggregateError(failures, 'Desktop key outcome uncertain')
  signal.throwIfAborted()
}

export async function sendInput(client: InputClient, input: Input, signal: AbortSignal) {
  signal.throwIfAborted()
  if (input.kind === 'type') {
    const symbols = Array.from(input.text, keysym)
    for (const symbol of symbols) {
      await chord(client, [symbol], signal)
      await delay(8, undefined, { signal })
    }
    return
  }
  if (input.kind === 'press') {
    return chord(client, input.keys.map(keysym), signal)
  }
  const { action, x, y, endX, endY, delta } = input
  await client.pointerEvent(x, y, 0)
  signal.throwIfAborted()
  if (action === 'move') return
  const mask = action === 'right_click' ? right : action === 'scroll' ? (delta > 0 ? down : up) : left
  const count = action === 'double_click' ? 2 : action === 'scroll' ? Math.abs(delta) : 1
  for (let i = 0; i < count; i++) {
    if (i) await delay(40, undefined, { signal })
    let px = x, py = y
    try {
      await client.pointerEvent(px, py, mask)
      if (action === 'drag') {
        for (let step = 1; step <= 16; step++) {
          await delay(12, undefined, { signal })
          px = Math.round(x + (endX - x) * step / 16)
          py = Math.round(y + (endY - y) * step / 16)
          await client.pointerEvent(px, py, mask)
        }
      }
    } finally {
      await client.pointerEvent(px, py, 0)
    }
    signal.throwIfAborted()
  }
}
