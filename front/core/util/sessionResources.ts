import { api, AUTH_TOKEN_CHANGED_EVENT, getStoredAccessToken, sessionGeneration } from '@/core/api'
import { createSessionReadCache, invalidateSessionReads, onSessionReadInvalidation, type RefreshedPrivilege } from './sessionReadCache'
import { queuePreview } from './previewQueue'
import { discardStoredImage, readStoredImage, removeStoredImages, saveStoredImage } from './sessionImageStorage'

/** Small JSON catalogues, scoped to the current authenticated session. */
export function createSessionCatalogueCache<T>(group: string, maxAgeMs: number) {
  const cache = createSessionReadCache<T>({
    sessionEvent: AUTH_TOKEN_CHANGED_EVENT, sessionKey: sessionGeneration, group,
    maxAgeMs, maxEntries: 16, maxBytes: 8 * 1024 * 1024,
    size: value => JSON.stringify(value).length * 2,
  })
  return {
    async read(key: string, load: (signal: AbortSignal) => Promise<T>, signal?: AbortSignal): Promise<T> {
      return structuredClone(await cache.read(key, load, signal))
    },
  }
}

interface ImageSnapshot { blob: Blob | null; version?: string; savedAt: number }
const imageAgeMs = 60_000
const accessChange = 'session-image-access'
const imageCaches = new Map<string, ReturnType<typeof createSessionReadCache<ImageSnapshot>>>()
const imageGroups = new Set<string>()
const peerListeners = new Map<string, Set<(key: string) => void>>()
let channel: BroadcastChannel | undefined
let session: string | null = null

function freshImage(image: ImageSnapshot, version?: string): boolean {
  if (version !== undefined && image.version !== version) return false
  if (version !== undefined && image.blob) return true
  const age = Date.now() - image.savedAt
  return age >= 0 && age < imageAgeMs
}

function clearPrivateImages(refreshed?: RefreshedPrivilege): void {
  // Authorizations may change while the login and portrait revisions remain unchanged.
  if (getStoredAccessToken()) void removeStoredImages(sessionGeneration())
  for (const group of imageGroups) invalidateSessionReads(group, undefined, refreshed)
}

/** Share only the invalidated identity. Peers always use their own authorized readers. */
export function broadcastImageChange(group: string, key: string): void {
  if (!channel || session !== sessionGeneration() || !getStoredAccessToken()) return
  try { channel.postMessage({ group, key }) }
  catch { /* Local changes remain valid if the browser blocks cross-tab messages. */ }
}

/** A peer must confirm access against its own session before reloading images. */
export function notifyPrivilegeChange(action: 'recheck' | 'clear'): void {
  broadcastImageChange(accessChange, action)
}

export function onPeerImageChange(group: string, listener: (key: string) => void): () => void {
  const listeners = peerListeners.get(group) ?? new Set()
  listeners.add(listener)
  peerListeners.set(group, listeners)
  return () => {
    listeners.delete(listener)
    if (!listeners.size) peerListeners.delete(group)
  }
}

const readSessions = new EventTarget()

function watchStoredSession(): void {
  // A reader may already own data when the cookie is renewed before an
  // access token is stored. Only a new generation or a logout retires it.
  let readerSession: string | null = sessionGeneration()
  function synchronizeSession(authenticated: boolean): void {
    const next = authenticated ? sessionGeneration() : null
    if (next === session) return
    if (session !== null) void removeStoredImages(session)
    channel?.close()
    channel = undefined
    session = next
    if (next === null || !window.BroadcastChannel) return
    try {
      const peer = new window.BroadcastChannel(`galaris:images:${next}`)
      channel = peer
      peer.onmessage = ({ data }) => {
        if (peer !== channel || next !== sessionGeneration() || !getStoredAccessToken()) return
        if (typeof data?.group !== 'string' || typeof data.key !== 'string') return
        const { group, key } = data
        if (group === accessChange) {
          if (key === 'recheck') invalidateSessionReads('peer-privileges')
          else clearPrivateImages()
          return
        }
        // A pre-mutation request in this tab may still be writing to the shared disk cache.
        if (imageGroups.has(group)) void clearImages(group, key)
        // A visible placeholder may have skipped its first read because no portrait existed.
        else invalidateSessionReads(group, key)
        for (const listener of peerListeners.get(group) ?? []) listener(key)
      }
    } catch { /* Continue with local invalidation when cross-tab storage is unavailable. */ }
  }
  function update(authenticated: boolean): void {
    synchronizeSession(authenticated)
    if (session === readerSession) return
    readerSession = session
    readSessions.dispatchEvent(new CustomEvent('change', { detail: authenticated }))
  }
  synchronizeSession(Boolean(getStoredAccessToken()))
  window.addEventListener(AUTH_TOKEN_CHANGED_EVENT, event => {
    update(Boolean((event as CustomEvent<string | null>).detail))
  })
  onSessionReadInvalidation('privileges', (_, refreshed) => clearPrivateImages(refreshed))
  window.addEventListener('storage', event => {
    if (event.key === null || event.key === 'access_token' || event.key === 'galaris:session-generation') {
      const authenticated = Boolean(getStoredAccessToken())
      if (authenticated || session !== null || (readerSession !== null && readerSession !== sessionGeneration())) {
        update(authenticated)
      }
    }
  })
}

