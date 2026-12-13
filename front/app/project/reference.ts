export function projectReference(uri: string) {
  const match = /^galaris:\/\/(project|task|project_task)\/([1-9]\d{0,9})$/.exec(uri)
  if (!match || Number(match[2]) > 2147483647) return null
  const id = Number(match[2])
  const project = match[1] === 'project'
  return {
    id, project,
    kind: project ? 'project' : 'project_task',
    uri: 'galaris://' + (project ? 'project/' : 'task/') + id,
    href: project ? '/project?project_id=' + id : '/project/' + id,
  }
}

export function projectUri(value: string): string | null {
  const path = value.startsWith(window.location.origin + '/') ? value.slice(window.location.origin.length) : value
  const uri = path.replace(/^\/project\?project_id=/, 'galaris://project/').replace(/^\/project\//, 'galaris://task/')
  return projectReference(uri)?.uri ?? null
}
