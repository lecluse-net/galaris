/**
 * Central work-status presentation configuration.
 *
 * Defines icons, colors, translation keys, and animation state.
 */

import type { Work, WorkOutcome, WorkStatus } from '../types'
import { i18n } from '@/core/i18n'
import type { StatusBadgeTone } from '@/core/util'
import { ACTION_STATUSES, shouldAnimateWorkStatus } from '../workActivity'

export { ACTION_STATUSES, shouldAnimateWorkStatus }

/**
 * Complete work-status presentation.
 */
export interface WorkStatusConfig {
  /** Quasar icon, optionally animated. */
  icon: string
  /** Icon color. */
  color: string
  /** Semantic tone shared by status badges across Activity tabs. */
  badgeTone: StatusBadgeTone
  /** Displayed label translation key. */
  labelKey: string
  /** Whether the status represents an active operation. */
  isAction: boolean
}

/**
 * Presentation for every work status.
 */
export const WORK_STATUS_CONFIG: Record<WorkOutcome, WorkStatusConfig> = {
  // Static statuses.
  CREATE: {
    icon: 'add_circle_outline',
    color: 'grey-7',
    badgeTone: 'neutral',
    labelKey: 'work.status.CREATE',
    isAction: false
  },
  SUCCESS: {
    icon: 'check_circle',
    color: 'positive',
    badgeTone: 'success',
    labelKey: 'work.status.SUCCESS',
    isAction: false
  },
  ERROR: {
    icon: 'error_outline',
    color: 'negative',
    badgeTone: 'error',
    labelKey: 'work.status.ERROR',
    isAction: false
  },
  BLOCKED: {
    icon: 'warning_amber',
    color: 'solaire-orange',
    badgeTone: 'warning',
    labelKey: 'work.status.BLOCKED',
    isAction: false
  },
  SKIPPED: {
    icon: 'skip_next',
    color: 'grey-7',
    badgeTone: 'neutral',
    labelKey: 'work.status.SKIPPED',
    isAction: false
  },

  // Active statuses with animated icons.
  DISPATCH: {
    icon: 'sync',
    color: 'solaire-violet',
    badgeTone: 'active',
    labelKey: 'work.status.DISPATCH',
    isAction: true
  },
  EXEC: {
    icon: 'play_circle',
    color: 'solaire-blue',
    badgeTone: 'active',
    labelKey: 'work.status.EXEC',
    isAction: true
  },
  PLAN: {
    icon: 'psychology',
    color: 'solaire-cyan',
    badgeTone: 'active',
    labelKey: 'work.status.PLAN',
    isAction: true
  }
}

/**
 * Fallback presentation for an unknown status.
 */
const DEFAULT_STATUS_CONFIG: WorkStatusConfig = {
  icon: 'help_outline',
  color: 'grey',
  badgeTone: 'neutral',
  labelKey: 'work.status.unknown',
  isAction: false
}

/**
 * Return a complete status presentation.
 */
export function getWorkStatusConfig(status: WorkOutcome | null | undefined): WorkStatusConfig {
  if (!status) return DEFAULT_STATUS_CONFIG
  return WORK_STATUS_CONFIG[status] ?? DEFAULT_STATUS_CONFIG
}

export function getWorkDisplayStatus(work: Pick<HasWorkOperationalPresentation, 'status' | 'outcome'>): WorkOutcome {
  return work.outcome ?? work.status
}

export function canRetryWork(work: Work): boolean {
  return work.status === 'ERROR' || (work.outcome === 'BLOCKED' && !work.is_coordination)
}

/**
 * Return a status icon.
 */
export function getWorkStatusIcon(status: WorkOutcome | null | undefined): string {
  return getWorkStatusConfig(status).icon
}

/**
 * Return a status color.
 */
export function getWorkStatusColor(status: WorkOutcome | null | undefined): string {
  return getWorkStatusConfig(status).color
}

/**
 * Return a translated status label.
 */
export function getWorkStatusLabel(status: WorkStatus | null | undefined): string {
  return i18n.global.t(getWorkStatusConfig(status).labelKey)
}

/**
 * Return whether a status represents an active operation.
 */
export function isWorkStatusAction(status: WorkStatus | null | undefined): boolean {
  return getWorkStatusConfig(status).isAction
}

/**
 * Return the status badge color.
 */
