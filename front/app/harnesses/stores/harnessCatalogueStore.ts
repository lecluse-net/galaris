import { defineStore } from 'pinia'
import { sessionGeneration } from '@/core/api'
import { invalidateStoreCatalogue, loadStoreCatalogue, withSessionScope } from '@/core/util/facade'
import {
  harnessService, type HarnessCatalogCreate, type HarnessCatalogEntry, type HarnessCatalogUpdate,
  type HarnessExecutionConfiguration, type HarnessExecutionPolicy,
} from '../services/harnessService'

type PipelineOption = Pick<HarnessExecutionConfiguration, 'provider_code' | 'label' | 'pipeline_policy'>

export const useHarnessCatalogueStore = withSessionScope(defineStore('harness-catalogue', {
  state: () => ({
    entries: [] as HarnessCatalogEntry[], configurations: [] as HarnessExecutionConfiguration[],
    pipelineOptions: [] as PipelineOption[],
  }),
  getters: { enabledEntries: state => state.entries.filter(entry => entry.enabled && entry.selectable !== false) },
  actions: {
    loadEntries(force = false): Promise<void> {
      return loadStoreCatalogue(this, 'entries', async current => {
        const { data } = await harnessService.catalog()
        if (current()) this.entries = data
      }, force, () => { this.entries = [] })
    },
    loadConfigurations(): Promise<void> {
      return loadStoreCatalogue(this, 'configurations', async current => {
        const { data } = await harnessService.executionConfigurations()
        if (current()) this.configurations = data
      }, false, () => { this.configurations = [] })
    },
    loadPipelineOptions(): Promise<void> {
      return loadStoreCatalogue(this, 'pipeline', async current => {
        const { data } = await harnessService.pipelineOptions()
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
      const session = sessionGeneration()
      const { data } = await harnessService.createCatalogEntry(values)
      if (session === sessionGeneration()) this.replace(data)
      return data
    },
    async update(id: string, values: HarnessCatalogUpdate): Promise<HarnessCatalogEntry> {
      const session = sessionGeneration()
      const { data } = await harnessService.updateCatalogEntry(id, values)
      if (session === sessionGeneration()) this.replace(data)
      return data
    },
    async remove(id: string): Promise<void> {
      const session = sessionGeneration()
      await harnessService.deleteCatalogEntry(id)
      if (session !== sessionGeneration()) return
      invalidateStoreCatalogue(this, 'entries', true)
      this.entries = this.entries.filter(entry => entry.id !== id)
    },
    async saveConfiguration(code: string, revision: number, policy: HarnessExecutionPolicy): Promise<HarnessExecutionConfiguration> {
      const session = sessionGeneration()
      const { data } = await harnessService.saveExecutionConfiguration(code, revision, policy)
      if (session === sessionGeneration()) {
        invalidateStoreCatalogue(this, 'configurations', true)
        invalidateStoreCatalogue(this, 'pipeline', true)
        this.configurations = this.configurations.map(row => row.provider_code === code ? data : row)
        this.pipelineOptions = this.pipelineOptions.map(row => row.provider_code === code
          ? { ...row, label: data.label, pipeline_policy: data.pipeline_policy } : row)
      }
      return data
    },
  },
}))
