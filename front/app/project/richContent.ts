import type { RichContentContribution } from '@/core/util'
import { resourceBlock } from '@/core/util/facade'
import { usePrivilegeStore } from '@/core/authorize'
import { projectTaskId, projectTaskUri } from './reference'
import { projectService } from './service'

export default {
  schemes: ['galaris'],
  canonical: projectTaskUri,
  async search(query, formatting) {
    if (!usePrivilegeStore().hasAnyPrivilege(['PROJECT_ACCESS', 'PROJECT_EDIT'])) return []
    const { items } = await projectService.list({ search: query, page_size: 50 })
    return items.map(task => ({
      uri: task.resource_uri, title: task.title, context: `${formatting.t('project.cards.task')} #${task.id}`,
    }))
  },
  href(uri) {
    const id = projectTaskId(uri)
    return id ? `/project/${id}` : null
  },
  target(uri) {
    const id = projectTaskId(uri)
    return id ? { kind: 'project_task', id: String(id), title: '' } : null
  },
  defaultMode: () => 'card',
  async title(uri) { return `#${projectTaskId(uri)}` },
  async card(uri) {
    const id = projectTaskId(uri)
    if (!id) throw new Error('Invalid project task reference')
    return resourceBlock(uri, `#${id}`, 'card').outerHTML
  },
} satisfies RichContentContribution
