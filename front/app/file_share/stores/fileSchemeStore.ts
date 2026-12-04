import { defineStore } from 'pinia'
import { activeStoreCatalogueKeys, loadStoreCatalogue, onSessionReadInvalidation, withSessionScope } from '@/core/util/facade'
import { fileBrowserService, type FileScheme } from '../services/fileBrowserService'

export const useFileSchemeStore = withSessionScope(defineStore('file-schemes', {
  state: () => ({ byAgent: {} as Partial<Record<number, FileScheme[]>> }),
  actions: {
    load(agent: number, force = false): Promise<void> {
      return loadStoreCatalogue(this, String(agent), async current => {
        const schemes = await fileBrowserService.schemes(agent)
        if (current()) this.byAgent[agent] = schemes
      }, force, () => { delete this.byAgent[agent] })
    },
  },
}), {
  subscribe(store) {
    return onSessionReadInvalidation('file-schemes', () => {
      for (const agent of activeStoreCatalogueKeys(store)) void store.load(Number(agent), true).catch(() => undefined)
    })
  },
})
