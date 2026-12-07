const WORK_RESOURCE_PREFIX = 'galaris://work/'

/** Return the canonical, copyable resource reference for a work item. */
export function workResourceUri(workId: string): string {
  const value = workId.trim()
  return value.startsWith(WORK_RESOURCE_PREFIX)
    ? value
    : `${WORK_RESOURCE_PREFIX}${value}`
}
