import { sessionGeneration } from '@/core/api'
import { hasStoreCatalogueReader, invalidateStoreCatalogue, loadStoreCatalogue, onSessionReadInvalidation, withSessionScope } from '@/core/util/facade'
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
  accessRevision: number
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

function captureAccess(store: EvaluationState) {
  const session = sessionGeneration(), revision = store.accessRevision
  return () => session === sessionGeneration() && revision === store.accessRevision
}

export const useEvaluationStore = withSessionScope(defineStore('evaluationLab', {
  state: (): EvaluationState => ({
    accessRevision: 0,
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
      return loadStoreCatalogue(this, 'config', async (current, signal) => {
        const { data } = await evaluationService.config(signal)
        if (current()) this.config = data
      }, force, () => { this.config = null })
    },
    loadDescriptors(): Promise<void> {
      return loadStoreCatalogue(this, 'descriptors', async (current, signal) => {
        const rows = await labWorkbenchService.descriptors(signal)
        if (current()) this.descriptors = rows
      }, false, () => { this.descriptors = [] })
    },
    async loadAll(): Promise<void> {
      const current = captureAccess(this)
      this.loading = true
      this.error = null
      try {
        const [, work_items] = await Promise.all([
          this.loadConfig(),
          evaluationService.work_items(),
        ])
        if (!current()) return
        this.$patch(state => {
          state.work_items = work_items.data
          if (!state.selectedWorkId || !state.work_items.some(item => item.work_id === state.selectedWorkId)) {
            state.selectedWorkId = state.work_items[0]?.work_id ?? null
          }
        })
        if (this.selectedWorkId) await this.loadDiagnoses(this.selectedWorkId)
      } catch (error) {
        if (!current()) return
        this.error = error
        throw error
      } finally {
        if (current()) this.loading = false
      }
    },
    async loadCandidates(search = ''): Promise<void> {
      const current = captureAccess(this)
      this.candidatesLoading = true
      try {
        const { data } = await evaluationService.candidates(search)
        if (current()) this.candidates = data
      } finally {
        if (current()) this.candidatesLoading = false
      }
    },
    async addWork(workId: string): Promise<void> {
      const current = captureAccess(this)
      const reference = (await evaluationService.addWork(workId)).data
      if (!current()) return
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
      const current = captureAccess(this)
      await evaluationService.removeWork(workId)
      if (!current()) return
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
      const current = captureAccess(this)
      this.diagnosesLoadingWorkId = workId
      try {
        const diagnoses = (await evaluationService.diagnoses(workId)).data
        if (!current()) return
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
        if (current() && this.diagnosesLoadingWorkId === workId) this.diagnosesLoadingWorkId = null
      }
    },
    async analyzeWork(
      workId: string,
      language: 'fr' | 'en' | 'zh',
      userContext: string,
    ): Promise<WorkAnalysis> {
      const current = captureAccess(this)
      this.analyzingWorkId = workId
      try {
        const diagnosis = (await evaluationService.analyzeWork(workId, language, userContext)).data
        if (!current()) return diagnosis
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
        if (current()) this.analyzingWorkId = null
      }
    },
  },
}), {
  flags: { loadAll: 'loading', loadCandidates: 'candidatesLoading' },
  subscribe(store, reset) {
    const models = onSessionReadInvalidation('llm-options', () => {
      if (hasStoreCatalogueReader(store, 'config')) void store.loadConfig(true).catch(() => undefined)
      else {
        invalidateStoreCatalogue(store, 'config')
        store.config = null
      }
    })
    const access = onSessionReadInvalidation('privileges', () => {
      const revision = store.accessRevision + 1
      reset()
      store.accessRevision = revision
    })
    return () => { models(); access() }
  },
})
