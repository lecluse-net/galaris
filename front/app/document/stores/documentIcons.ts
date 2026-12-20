import { defineStore } from 'pinia'
import { computed, onScopeDispose, ref, watch } from 'vue'
import { AUTH_TOKEN_CHANGED_EVENT, sessionGeneration } from '@/core/api'
import { privileges, usePrivilegeStore } from '@/core/authorize'
import { broadcastImageChange, isCatalogueAccessDenied, onPeerImageChange } from '@/core/util/facade'
import { websocket } from '@/core/websocket'
import { documentService } from '../services/documentService'

// Personal icons can include large data URLs. Only inactive entries count toward retention.
const maxIdleIcons = 512
const maxIdleBytes = 4 * 1024 * 1024
const reuseMs = 30_000

export const useDocumentIcons = defineStore('document.Icons', () => {
  const access = usePrivilegeStore()
  const canReadIcons = computed(() => access.hasAnyPrivilege([
    privileges.DOCUMENT_ACCESS, privileges.DOCUMENT_EDIT, privileges.DOCUMENT_ADMIN,
  ]))
  const icons = ref<Record<string, string | null>>({})
  const errors = ref<Record<string, boolean>>({})
  const saving = ref<Record<string, boolean>>({})
  const session = ref(0)
  const readers = new Map<string, number>()
  let subscribed = false
  const idle = new Map<string, number>()
  const freshUntil = new Map<string, number>()
  let idleBytes = 0
  const pending = new Set<string>()
  const loading = new Set<string>()
  let controller: AbortController | undefined
  const currentSaves = new Set<string>()
  let authSession = sessionGeneration()
  let timer: ReturnType<typeof setTimeout> | undefined

  function removeIdle(id: string): void {
    idleBytes -= idle.get(id) ?? 0
    idle.delete(id)
  }
  function discard(id: string): void {
    removeIdle(id)
    freshUntil.delete(id)
    delete icons.value[id]
    delete errors.value[id]
    if (!saving.value[id]) delete saving.value[id]
  }
  function record(id: string, icon: string | null): void {
    icons.value[id] = icon
    errors.value[id] = false
    freshUntil.set(id, Date.now() + reuseMs)
  }
  function rememberUnused(id: string): void {
    if (readers.has(id) || saving.value[id]) return
    const bytes = (icons.value[id]?.length ?? 0) * 2
    if ((!(id in icons.value) && !errors.value[id]) || bytes > maxIdleBytes) { discard(id); return }
    removeIdle(id)
    idle.set(id, bytes)
    idleBytes += bytes
    while (idle.size > maxIdleIcons || idleBytes > maxIdleBytes) {
      discard(idle.keys().next().value!)
    }
  }
  function schedule(): void {
    // A save can supersede the last item in a batch before the next view starts reading.
    if (controller && !loading.size) {
      controller.abort()
      controller = undefined
    }
    if (!controller && pending.size) timer ??= setTimeout(() => { timer = undefined; void flush() }, 0)
  }
  function retain(id: string): () => void {
    const epoch = session.value
    let released = false
    if (!subscribed) {
      websocket.onEvent('document', 'invalidate', revalidate)
      subscribed = true
    }
    readers.set(id, (readers.get(id) ?? 0) + 1)
    ensure(id)
    return () => {
      if (released || epoch !== session.value) return
      released = true
      const count = readers.get(id) ?? 0
      if (count > 1) { readers.set(id, count - 1); return }
      readers.delete(id)
      pending.delete(id)
      loading.delete(id)
      if (!loading.size) schedule()
      rememberUnused(id)
      // Vue can replace a list with another reader during the same render.
      if (!readers.size) queueMicrotask(() => {
        if (subscribed && !readers.size) stopListening()
      })
    }
  }
  function ensure(id: string): void {
    if (!canReadIcons.value || saving.value[id] || loading.has(id)) return
    if (idle.has(id)) {
      const remaining = (freshUntil.get(id) ?? 0) - Date.now()
      if (remaining <= 0 || remaining > reuseMs) discard(id)
      else removeIdle(id)
    }
    if (id in icons.value && !errors.value[id]) { rememberUnused(id); return }
    pending.add(id)
    schedule()
  }
  async function flush(): Promise<void> {
    while (pending.size) {
      for (const id of pending) {
        pending.delete(id)
        loading.add(id)
        if (loading.size === 500) break
      }
      const current = controller = new AbortController()
      try {
        const result = await documentService.resolveDocumentIcons([...loading], current.signal)
        if (controller !== current) return
        for (const id of loading) record(id, result[id] ?? null)
      } catch (error) {
        if (controller !== current) return
        const denied = isCatalogueAccessDenied(error)
        for (const id of loading) {
          if (denied) discard(id)
          errors.value[id] = true
        }
      } finally {
        if (controller === current) {
          for (const id of loading) rememberUnused(id)
          loading.clear()
          controller = undefined
        }
      }
    }
  }
  async function save(id: string, icon: string | null): Promise<boolean> {
    if (!canReadIcons.value || saving.value[id]) return false
    const epoch = session.value
    let denied = false
    currentSaves.add(id)
    // Ignore any older response for this document without cancelling the rest of the batch.
    pending.delete(id)
    loading.delete(id)
    if (pending.size) schedule()
    removeIdle(id)
    saving.value[id] = true
    try {
      const result = await documentService.saveDocumentIcon(id, icon)
      if (session.value !== epoch) return false
      if (currentSaves.has(id)) record(id, result.icon)
      broadcastImageChange('document-icon', id)
      return true
    } catch (error) {
      if (session.value !== epoch) return false
      denied = isCatalogueAccessDenied(error)
      throw error
    } finally {
      if (session.value === epoch) {
        currentSaves.delete(id)
        saving.value[id] = false
        if (denied) discard(id)
        else if (readers.has(id)) ensure(id)
        else rememberUnused(id)
      }
    }
  }
  const stopPeerChanges = onPeerImageChange('document-icon', id => {
    currentSaves.delete(id)
    loading.delete(id)
    discard(id)
    if (readers.has(id)) ensure(id)
    if (!loading.size) schedule()
  })
  function clearReads(revoke = true): void {
    controller?.abort()
    controller = undefined
    clearTimeout(timer); timer = undefined
    pending.clear(); loading.clear(); freshUntil.clear()
    if (revoke) {
      currentSaves.clear()
      icons.value = {}; errors.value = {}
      idle.clear(); idleBytes = 0
    } else {
      for (const id of idle.keys()) discard(id)
    }
    for (const id in saving.value) if (!saving.value[id]) delete saving.value[id]
  }
  function refresh(revoke: boolean): void {
    clearReads(revoke)
    if (!readers.size) return
    timer = setTimeout(() => {
      timer = undefined
      for (const id of readers.keys()) if (!saving.value[id] && !freshUntil.has(id)) pending.add(id)
      void flush()
    }, 40)
  }
  function revalidate(): void { refresh(true) }
  function stopListening(): void {
    if (subscribed) websocket.offEvent('document', 'invalidate', revalidate)
    subscribed = false
    // Sharing can be revoked while the library is closed.
    clearReads()
  }
  function reset(): void {
    ++session.value
    readers.clear()
    saving.value = {}
    stopListening()
  }
  function changeSession(event: Event): void {
    const current = sessionGeneration()
    // A refresh rotates the token within the same session, including pending icon commands.
    if ((event as CustomEvent<string | null>).detail !== null && current === authSession) return
    authSession = current
    reset()
  }
  watch(canReadIcons, allowed => { if (!allowed) reset() }, { flush: 'sync' })
  let connectedOnce = websocket.isConnected.value
  watch(websocket.isConnected, connected => {
    if (!connected) return
    if (connectedOnce && subscribed) refresh(false)
    connectedOnce = true
  })
  window.addEventListener(AUTH_TOKEN_CHANGED_EVENT, changeSession)
  window.addEventListener('storage', changeSession)
  onScopeDispose(() => {
    reset()
    stopPeerChanges()
    window.removeEventListener(AUTH_TOKEN_CHANGED_EVENT, changeSession)
    window.removeEventListener('storage', changeSession)
  })
  return { icons, errors, saving, session, canReadIcons, retain, ensure, save }
})
