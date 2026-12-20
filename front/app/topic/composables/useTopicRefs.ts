import { onScopeDispose, ref } from 'vue'
import { AUTH_TOKEN_CHANGED_EVENT, sessionGeneration } from '@/core/api'
import { onSessionReadInvalidation } from '@/core/util/facade'
import { topicService } from '../services/topicService'

export function useTopicRefs() {
  const titles = ref<Record<string, string>>({})
  const observed = new Set<string>()
  let epoch = 0, disposed = false, session = sessionGeneration()

  async function resolveTopicRefs(ids: Array<string | null | undefined>): Promise<void> {
    if (disposed) return
    const requested = new Set(ids.filter((id): id is string => typeof id === 'string' && id.length > 0))
    for (const id of requested) { observed.delete(id); observed.add(id) }
    while (observed.size > 1024) observed.delete(observed.values().next().value!)
    if (!requested.size) return
    const request = epoch, generation = sessionGeneration()
    try {
      const refs = await topicService.refs([...requested])
      if (disposed || request !== epoch || generation !== sessionGeneration()) return
      // A refreshed catalogue may omit deleted or newly unauthorized topics.
      const next = { ...titles.value }
      for (const id of Object.keys(next)) if (!observed.has(id) || requested.has(id)) delete next[id]
      for (const topic of refs) if (observed.has(topic.id)) next[topic.id] = topic.title
      titles.value = next
    } catch {
      // Monitoring remains usable when compact Topic labels are not authorized.
    }
  }

  const unsubscribe = onSessionReadInvalidation('topic-references', () => {
    epoch++
    titles.value = {}
  })
  const stopRefresh = onSessionReadInvalidation('topic-catalogues', () => {
    void resolveTopicRefs([...observed])
  })
  function sessionChanged(): void {
    const next = sessionGeneration()
    if (next === session) return
    session = next; epoch++; observed.clear(); titles.value = {}
  }
  window.addEventListener(AUTH_TOKEN_CHANGED_EVENT, sessionChanged)
  window.addEventListener('storage', sessionChanged)
  onScopeDispose(() => {
    disposed = true; epoch++
    unsubscribe()
    stopRefresh()
    window.removeEventListener(AUTH_TOKEN_CHANGED_EVENT, sessionChanged)
    window.removeEventListener('storage', sessionChanged)
  })

  function topicTitle(id: string | null | undefined): string {
    return id ? titles.value[id] || '' : ''
  }

  return { titles, resolveTopicRefs, topicTitle }
}
