import { sessionGeneration } from '@/core/api'
import { websocket } from '@/core/websocket'

/** Anonymous event. Each consumer rereads its own authorized projection. */
export function observeUserAvatarChanges(
  refresh: (current: () => boolean) => void | Promise<void>, action: 'changed' | 'self' = 'changed',
): () => void {
  let disposed = false
  let connected = websocket.isConnected.value
  let pending = false
  let running = false
  let timer: ReturnType<typeof setTimeout> | undefined

  function schedule(): void {
    if (disposed) return
    pending = true
    if (!running && timer === undefined) timer = setTimeout(() => { void run() }, 40)
  }
  async function run(): Promise<void> {
    timer = undefined
    if (disposed) return
    pending = false
    running = true
    const session = sessionGeneration()
    try { await refresh(() => !disposed && !pending && session === sessionGeneration()) }
    catch { /* The owning view keeps its previous projection and may retry. */ }
    finally {
      running = false
      if (pending) schedule()
    }
  }
  const reconnect = () => {
    if (connected) schedule()
    connected = true
  }
  websocket.onEvent('user_avatar', action, schedule)
  websocket.createWebsocket()
  websocket.onConnect(reconnect)
  return () => {
    disposed = true
    clearTimeout(timer)
    websocket.offConnect(reconnect)
    websocket.offEvent('user_avatar', action, schedule)
  }
}
