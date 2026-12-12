import { useI18n } from 'vue-i18n'
import type { CatalogItem, Priority, ProjectTask } from './service'

export function isBaseStatus(code: string): boolean {
  return ['NEW', 'IN_PROGRESS', 'DONE', 'CLOSED'].includes(code)
}

export function statusColumn(code: string): string {
  return isBaseStatus(code) ? code : 'IN_PROGRESS'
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
  function statusLabel(task: ProjectTask): string {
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
