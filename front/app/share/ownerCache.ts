import { createSessionCatalogueCache, invalidateSessionReads, onSessionReadInvalidation } from '@/core/util/facade'

// Owner pickers may be used without ever mounting the agent directory.
onSessionReadInvalidation('agent-selection', () => invalidateSessionReads('owner-options'))
onSessionReadInvalidation('privileges', () => invalidateSessionReads('owner-options'))

/** Each domain retains its authorization scope and returns independent editable copies. */
export function createOwnerOptionsCache<T>() {
  return createSessionCatalogueCache<T>('owner-options', 300_000)
}
