import type { WorkStatus } from './types'

export const ACTION_STATUSES: WorkStatus[] = ['DISPATCH', 'EXEC', 'PLAN']

const ACTION_STATUS_SET = new Set<WorkStatus>(ACTION_STATUSES)

interface WorkActivityState {
  status?: WorkStatus | null
  paused?: boolean
  operationalState?: 'QUEUED' | 'RUNNING' | 'WAITING' | 'PAUSED' | 'TERMINAL'
}

/** Animate a work item phase only while its durable execution is not suspended. */
export function shouldAnimateWorkStatus(work: WorkActivityState | null | undefined): boolean {
  if (!work?.status || work.paused) return false
  if (work.operationalState) return ACTION_STATUS_SET.has(work.status) && work.operationalState === 'RUNNING'
  return ACTION_STATUS_SET.has(work.status)
}
