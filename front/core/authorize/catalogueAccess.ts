import { sessionGeneration } from '@/core/api'
import { onSessionReadInvalidation } from '@/core/util/facade'

type AdministrationCatalogue = { accessRevision: number }

export function observeAdministrationAccess(store: AdministrationCatalogue, reset: () => void): () => void {
  return onSessionReadInvalidation('privileges', () => {
    const revision = store.accessRevision + 1
    reset()
    store.accessRevision = revision
  })
}

/** Writes can complete after the active role changes within one session. */
export function captureAdministrationAccess(store: AdministrationCatalogue): () => boolean {
  const session = sessionGeneration()
  const revision = store.accessRevision
  return () => session === sessionGeneration() && revision === store.accessRevision
}
