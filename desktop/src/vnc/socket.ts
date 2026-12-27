import type { LocalMcpState } from '../contracts.ts'
import type { DesktopTools } from './tools.ts'

export interface ControlScope { room: string; agent: number; key: string }
interface Hello { relay: string; token: string; access: string; control?: ControlScope }
export interface Observation {
  signal: AbortSignal
  watch(key: string, authorization: string, signal: AbortSignal, capture: () => Promise<ArrayBuffer | null>): Promise<boolean>
}
export type Prepare = (observation: Observation, owner?: string) => Promise<DesktopTools | null>
type Failure = LocalMcpState['error'] | 'shareDenied'
const uuid = /^[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}$/

// This socket belongs to the main process. Never give the remote browser a
// credential, listen on a local port, follow a redirect or reconnect a grant.
export function openDesktopSocket(origin: string, grant: AbortController, hello: Hello,
  prepare: Prepare): Promise<Failure> {
  const url = new URL('/ws/desktop-vnc', origin)
  url.protocol = url.protocol === 'https:' ? 'wss:' : 'ws:'
  const socket = new WebSocket(url)
  const { signal } = grant
  return new Promise(resolve => {
    let tools: DesktopTools | null = null
    let admitted = false
    let active: { request: string; abort: AbortController } | undefined
    let ended = false
    const stop = (error: Failure = 'mcpServerError') => {
      if (ended) return
      ended = true
      active?.abort.abort()
      clearTimeout(watchdog)
      socket.close()
      resolve(error)
      if (admitted) grant.abort()
    }
    const watchdog = setTimeout(() => stop(), 13_000)
    signal.addEventListener('abort', () => stop('shareDenied'), { once: true })
    socket.onerror = socket.onclose = () => stop()
    socket.onopen = () => {
      if (!ended) socket.send(JSON.stringify({ ...hello, cancellation: true }))
    }
    const tabs = new Map<string, { ready: (ok: boolean) => void; capture: () => Promise<ArrayBuffer | null> }>()
    const observation: Observation = {
      signal,
      watch(key, authorization, tabSignal, capture) {
        if (ended || hello.control || tabSignal.aborted || authorization !== 'Bearer ' + hello.access ||
          tabs.size >= 16) return Promise.resolve(false)
        return new Promise<boolean>(ready => {
          const timer = setTimeout(() => ready(false), 3000)
          tabs.set(key, { ready: ok => { clearTimeout(timer); ready(ok) }, capture })
          tabSignal.addEventListener('abort', () => {
            tabs.get(key)?.ready(false)
            tabs.delete(key)
            if (!ended && !signal.aborted) socket.send(JSON.stringify({ action: 'forget', key }))
          }, { once: true })
          socket.send(JSON.stringify({ action: 'watch', key }))
        })
      },
    }
    const receive = async (text: unknown) => {
      if (ended) return
      if (typeof text !== 'string') return stop()
      const data = JSON.parse(text)
      if (data.error) {
        if (data.error === 401) return stop('mcpSignIn')
        if (data.error === 409) return stop('mcpCodeConflict')
        return stop(data.error === 403 ? hello.control ? 'shareDenied' : 'mcpPermission' : 'mcpServerError')
      }
      if (!admitted) {
        if (!Number.isSafeInteger(data.service_id) || data.service_id <= 0 ||
          (hello.control ? typeof data.owner !== 'string' || !/^[a-f0-9]{64}$/.test(data.owner) : data.owner !== null)) {
          return stop('shareDenied')
        }
        admitted = true
        tools = await prepare(observation, data.owner ?? undefined)
        if (!tools || ended || signal.aborted) return stop('shareDenied')
        socket.send(JSON.stringify({ ready: true }))
        resolve('')
        return
      }
      if (data.ping === true) {
        watchdog.refresh()
        socket.send(JSON.stringify({ pong: true }))
        return
      }
      if (data.watching) {
        tabs.get(data.watching)?.ready(true)
        return
      }
      if (data.capture && uuid.test(data.capture)) {
        const tab = tabs.get(data.key)
        if (!tab) return
        const image = await tab.capture()
        if (!ended && !signal.aborted && tabs.get(data.key) === tab) {
          const jpeg = image ? Buffer.from(image).toString('base64') : ''
          socket.send(JSON.stringify({ action: 'capture', key: data.key, request: data.capture, jpeg }))
        }
        return
      }
      if (uuid.test(data.cancel)) {
        if (active && active.request === data.cancel) {
          active.abort.abort()
          active = undefined
        }
        return
      }
      if (!tools || active || !uuid.test(data.request) || !uuid.test(data.session)) return stop()
      const job = { request: data.request, abort: new AbortController() }
      active = job
      const response = await tools.handle(data, job.abort.signal)
      if (ended || signal.aborted || active !== job) return
      const reply = JSON.stringify({ request: data.request, response })
      socket.send(reply)
      active = undefined
      if (tools.ended) stop()
    }
    socket.onmessage = event => { void receive(event.data).catch(() => stop()) }
  })
}
