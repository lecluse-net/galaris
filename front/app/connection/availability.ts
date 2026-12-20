import { effectScope, ref, watch } from 'vue'
import { getActivePinia } from 'pinia'
import { AUTH_TOKEN_CHANGED_EVENT, getStoredAccessToken, sessionGeneration } from '@/core/api'
import { privileges, usePrivilegeStore } from '@/core/authorize'
import { createSessionReadCache, invalidateSessionReads } from '@/core/util/facade'
import { mailService } from './services/mailService'
import { CONNECTIONS_CHANGED_EVENT } from './contracts'

const mailAvailable = ref(false)
const statusReads = createSessionReadCache<boolean>({
  sessionEvent: AUTH_TOKEN_CHANGED_EVENT, sessionKey: sessionGeneration,
  group: 'mail-status', maxAgeMs: 0, maxEntries: 1,
})
let observing = false
let revision = 0
let session = sessionGeneration()

function observeAccess(): boolean {
  const pinia = getActivePinia()
  if (observing || !pinia) return false
  observing = true
  const store = usePrivilegeStore(pinia)
  // Match the lifetime of the module's window listeners, across Sidebar mounts.
  effectScope(true).run(() => watch(() => [store.loaded, store.hasAnyPrivilege([privileges.MAIL_ACCESS, privileges.MAIL_EDIT])],
    () => void refreshMailAvailability(), { immediate: true, flush: 'sync' }))
  return true
}

export function isMailNavigationVisible(): boolean {
  observeAccess()
  return mailAvailable.value
}

async function refreshMailAvailability(): Promise<void> {
  const current = ++revision
  const pinia = getActivePinia()
  const generation = sessionGeneration()
  if (!pinia || !getStoredAccessToken() || !usePrivilegeStore(pinia).loaded
    || !usePrivilegeStore(pinia).hasAnyPrivilege([privileges.MAIL_ACCESS, privileges.MAIL_EDIT])) {
    invalidateSessionReads('mail-status')
    mailAvailable.value = false
    return
  }
  try {
    const enabled = await statusReads.read('current', async signal => (await mailService.status(signal)).data.enabled)
    if (current === revision && generation === sessionGeneration() && getStoredAccessToken()) mailAvailable.value = enabled
  } catch {
    // Keep the last confirmed state across transient startup/network failures.
  }
}

window.addEventListener(AUTH_TOKEN_CHANGED_EVENT, () => {
  if (session !== sessionGeneration() || !getStoredAccessToken()) {
    session = sessionGeneration()
    revision++
    mailAvailable.value = false
  }
  observeAccess()
})
function refreshWhenReady(): void {
  if (!observeAccess()) void refreshMailAvailability()
}
window.addEventListener('focus', refreshWhenReady)
window.addEventListener('online', refreshWhenReady)
window.addEventListener(CONNECTIONS_CHANGED_EVENT, () => {
  invalidateSessionReads('mail-status')
  refreshWhenReady()
})
