import { onBeforeUnmount, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { BaseRoom, websocket } from '@/core/websocket'
import { callExecutionResult, llmCallService, type LLMCall } from '@/app/llm'
import { workService } from './services/workService'
import { applyWorkLiveRunEvent, completedWorkAIResult, emptyAIResult, reconcileWorkAIResult, workRunId, withAmendedToolHistory, type WorkLiveRunEvent, type WorkLiveRunState } from './aiResult'
import { roomReferences, type WorkActivitySnapshot } from './activity'
import type { AIResult, Work } from './types'
import { privileges, usePrivilegeStore } from '@/core/authorize'
import { sessionGeneration } from '@/core/api'
import { startVisiblePolling } from '@/core/util/facade'

class WorkRunRoom extends BaseRoom { readonly className = 'WorkRunRoom' }
const rooms = roomReferences(
  id => websocket.joinRoom(new WorkRunRoom(id)),
  id => websocket.leaveRoom(new WorkRunRoom(id)),
)

type ActivityRead = typeof workService.getActivity
type Refresh = (firstRead?: ActivityRead) => Promise<void>
const scheduled = new Map<Refresh, number>()
let timer: ReturnType<typeof setTimeout> | undefined
const recoveryReaders = new Set<() => void>()
let stopPolling: (() => void) | undefined

// One timer and visibility listener for the list and any open details. A
// recovery also covers queued server notices, without waiting for the debounce.
function recover() {
  for (const enqueue of recoveryReaders) enqueue()
  if (!scheduled.size) return
  clearTimeout(timer)
  dispatch()
}

function unschedule(refresh: Refresh) {
  if (scheduled.delete(refresh) && !scheduled.size) {
    clearTimeout(timer)
    timer = undefined
  }
}

function dispatch() {
  timer = undefined
  const readers = [...scheduled].sort(([, a], [, b]) => b - a)
  scheduled.clear()
  // Dispatch the chat list before its detail. Only share a snapshot requested
  // in this same turn. Each view retains its own live events and call history.
  const batches = new Map<string, Promise<WorkActivitySnapshot[]>>()
  const read: ActivityRead = ids => {
    const shared = ids.length === 1 && batches.get(ids[0])
    if (shared) return shared.then(rows => structuredClone(rows.filter(row => row.work_id === ids[0])))
    const request = workService.getActivity(ids)
    for (const id of ids) batches.set(id, request)
    // last_activity_at and calls_limited are updated locally by each reader.
    return request.then(rows => rows.map(row => ({ ...row })))
  }
  for (const [refresh] of readers) void refresh(readers.length > 1 ? read : undefined)
  batches.clear()
}

export function useWorkActivity(work_items: () => readonly Work[]) {
  const { t } = useI18n()
  const privilegeStore = usePrivilegeStore()
  const snapshots = ref<Record<string, WorkActivitySnapshot>>({})
  const live = ref<Record<string, WorkLiveRunState>>({})
  const fallback = ref<Record<string, AIResult>>({})
  watch(() => privilegeStore.hasAnyPrivilege([privileges.LLM_CALL_ACCESS, privileges.LLM_CALL_CONTROL]), allowed => {
    if (!allowed) fallback.value = {}
  })
  const unavailable = ref(false)
  const observedActivity = new Map<string, { runId: string; attemptId: string | null; at: string }>()
  let ids = new Set<string>()
  let joined = new Set<string>()
  let generation = 0
  let selection = ''
  let disposed = false
  let inFlight = false
  let refreshPending = false
  let buffered: WorkLiveRunEvent[] | null = null

  function expectedRunId(work: Work): string | null {
    const snapshot = snapshots.value[work.id]
    // Run activation can be persisted after the work item event that opened the row.
    // The authorized activity read carries the identity even before a new work item event.
    if (snapshot && snapshot.revision >= work.revision) return snapshot.run_id
    return workRunId(work)
  }

  function streamsNative(work: Work): boolean {
    const snapshot = snapshots.value[work.id]
    if (snapshot?.run_id === expectedRunId(work)) return snapshot.streams_ai_messages
    const identity = work.data?._agent_run_identity as { execution_target?: { metadata?: { streams_ai_messages?: boolean } } } | undefined
    return identity?.execution_target?.metadata?.streams_ai_messages !== false
  }

  function receive(event: WorkLiveRunEvent) {
    const work = work_items().find(item => item.id === event.work_id)
    if (!work || !streamsNative(work)) return
    const current = live.value[work.id] ?? null
    const next = applyWorkLiveRunEvent(current, event, null, expectedRunId(work),
      snapshots.value[work.id]?.latest_attempt?.id ?? null)
    if (next) {
      live.value[work.id] = next
      if (next !== current) {
        observedActivity.set(work.id, { runId: next.runId, attemptId: next.attemptId ?? null, at: new Date().toISOString() })
        const snapshot = snapshots.value[work.id]
        if (snapshot) applyObservedActivity(snapshot)
      }
    }
  }
  function applyObservedActivity(snapshot: WorkActivitySnapshot) {
    const observed = observedActivity.get(snapshot.work_id)
    if (observed?.runId === snapshot.run_id
      && observed.attemptId === (snapshot.latest_attempt?.id ?? null)
      && (!snapshot.last_activity_at || Date.parse(observed.at) > Date.parse(snapshot.last_activity_at))) {
      snapshot.last_activity_at = observed.at
    }
  }
  function onEvent(payload: { data?: WorkLiveRunEvent }) {
    const event = payload.data
    if (!event || !ids.has(event.work_id)) return
    if (buffered) buffered.push(event)
    // HTTP reconciliation must never hold up already-authorized live progress.
    receive(event)
    if (event.kind !== 'message') schedule()
  }
  function schedule() {
    if (disposed) return
    if (inFlight || document.hidden) { refreshPending = true; return }
    // A continuous stream must not postpone reconciliation indefinitely.
    scheduled.set(refresh, ids.size)
    timer ??= setTimeout(dispatch, 250)
  }
  function onCall(payload: { data?: Partial<LLMCall> }) {
    if (payload.data?.work_id && ids.has(payload.data.work_id)
      && snapshots.value[payload.data.work_id]?.streams_ai_messages === false) schedule()
  }
  function onCallProgress(payload: { data?: Partial<LLMCall> }) {
    const data = payload.data
    const workId = data?.work_id
    if (!data || !workId || !ids.has(workId)) return
    const snapshot = snapshots.value[workId]
    if (!snapshot?.run_id || snapshot.streams_ai_messages !== false || data.agent_run_id !== snapshot.run_id) return
    if (data.updated_at && (!snapshot.last_activity_at || Date.parse(data.updated_at) > Date.parse(snapshot.last_activity_at))) {
      observedActivity.set(workId, { runId: snapshot.run_id, attemptId: snapshot.latest_attempt?.id ?? null, at: data.updated_at })
      applyObservedActivity(snapshot)
    }
    // Work text waits for a completed call. Only changed tools need another
    // HTTP projection; text-only progress can update the silence clock locally.
    if (data.tool_calls) schedule()
  }
  async function refresh(firstRead?: ActivityRead) {
    if (disposed) return
    if (inFlight || document.hidden) { refreshPending = true; return }
    unschedule(refresh)
    refreshPending = false
    if (!ids.size) {
      snapshots.value = {}
      unavailable.value = false
      return
    }
    const request = generation
    const session = sessionGeneration()
    const currentScope = () => !disposed && request === generation && sessionGeneration() === session
    inFlight = true
    buffered ??= []
    const selected = [...ids]
    try {
      const values: WorkActivitySnapshot[] = []
      for (let offset = 0; offset < selected.length; offset += 50) {
        if (document.hidden) { refreshPending = true; return }
        const batch = selected.slice(offset, offset + 50)
        values.push(...await (offset === 0 && firstRead ? firstRead(batch) : workService.getActivity(batch)))
        if (!currentScope()) return
      }
      const events = buffered ?? []
      buffered = null
      const next: Record<string, WorkActivitySnapshot> = {}
      for (const value of values) {
        if (snapshots.value[value.work_id]?.run_id !== value.run_id) delete fallback.value[value.work_id]
        applyObservedActivity(value)
        next[value.work_id] = value
        // Replace before replaying events buffered across the HTTP snapshot.
        if (value.live) {
          const current = live.value[value.work_id]
          if (current?.runId !== value.live.run_id || (current.attemptId ?? null) !== (value.live.attempt_id ?? null)
            || current.sequence <= value.live.sequence) {
            live.value[value.work_id] = {
              runId: value.live.run_id, attemptId: value.live.attempt_id, sequence: value.live.sequence, result: value.live.result,
            }
          }
        } else if (live.value[value.work_id]?.runId !== value.run_id
          || (live.value[value.work_id]?.attemptId ?? null) !== (value.latest_attempt?.id ?? null)) {
          delete live.value[value.work_id]
        }
      }
      snapshots.value = next
      for (const event of events) receive(event)
      unavailable.value = values.length !== selected.length
      const canReadCalls = privilegeStore.hasAnyPrivilege([privileges.LLM_CALL_ACCESS, privileges.LLM_CALL_CONTROL])
      const custom = canReadCalls ? values.filter(value => !value.streams_ai_messages && value.run_id) : []
      const projected: Record<string, AIResult> = {}
      for (let offset = 0; offset < custom.length; offset += 50) {
        if (document.hidden) { refreshPending = true; return }
        const batch = custom.slice(offset, offset + 50)
        const calls = await llmCallService.getByRuns(batch.map(item => item.work_id), batch.map(item => item.run_id!))
        if (!currentScope()
          || !privilegeStore.hasAnyPrivilege([privileges.LLM_CALL_ACCESS, privileges.LLM_CALL_CONTROL])) return
        for (const value of batch) {
          value.calls_limited = calls.length >= 500
          const result = emptyAIResult()
          result.messages = calls.filter(call => call.work_id === value.work_id && call.agent_run_id === value.run_id)
            .flatMap(call => (callExecutionResult(call, t('work.activity.toolPending')).messages ?? [])
              .filter(message => Boolean(call.completed_at)
                || message.type !== 'text' && !(message.type === 'tool' && message.tool_name === 'thinking')))
          projected[value.work_id] = result
        }
      }
      if (currentScope()) fallback.value = projected
    } catch {
      if (currentScope()) {
        unavailable.value = true
        const events = buffered ?? []
        buffered = null
        for (const event of events) receive(event)
      }
    } finally {
      buffered = null
      inFlight = false
      if (refreshPending && !disposed) schedule()
    }
  }
  function resultFor(work: Work): AIResult | null {
    const activity = snapshots.value[work.id]
    const run = live.value[work.id]
    const expected = expectedRunId(work)
    const native = streamsNative(work)
    const result = !native
      ? activity?.run_id === expected ? fallback.value[work.id] ?? null : null
      : run?.runId === expected ? run.result : null
    if (!native) {
      return { ...(work.execution_result ?? emptyAIResult()), messages: result?.messages ?? [] }
    }
    const completed = completedWorkAIResult(reconcileWorkAIResult(work, result), ['SUCCESS', 'ERROR'].includes(work.status))
    return withAmendedToolHistory(completed, run?.attemptId ?? null, activity?.amended_tool_history)
  }

  websocket.createWebsocket()
  websocket.onEvent('agent_run', 'event', onEvent)
  watch(
    () => privilegeStore.hasAnyPrivilege([privileges.LLM_CALL_ACCESS, privileges.LLM_CALL_CONTROL])
      && work_items().some(work => !['SUCCESS', 'ERROR'].includes(work.status) && !streamsNative(work)),
    (needsCalls, _previous, onCleanup) => {
      if (!needsCalls) return
      websocket.onEvent('llm_call', 'create', onCall)
      websocket.onEvent('llm_call', 'update', onCall)
      websocket.onEvent('llm_call', 'invalidate', schedule)
      websocket.onEvent('llm_call', 'progress', onCallProgress)
      websocket.onEvent('llm_call', 'delete', schedule)
      websocket.onEvent('llm_call', 'cleanup', schedule)
      onCleanup(() => {
        websocket.offEvent('llm_call', 'create', onCall)
        websocket.offEvent('llm_call', 'update', onCall)
        websocket.offEvent('llm_call', 'invalidate', schedule)
        websocket.offEvent('llm_call', 'progress', onCallProgress)
        websocket.offEvent('llm_call', 'delete', schedule)
        websocket.offEvent('llm_call', 'cleanup', schedule)
      })
    },
    { immediate: true },
  )
  websocket.onConnect(schedule)
  const enqueueRecovery = () => {
    if (joined.size || refreshPending) scheduled.set(refresh, ids.size)
  }
  recoveryReaders.add(enqueueRecovery)
  stopPolling ??= startVisiblePolling(recover, 15_000)
  watch(() => work_items().map(work => `${work.id}:${work.revision}:${work.status}:${workRunId(work)}`).join('|'), () => {
    const nextSelection = work_items().map(work => `${work.id}:${workRunId(work)}`).join('|')
    if (nextSelection !== selection) {
      selection = nextSelection
      generation++
      buffered = null
    }
    const next = new Set(work_items().map(work => work.id))
    const active = new Set(work_items().filter(work => !['SUCCESS', 'ERROR'].includes(work.status)).map(work => work.id))
    for (const id of joined) if (!active.has(id)) rooms.release(id)
    for (const id of active) if (!joined.has(id)) rooms.retain(id)
    for (const id of ids) if (!next.has(id)) {
      delete snapshots.value[id]; delete live.value[id]; delete fallback.value[id]; observedActivity.delete(id)
    }
    joined = active
    ids = next
    schedule()
  }, { immediate: true })
  onBeforeUnmount(() => {
    disposed = true
    generation++
    unschedule(refresh)
    recoveryReaders.delete(enqueueRecovery)
    if (!recoveryReaders.size) {
      stopPolling?.()
      stopPolling = undefined
    }
    for (const id of joined) rooms.release(id)
    websocket.offEvent('agent_run', 'event', onEvent)
    websocket.offConnect(schedule)
  })
  return { snapshots, unavailable, resultFor, refresh: () => refresh() }
}
