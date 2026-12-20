import { effectScope, ref, watch } from 'vue'
import { getActivePinia } from 'pinia'
import { AUTH_TOKEN_CHANGED_EVENT, getStoredAccessToken, sessionGeneration } from '@/core/api'
import { privileges, usePrivilegeStore } from '@/core/authorize'
import { chatService } from './services/chatService'

/**
 * Confirmed global activation state.
 *
 * `null` means that the backend has not answered yet.  A transient startup or
 * network failure must not hide a navigation item from an otherwise authorized
 * user; only an explicit `{ enabled: false }` response does that.
 */
export const chatAvailable = ref<boolean | null>(null)
let observing = false
let revision = 0
let session = sessionGeneration()
// Undefined until the access check settles for this session.
let authorized: boolean | undefined
const accessCodes = [privileges.CHAT_ACCESS, privileges.MESSAGING_CONFIG_ACCESS, privileges.MESSAGING_CONFIG_EDIT]

function observeAccess(): boolean {
  const pinia = getActivePinia()
  if (observing || !pinia) return false
  observing = true
  const store = usePrivilegeStore(pinia)
  // Match the lifetime of the module's window listeners, across Sidebar mounts.
  effectScope(true).run(() => watch(() => {
    const granted = store.hasAnyPrivilege(accessCodes)
    return store.loaded ? granted : undefined
  }, granted => {
    // On a direct link the page can finish before the first privilege list.
    // Reuse only its activation flag. A new page, focus or reconnect reads again.
    if (granted && authorized === undefined && chatAvailable.value !== null && session === sessionGeneration() && getStoredAccessToken()) {
      authorized = true
      return
    }
    void refreshChatAvailability()
  }, { immediate: true, flush: 'sync' }))
  return true
}

export function isChatNavigationVisible(): boolean {
  observeAccess()
  return chatAvailable.value !== false
}

export async function readChatStatus() {
  const current = revision
  const generation = sessionGeneration()
  const status = await chatService.status()
  if (current === revision && generation === sessionGeneration() && getStoredAccessToken() && authorized !== false) {
    chatAvailable.value = status.enabled
  }
  return status
}

export async function refreshChatAvailability(): Promise<void> {
  revision++
  const pinia = getActivePinia()
  const store = pinia && usePrivilegeStore(pinia)
  if (!getStoredAccessToken() || !store?.loaded || !store.hasAnyPrivilege(accessCodes)) {
    if (authorized) chatService.invalidateStatus()
    authorized = store?.loaded ? false : undefined
    chatAvailable.value = null
    return
  }
  authorized = true
  try {
    await readChatStatus()
  } catch {
    // Keep the last confirmed value. RBAC independently hides the item when the
    // current role lacks access, while a backend startup race can recover on
    // focus/online without leaving the menu permanently absent.
  }
}

window.addEventListener(AUTH_TOKEN_CHANGED_EVENT, () => {
  if (session !== sessionGeneration() || !getStoredAccessToken()) {
    session = sessionGeneration()
    revision++
    authorized = undefined
    chatAvailable.value = null
  }
  observeAccess()
})
function refreshWhenReady(): void {
  if (!observeAccess()) void refreshChatAvailability()
}
window.addEventListener('focus', refreshWhenReady)
window.addEventListener('online', refreshWhenReady)
