import { defineStore } from 'pinia'
import { captureAdministrationAccess, observeAdministrationAccess } from '@/core/authorize/facade'
import { invalidateStoreCatalogue, loadStoreCatalogue, withSessionScope } from '@/core/util/facade'
import {
  harnessService, type HarnessCatalogCreate, type HarnessCatalogEntry, type HarnessCatalogUpdate,
  type HarnessExecutionConfiguration, type HarnessExecutionPolicy,
} from '../services/harnessService'

type PipelineOption = Pick<HarnessExecutionConfiguration, 'provider_code' | 'label' | 'pipeline_policy'>

export const useHarnessCatalogueStore = withSessionScope(defineStore('harness-catalogue', {
  state: () => ({
    accessRevision: 0,
    entries: [] as HarnessCatalogEntry[], configurations: [] as HarnessExecutionConfiguration[],
    pipelineOptions: [] as PipelineOption[],
  }),
  getters: { enabledEntries: state => state.entries.filter(entry => entry.enabled && entry.selectable !== false) },
  actions: {
    loadEntries(force = false): Promise<void> {
      return loadStoreCatalogue(this, 'entries', async (current, signal) => {
        const { data } = await harnessService.catalog(false, signal)
        if (current()) this.entries = data
      }, force, () => { this.entries = [] })
    },
    loadConfigurations(): Promise<void> {
      return loadStoreCatalogue(this, 'configurations', async (current, signal) => {
        const { data } = await harnessService.executionConfigurations(signal)
        if (current()) this.configurations = data
      }, false, () => { this.configurations = [] })
    },
    loadPipelineOptions(): Promise<void> {
      return loadStoreCatalogue(this, 'pipeline', async (current, signal) => {
        const { data } = await harnessService.pipelineOptions(signal)
        if (current()) this.pipelineOptions = data
      }, false, () => { this.pipelineOptions = [] })
    },
    replace(entry: HarnessCatalogEntry): void {
      invalidateStoreCatalogue(this, 'entries', true)
      const index = this.entries.findIndex(row => row.id === entry.id)
      if (index >= 0) this.entries.splice(index, 1, entry)
      else this.entries.push(entry)
    },
    async create(values: HarnessCatalogCreate): Promise<HarnessCatalogEntry> {
      const current = captureAdministrationAccess(this)
      const { data } = await harnessService.createCatalogEntry(values)
      if (current()) this.replace(data)
      return data
    },
    async update(id: string, values: HarnessCatalogUpdate): Promise<HarnessCatalogEntry> {
      const current = captureAdministrationAccess(this)
      const { data } = await harnessService.updateCatalogEntry(id, values)
      if (current()) this.replace(data)
      return data
    },
    async remove(id: string): Promise<void> {
      const current = captureAdministrationAccess(this)
      await harnessService.deleteCatalogEntry(id)
      if (!current()) return
      invalidateStoreCatalogue(this, 'entries', true)
      this.entries = this.entries.filter(entry => entry.id !== id)
    },
    async saveConfiguration(code: string, revision: number, policy: HarnessExecutionPolicy): Promise<HarnessExecutionConfiguration> {
      const current = captureAdministrationAccess(this)
      const { data } = await harnessService.saveExecutionConfiguration(code, revision, policy)
      if (current()) {
        invalidateStoreCatalogue(this, 'configurations', true)
        invalidateStoreCatalogue(this, 'pipeline', true)
        this.configurations = this.configurations.map(row => row.provider_code === code ? data : row)
        this.pipelineOptions = this.pipelineOptions.map(row => row.provider_code === code
          ? { ...row, label: data.label, pipeline_policy: data.pipeline_policy } : row)
      }
      return data
    },
  },
}), { subscribe(store, reset) { return observeAdministrationAccess(store, reset) } })
