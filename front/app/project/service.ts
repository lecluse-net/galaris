import { api, AUTH_TOKEN_CHANGED_EVENT, sessionGeneration } from '@/core/api'
import { createSessionReadCache, invalidateSessionReads } from '@/core/util/facade'
import type { SharingDraft, SharingRecipient, SharingState } from '@/app/share'
import type { DetailFields, Relation, TaskUpload } from './detailTypes'

export type TaskStatus = string
export type Priority = 'LOW' | 'NORMAL' | 'HIGH'

export interface CatalogItem {
  icon?: string | null
  id: number
  code: string
  label: string
  archived_at: string | null
  is_default?: boolean
}

export interface ProjectOption {
  icon: string | null
  id: number
  label: string
  can_write: boolean
}
export interface ProjectFields {
  label: string
  description: string
  icon: string | null
}
export interface ProjectRow extends ProjectFields {
  sharing: Pick<SharingState, 'level' | 'can_write' | 'grants'>
  id: number
  can_manage: boolean
  count: number
}
export interface Project extends Omit<ProjectRow, 'count'> {
  sharing: SharingState
  lock_version: number
}
export interface ProjectCatalog {
  projects: ProjectOption[]
  statuses: CatalogItem[]
  trackers: CatalogItem[]
  categories: CatalogItem[]
  principals: SharingRecipient[]
}

