import type { AxiosResponse } from 'axios'

interface CacheControl {
  clear: (key?: string) => void
  sessionChanged: (event: Event) => void
  synchronizeSession: () => void
}
/** Available only while dispatching a successful same-role privilege refresh. */
export type RefreshedPrivilege = (code: string) => 'retained' | 'revoked' | undefined
type InvalidationListener = (key?: string, refreshed?: RefreshedPrivilege) => void
const groups = new Map<string, Set<CacheControl>>()
const listeners = new Map<string, Set<InvalidationListener>>()
const sessionEvents = new Set<string>()

export function invalidateSessionReads(group: string, key?: string, refreshed?: RefreshedPrivilege): void {
  for (const cache of groups.get(group) ?? []) cache.clear(key)
  for (const listener of listeners.get(group) ?? []) listener(key, refreshed)
}

export function onSessionReadInvalidation(group: string, listener: InvalidationListener): () => void {
  const subscribers = listeners.get(group) ?? new Set()
  listeners.set(group, subscribers)
  subscribers.add(listener)
  return () => {
    subscribers.delete(listener)
    if (!subscribers.size) listeners.delete(group)
  }
}

interface CacheOptions<T> {
  sessionEvent: string
  sessionKey?: () => string
  group: string
  maxAgeMs: number | ((key: string, value: T) => number)
  maxEntries: number
  maxBytes?: number
  size?: (value: T) => number
  isFresh?: (value: T, requestedVersion?: string) => boolean
}

/** Bounded, session-local reads. Callers choose freshness and own mutable copies/URLs. */
export function createSessionReadCache<T>(options: CacheOptions<T>): {
  read: (key: string, load: (signal: AbortSignal) => Promise<T>, signal?: AbortSignal, version?: string) => Promise<T>
} {
  interface PendingRead {
    controller: AbortController
    promise: Promise<T>
    readers: number
    version?: string
  }
  const values = new Map<string, { value: T; loadedAt: number; expires: number; bytes: number; version?: string }>()
  const pending = new Map<string, PendingRead>()
  let bytes = 0
  function remove(key: string): void {
    bytes -= values.get(key)?.bytes ?? 0
    values.delete(key)
  }
  function clear(key?: string): void {
    for (const id of key === undefined ? [...values.keys()] : [key]) remove(id)
    for (const id of key === undefined ? [...pending.keys()] : [key]) {
      const request = pending.get(id)
      pending.delete(id)
      request?.controller.abort()
    }
  }
  const caches = groups.get(options.group) ?? new Set()
  let sessionKey = options.sessionKey?.()
  function synchronizeSession(): void {
    const next = options.sessionKey?.()
    if (next !== sessionKey) clear()
    sessionKey = next
  }
  caches.add({ clear, synchronizeSession, sessionChanged(event) {
    const next = options.sessionKey?.()
    // Ordinary access-token renewal must not cancel the API request renewing it.
    if (!options.sessionKey || next !== sessionKey || (event as CustomEvent).detail === null) clear()
    sessionKey = next
  } })
  groups.set(options.group, caches)
  if (!sessionEvents.size) {
    // Other tabs do not dispatch the local token event. Retire pending reads
    // immediately, even when the new account never opens this catalogue.
    window.addEventListener('storage', event => {
      if (event.key !== null && event.key !== 'galaris:session-generation' && event.key !== 'access_token') return
      for (const caches of groups.values()) for (const cache of caches) cache.synchronizeSession()
    })
  }
  if (!sessionEvents.has(options.sessionEvent)) {
    window.addEventListener(options.sessionEvent, event => {
      for (const caches of groups.values()) for (const cache of caches) cache.sessionChanged(event)
    })
    sessionEvents.add(options.sessionEvent)
  }
  function remember(key: string, value: T, version?: string): void {
    const size = options.size?.(value) ?? 1
    const limit = options.maxBytes ?? Infinity
    const maxAgeMs = typeof options.maxAgeMs === 'function' ? options.maxAgeMs(key, value) : options.maxAgeMs
    if (maxAgeMs <= 0 || size > limit) return
    const now = Date.now()
    for (const [id, entry] of values) if (entry.expires <= now || now < entry.loadedAt) remove(id)
    remove(key)
    values.set(key, { value, loadedAt: now, expires: now + maxAgeMs, bytes: size, version })
    bytes += size
    while (values.size > options.maxEntries || bytes > limit) {
      const oldest = values.keys().next().value
      if (oldest === undefined) break
      remove(oldest)
    }
  }
  return {
    async read(key, load, signal, version) {
      synchronizeSession()
      signal?.throwIfAborted()
      const cached = values.get(key)
      const now = Date.now()
      if (cached && cached.loadedAt <= now && now < cached.expires && (version === undefined || version === cached.version)
        && options.isFresh?.(cached.value, version) !== false) {
        await Promise.resolve()
        synchronizeSession()
        signal?.throwIfAborted()
        if (values.get(key) !== cached) throw new DOMException('Read invalidated', 'AbortError')
        values.delete(key)
        values.set(key, cached)
        return cached.value
      }
      remove(key)
      let request = pending.get(key)
      if (request && version !== undefined && request.version !== version) {
        clear(key)
        request = undefined
      }
      if (!request) {
        const controller = new AbortController()
        const promise = Promise.resolve().then(() => {
          controller.signal.throwIfAborted()
          return load(controller.signal)
        }).then(value => {
          synchronizeSession()
          controller.signal.throwIfAborted()
          remember(key, value, version)
          return value
        }).finally(() => {
          if (pending.get(key)?.controller === controller) pending.delete(key)
        })
        request = { controller, readers: 0, version, promise }
        pending.set(key, request)
      }
      const shared = request
      shared.readers++
      return new Promise<T>((resolve, reject) => {
        let settled = false
        function finish(): boolean {
          if (settled) return false
          settled = true
          signal?.removeEventListener('abort', abort)
          shared.controller.signal.removeEventListener('abort', abort)
          if (--shared.readers === 0 && pending.get(key) === shared) {
            pending.delete(key)
            shared.controller.abort()
          }
          return true
        }
        function abort(): void {
          if (finish()) reject(new DOMException('Read cancelled', 'AbortError'))
        }
        signal?.addEventListener('abort', abort, { once: true })
        shared.controller.signal.addEventListener('abort', abort, { once: true })
        shared.promise.then(value => { if (finish()) resolve(value) }, error => { if (finish()) reject(error) })
      })
    },
  }
}

/** JSON catalogues keep response metadata, but never share editable objects with consumers. */
export function createSessionResponseCache<T>(options: { group: string; sessionEvent: string; sessionKey?: () => string; maxAgeMs: number }): {
  read: (load: (signal: AbortSignal) => Promise<AxiosResponse<T>>, force?: boolean) => Promise<AxiosResponse<T>>
} {
  const cache = createSessionReadCache<AxiosResponse<T>>({
    ...options, maxEntries: 1, maxBytes: 16 * 1024 * 1024,
    size: response => JSON.stringify(response.data).length * 2,
  })
  return {
    async read(load, force = false) {
      if (force) invalidateSessionReads(options.group)
      const response = await cache.read('all', load)
      return { ...response, data: structuredClone(response.data) }
    },
  }
}
