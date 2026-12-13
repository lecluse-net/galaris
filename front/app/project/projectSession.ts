import { defineStore } from 'pinia'
import { ref, watch } from 'vue'
import { sessionGeneration } from '@/core/api'
import { useAuthStore } from '@/core/user'

const key = 'galaris:current-project'

export const useProjectSession = defineStore('project-session', () => {
  const auth = useAuthStore()
  const projectId = ref<number>()

  function select(id?: number) {
    projectId.value = id
    try {
      if (id && auth.user) {
        sessionStorage.setItem(key, JSON.stringify({ id, user: auth.user.id, session: sessionGeneration() }))
      } else {
        sessionStorage.removeItem(key)
      }
    } catch { /* The in-memory selection still works when storage is disabled. */ }
  }

  watch(() => auth.user?.id, user => {
    projectId.value = undefined
    try {
      const saved = JSON.parse(sessionStorage.getItem(key) ?? 'null')
      if (user && saved?.user === user && saved.session === sessionGeneration()
        && Number.isSafeInteger(saved.id) && saved.id > 0) {
        projectId.value = saved.id
      } else {
        sessionStorage.removeItem(key)
      }
    } catch { /* Ignore invalid or unavailable session storage. */ }
  }, { immediate: true, flush: 'sync' })

  return { projectId, select }
})
