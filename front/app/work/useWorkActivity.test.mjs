import assert from 'node:assert/strict'
import test from 'node:test'
import * as vue from 'vue'
import * as aiResult from './aiResult.ts'
import * as activity from './activity.ts'
import { startVisiblePolling } from '../../core/util/visiblePolling.ts'
import { deferred, loadTypescript } from '../../test-support/load-typescript.mjs'

function setup(getActivity) {
  const visibility = Object.assign(new EventTarget(), { hidden: false })
  const work_items = vue.ref([{ id: 'work', revision: 1, status: 'EXEC',
    data: { _agent_run_identity: { request_run_id: 'run' } } }])
  const events = new Map(), timers = new Map()
  let cleanup, timerId = 0
  const scope = vue.effectScope()
  const { useWorkActivity } = loadTypescript(new URL('./useWorkActivity.ts', import.meta.url), {
    vue: { ...vue, onBeforeUnmount: callback => { cleanup = callback } },
    'vue-i18n': { useI18n: () => ({ t: key => key }) },
    '@/core/api': { sessionGeneration: () => 'synthetic-session' },
    '@/core/util/facade': { startVisiblePolling: (refresh, interval) => startVisiblePolling(refresh, interval, visibility) },
    '@/core/authorize': { privileges: { LLM_CALL_ACCESS: 'LLM_CALL_ACCESS', LLM_CALL_CONTROL: 'LLM_CALL_CONTROL' },
      usePrivilegeStore: () => ({ hasAnyPrivilege: () => true }) },
    '@/core/websocket': { BaseRoom: class {}, websocket: {
      createWebsocket() {}, joinRoom() {}, leaveRoom() {},
      onEvent: (subject, action, callback) => events.set(`${subject}.${action}`, callback),
      offEvent() {}, onConnect(callback) { events.set('connect', callback) }, offConnect() { events.delete('connect') },
    } },
    '@/app/llm': { llmCallService: { getByRuns: async () => [] } }, './services/workService': { workService: { getActivity } },
    './aiResult': aiResult, './activity': activity,
  }, {
    setTimeout: callback => { timers.set(++timerId, callback); return timerId },
    clearTimeout: id => timers.delete(id), setInterval, clearInterval,
  })
  const state = scope.run(() => useWorkActivity(() => work_items.value))
  return { ...state, work_items, events, timers, visibility,
    tick() { const pending = [...timers.values()]; timers.clear(); pending.forEach(callback => callback()) },
    close() { cleanup(); scope.stop() },
  }
}

const snapshot = id => ({ work_id: id, revision: 1, run_id: 'run', streams_ai_messages: true,
  latest_attempt: null, live: null, last_activity_at: null })

test('periodic activity reads pause while hidden, resume immediately and retain live progress', async t => {
  t.mock.timers.enable({ apis: ['setTimeout', 'setInterval'] })
  let calls = 0
  const state = setup(async () => { calls++; return [snapshot('work')] })
  const flush = async () => { state.tick(); for (let i = 0; i < 8; i++) await Promise.resolve() }
  try {
    await state.refresh()
    state.visibility.hidden = true
    state.visibility.dispatchEvent(new Event('visibilitychange'))
    for (let i = 0; i < 4; i++) { t.mock.timers.tick(15_000); await flush() }
    assert.equal(calls, 1, 'a hidden minute must not reload activity')
    state.events.get('agent_run.event')({ data: { work_id: 'work', run_id: 'run', sequence: 1,
      kind: 'message', message: { type: 'text', stream_id: 'text', stream_complete: true, content: 'Live while hidden' } } })
    assert.equal(state.resultFor(state.work_items.value[0]).messages[0].content, 'Live while hidden')
    state.visibility.hidden = false
    state.visibility.dispatchEvent(new Event('visibilitychange'))
    await flush()
    assert.equal(calls, 2, 'returning to the tab reconciles immediately')
  } finally { state.close() }
  t.mock.timers.tick(60_000)
  assert.equal(calls, 2)
})

test('slow activity reads coalesce refreshes and still display live messages immediately', async () => {
  const pending = deferred()
  let calls = 0
  const state = setup(() => { calls++; return calls === 1 ? pending.promise : Promise.resolve([snapshot('work')]) })
  try {
    const first = state.refresh()
    for (let i = 0; i < 30; i++) await state.refresh()
    assert.equal(calls, 1, 'one read at a time even when updates outpace the server')
    state.events.get('agent_run.event')({ data: { work_id: 'work', run_id: 'run',
      sequence: 1, kind: 'message', message: { type: 'text', stream_id: 'text', stream_complete: true, content: 'Live progress' } } })
    assert.equal(state.resultFor(state.work_items.value[0]).messages[0].content, 'Live progress')
    pending.resolve([snapshot('work')])
    await first
    state.tick()
    await vue.nextTick()
    assert.equal(calls, 2, 'all pending updates produce one follow-up read')
    await vue.nextTick()
    state.events.get('connect')()
    state.tick()
    await vue.nextTick()
    assert.equal(calls, 3, 'a server handover reconciles the subscribed work')
    assert.equal(state.resultFor(state.work_items.value[0]).messages[0].content, 'Live progress')
  } finally { state.close() }
})

test('switching work_items rejects late activity and an empty selection makes no HTTP request', async () => {
  const pending = deferred()
  const requests = []
  const state = setup(ids => { requests.push(ids); return requests.length === 1 ? pending.promise : Promise.resolve([snapshot('new')]) })
  try {
    const first = state.refresh()
    state.work_items.value = [{ ...state.work_items.value[0], id: 'new' }]
    await vue.nextTick()
    pending.resolve([snapshot('work')])
    await first
    assert.equal(state.snapshots.value.work, undefined)
    state.tick()
    await vue.nextTick()
    assert.deepEqual(requests, [['work'], ['new']])
    assert.equal(state.snapshots.value.new.work_id, 'new')
    state.work_items.value = []
    await vue.nextTick()
    state.tick()
    await state.refresh()
    assert.deepEqual(state.snapshots.value, {})
    assert.equal(requests.length, 2)
  } finally { state.close() }
})

test('text-only fallback progress keeps activity fresh without reloading call histories', async () => {
  const state = setup(async () => [{ ...snapshot('work'), streams_ai_messages: false }])
  try {
    await state.refresh()
    const progress = state.events.get('llm_call.progress')
    const at = '2026-01-01T12:00:00Z'
    for (let index = 0; index < 1000; index++) {
      progress({ data: { id: 'call', work_id: 'work', agent_run_id: 'run', updated_at: at } })
    }
    assert.equal(state.snapshots.value.work.last_activity_at, at)
    assert.equal(state.timers.size, 0)
    progress({ data: { work_id: 'work', agent_run_id: 'run', updated_at: at, tool_calls: [] } })
    assert.equal(state.timers.size, 1)
  } finally { state.close() }
})