export function getWorkStatusBadgeColor(status: WorkStatus | null | undefined): string {
  return ({
    active: 'primary',
    success: 'positive',
    warning: 'solaire-orange',
    error: 'negative',
    neutral: 'grey-7',
  } satisfies Record<StatusBadgeTone, string>)[getWorkStatusTone(status)]
}

/**
 * Return the status badge text color.
 */
export function getWorkStatusBadgeTextColor(status: WorkStatus | null | undefined): string {
  void status
  return 'white'
}

/** Return the semantic status-badge tone used throughout Activity. */
export function getWorkStatusTone(status: WorkOutcome | null | undefined): StatusBadgeTone {
  return getWorkStatusConfig(status).badgeTone
}

/** Static statuses. */
export const STATIC_STATUSES: WorkStatus[] = ['CREATE', 'SUCCESS', 'ERROR']

// ─────────────────────────────────────────────────────────────────────────────
// Unified suspension: status no longer encodes pause. A suspended work has paused=true and
// reasons in data.pause_reasons. Human and agent holds are distinct from automatic waits.
// ─────────────────────────────────────────────────────────────────────────────

export const PAUSE_REASON = {
  USER: 'user', AWAIT: 'await', PLAN: 'plan', CLARIFY: 'clarify', CHILD: 'child', INPUT: 'input',
} as const

interface HasPause { paused?: boolean; data?: Record<string, any> | null }

export function pauseReasons(work: HasPause): string[] {
  const raw = work?.data?.pause_reasons
  return Array.isArray(raw) ? raw.map(String) : []
}

function isManualHold(reason: string): boolean {
  return reason === PAUSE_REASON.USER || reason.startsWith('agent:')
}

/** Return whether a human or an agent explicitly paused the work. */
export function isManuallyPaused(work: HasPause): boolean {
  return Boolean(work?.paused) && pauseReasons(work).some(isManualHold)
}

export interface PauseBadge {
  labelKey: string
  color: string
  textColor: string
  icon: string
  tone: StatusBadgeTone
  /** true for a self-resuming wait; false for a manual hold. */
  waiting: boolean
}

// Distinguish manual pauses from automatic waits visually.
const PAUSED = { color: 'solaire-orange', textColor: 'white', icon: 'pause_circle', tone: 'warning', waiting: false } as const
const WAITING = { color: 'primary', textColor: 'white', icon: 'hourglass_top', tone: 'active', waiting: true } as const

/** Return the suspension badge, or null for an active work. */
export function pauseBadge(work: HasPause): PauseBadge | null {
  if (!work?.paused) return null
  const reasons = pauseReasons(work)
  if (reasons.some(isManualHold)) return { labelKey: 'work.detail.pausedBadge', ...PAUSED }
  if (reasons.includes(PAUSE_REASON.INPUT)) return { labelKey: 'work.detail.waitingHumanInput', ...WAITING }
  if (reasons.includes(PAUSE_REASON.AWAIT)) return { labelKey: 'work.detail.waitingColleague', ...WAITING }
  if (reasons.includes(PAUSE_REASON.CHILD)) return { labelKey: 'work.detail.waitingForChildWork', ...WAITING }
  if (reasons.includes(PAUSE_REASON.CLARIFY)) return { labelKey: 'work.detail.waitingClarification', ...WAITING }
  if (reasons.includes(PAUSE_REASON.PLAN)) return { labelKey: 'work.detail.waitingPlan', ...WAITING }
  return { labelKey: 'work.detail.pausedBadge', ...PAUSED }
}

interface HasWorkOperationalPresentation extends HasPause {
  status: WorkStatus
  outcome?: WorkOutcome | null
}

/** Return the pause/wait icon when suspended, otherwise the resume-phase icon. */
export function getWorkOperationalIcon(work: HasWorkOperationalPresentation): string {
  return pauseBadge(work)?.icon ?? getWorkStatusIcon(getWorkDisplayStatus(work))
}

/** Return the pause/wait color when suspended, otherwise the resume-phase color. */
export function getWorkOperationalColor(work: HasWorkOperationalPresentation): string {
  const suspension = pauseBadge(work)
  if (!suspension) return getWorkStatusColor(getWorkDisplayStatus(work))
  return suspension.waiting ? 'solaire-blue' : 'solaire-orange'
}
