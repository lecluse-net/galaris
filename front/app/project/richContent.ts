import type { RichContentContribution } from '@/core/util'
import { resourceBlock } from '@/core/util/facade'
import { usePrivilegeStore } from '@/core/authorize'
import { projectReference, projectUri } from './reference'

export default {
  schemes: ['galaris'],
  canonical: projectUri,
  async search(query, formatting) {
    if (!usePrivilegeStore().hasAnyPrivilege(['PROJECT_ACCESS', 'PROJECT_EDIT'])) return []
    const { projectService } = await import('./service')
    const [projects, { items }] = await Promise.all([
      projectService.projects(), projectService.list({ search: query, page_size: 50 }),
    ])
    return [
      ...projects.filter(row => row.label.toLowerCase().includes(query.toLowerCase())).slice(0, 50).map(row => ({
        uri: 'galaris://project/' + row.id, title: row.label, context: formatting.t('project.project') + ' #' + row.id,
      })),
      ...items.map(task => ({
        uri: task.resource_uri, title: task.title, context: formatting.t('project.cards.task') + ' #' + task.id,
      })),
    ]
  },
  href(uri) { return projectReference(uri)?.href ?? null },
  target(uri) {
    const ref = projectReference(uri)
    return ref ? { kind: ref.kind, id: String(ref.id), title: '' } : null
  },
  defaultMode: () => 'card',
  async title(uri) { return `#${projectReference(uri)?.id}` },
  async card(uri) {
    const id = projectReference(uri)?.id
    if (!id) throw new Error('Invalid project reference')
    return resourceBlock(uri, `#${id}`, 'card').outerHTML
  },
} satisfies RichContentContribution
