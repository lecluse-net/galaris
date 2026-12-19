import { spawn } from 'node:child_process'
import { imageGeometry } from './geometry.ts'
import type { Desktop } from './tools.ts'

// Only the main process can start this helper. One line in flight at a time,
// including Chat captures that might coincide with an agent input.
export async function waylandDesktop(executable: string, signal: AbortSignal, onFailure: () => void): Promise<Desktop> {
  signal.throwIfAborted()
  const child = spawn(executable, [], { stdio: ['pipe', 'pipe', 'ignore'] })
  let pending: { resolve: (value: string) => void; reject: (error: Error) => void; timer: NodeJS.Timeout } | undefined
  let buffer = ''
  let stopped = false
  let killTimer: NodeJS.Timeout | undefined
  const stop = () => {
    if (stopped) return
    stopped = true
    if (pending) {
      clearTimeout(pending.timer)
      pending.reject(new Error('Wayland control ended'))
      pending = undefined
    }
    child.stdin.destroy()
    if (child.pid && child.exitCode === null && !child.signalCode) {
      child.kill('SIGTERM')
      killTimer = setTimeout(() => child.kill('SIGKILL'), 1500)
      killTimer.unref()
    }
    if (!signal.aborted) onFailure()
  }
  signal.addEventListener('abort', stop, { once: true })
  child.once('error', stop)
  child.once('close', () => { clearTimeout(killTimer); stop() })
  child.stdin.on('error', stop)
  child.stdout.on('error', stop)
  child.stdout.setEncoding('ascii').on('data', (chunk: string) => {
    buffer += chunk
    if (!pending || buffer.length > 500_016) { stop(); return }
    const end = buffer.indexOf('\n')
    if (end < 0) return
    if (end !== buffer.length - 1) { stop(); return }
    clearTimeout(pending.timer)
    pending.resolve(buffer.slice(0, end))
    pending = undefined
    buffer = ''
  })
  function exchange(command?: string): Promise<string> {
    return new Promise((resolve, reject) => {
      if (stopped || pending) throw new Error('Wayland control unavailable')
      pending = { resolve, reject, timer: setTimeout(stop, command ? 3000 : 120_000) }
      if (command) child.stdin.write(command + '\n')
    })
  }
  const ready = /^ready (\d{1,4}) (\d{1,4})$/.exec(await exchange())
  if (!ready) throw new Error('Invalid Wayland source')
  const geometry = imageGeometry(Number(ready[1]), Number(ready[2]), 1)
  let tail = Promise.resolve()
  function request(command: string) {
    const reply = tail.then(() => exchange(command))
    tail = reply.then(() => {}, stop)
    return reply
  }
  async function send(command: string) {
    if (await request(command) !== 'ok') { stop(); throw new Error('Unconfirmed Wayland input') }
  }
  return {
    geometry: async () => { signal.throwIfAborted(); return geometry },
    async capture() {
      const line = await request(`capture ${geometry.width} ${geometry.height}`)
      const match = /^frame ([01]) ([a-zA-Z0-9+/]+=*)$/.exec(line)
      if (!match) throw new Error('Invalid Wayland frame')
      const image = Uint8Array.from(Buffer.from(match[2]!, 'base64')).buffer
      return { geometry, capturedAt: new Date().toISOString(), refreshed: match[1] === '1', image }
    },
    input: {
      keyEvent: (key, down) => send(`key ${key} ${Number(down)}`),
      pointerEvent: (x, y, mask) => send(`pointer ${x} ${y} ${mask}`)
    },
    // The local grant owns the stream. Closing the agent lease keeps Chat available.
    close() {}
  }
}
