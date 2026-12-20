import { ref, shallowRef, watch } from 'vue'
import { privileges, usePrivilegeStore } from '@/core/authorize'
import { mailService, type MailApproverOption } from './services/mailService'

/** Retain only the labels needed by the current view, while it has access. */
export function useMailApprovers<T>(
  context: () => boolean | string,
  select: (users: MailApproverOption[]) => T,
  onError: (error: unknown) => void,
) {
  const access = usePrivilegeStore()
  const choices = shallowRef(select([]))
  const loading = ref(false)
  // QSelect with map-options keeps the previous selected label even when its options are cleared.
  const contextKey = ref(0)
  watch([context, () => access.privileges], async ([needed], _, cleanup) => {
    contextKey.value++
    choices.value = select([])
    loading.value = false
    if (!needed || !access.hasAnyPrivilege([
      privileges.CONNECTION_ACCESS, privileges.CONNECTION_EDIT, privileges.SERVICE_EDIT,
    ])) return

    const controller = new AbortController()
    cleanup(() => controller.abort())
    loading.value = true
    try {
      const { data } = await mailService.listApprovers(controller.signal)
      if (!controller.signal.aborted) choices.value = select(data)
    } catch (error) {
      if (!controller.signal.aborted && !(error instanceof DOMException && error.name === 'AbortError')) onError(error)
    } finally {
      if (!controller.signal.aborted) loading.value = false
    }
  }, { immediate: true })
  return { choices, loading, contextKey }
}
