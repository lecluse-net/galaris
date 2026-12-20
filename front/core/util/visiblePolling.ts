/** One read at a time, whether requested by a timer, an event or a user action.
 * Start with refresh() or schedule(). A null delay disables automatic reads until
 * the next explicit refresh. A refresh while hidden or busy queues one follow-up
 * and resolves immediately. Stop the monitor when its resource changes. */
export function createVisiblePoller(
  read: () => void | Promise<unknown>,
  interval: number | (() => number | null),
  visibility: Pick<Document, 'hidden' | 'addEventListener' | 'removeEventListener'> = document,
  onError: (error: unknown) => void = error => globalThis.reportError(error),
) {
  let timer: ReturnType<typeof setTimeout> | undefined
  let stopped = false
  let running = false
  let active = false
  let pending = false
  const clear = (): void => { clearTimeout(timer); timer = undefined }
  const schedule = (): void => {
    if (stopped || running) return
    clear()
    const delay = typeof interval === 'function' ? interval() : interval
    active = delay !== null
    if (delay !== null && !visibility.hidden) timer = setTimeout(() => { void refresh() }, delay)
  }
  const refresh = async (): Promise<void> => {
    if (stopped) return
    clear()
    if (visibility.hidden || running) { pending = true; return }
    running = true
    pending = false
    try { await read() } catch (error) { onError(error) }
    finally {
      running = false
      if (pending && !visibility.hidden) void refresh()
      else schedule()
    }
  }
  const changed = (): void => {
    clear()
    if (!visibility.hidden && (active || running || pending)) void refresh()
  }
  visibility.addEventListener('visibilitychange', changed)
  const stop = (): void => {
    stopped = true
    clear()
    visibility.removeEventListener('visibilitychange', changed)
  }
  return { refresh, schedule, stop }
}

/** Background refreshes pause in hidden tabs and resume without overlapping requests. */
export function startVisiblePolling(...args: Parameters<typeof createVisiblePoller>): () => void {
  const monitor = createVisiblePoller(...args)
  monitor.schedule()
  return monitor.stop
}
