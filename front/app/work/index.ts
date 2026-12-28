import { defineAsyncView } from '@/core/util/facade'

export const ExecutionResultComponent = /* @__PURE__ */ defineAsyncView(() => import('./components/ExecutionResult.vue'))
export const WorkDetail = /* @__PURE__ */ defineAsyncView(() => import('./components/WorkDetail.vue'))
export const ActiveWorkItemsPanel = /* @__PURE__ */ defineAsyncView(() => import('./components/ActiveWorkItemsPanel.vue'))
export { default as WorkActivitySummary } from './components/WorkActivitySummary.vue'
export { default as WorkStartupTimingPanel } from './components/WorkStartupTiming.vue'
export type { WorkStartupTiming } from './activity'
export { useWorkActivity } from './useWorkActivity'
export { workService, workModelError } from './services/workService'
export { useWorkStore } from './stores/workStore'
export { workResourceUri } from './resourceUri'
export {
  appendAIMessage,
  currentAIResponse,
  emptyAIResult,
  finalizeAIResult,
  reconcileAIResult,
  resetAIResultText,
} from './facade'
export {
  getWorkStatusBadgeColor,
  getWorkStatusBadgeTextColor,
  getWorkStatusTone,
  getWorkDisplayStatus,
  canRetryWork,
  getWorkOperationalColor,
  getWorkOperationalIcon,
  getWorkStatusColor,
  getWorkStatusIcon,
  isWorkStatusAction,
  isManuallyPaused,
  pauseBadge,
  shouldAnimateWorkStatus,
} from './services/workStatusService'
export type { AIMessage, AIResult, ExecutionResult, Work, WorkFull, WorkStatus } from './types'
export const WorkRows = /* @__PURE__ */ defineAsyncView(() => import('./components/WorkRows.vue'))