export interface ProjectTask {
  id: number
  created_at: string
  updated_at: string | null
  project_id: number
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
  project_id?: number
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
  'project_id' | 'parent_id' | 'description' | 'priority' | 'tracker_id' | 'category_id' |
  'status' | 'progress' | 'start_date' | 'due_date' | 'owner_user_id' | 'owner_agent_id'>>

async function request<T>(action: string, data: object, signal?: AbortSignal): Promise<T> {
  const response = await api.post<T>(`/project/${action}`, data, {
    signal, headers: { 'X-Editorial-Profile-Version': '1' },
  })
  return response.data
}

// Projects and principals include inherited grants. Only share the transport,
// never a settled result or an editable object between readers.
const catalogueGroup = 'project-catalogue'
const catalogueReads = createSessionReadCache<ProjectCatalog>({
  group: catalogueGroup, sessionEvent: AUTH_TOKEN_CHANGED_EVENT, sessionKey: sessionGeneration,
  maxAgeMs: 0, maxEntries: 1,
})
let catalogueRevision = 0

export function invalidateProjectCatalogue(): void {
  catalogueRevision++
  invalidateSessionReads(catalogueGroup)
}

async function changeCatalogue<T>(action: string, data: object): Promise<T> {
  const session = sessionGeneration()
  const saved = await request<T>(action, data)
  if (session === sessionGeneration()) invalidateProjectCatalogue()
  return saved
}

function readCatalogue(signal?: AbortSignal): Promise<ProjectCatalog> {
  return catalogueReads.read('catalog', shared => request<ProjectCatalog>('catalog', {}, shared), signal)
}

async function withProjectIcons(signal: AbortSignal): Promise<ProjectCatalog> {
  const catalog = await readCatalogue(signal)
  // Older servers only include icons in the project management list.
  if (!catalog.projects.some(project => project.icon === undefined)) return catalog
  const rows = await projectService.projects(signal).catch(() => [])
  const icons = new Map(rows.map(row => [row.id, row.icon]))
  return { ...catalog, projects: catalog.projects.map(project => ({
    ...project, icon: project.icon ?? icons.get(project.id) ?? null,
  })) }
}

async function currentCatalogue(signal?: AbortSignal, includeIcons = false): Promise<ProjectCatalog> {
  const session = sessionGeneration()
  while (session === sessionGeneration()) {
    signal?.throwIfAborted()
    const revision = catalogueRevision
    try {
      const catalog = await (includeIcons
        ? catalogueReads.read('tasks', withProjectIcons, signal)
        : readCatalogue(signal))
      signal?.throwIfAborted()
      if (revision === catalogueRevision && session === sessionGeneration()) return structuredClone(catalog)
    } catch (error) {
      // Other mounted readers may still need fresh options after a local save.
      if (revision === catalogueRevision || !(error instanceof DOMException && error.name === 'AbortError')) throw error
    }
  }
  throw new DOMException('Session changed', 'AbortError')
}

export const projectService = {
  async attachmentSource(file: string, signal: AbortSignal) {
    return (await api.get<{ id: string; task_id: number; name: string; media_type: string; size_bytes: number } | null>(
      `/project/attachments/${file}`, { signal },
    )).data
  },
  async attachment(id: number, file: string, signal?: AbortSignal) {
    return (await api.get<Blob>(`/project/${id}/attachments/${file}`, { responseType: 'blob', signal })).data
  },
  async upload(id: number, action: string, changes: object, event: string, version: number, upload: TaskUpload) {
    const form = new FormData()
    form.append('command', JSON.stringify({ ...changes, id, event_id: event, expected_lock_version: version }))
    for (const file of upload.files) form.append('file', file)
    await api.post(`/project/${id}/uploads/${action}`, form, {
      headers: { 'X-Editorial-Profile-Version': '1' }, signal: upload.signal,
      onUploadProgress: event => upload.progress?.(event.total ? event.loaded / event.total : 0),
    })
  },
  projects(signal?: AbortSignal) {
    return request<ProjectRow[]>('projects', {}, signal)
  },
  project(id: number, signal?: AbortSignal) {
    return request<Project>('project', { id }, signal)
  },
  saveProject(fields: ProjectFields, project?: Project) {
    return changeCatalogue<{ id: number }>('save_project', { ...fields, id: project?.id, expected_lock_version: project?.lock_version })
  },
  deleteProject(project: Project) {
    return changeCatalogue('delete_project', { id: project.id, expected_lock_version: project.lock_version })
  },
  shareProject(project: Project, update: SharingDraft) {
    return changeCatalogue('share_project', { ...update, id: project.id, expected_lock_version: project.lock_version })
  },
  list(filters: ProjectFilters, signal?: AbortSignal) {
    return request<{ items: ProjectTask[]; total: number }>('list', filters, signal)
  },
  previewMove(id: number, parent_id: number | null) {
    return request<{ preview_token: string; inheritance_changes: boolean; old_parent_id: number | null; lock_version?: number }>('preview', { id, parent_id })
  },
  get(id: number, signal?: AbortSignal) {
    return request<ProjectDetail>('get', { id }, signal)
  },
  async dialogTask(id: number, signal: AbortSignal): Promise<ProjectDetail> {
    const task = await request<ProjectDetail>('get', { id, include_subtasks: true }, signal)
    if (task.subtasks || !task.has_children) return task
    // Older servers only expose children through the paginated task list.
    const filters = { parent_id: id, page_size: 50 }
    const { items, total } = await projectService.list(filters, signal)
    const children = new Map(items.map(child => [child.id, child]))
    for (let page = 2; (page - 1) * filters.page_size < total; page++) {
      const next = await projectService.list({ ...filters, page }, signal)
      if (!next.items.length) break
      for (const child of next.items) children.set(child.id, child)
    }
    return { ...task, subtasks: [...children.values()] }
  },
  catalog(signal?: AbortSignal) {
    return currentCatalogue(signal)
  },
  taskCatalog(signal?: AbortSignal) {
    return currentCatalogue(signal, true)
  },
  create(fields: TaskCreate, eventId: string) {
    return request<{ id: number }>('create', { ...fields, event_id: eventId })
  },
  mutate(id: number, action: string, fields: object, eventId: string, version: number) {
    return request<{ id: number }>(action, { ...fields, id, event_id: eventId, expected_lock_version: version })
  },
  reorderCatalog(catalog: keyof Omit<ProjectCatalog, 'principals'>, expected: number[], from: number, to: number) {
    return changeCatalogue<{ id: number }>('reorder', { catalog, expected, from, to })
  },
  saveCatalog(fields: Record<string, unknown>, eventId: string) {
    return changeCatalogue<{ id: number }>('configure', { ...fields, event_id: eventId })
  },
}
