import { setTimeout as sleep } from 'node:timers/promises'
import type { LocalMcpSessions, RelayDelivery } from './mcpSession.ts'

export function backoff(failures: number) {
  return Math.min(15_000, 1000 * 2 ** Math.min(4, failures))
}

// Keep the executed result immutable. A lost acknowledgement must never
// cause the local session to perform the operation a second time.
export async function deliver(sessions: Pick<LocalMcpSessions, 'handle'>, job: RelayDelivery,
  grant: AbortSignal, send: (body: string, signal: AbortSignal) => Promise<Response>): Promise<boolean> {
  let body: string
  try {
    body = JSON.stringify({ request: job.request, response: await sessions.handle(job) })
  } catch {
    return false
  }
  const deadline = new AbortController()
  const signal = AbortSignal.any([grant, deadline.signal])
  let timer: NodeJS.Timeout | undefined
  function schedule(remaining: number) {
    // Node timers accept signed 32-bit milliseconds. Preserve longer settings.
    const chunk = Math.min(remaining, 0x7fffffff)
    timer = setTimeout(() => {
      if (remaining > chunk) schedule(remaining - chunk)
      else deadline.abort()
    }, chunk)
    timer.unref()
  }
  const seconds = job.completion_timeout_seconds
  if (seconds && Number.isFinite(seconds) && seconds > 0) schedule(seconds * 1000)
  let failures = 0
  try {
    while (!signal.aborted) {
      try {
        const reply = await send(body, signal)
        void reply.body?.cancel().catch(() => {})
        if (reply.ok) return true
        if ([400, 401, 403, 404, 413, 422].includes(reply.status)) return false
      } catch {
        if (signal.aborted) break
      }
      await sleep(backoff(++failures), undefined, { signal }).catch(() => {})
    }
    return false
  } finally {
    clearTimeout(timer)
  }
}
