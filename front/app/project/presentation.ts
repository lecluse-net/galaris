import { isAxiosError } from 'axios'
import { apiErrorDetail } from '@/core/api'
import { useI18n } from 'vue-i18n'
import type { CatalogItem, Priority, ProjectCatalog, ProjectTask } from './service'

export function isBaseStatus(code: string): boolean {
  return ['NEW', 'IN_PROGRESS', 'DONE', 'CLOSED'].includes(code)
}

export function statusColumn(code: string): string {
  return isBaseStatus(code) ? code : 'IN_PROGRESS'
}

export function useTaskActor(principals: () => ProjectCatalog['principals']) {
  const { t } = useI18n()
  return (user: number | null, agent: number | null) => {
    const kind = user == null ? 'agent' : 'user'
    const id = user ?? agent
    return principals().find(item => item.kind === kind && item.id === id)?.label ?? t('project.detail.' + kind, { id })
  }
}

export function useProjectLabels() {
  const { t, locale } = useI18n()
  function statusOptionLabel({ code, label }: Pick<CatalogItem, 'code' | 'label'>): string {
    if (isBaseStatus(code) && label === `task_status.${code.toLowerCase()}`) {
      return t(label)
    }
    return label
  }
  function catalogLabel({ code, label }: Pick<CatalogItem, 'code' | 'label'>): string {
    if (['task', 'support', 'bug', 'feature'].includes(code) && label === `task_tracker.${code}`) {
      return t(label)
    }
    return label
  }
  function statusLabel(task: Pick<ProjectTask, 'status' | 'status_label'>): string {
    return statusOptionLabel({ code: task.status, label: task.status_label })
  }
  function priorityLabel(priority: Priority): string {
    return t(`project.priority.${priority}`)
  }
  function dateLabel(date: string): string {
    return new Date(date).toLocaleDateString(locale.value, { timeZone: 'UTC', dateStyle: 'medium' })
  }
  return { catalogLabel, statusOptionLabel, statusLabel, priorityLabel, dateLabel }
}

export function useTaskRelationError() {
  const { t } = useI18n()
  return (error: unknown, action: 'move' | 'link' | 'edit') => {
    const response = isAxiosError<{ detail?: string }>(error) ? error.response : undefined
    switch (response?.data?.detail) {
      case 'project.same_parent': return t('project.detail.sameParent')
      case 'project.previous_parent_access': return t('project.detail.previousParentAccess')
      case 'project.parent_access': return t('project.detail.parentAccess')
      case 'project.parent_cycle': return t('project.detail.parentCycle')
      case 'project.dependency_cycle': return t('project.detail.dependencyCycle')
      case 'project.parent_dependency': return t('project.detail.parentDependency')
    }
    if (action === 'edit') return apiErrorDetail(error) || t('project.saveError')
    const moving = action === 'move'
    switch (response?.status) {
      case 403: return t(moving ? 'project.detail.moveAccess' : 'project.detail.linkAccess')
      case 404: return t('project.detail.taskGone')
      case 409: return t(moving ? 'project.detail.moveConflict' : 'project.detail.linkConflict')
      case 422: return t(moving ? 'project.detail.invalidMove' : 'project.detail.invalidLink')
      default: {
        const detail = apiErrorDetail(error)
        if (!detail) return t('project.saveError')
        return t(moving ? 'project.detail.moveFailed' : 'project.detail.relationFailed', { detail })
      }
    }
  }
}
