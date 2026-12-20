import { computed, reactive, watch } from 'vue'
import { hasStoreCatalogueRead, retainStoreCatalogue, useActiveCatalogueReader } from '@/core/util/facade'
import { useAgentStore, waitForAgentSelection } from '../stores/agentStore'
import type { AgentSelectionScope } from '../services/agentSelectionService'

export function useAgentSelectionReader(scope: () => AgentSelectionScope | undefined) {
  const store = useAgentStore()
  const active = useActiveCatalogueReader(scope, key => retainStoreCatalogue(store, `selection:${key}`))
  return { store, active }
}

/** Reactive projection of the authorized catalogue used by this selector. */
export function useAgentChoices(
  scope: () => AgentSelectionScope = () => 'management',
  enabled: () => boolean = () => true,
) {
  const { store, active } = useAgentSelectionReader(() => enabled() ? scope() : undefined)
  let resume: AgentSelectionScope | undefined
  watch(active, visible => {
    const key = scope()
    if (!visible) resume = enabled() && hasStoreCatalogueRead(store, `selection:${key}`) ? key : undefined
    else if (enabled() && key === resume) void store.loadSelection(key).catch(() => undefined)
  }, { flush: 'sync' })
  const agents = computed(() => store.selections[scope()] ?? [])
  const sortedAgents = computed(() => [...agents.value].sort((a, b) => a.label.localeCompare(b.label)))
  const loading = computed(() => Boolean(store.selectionLoading[scope()]))
  const fetchAgents = (signal?: AbortSignal) =>
    signal ? waitForAgentSelection(store, scope(), signal) : store.loadSelection(scope())
  return reactive({ agents, sortedAgents, loading, fetchAgents })
}
