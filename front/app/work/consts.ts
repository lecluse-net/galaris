/**
 * Constants for the work item module.
 */

// Work statuses as returned by the API.
export const WORK_STATUS = {
  CREATE: 'CREATE',
  DISPATCH: 'DISPATCH',
  EXEC: 'EXEC',
  PLAN: 'PLAN',
  SUCCESS: 'SUCCESS',
  ERROR: 'ERROR'
} as const
