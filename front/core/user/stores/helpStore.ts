import { defineStore } from 'pinia'
import { computed, onScopeDispose, ref, watch } from 'vue'
import { sessionGeneration } from '@/core/api'
import { useAuthStore } from './authStore'
import { helpService } from '../services/helpService'

export const useHelpStore = defineStore('context-help', () => {
  const auth = useAuthStore()
  const accountId = computed(() => auth.isAuthenticated ? auth.user?.id ?? null : null)
  const dismissed = ref<string[]>([])
  const pending = ref<string[]>([])
  const ready = ref(false)
  const loadError = ref(false)
  const saveErrors = ref<string[]>([])
  let epoch = 0
  let generation = sessionGeneration()
  let loading: Promise<void> | undefined
  let loadedAt: number | undefined
  let invalidated = false

  // Dismissals are permanent per account. A return from another tab or an
  // offline period makes the next help section check for additional keys.
  function invalidate(): void {
    loadedAt = undefined
    invalidated = true
  }
  window.addEventListener('focus', invalidate)
  window.addEventListener('online', invalidate)
  onScopeDispose(() => {
    epoch += 1
    window.removeEventListener('focus', invalidate)
    window.removeEventListener('online', invalidate)
  })

  function resetRequests(): void {
    epoch += 1
    generation = sessionGeneration()
    pending.value = []
    saveErrors.value = []
    loadError.value = false
    loading = undefined
    invalidate()
  }

  watch(accountId, () => {
    resetRequests()
    dismissed.value = []
    ready.value = false
  }, { flush: 'sync' })

  async function load(): Promise<void> {
    if (!auth.isAuthenticated) return
    if (generation !== sessionGeneration()) resetRequests()
    const operation = epoch
    const current = () => operation === epoch && generation === sessionGeneration()
    if (loading) {
      if (!invalidated) return loading
      await loading
      if (current()) return load()
      return
    }
    const now = Date.now()
    if (loadedAt !== undefined && now >= loadedAt && now - loadedAt < 60_000) return
    invalidated = false
    loading = (async () => {
      loadError.value = false
      try {
        const keys = await helpService.listDismissed()
        if (!current()) return
        // A late read must not undo a successful acknowledgement in this session.
        dismissed.value = [...new Set([...dismissed.value, ...keys])]
        ready.value = true
        if (!invalidated) loadedAt = Date.now()
      } catch {
        if (current()) loadError.value = true
      } finally {
        if (operation === epoch) loading = undefined
      }
    })()
    return loading
  }

  async function dismiss(helpKey: string): Promise<void> {
    if (generation !== sessionGeneration()) resetRequests()
    if (!auth.isAuthenticated || !ready.value || pending.value.includes(helpKey)) return
    const operation = epoch
    const current = () => operation === epoch && generation === sessionGeneration()
    pending.value.push(helpKey)
    saveErrors.value = saveErrors.value.filter(key => key !== helpKey)
    try {
      await helpService.dismiss(helpKey)
      if (current()) dismissed.value = [...new Set([...dismissed.value, helpKey])]
    } catch {
      if (current()) saveErrors.value.push(helpKey)
    } finally {
      if (operation === epoch) pending.value = pending.value.filter(key => key !== helpKey)
    }
  }

  return { accountId, dismissed, pending, ready, loadError, saveErrors, load, dismiss }
})
