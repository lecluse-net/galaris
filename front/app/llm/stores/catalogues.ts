import { watch } from 'vue'
import { sessionGeneration } from '@/core/api'
import { onSessionReadInvalidation, retainStoreCatalogue, useActiveCatalogueReader } from '@/core/util/facade'

type CatalogueStore = { accessRevision: number }
type Catalogue = [CatalogueStore, 'catalog' | 'llms' | 'providers' | 'profiles' | 'personal-options']

/** Kept-alive panels release their live subscriptions while hidden. */
export function useLlmCatalogues(
    enabled: () => boolean, catalogues: [Catalogue, ...Catalogue[]], load: () => void | Promise<void>, immediate = true,
) {
    const active = useActiveCatalogueReader(() => enabled() ? catalogues : undefined, entries => {
        const releases = entries.map(([store, key]) => retainStoreCatalogue(store, key))
        return () => releases.forEach(release => release())
    })
    watch(() => active.value && enabled() ? catalogues[0][0].accessRevision : undefined, revision => {
        if (revision !== undefined) return load()
    }, { immediate })
    return active
}

export function observeLlmAccess(store: CatalogueStore, reset: () => void) {
    return onSessionReadInvalidation('privileges', () => {
        const revision = store.accessRevision + 1
        reset()
        store.accessRevision = revision
    })
}

/** A write may finish after a role switch within the same session. */
export function captureLlmAccess(store: CatalogueStore) {
    const session = sessionGeneration()
    const revision = store.accessRevision
    return () => session === sessionGeneration() && revision === store.accessRevision
}
