import { hasStoreCatalogueRead, loadStoreCatalogue, onSessionReadInvalidation, withSessionScope } from '@/core/util/facade'
import { defineStore } from 'pinia'
import {
  evaluationService,
  type LabConfig,
  type LabWorkReference,
  type LabWorkSummary,
  type WorkAnalysis,
} from '../services/evaluationService'

import { labWorkbenchService, type LabDescriptor } from '../services/labWorkbenchService'

interface EvaluationState {
  config: LabConfig | null
  descriptors: LabDescriptor[]
  work_items: LabWorkReference[]
  candidates: LabWorkSummary[]
  diagnoses: Record<string, WorkAnalysis[]>
  selectedWorkId: string | null
  selectedDiagnosisId: string | null
  loading: boolean
  candidatesLoading: boolean
  diagnosesLoadingWorkId: string | null
  analyzingWorkId: string | null
  error: unknown
}

export const useEvaluationStore = withSessionScope(defineStore('evaluationLab', {
  state: (): EvaluationState => ({
    config: null,
    descriptors: [],
    work_items: [],
    candidates: [],
    diagnoses: {},
    selectedWorkId: null,
    selectedDiagnosisId: null,
    loading: false,
    candidatesLoading: false,
    diagnosesLoadingWorkId: null,
    analyzingWorkId: null,
    error: null,
  }),
  getters: {
    selectedReference: state => state.work_items.find(item => item.work_id === state.selectedWorkId) ?? null,
    selectedDiagnoses: state => (
      state.selectedWorkId ? state.diagnoses[state.selectedWorkId] ?? [] : []
    ),
    selectedAnalysis: state => {
      if (!state.selectedWorkId) return null
      const diagnoses = state.diagnoses[state.selectedWorkId] ?? []
      return diagnoses.find(item => item.id === state.selectedDiagnosisId) ?? diagnoses[0] ?? null
    },
  },
  actions: {
    loadConfig(force = false): Promise<void> {
      return loadStoreCatalogue(this, 'config', async current => {
        const { data } = await evaluationService.config()
        if (current()) this.config = data
      }, force, () => { this.config = null })
    },
    loadDescriptors(): Promise<void> {
      return loadStoreCatalogue(this, 'descriptors', async current => {
        const rows = await labWorkbenchService.descriptors()
        if (current()) this.descriptors = rows
      }, false, () => { this.descriptors = [] })
    },
    async loadAll(): Promise<void> {
      this.loading = true
      this.error = null
      try {
        const [, work_items] = await Promise.all([
          this.loadConfig(),
          evaluationService.work_items(),
        ])
        this.$patch(state => {
          state.work_items = work_items.data
          if (!state.selectedWorkId || !state.work_items.some(item => item.work_id === state.selectedWorkId)) {
            state.selectedWorkId = state.work_items[0]?.work_id ?? null
          }
        })
        if (this.selectedWorkId) await this.loadDiagnoses(this.selectedWorkId)
      } catch (error) {
        this.error = error
        throw error
      } finally {
        this.loading = false
      }
    },
    async loadCandidates(search = ''): Promise<void> {
      this.candidatesLoading = true
      try {
        this.candidates = (await evaluationService.candidates(search)).data
      } finally {
        this.candidatesLoading = false
      }
    },
    async addWork(workId: string): Promise<void> {
      const reference = (await evaluationService.addWork(workId)).data
      this.$patch(state => {
        const existing = state.work_items.findIndex(item => item.work_id === workId)
        if (existing >= 0) state.work_items.splice(existing, 1, reference)
        else state.work_items.unshift(reference)
        state.candidates = state.candidates.filter(item => item.work_id !== workId)
        state.selectedWorkId = workId
      })
      await this.loadDiagnoses(workId)
    },
    async removeWork(workId: string): Promise<void> {
      await evaluationService.removeWork(workId)
      this.$patch(state => {
        state.work_items = state.work_items.filter(item => item.work_id !== workId)
        if (state.selectedWorkId === workId) {
          state.selectedWorkId = state.work_items[0]?.work_id ?? null
          state.selectedDiagnosisId = state.selectedWorkId
            ? state.diagnoses[state.selectedWorkId]?.[0]?.id ?? null
            : null
        }
      })
    },
    selectWork(workId: string): void {
      this.selectedWorkId = workId
      this.selectedDiagnosisId = this.diagnoses[workId]?.[0]?.id ?? null
    },
    selectDiagnosis(diagnosisId: string): void {
      this.selectedDiagnosisId = diagnosisId
    },
    async loadDiagnoses(workId: string): Promise<void> {
      this.diagnosesLoadingWorkId = workId
      try {
        const diagnoses = (await evaluationService.diagnoses(workId)).data
        this.$patch(state => {
          state.diagnoses[workId] = diagnoses
          if (state.selectedWorkId === workId) {
            const selectionStillExists = diagnoses.some(
              item => item.id === state.selectedDiagnosisId,
            )
            if (!selectionStillExists) state.selectedDiagnosisId = diagnoses[0]?.id ?? null
          }
        })
      } finally {
        if (this.diagnosesLoadingWorkId === workId) this.diagnosesLoadingWorkId = null
      }
    },
    async analyzeWork(
      workId: string,
      language: 'fr' | 'en' | 'zh',
      userContext: string,
    ): Promise<WorkAnalysis> {
      this.analyzingWorkId = workId
      try {
        const diagnosis = (await evaluationService.analyzeWork(workId, language, userContext)).data
        this.$patch(state => {
          const history = state.diagnoses[workId] ?? []
          state.diagnoses[workId] = [
            diagnosis,
            ...history.filter(item => item.id !== diagnosis.id),
          ]
          state.selectedDiagnosisId = diagnosis.id
        })
        return diagnosis
      } finally {
        this.analyzingWorkId = null
      }
    },
  },
}), {
  flags: { loadAll: 'loading', loadCandidates: 'candidatesLoading' },
  subscribe(store) {
    return onSessionReadInvalidation('llm-options', () => {
      if (hasStoreCatalogueRead(store, 'config')) void store.loadConfig(true).catch(() => undefined)
    })
  },
})
