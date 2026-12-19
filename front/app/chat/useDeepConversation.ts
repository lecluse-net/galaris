import { shallowRef, watch, watchEffect } from 'vue'
import { startVisiblePolling } from '@/core/util'
import { websocket } from '@/core/websocket'
import { chatService, deepModeFromConflict } from './services/chatService'
import type { DeepEvent, DeepRoom } from './types'

export function useDeepConversation(currentRoom: () => string | null) {
  const room = shallowRef<DeepRoom | null>(null)
  const events = shallowRef<Record<string, DeepEvent[]>>({})
  const error = shallowRef(false)
  const opened = new Set<string>()
  let controller = new AbortController()
  let refreshTimer: ReturnType<typeof setTimeout> | undefined
  let loading = false
  let pending = false
  let modeRevision = 0

  async function refresh() {
    const roomId = currentRoom()
    const signal = controller.signal
    const revision = modeRevision
    if (!roomId || signal.aborted) return
    if (loading) {
      pending = true
      return
    }
    loading = true
    try {
      const result = await chatService.deepRoom(roomId, signal)
      if (signal.aborted || revision !== modeRevision) return
      room.value = result
      const requested = result.submissions.filter(item =>
        item.sequence && (opened.has(item.id) || item.state === 'running' || !item.response_message_id),
      )
      await Promise.all(requested.map(async item => {
        const previous = events.value[item.id] ?? []
        const cursor = previous.at(-1)?.sequence ?? 0
        if (cursor >= item.sequence) return
        const batch = await chatService.deepEvents(roomId, item.id, cursor, signal)
        if (signal.aborted || !batch.length) return
        events.value = { ...events.value, [item.id]: [...previous, ...batch] }
        if (batch[batch.length - 1]!.sequence < item.sequence) pending = true
      }))
      if (!signal.aborted) error.value = false
    } catch {
      if (!signal.aborted) error.value = true
    } finally {
      loading = false
      if (pending) {
        pending = false
        scheduleRefresh()
      }
    }
  }

  function scheduleRefresh() {
    if (!currentRoom() || document.hidden || controller.signal.aborted) return
    refreshTimer ??= setTimeout(() => {
      refreshTimer = undefined
      if (!document.hidden) void refresh()
    }, 180)
  }

  function onActivity(event: { data?: { room_id?: string } }) {
    if (event.data?.room_id === currentRoom()) scheduleRefresh()
  }

  function openActivity(id: string) {
    opened.add(id)
    scheduleRefresh()
  }

  function applyModeConflict(roomId: string | undefined, failure: unknown): boolean {
    const enabled = deepModeFromConflict(failure)
    if (enabled === undefined) return false
    if (roomId && roomId === currentRoom()) {
      modeRevision++
      room.value = { enabled, submissions: room.value?.submissions ?? [] }
      scheduleRefresh()
    }
    return true
  }

  watch(currentRoom, (roomId, _, cleanup) => {
    room.value = null
    events.value = {}
    error.value = false
    opened.clear()
    if (!roomId) return
    controller = new AbortController()
    websocket.onEvent('chat', 'deep', onActivity)
    websocket.onEvent('chat', 'personal_message', onActivity)
    cleanup(() => {
      controller.abort()
      clearTimeout(refreshTimer)
      refreshTimer = undefined
      websocket.offEvent('chat', 'deep', onActivity)
      websocket.offEvent('chat', 'personal_message', onActivity)
    })
    void refresh()
  }, { immediate: true })

  watchEffect(cleanup => {
    if (!currentRoom()) return
    // Not every stream chunk triggers a notification.
    const active = room.value?.submissions.some(item => ['queued', 'running', 'steering'].includes(item.state))
    if (active || error.value) cleanup(startVisiblePolling(scheduleRefresh, 5000))
    else if (!websocket.isConnected.value && room.value?.enabled) cleanup(startVisiblePolling(scheduleRefresh, 30_000))
    else {
      document.addEventListener('visibilitychange', scheduleRefresh)
      cleanup(() => document.removeEventListener('visibilitychange', scheduleRefresh))
    }
  })
  watch(websocket.isConnected, connected => { if (connected) scheduleRefresh() })
  return { room, events, error, refresh, scheduleRefresh, openActivity, applyModeConflict }
}
