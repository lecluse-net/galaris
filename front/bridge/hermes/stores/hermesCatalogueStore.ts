import { defineStore } from 'pinia'
import { sessionGeneration } from '@/core/api'
import { invalidateStoreCatalogue, loadStoreCatalogue, withSessionScope } from '@/core/util/facade'
import { hermesService, type HermesAgent, type HermesConfigUpdate } from '../services/hermesService'

export const useHermesCatalogueStore = withSessionScope(defineStore('hermes-catalogue', {
  state: () => ({ configurations: [] as HermesAgent[] }),
  actions: {
    load(): Promise<void> {
      return loadStoreCatalogue(this, 'configurations', async current => {
        const { data } = await hermesService.listAgents()
        if (current()) this.configurations = data
      }, false, () => { this.configurations = [] })
    },
    async update(id: number, values: HermesConfigUpdate): Promise<HermesAgent> {
      const session = sessionGeneration()
      const { data } = await hermesService.updateConfig(id, values)
      if (session === sessionGeneration()) {
        invalidateStoreCatalogue(this, 'configurations', true)
        this.configurations = [...this.configurations.filter(row => row.id !== id), data]
      }
      return data
    },
  },
}))
