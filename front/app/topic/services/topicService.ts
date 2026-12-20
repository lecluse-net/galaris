import { api, AUTH_TOKEN_CHANGED_EVENT, sessionGeneration } from '@/core/api'
import { usePrivilegeStore } from '@/core/authorize/facade'
import {
  createSessionCatalogueCache, createSessionReadCache, invalidateSessionReads, isCatalogueAccessDenied,
  onSessionReadInvalidation,
} from '@/core/util/facade'
import type {
  Topic,
  TopicContent,
  TopicInput,
  TopicLinkedMemory,
  TopicMutationResult,
  TopicPage,
  TopicRef,
  TopicAssignmentAudit,
  TopicAssignmentSubjectKind,
} from '../types'

const references = createSessionCatalogueCache<TopicRef[]>('topic-references', 60_000)
const keywordReads = createSessionReadCache<string[]>({
  group: 'topic-keywords', sessionEvent: AUTH_TOKEN_CHANGED_EVENT, sessionKey: sessionGeneration,
  maxAgeMs: 60_000, maxEntries: 1, maxBytes: 256 * 1024,
  size: items => items.reduce((size, item) => size + item.length * 2 + 8, 0),
})
let keywordGrants: readonly string[] | undefined
function stopKeywordListeners(): void {
  window.removeEventListener('focus', invalidateKeywords)
  window.removeEventListener('online', invalidateKeywords)
}
function invalidateKeywords(): void {
  stopKeywordListeners()
  keywordGrants = undefined
  invalidateSessionReads('topic-keywords')
}
function refreshTopicCatalogues(): void {
  invalidateKeywords()
  invalidateSessionReads('topic-references')
  // Only edits and changed grants trigger new requests. A denial must clear labels without retrying.
  invalidateSessionReads('topic-catalogues')
}
onSessionReadInvalidation('privileges', refreshTopicCatalogues)

function topicChanged<T>(value: T): T {
  refreshTopicCatalogues()
  return value
}

export const topicService = {
  async reassignResource(kind: 'document' | 'dataset', id: string, topicId: string,
    expectedTopicId: string | null, expectedLockVersion: number): Promise<{ topic_id: string; lock_version: number }> {
    return (await api.put<{ topic_id: string; lock_version: number }>(`/topics/resources/${kind}/${id}`, {
      topic_id: topicId, expected_topic_id: expectedTopicId, expected_lock_version: expectedLockVersion,
    })).data
  },
  async refs(ids: string[]): Promise<TopicRef[]> {
    const uniqueIds = [...new Set(ids.filter(Boolean))].sort()
    if (!uniqueIds.length) return []
    const result: TopicRef[] = []
    try {
      for (let offset = 0; offset < uniqueIds.length; offset += 500) {
        const batch = uniqueIds.slice(offset, offset + 500)
        result.push(...await references.read(JSON.stringify(batch), async signal => {
          const params = new URLSearchParams()
          for (const id of batch) params.append('ids', id)
          return (await api.get<TopicRef[]>('/topics/refs', { params, signal })).data
        }))
      }
    } catch (error) {
      if (isCatalogueAccessDenied(error)) invalidateSessionReads('topic-references')
      throw error
    }
    return result
  },

  async assignmentAudit(params: {
    topicId: string
    subjectKind: TopicAssignmentSubjectKind
    subjectId: string
  }): Promise<TopicAssignmentAudit> {
    const response = await api.get<TopicAssignmentAudit>(
      '/dream/topic-assignment',
      {
        params: {
          topic_id: params.topicId,
          subject_kind: params.subjectKind,
          subject_id: params.subjectId,
        },
      },
    )
    return response.data
  },

  async list(params: {
    skip?: number
    limit?: number
    search?: string
    month?: string
  } = {}): Promise<TopicPage> {
    const response = await api.get<TopicPage>('/topics', {
      params: {
        skip: params.skip ?? 0,
        limit: params.limit ?? 50,
        q: params.search?.trim() || undefined,
        month: params.month,
      },
    })
    return response.data
  },

  async get(id: string): Promise<Topic> {
    const response = await api.get<Topic>(`/topics/${encodeURIComponent(id)}`)
    return response.data
  },

  async content(id: string, limit = 50): Promise<TopicContent> {
    const response = await api.get<TopicContent>(
      `/topics/${encodeURIComponent(id)}/content`,
      { params: { limit } },
    )
    return response.data
  },

  invalidateKeywords,
  async listKeywords(): Promise<string[]> {
    // The previous list may have expired. Its focus listener must not cancel the fresh request.
    stopKeywordListeners()
    const access = usePrivilegeStore()
    const grants = access.privileges
    if (grants !== keywordGrants) {
      invalidateKeywords()
      keywordGrants = grants
    }
    const rows = await keywordReads.read('all', async signal =>
      (await api.get<string[]>('/topics/keywords', { signal })).data)
    if (grants !== access.privileges || grants !== keywordGrants) throw new DOMException('Access changed', 'AbortError')
    // Other clients can edit topics without a browser notification. Revalidate on the next opening.
    window.addEventListener('focus', invalidateKeywords, { once: true })
    window.addEventListener('online', invalidateKeywords, { once: true })
    return rows.slice()
  },

  async create(data: TopicInput): Promise<Topic> {
    const response = await api.post<Topic>('/topics', data)
    return topicChanged(response.data)
  },

  async update(topic: Topic, data: TopicInput): Promise<Topic> {
    const response = await api.put<Topic>(`/topics/${encodeURIComponent(topic.id)}`, {
      ...data,
      revision: topic.revision,
    })
    return topicChanged(response.data)
  },

  async remove(id: string): Promise<void> {
    await api.delete(`/topics/${encodeURIComponent(id)}`)
    topicChanged(undefined)
  },

  async linkedMemories(id: string): Promise<TopicLinkedMemory[]> {
    const response = await api.get<TopicLinkedMemory[]>(
      `/topics/${encodeURIComponent(id)}/memories`,
    )
    return response.data
  },

  async merge(sourceId: string, targetId: string): Promise<TopicMutationResult> {
    const response = await api.post<TopicMutationResult>(
      `/topics/${encodeURIComponent(sourceId)}/merge`,
      { target_topic_id: targetId },
    )
    return topicChanged(response.data)
  },

  async split(
    sourceId: string,
    data: TopicInput & { memory_item_ids: string[] },
  ): Promise<TopicMutationResult> {
    const response = await api.post<TopicMutationResult>(
      `/topics/${encodeURIComponent(sourceId)}/split`,
      data,
    )
    return topicChanged(response.data)
  },

  async forConversation(connectionId: number, roomId: string): Promise<Topic[]> {
    const response = await api.get<Topic[]>('/topics/conversation', {
      params: { connection_id: connectionId, room_id: roomId },
    })
    return response.data
  },
}
