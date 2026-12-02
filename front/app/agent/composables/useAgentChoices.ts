import { computed, reactive } from 'vue'
import { useAgentStore } from '../stores/agentStore'
import type { AgentSelectionScope } from '../services/agentSelectionService'

/** Reactive projection of the authorized catalogue used by this selector. */
export function useAgentChoices(scope: () => AgentSelectionScope = () => 'management') {
  const store = useAgentStore()
  const agents = computed(() => store.selections[scope()] ?? [])
  const sortedAgents = computed(() => [...agents.value].sort((a, b) => a.label.localeCompare(b.label)))
  const loading = computed(() => Boolean(store.selectionLoading[scope()]))
  return reactive({ agents, sortedAgents, loading, fetchAgents: () => store.loadSelection(scope()) })
}
