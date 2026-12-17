import { isAxiosError } from 'axios'
import { api } from '@/core/api'
import { dreamRequestDenied } from './dreamService'

export type Priority = 'high' | 'normal' | 'low'
export type Level = 'immediate' | Priority

export interface EventType {
  event: string
  sources: string[]
  options: { level: Level; actions: string[] }[]
  required_filters?: string[]
  optional_filters?: string[]
  conditions?: { actions: string[]; recipient_kind: 'user'; media_type: 'application/pdf' }[]
}

export interface Rule {
  key: string
  event: string
  enabled: boolean
  observe_only?: boolean
  source: string | null
  actions: string[]
  level: Level
  connection_id?: number
}

export interface Registry {
  revision: number
  rules: Rule[]
}

interface Publication {
  revision: number
  propagation: { state: 'active' | 'pending' | 'unknown' | 'superseded'; instances?: number; pending?: number }
}

export interface Catalog {
  registry: Registry
  types: EventType[]
  unavailable?: Record<string, string[]>
  propagation: Publication['propagation']
  observations: { rule: string; action: string; count: number }[]
  direct: { launched: number; failed: number; samples: number; p50_us: number | null; p95_us: number | null }
  slot_available: boolean | null
}

export interface Simulation {
  draft: Registry
  event: string
  source: string
  media_type?: string
  recipient_kind: 'user' | 'agent'
  connection_id?: number
}

export interface Branch {
  rule: string
  action: string
  level: Level
  observe_only: boolean
}

export interface Delivery {
  id: string
  occurrence_id: string
  dream_receipt_id: string | null
  event_type: string
  source: string
  ruleset_id: number
  rule_key: string
  level: Priority
  action: string
  status: 'pending' | 'running' | 'retry' | 'success' | 'skipped' | 'error'
  attempts: number
  lease_expirations: number
  reason: string | null
  suspended: boolean
  created_at: string
  updated_at: string
  available_at: string
}

interface QueueMetrics {
  ready: number; running: number; errors: number; scheduled: number; suspended: number
  oldest_ready_seconds: number | null; completed_5m: number; retried: number; total: number
}

interface Page<T> {
  page: number
  page_size: number
  total: number
  items: T[]
}

export interface History extends Page<Delivery> {
  queue: Record<Priority, QueueMetrics>
}

interface Metrics extends QueueMetrics {
  lease_expirations: number
  finished_24h: number
  skipped_24h: number
  coalesced_24h: number
  p50_ms: number | null
  p95_ms: number | null
}

type RuleScope = Pick<Delivery, 'event_type' | 'rule_key'>
type BranchScope = RuleScope & Pick<Delivery, 'level' | 'action' | 'source'>
type BranchMetrics = BranchScope & { metrics: Metrics }

export type TraceScope = RuleScope | BranchScope | { occurrence_id: string } | { receipt_id: string } | { errors_only: true }
export interface TracedDelivery extends Delivery {
  original: { actions: string[]; source: string | null; connection_id: number | null } | null
}

export interface Diagnostics extends Page<BranchMetrics> {
  measured_at: string
  storage_bytes: Record<'occurrences' | 'deliveries' | 'rulesets' | 'instances', number>
  duplicates_local: number
  queue: Record<Priority, Metrics>
}

const path = '/dream/events'
export const eventService = {
  denied: dreamRequestDenied,
  conflict(error: unknown) {
    return isAxiosError(error) && error.response?.status === 409
  },
  async catalog() {
    return (await api.get<Catalog>(path)).data
  },
  async history(page: number, pageSize: number) {
    return (await api.get<History>(path + '/deliveries', { params: { page, page_size: pageSize } })).data
  },
  async trace(scope: TraceScope, errorsOnly: boolean, page: number, pageSize: number, signal: AbortSignal) {
    return (await api.get<Page<TracedDelivery>>(path + '/trace', {
      signal, params: { errors_only: errorsOnly, ...scope, page, page_size: pageSize },
    })).data
  },
  async diagnostics(page: number, pageSize: number, signal: AbortSignal) {
    return (await api.get<Diagnostics>(path + '/diagnostics', { signal, params: { page, page_size: pageSize } })).data
  },
  async simulate(input: Simulation) {
    return (await api.post<{ actions: Branch[] }>(path + '/simulate', input)).data.actions
  },
  async publish(draft: Registry) {
    return (await api.put<Publication>(path, draft)).data
  },
  async toggle(rule: Rule, revision: number) {
    const operation = rule.enabled ? 'suspend' : 'resume'
    return (await api.post<Publication>(path + '/rules/' + encodeURIComponent(rule.key) + '/' + operation, { revision })).data
  },
  async retry(id: string) {
    await api.post(path + '/deliveries/' + encodeURIComponent(id) + '/retry', {})
  },
}
