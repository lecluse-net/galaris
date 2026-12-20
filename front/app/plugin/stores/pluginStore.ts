import { defineStore } from 'pinia'
import { sessionGeneration } from '@/core/api'
import { invalidateSessionReads, invalidateStoreCatalogue, loadStoreCatalogue, onSessionReadInvalidation, withSessionScope } from '@/core/util/facade'
import { pluginApi, type PluginAction, type PluginInventoryEntry, type PluginPreview } from '../services/pluginApi'

export const usePluginStore = withSessionScope(defineStore('plugins', {
  state: () => ({ inventory: [] as PluginInventoryEntry[], catalogue: [] as PluginPreview[] }),
  actions: {
    loadInventory(force = false): Promise<void> {
      return loadStoreCatalogue(this, 'inventory', async (current, signal) => {
        const rows = await pluginApi.list(signal)
        if (current()) this.inventory = rows
      }, force, () => { this.inventory = [] })
    },
    loadCatalogue(): Promise<void> {
      return loadStoreCatalogue(this, 'catalogue', async (current, signal) => {
        const rows = await pluginApi.catalogue(signal)
        if (current()) this.catalogue = rows
      }, false, () => { this.catalogue = [] })
    },
    invalidateAfterChange(): void {
      // The inventory page reconciles the result while mounted. The install
      // dialog closes on success and requests the new catalogue on next open.
      invalidateStoreCatalogue(this, 'inventory')
      invalidateStoreCatalogue(this, 'catalogue')
      this.catalogue = []
      invalidateSessionReads('document-formats')
    },
    async install(file: File, preview: PluginPreview, force: boolean) {
      const session = sessionGeneration()
      const result = await pluginApi.install(file, preview, force)
      if (session === sessionGeneration()) this.invalidateAfterChange()
      return result
    },
    async change(release: PluginInventoryEntry, action: PluginAction) {
      const session = sessionGeneration()
      const result = await pluginApi.change(release, action)
      if (session === sessionGeneration()) this.invalidateAfterChange()
      return result
    },
  },
}), {
  subscribe: (_, reset) => onSessionReadInvalidation('privileges', reset),
})
