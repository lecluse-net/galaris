import { computed, onScopeDispose, watch } from 'vue'
import { privileges, usePrivilegeStore } from '@/core/authorize'
import {
  onReadSessionChanged, onSessionReadInvalidation, retainStoreCatalogue, storeCatalogueReadState, useActiveCatalogueReader,
} from '@/core/util/facade'
import { useHarnessCatalogueStore } from '../stores/harnessCatalogueStore'

/** A new role can have identical grants without owning the previous role's draft. */
export function onHarnessDraftReset(clear: () => void, isCreation = () => false) {
  const stopSession = onReadSessionChanged(clear)
  const stopAccess = onSessionReadInvalidation('privileges', (_, refreshed) => {
    if (refreshed?.(privileges.HARNESS_CONFIG_EDIT) !== 'retained'
      || (!isCreation() && refreshed(privileges.AGENT_MANAGE_ALL) !== 'retained')) clear()
  })
  onScopeDispose(() => { stopSession(); stopAccess() })
}

/** Work settings and Harness settings have independent permissions and reads. */
export function useHarnessProjection(key: 'entries' | 'configurations' | 'pipeline', visible = () => true) {
  const catalogue = useHarnessCatalogueStore()
  const access = usePrivilegeStore()
  const codes = key === 'pipeline'
    ? [privileges.WORK_CONFIG_ACCESS, privileges.WORK_CONFIG_EDIT]
    : [privileges.HARNESS_CONFIG_ACCESS, privileges.HARNESS_CONFIG_EDIT]
  const allowed = computed(() => access.hasAnyPrivilege(codes) && visible())
  const active = useActiveCatalogueReader(
    () => allowed.value ? key : undefined,
    name => retainStoreCatalogue(catalogue, name),
  )
  const state = storeCatalogueReadState(catalogue, key)
  async function load() {
    if (!active.value || !allowed.value) return
    try {
      if (key === 'entries') await catalogue.loadEntries()
      else if (key === 'pipeline') await catalogue.loadPipelineOptions()
      else await catalogue.loadConfigurations()
    } catch { /* The shared request state exposes the current error and retry. */ }
  }
  watch([active, allowed, () => catalogue.accessRevision], load, { immediate: true })
  return {
    catalogue, load, state,
    loading: computed(() => state.pending),
    failed: computed(() => state.error !== null),
  }
}
