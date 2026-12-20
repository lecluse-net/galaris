import { computed, ref, watch } from 'vue'
import { useAgentSelectionReader } from './useAgentChoices'
import type { AgentSelectionOption, AgentSelectionScope } from '../services/agentSelectionService'

/** Display metadata only: the consumer remains responsible for eligible choices. */
export function useAgentTeamMetadata(
  scope: () => AgentSelectionScope = () => 'management',
  provided: () => readonly AgentSelectionOption[] | undefined = () => undefined,
) {
  const opened = ref(false)
  const { store, active } = useAgentSelectionReader(() => opened.value && provided() === undefined ? scope() : undefined)
  const metadata = computed(() => store.selections[scope()] ?? [])
  function close(): void { opened.value = false }
  async function open(): Promise<void> {
    opened.value = true
    if (!active.value || provided() !== undefined) return
    try {
      await store.loadSelection(scope())
    } catch { /* Preserve eligible choices; retry grouping on reopening. */ }
  }
  // The store refreshes retained scopes. Clearing a snapshot on logout is not a request.
  watch([scope, () => provided() !== undefined, active], () => {
    if (opened.value) void open()
  })
  return { metadata, open, close }
}
