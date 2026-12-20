import { computed, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import { onReadSessionChanged } from '@/core/util/facade'
import { privileges, usePrivilegeStore } from '@/core/authorize'
import { contactService } from './services/contactService'
import type { Contact } from './types'
import { CONTACT_CHANGED_EVENT } from './contactResource'

/** A live, uncached read: late replies and revoked sessions never revive a card. */
export function useContactResource(identifier: () => string, refreshOnChange = true) {
  const permissions = usePrivilegeStore()
  const sessionAvailable = ref(true)
  const canRead = computed(() => sessionAvailable.value && permissions.hasAnyPrivilege([privileges.CONTACT_ACCESS, privileges.CONTACT_EDIT]))
  const canEdit = computed(() => sessionAvailable.value && permissions.hasPrivilege(privileges.CONTACT_EDIT))
  const contact = ref<Contact | null>(null), loading = ref(false), error = ref(false), revision = ref(0)
  const refresh = (): void => { revision.value++ }
  const unsubscribeSession = onReadSessionChanged(authenticated => {
    sessionAvailable.value = authenticated
    refresh()
  })
  const changed = (event: Event): void => {
    if (refreshOnChange && (event as CustomEvent<string[]>).detail.includes(identifier())) refresh()
  }
  watch([identifier, revision, canRead], async ([id, , allowed], _, cleanup) => {
    const request = new AbortController()
    cleanup(() => request.abort())
    contact.value = null; error.value = false; loading.value = false
    if (!allowed) { error.value = true; return }
    loading.value = true
    try {
      const value = await contactService.get(id, request.signal)
      if (!request.signal.aborted) contact.value = value
    } catch { if (!request.signal.aborted) error.value = true }
    finally { if (!request.signal.aborted) loading.value = false }
  }, { immediate: true })
  onMounted(() => {
    window.addEventListener(CONTACT_CHANGED_EVENT, changed)
  })
  onBeforeUnmount(() => {
    unsubscribeSession()
    window.removeEventListener(CONTACT_CHANGED_EVENT, changed)
  })
  return { contact, loading, error, canEdit, refresh }
}