if (typeof window !== 'undefined') watchStoredSession()

/** Reuse image bytes across reloads for this session and authorized endpoint. */
export async function readSessionImage(
  group: string, key: string, path: string,
  { signal, version, endpoint = 'default' }: { signal?: AbortSignal; version?: string; endpoint?: string } = {},
): Promise<Blob | null> {
  const scope = JSON.stringify([group, endpoint])
  let cache = imageCaches.get(scope)
  if (!cache) {
    cache = createSessionReadCache<ImageSnapshot>({
      sessionEvent: AUTH_TOKEN_CHANGED_EVENT, sessionKey: sessionGeneration, group,
      maxAgeMs: (_key, image) => image.version && image.blob ? Infinity : image.savedAt + imageAgeMs - Date.now(),
      isFresh: freshImage,
      maxEntries: 64, maxBytes: 16 * 1024 * 1024, size: image => image.blob?.size ?? 0,
    })
    imageCaches.set(scope, cache)
    imageGroups.add(group)
  }
  const generation = getStoredAccessToken() ? sessionGeneration() : null
  const load = async (sharedSignal: AbortSignal): Promise<ImageSnapshot> => {
    if (generation !== null) {
      const stored = await readStoredImage(scope, key)
      sharedSignal.throwIfAborted()
      if (stored?.session === generation) {
        if (freshImage(stored, version)) return stored
        await discardStoredImage(stored)
      }
    }
    const { data, status } = await queuePreview(() => api.get<Blob>(path, {
      responseType: 'blob',
      signal: sharedSignal,
      headers: { 'Cache-Control': 'no-cache' },
      validateStatus: status => (status >= 200 && status < 300) || status === 404,
    }), sharedSignal)
    const savedAt = Date.now()
    if (status === 404) return { blob: null, version, savedAt }
    if (generation !== null) {
      await saveStoredImage({ group, scope, key, session: generation, version, blob: data }, () =>
        !sharedSignal.aborted && generation === sessionGeneration() && Boolean(getStoredAccessToken()), savedAt)
    }
    return { blob: data, version, savedAt }
  }
  const image = await cache.read(key, load, signal, version)
  // An unversioned reader can join a pending, explicitly versioned disk read.
  if (!freshImage(image, version)) return (await cache.read(key, load, signal, version)).blob
  return image.blob
}

function clearImages(group: string, key: string): Promise<void> | undefined {
  // Queue the disk deletion before listeners start reading the replacement.
  const removed = getStoredAccessToken() ? removeStoredImages(sessionGeneration(), { group, key }) : undefined
  invalidateSessionReads(group, key)
  return removed
}

export async function invalidateSessionImages(group: string, key: string): Promise<void> {
  const removed = clearImages(group, key)
  broadcastImageChange(group, key)
  await removed
}

/** Notify readers about logout and session changes in any tab, once per transition.
 * A routine token refresh must preserve the read that triggered it. */
export function onReadSessionChanged(listener: (authenticated: boolean) => void): () => void {
  const handler = (event: Event): void => listener((event as CustomEvent<boolean>).detail)
  readSessions.addEventListener('change', handler)
  return () => readSessions.removeEventListener('change', handler)
}
