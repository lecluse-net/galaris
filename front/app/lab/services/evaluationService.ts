import api from '@/core/api'
import type { AxiosResponse } from 'axios'

export type AnalysisVerdict = 'success' | 'partial' | 'failure' | 'inconclusive'
export type FindingSeverity = 'critical' | 'high' | 'medium' | 'low' | 'info'
export type RecommendationPriority = 'high' | 'medium' | 'low'
export type RecommendationScope =
  | 'work'
  | 'agent'
  | 'model'
  | 'tools'
  | 'skills'
  | 'connections'
  | 'runtime'
  | 'external'

export interface LabWorkSummary {
  work_id: string
  revision: number
  label: string
  objective?: string | null
  status: string
  paused: boolean
  effort: string
  forced_route?: string | null
  forced_effort?: string | null
  feedback?: string | null
  last_error?: string | null
  cost: number
  attempt_count: number
  agent_id?: number | null
  agent_name?: string | null
  agent_code?: string | null
  driver?: string | null
  created_at?: string | null
  updated_at?: string | null
}

export interface LabWorkReference {
  work_id: string
  work?: LabWorkSummary | null
}

export interface LabConfig {
  lab_llm_id: number | null
  dispatcher_llm_id: number | null
  llms: Array<{ id: number; code: string; label: string; model: string }>
  decision_llms: Array<{ id: number; code: string; label: string; model: string }>
}

export interface EvidenceCoverage {
  work_count: number
  attempt_count: number
  llm_call_count: number
  tool_call_count: number
  process_run_count: number
  has_agent_configuration: boolean
  has_final_result: boolean
  truncated: boolean
}

export interface AnalysisFinding {
  title: string
  severity: FindingSeverity
  observation: string
  impact: string
  evidence: string[]
}

export interface AnalysisRootCause {
  cause: string
  confidence: number
  evidence: string[]
}

export interface AnalysisRecommendation {
  scope: RecommendationScope
  priority: RecommendationPriority
  action: string
  rationale: string
  expected_impact: string
  where_to_change: string
  evidence: string[]
}

export interface WorkAnalysis {
  id: string
  work_id: string
  work_revision: number
  language: 'fr' | 'en' | 'zh'
  prompt_version: string
  verdict: AnalysisVerdict
  confidence: number
  summary: string
  goal_assessment: string
  observed_outcome: string
  strengths: string[]
  findings: AnalysisFinding[]
  root_causes: AnalysisRootCause[]
  recommendations: AnalysisRecommendation[]
  missing_evidence: string[]
  next_questions: string[]
  evidence: EvidenceCoverage
  model: string
  duration: number
  cost: number
  created_at: string
  created_by?: number | null
}

export const evaluationService = {
  config(signal?: AbortSignal): Promise<AxiosResponse<LabConfig>> {
    return api.get('/evaluation/config', { signal })
  },
  candidates(search = ''): Promise<AxiosResponse<LabWorkSummary[]>> {
    return api.get('/evaluation/candidates', { params: { search: search || undefined, limit: 50 } })
  },
  work_items(): Promise<AxiosResponse<LabWorkReference[]>> {
    return api.get('/evaluation/work')
  },
  addWork(workId: string): Promise<AxiosResponse<LabWorkReference>> {
    return api.post('/evaluation/work', { work_id: workId })
  },
  removeWork(workId: string): Promise<AxiosResponse<void>> {
    return api.delete(`/evaluation/work/${workId}`)
  },
  diagnoses(workId: string): Promise<AxiosResponse<WorkAnalysis[]>> {
    return api.get(`/evaluation/work/${workId}/diagnoses`, { params: { limit: 50 } })
  },
  analyzeWork(
    workId: string,
    language: 'fr' | 'en' | 'zh',
    userContext: string,
  ): Promise<AxiosResponse<WorkAnalysis>> {
    return api.post(`/evaluation/work/${workId}/analyze`, {
      language,
      user_context: userContext,
    })
  },
}
