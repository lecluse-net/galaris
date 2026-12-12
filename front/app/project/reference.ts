/** Only canonical positive PostgreSQL integers identify project tasks. */
export function projectTaskId(uri: string): number | null {
  const match = /^galaris:\/\/project_task\/([1-9]\d{0,9})$/.exec(uri)
  return match && Number(match[1]) <= 2147483647 ? Number(match[1]) : null
}

export function projectTaskUri(value: string): string | null {
  if (projectTaskId(value)) return value
  if (!value.startsWith('/') && !value.startsWith(window.location.origin + '/')) return null
  const path = value.startsWith('/') ? value : value.slice(window.location.origin.length)
  const uri = 'galaris://project_task/' + path.slice('/project/'.length)
  return path.startsWith('/project/') && projectTaskId(uri) ? uri : null
}
