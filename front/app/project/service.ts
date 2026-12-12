import { api } from '@/core/api'
import type { SharingRecipient } from '@/app/share'
import type { DetailFields, Relation } from './detailTypes'

export type TaskStatus = string
export type Priority = 'LOW' | 'NORMAL' | 'HIGH'

export interface CatalogItem {
  id: number
  code: string
  label: string
  archived_at: string | null
  is_default?: boolean
}

export interface ProjectCatalog {
  statuses: CatalogItem[]
  trackers: CatalogItem[]
  categories: CatalogItem[]
  principals: SharingRecipient[]
}

export interface ProjectTask {
  id: number
  created_at: string
  updated_at: string | null
  parent_id: number | null
  title: string
  description: string
  status_id: number
  status: TaskStatus
  status_label: string
  progress: number
  priority: Priority
  tracker_id: number
  category_id: number | null
  start_date: string | null
  due_date: string | null
  archived_at: string | null
  completed_at: string | null
  closed_at: string | null
  owner_user_id: number | null
  owner_agent_id: number | null
  owner_label: string
  can_manage: boolean
  can_write: boolean
  has_children: boolean
  lock_version: number
  relations: Relation[]
  resource_uri: string
}

export type ProjectDetail = ProjectTask & DetailFields

export interface ProjectFilters {
  parent_id?: number
  mine?: boolean
  open?: boolean
  owner_user_id?: number
  owner_agent_id?: number
  priority?: Priority
  status?: TaskStatus
  tracker_id?: number
  category_id?: number
  topic_id?: string
  due_before?: string
  search?: string
  page?: number
  page_size?: number
}

type TaskCreate = Pick<ProjectTask, 'title'> & Partial<Pick<ProjectTask,
  'parent_id' | 'description' | 'priority' | 'tracker_id' | 'category_id' |
  'start_date' | 'due_date' | 'owner_user_id' | 'owner_agent_id'>>

async function request<T>(action: string, data: object, signal?: AbortSignal): Promise<T> {
  const response = await api.post<T>(`/project/${action}`, data, {
    signal, headers: { 'X-Editorial-Profile-Version': '1' },
  })
  return response.data
}

export const projectService = {
  list(filters: ProjectFilters, signal?: AbortSignal) {
    return request<{ items: ProjectTask[]; total: number }>('list', filters, signal)
  },
  get(id: number, signal?: AbortSignal) {
    return request<ProjectDetail>('get', { id }, signal)
  },
  catalog(signal?: AbortSignal) {
    return request<ProjectCatalog>('catalog', {}, signal)
  },
  create(fields: TaskCreate, eventId: string) {
    return request<{ id: number }>('create', { ...fields, event_id: eventId })
  },
  mutate(id: number, action: string, fields: object, eventId: string, version: number) {
    return request<{ id: number }>(action, { ...fields, id, event_id: eventId, expected_lock_version: version })
  },
  reorderCatalog(catalog: keyof Omit<ProjectCatalog, 'principals'>, expected: number[], from: number, to: number) {
    return request<{ id: number }>('reorder', { catalog, expected, from, to })
  },
  saveCatalog(fields: Record<string, unknown>, eventId: string) {
    return request<{ id: number }>('configure', { ...fields, event_id: eventId })
  },
}
