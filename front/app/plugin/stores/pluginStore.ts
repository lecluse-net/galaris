import { defineStore } from 'pinia'
import { sessionGeneration } from '@/core/api'
import { hasStoreCatalogueRead, invalidateSessionReads, invalidateStoreCatalogue, loadStoreCatalogue, withSessionScope } from '@/core/util/facade'
import { pluginApi, type PluginAction, type PluginInventoryEntry, type PluginPreview } from '../services/pluginApi'

export const usePluginStore = withSessionScope(defineStore('plugins', {
  state: () => ({ inventory: [] as PluginInventoryEntry[], catalogue: [] as PluginPreview[] }),
  actions: {
    loadInventory(force = false): Promise<void> {
      return loadStoreCatalogue(this, 'inventory', async current => {
        const rows = await pluginApi.list()
        if (current()) this.inventory = rows
      }, force, () => { this.inventory = [] })
    },
    loadCatalogue(): Promise<void> {
      return loadStoreCatalogue(this, 'catalogue', async current => {
        const rows = await pluginApi.catalogue()
        if (current()) this.catalogue = rows
      }, false, () => { this.catalogue = [] })
    },
    async refreshAfterChange(): Promise<void> {
      const readInventory = hasStoreCatalogueRead(this, 'inventory')
      const readCatalogue = hasStoreCatalogueRead(this, 'catalogue')
      invalidateStoreCatalogue(this, 'inventory')
      invalidateStoreCatalogue(this, 'catalogue')
      invalidateSessionReads('document-formats')
      await Promise.allSettled([
        ...(readInventory ? [this.loadInventory()] : []),
        ...(readCatalogue ? [this.loadCatalogue()] : []),
      ])
    },
    async install(file: File, preview: PluginPreview, force: boolean) {
      const session = sessionGeneration()
      const result = await pluginApi.install(file, preview, force)
      if (session === sessionGeneration()) await this.refreshAfterChange()
      return result
    },
    async change(release: PluginInventoryEntry, action: PluginAction) {
      const session = sessionGeneration()
      const result = await pluginApi.change(release, action)
      if (session === sessionGeneration()) await this.refreshAfterChange()
      return result
    },
  },
}))
