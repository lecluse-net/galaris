import type { ProjectWork } from '@/core/util/composition/projectWork'
import type { SharingState } from '@/app/share'
import type { ProjectTask, TaskStatus } from './service'

export const relationTypes = [
  'RELATED', 'DUPLICATES', 'DUPLICATED_BY', 'BLOCKS', 'BLOCKED_BY',
  'PRECEDES', 'FOLLOWS', 'COPIED_TO', 'COPIED_FROM',
] as const
export type RelationType = typeof relationTypes[number]

export interface Relation {
  target_id: number
  title: string
  status: TaskStatus
  start_date: string | null
  due_date: string | null
  relation_type: RelationType
}

interface Entry {
  id: string
  author_user_id: number | null
  author_agent_id: number | null
  created_at: string
}

export type Subtask = Pick<ProjectTask, 'id' | 'title' | 'status' | 'status_label' | 'owner_label' | 'progress' | 'can_write' | 'lock_version'>

export interface DetailFields {
  subtasks?: Subtask[]
  description: string
  can_comment: boolean
  can_transfer: boolean
  ancestors: { id: number; title: string }[]
  sharing: SharingState | null
  comments: (Entry & { content: string })[]
  attachments: { id: string; resource_uri: string; comment_id: string | null; name?: string; media_type?: string; size_bytes?: number; source_task_id?: number; source_file_id?: string }[]
  time_entries: (Entry & { spent_on: string; duration_minutes: number; comment: string | null })[]
  minutes: number
  total_minutes: number
  events: {
    id: string
    actor_user_id: number | null
    actor_agent_id: number | null
    cause_event_id: string | null
    event_type: string
    changes: Record<string, unknown>
    snapshot: Pick<ProjectTask, 'title' | 'priority' | 'status' | 'progress' | 'tracker_id' | 'category_id'
      | 'owner_user_id' | 'owner_agent_id' | 'start_date' | 'due_date' | 'archived_at' | 'completed_at' | 'closed_at'> | null
    version: number | null
    occurred_at: string
  }[]
  topics: { id: string; title: string }[]
  report: {
    works: ProjectWork[]
    duration_seconds: number | null
    inference_cost: number | null
    estimated: boolean
    missing_evidence: boolean
  }
}

export type TaskAction = 'create' | 'edit' | 'transition' | 'transfer' | 'share'
  | 'comment' | 'attach' | 'detach' | 'rename_attachment' | 'time' | 'link' | 'unlink' | 'topic' | 'untopic'
export interface TaskUpload { files: File[]; signal?: AbortSignal; progress?: (value: number) => void }
export type TaskMutation = (action: TaskAction, changes: Record<string, unknown>, upload?: TaskUpload) => Promise<boolean>
