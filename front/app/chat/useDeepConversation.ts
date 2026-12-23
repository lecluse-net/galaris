import { shallowRef, watch, watchEffect } from 'vue'
import { startVisiblePolling } from '@/core/util'
import { websocket } from '@/core/websocket'
import { currentDeepTrace } from './deepActivity'
import { chatService, deepModeFromConflict } from './services/chatService'
import type { DeepEvent, DeepRoom, MessengerMessage } from './types'

interface DeepTimeline {
  messages: readonly MessengerMessage[]
  loadRecentMessages(): Promise<void>
}

export function useDeepConversation(currentRoom: () => string | null, timeline: DeepTimeline) {
  const room = shallowRef<DeepRoom | null>(null)
  const events = shallowRef<Record<string, DeepEvent[]>>({})
  const error = shallowRef(false)
  const opened = new Set<string>()
  let controller = new AbortController()
  let refreshTimer: ReturnType<typeof setTimeout> | undefined
  let loading = false
  let pending = false
  let modeRevision = 0
  let live: { id: string; abort: AbortController } | undefined
  let pageOnly: string | undefined

  function append(id: string, batch: DeepEvent[]) {
    const previous = events.value[id] ?? []
    const cursor = previous.at(-1)?.sequence ?? 0
    const incoming = batch.filter(event => event.sequence > cursor)
    if (incoming.length) events.value = { ...events.value, [id]: [...previous, ...incoming] }
  }

  function follow(roomId: string, id: string, cursor: number) {
    const abort = new AbortController()
    live = { id, abort }
    void chatService.followDeepEvents(roomId, id, cursor, abort.signal, batch => {
      if (!abort.signal.aborted) append(id, batch)
    }).catch(() => {
      if (!abort.signal.aborted) {
        // Resume from the last received cursor if a proxy interrupts streaming.
        pageOnly = id
        scheduleRefresh()
      }
    }).finally(() => {
      if (live?.abort === abort) live = undefined
    })
  }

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
      const current = currentDeepTrace(result.submissions)
      const previousTrace = currentDeepTrace(room.value?.submissions ?? [])
      if (live && (live.id !== current?.id || current?.state !== 'running')) {
        live.abort.abort()
        live = undefined
      }
      if (previousTrace && previousTrace.id !== current?.id) {
        const retained = { ...events.value }
        retained[previousTrace.id] = (retained[previousTrace.id] ?? []).filter(event => event.payload.type !== 'thinking')
        opened.delete(previousTrace.id)
        events.value = retained
      }
      room.value = result
      const requested = result.submissions.filter(item =>
        item.sequence && (opened.has(item.id) || item.state === 'running' || !item.response_message_id
          || (item.id === current?.id && item.has_activity)),
      )
      await Promise.all(requested.map(async item => {
        let cursor = events.value[item.id]?.at(-1)?.sequence ?? 0
        // Replay the known backlog before opening the long-lived response. A proxy
        // may buffer that response even when the file already contains the reply.
        while (cursor < item.sequence && !signal.aborted) {
          const batch = await chatService.deepEvents(roomId, item.id, cursor, signal)
          const next = batch.at(-1)?.sequence
          if (signal.aborted || !next || next <= cursor) return
          append(item.id, batch)
          cursor = next
        }
        if (!signal.aborted && !live && item.id === current?.id && item.state === 'running' && pageOnly !== item.id) {
          follow(roomId, item.id, cursor)
        }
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
    pageOnly = undefined
    if (!roomId) return
    controller = new AbortController()
    websocket.onEvent('chat', 'deep', onActivity)
    websocket.onEvent('chat', 'personal_message', onActivity)
    cleanup(() => {
      controller.abort()
      live?.abort.abort()
      live = undefined
      clearTimeout(refreshTimer)
      refreshTimer = undefined
      websocket.offEvent('chat', 'deep', onActivity)
      websocket.offEvent('chat', 'personal_message', onActivity)
    })
    void refresh()
  }, { immediate: true })

  // Deep completion and the durable chat message arrive independently.
  // Restore a missed message only for an input present in this timeline.
  watch(() => {
    const roomId = currentRoom()
    if (!roomId || !room.value?.submissions.length) return
    const ids = new Set(timeline.messages.filter(message => message.room_id === roomId).map(message => message.id))
    return room.value.submissions.find(item => item.state === 'completed' && item.response_message_id
      && ids.has(item.message_id) && !ids.has(item.response_message_id))?.response_message_id
  }, (missing, _, cleanup) => {
    if (!missing) return
    void timeline.loadRecentMessages()
    // The first refresh may coincide with room loading or the scroll throttle.
    let retries = 0
    const stop = startVisiblePolling(async () => {
      if (++retries >= 3) stop()
      await timeline.loadRecentMessages()
    }, 2_000)
    cleanup(stop)
  })

  watchEffect(cleanup => {
    if (!currentRoom()) return
    // Not every stream chunk triggers a notification.
    const active = room.value?.submissions.some(item => ['queued', 'running', 'steering'].includes(item.state))
    if (active || error.value) cleanup(startVisiblePolling(scheduleRefresh, active ? 1500 : 5000))
    else if (!websocket.isConnected.value && room.value?.enabled) cleanup(startVisiblePolling(scheduleRefresh, 30_000))
    else {
      document.addEventListener('visibilitychange', scheduleRefresh)
      cleanup(() => document.removeEventListener('visibilitychange', scheduleRefresh))
    }
  })
  watch(websocket.isConnected, connected => { if (connected) scheduleRefresh() })
  return { room, events, error, refresh, scheduleRefresh, openActivity, applyModeConflict }
}
