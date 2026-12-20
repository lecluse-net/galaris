import { defineStore } from 'pinia'
import {
  activeStoreCatalogueKeys, invalidateStoreCatalogue, loadStoreCatalogue, onSessionReadInvalidation,
  pruneStoreCatalogues, retainStoreCatalogue, withSessionScope,
} from '@/core/util/facade'
import { fileBrowserService, type FileScheme } from '../services/fileBrowserService'

const schemeMaxAgeMs = 300_000

export const useFileSchemeStore = withSessionScope(defineStore('file-schemes', {
  state: () => ({ byAgent: {} as Partial<Record<number, FileScheme[]>> }),
  actions: {
    retain(agent: number): () => void {
      return retainStoreCatalogue(this, String(agent), () => this.prune(8))
    },
    prune(keep = 0): void {
      pruneStoreCatalogues(this, key => { delete this.byAgent[Number(key)] }, keep)
    },
    load(agent: number, force = false): Promise<void> {
      return loadStoreCatalogue(this, String(agent), async (current, signal) => {
        const schemes = await fileBrowserService.schemes(agent, signal)
        if (current()) this.byAgent[agent] = schemes
      }, force, () => { delete this.byAgent[agent] }, schemeMaxAgeMs)
    },
  },
}), {
  subscribe(store, reset) {
    const privileges = onSessionReadInvalidation('privileges', reset)
    const schemes = onSessionReadInvalidation('file-schemes', key => {
      if (key !== undefined) {
        if (activeStoreCatalogueKeys(store).includes(key)) void store.load(Number(key), true).catch(() => undefined)
        else {
          invalidateStoreCatalogue(store, key, 'discard')
          delete store.byAgent[Number(key)]
        }
        return
      }
      store.prune()
      for (const agent of activeStoreCatalogueKeys(store)) void store.load(Number(agent), true).catch(() => undefined)
    })
    return () => { privileges(); schemes() }
  },
})
