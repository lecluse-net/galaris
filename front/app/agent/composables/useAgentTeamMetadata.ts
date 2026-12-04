import { computed, watch } from 'vue'
import { useAgentStore } from '../stores/agentStore'
import type { AgentSelectionOption, AgentSelectionScope } from '../services/agentSelectionService'

/** Display metadata only: the consumer remains responsible for eligible choices. */
export function useAgentTeamMetadata(
  scope: () => AgentSelectionScope = () => 'management',
  provided: () => readonly AgentSelectionOption[] | undefined = () => undefined,
) {
  const store = useAgentStore()
  const metadata = computed(() => store.selections[scope()] ?? [])
  let opened = false
  function close(): void { opened = false }
  async function open(): Promise<void> {
    opened = true
    if (provided() !== undefined) return
    try {
      await store.loadSelection(scope())
    } catch { /* Preserve eligible choices; retry grouping on reopening. */ }
  }
  watch([scope, () => store.selections[scope()]], ([, agents]) => { if (opened && !agents) void open() })
  return { metadata, open, close }
}
