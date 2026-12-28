import assert from 'node:assert/strict'
import test from 'node:test'
import * as vue from 'vue'
import * as aiResult from './aiResult.ts'
import * as activity from './activity.ts'
import { callExecutionResult } from '../llm/presentation.ts'
import { startVisiblePolling } from '../../core/util/visiblePolling.ts'
import { deferred, loadTypescript } from '../../test-support/load-typescript.mjs'

function setup(getActivity, getCalls = async () => []) {
  const visibility = Object.assign(new EventTarget(), { hidden: false })
  const events = new Map(), timers = new Map()
  let timerId = 0
  function on(name, callback) {
    if (!events.has(name)) events.set(name, new Set())
    events.get(name).add(callback)
  }
  function emit(name, payload) {
    for (const callback of events.get(name) ?? []) callback(payload)
  }
  const transport = { '@/core/api': { api: {
    async post(path, body) {
      assert.equal(path, '/work/activity')
      return { data: await getActivity(body.work_ids) }
    },
    async get(path) { return { data: await getCalls(new URL(path, 'https://example.test').searchParams) } },
  } } }
  const { llmCallService } = loadTypescript(new URL('../llm/services/llmCallService.ts', import.meta.url), transport)
  const { useWorkActivity } = loadTypescript(new URL('./useWorkActivity.ts', import.meta.url), {
    vue: { ...vue, onBeforeUnmount: vue.onScopeDispose },
    'vue-i18n': { useI18n: () => ({ t: key => key }) },
    '@/core/api': { sessionGeneration: () => 'synthetic-session' },
    '@/core/util/facade': { startVisiblePolling: (refresh, interval) => startVisiblePolling(refresh, interval, visibility) },
    '@/core/authorize': { privileges: { LLM_CALL_ACCESS: 'LLM_CALL_ACCESS', LLM_CALL_CONTROL: 'LLM_CALL_CONTROL' },
      usePrivilegeStore: () => ({ hasAnyPrivilege: () => true }) },
    '@/core/websocket': { BaseRoom: class {}, websocket: {
      createWebsocket() {}, joinRoom() {}, leaveRoom() {},
      onEvent: (subject, action, callback) => on(`${subject}.${action}`, callback),
      offEvent: (subject, action, callback) => events.get(`${subject}.${action}`)?.delete(callback),
      onConnect: callback => on('connect', callback), offConnect: callback => events.get('connect')?.delete(callback),
    } },
    '@/app/llm': { llmCallService, callExecutionResult },
    './services/workService': loadTypescript(new URL('./services/workService.ts', import.meta.url), {
      ...transport, '@/core/i18n': { i18n: {} },
    }),
    './aiResult': aiResult, './activity': activity,
  }, {
    document: visibility, setTimeout: callback => { timers.set(++timerId, callback); return timerId },
    clearTimeout: id => timers.delete(id), setInterval, clearInterval,
  })
  function open(ids = ['work']) {
    const work_items = vue.ref(ids.map(id => ({ id, revision: 1, status: 'EXEC',
      data: { _agent_run_identity: { request_run_id: 'run' } } })))
    const scope = vue.effectScope()
    const state = scope.run(() => useWorkActivity(() => work_items.value))
    return { ...state, work_items, close: () => scope.stop() }
  }
  return { ...open(), open, emit, timers, visibility,
    async flush() {
      const pending = [...timers.values()]
      timers.clear()
      pending.forEach(callback => callback())
      await new Promise(resolve => setImmediate(resolve))
    },
  }
}

const snapshot = id => ({ work_id: id, revision: 1, run_id: 'run', streams_ai_messages: true,
  latest_attempt: null, live: null, last_activity_at: null })

test('activity reads pause while hidden, resume immediately and retain live progress', async t => {
  t.mock.timers.enable({ apis: ['setTimeout', 'setInterval'] })
  let calls = 0
  const state = setup(async () => { calls++; return [snapshot('work')] })
  try {
    await state.refresh()
    state.visibility.hidden = true
    state.visibility.dispatchEvent(new Event('visibilitychange'))
    for (let i = 0; i < 4; i++) {
      state.emit('connect')
      t.mock.timers.tick(15_000)
      await state.flush()
    }
    assert.equal(calls, 1, 'a hidden minute must not reload activity')
    state.emit('agent_run.event', { data: { work_id: 'work', run_id: 'run', sequence: 1,
      kind: 'message', message: { type: 'text', stream_id: 'text', stream_complete: true, content: 'Live while hidden' } } })
    assert.equal(state.resultFor(state.work_items.value[0]).messages[0].content, 'Live while hidden')
    state.work_items.value[0].status = 'SUCCESS'
    await vue.nextTick()
    await state.flush()
    assert.equal(calls, 1)
    state.visibility.hidden = false
    state.visibility.dispatchEvent(new Event('visibilitychange'))
    await state.flush()
    assert.equal(calls, 2, 'returning to the tab reconciles even work that finished while hidden')
    t.mock.timers.tick(15_000)
    await state.flush()
    assert.equal(calls, 2, 'terminal work does not keep polling')
  } finally { state.close() }
  t.mock.timers.tick(60_000)
  assert.equal(calls, 2)
})

test('chat and detail share a scheduled snapshot only when their IDs overlap', async () => {
  const requests = []
  const detail = setup(async ids => {
    requests.push(ids)
    return ids.map(id => ({ ...snapshot(id), revision: requests.length }))
  })
  const chat = detail.open(['other', 'work'])
  try {
    await detail.flush()
    assert.deepEqual(requests, [['other', 'work']])
    assert.equal(chat.snapshots.value.other.revision, 1)
    assert.deepEqual(Object.keys(detail.snapshots.value), ['work'])
    assert.equal(detail.snapshots.value.work.revision, 1)
    detail.emit('connect')
    await detail.flush()
    assert.deepEqual(requests, [['other', 'work'], ['other', 'work']])
    assert.equal(detail.snapshots.value.work.revision, 2)
    assert.equal(chat.snapshots.value.work.revision, 2)
    detail.work_items.value[0].id = 'outside'
    await vue.nextTick()
    detail.emit('connect')
    await detail.flush()
    assert.equal(requests.length, 4)
    assert.deepEqual(Object.keys(detail.snapshots.value), ['outside'])
    assert.deepEqual(Object.keys(chat.snapshots.value), ['other', 'work'])
    detail.emit('connect')
    chat.close()
    await detail.flush()
    assert.deepEqual(requests.slice(4), [['outside']])
  } finally { detail.close(); chat.close() }
})

test('periodic and visibility recovery share the list and detail read, including queued updates', async t => {
  t.mock.timers.enable({ apis: ['setTimeout'] })
  const reads = []
  const detail = setup(async ids => { reads.push(ids); return ids.map(snapshot) })
  const chat = detail.open(['other', 'work'])
  try {
    await detail.flush()
    reads.length = 0
    t.mock.timers.tick(15_000)
    await detail.flush()
    assert.deepEqual(reads, [['other', 'work']])
    detail.visibility.hidden = true
    detail.visibility.dispatchEvent(new Event('visibilitychange'))
    detail.emit('connect')
    t.mock.timers.tick(60_000)
    assert.equal(reads.length, 1)
    detail.visibility.hidden = false
    detail.visibility.dispatchEvent(new Event('visibilitychange'))
    assert.deepEqual(reads.slice(1), [['other', 'work']], 'resume immediately without waiting for another timer')
    await detail.flush()
    detail.emit('connect')
    t.mock.timers.tick(15_000)
    await detail.flush()
    assert.deepEqual(reads.slice(2), [['other', 'work']], 'the periodic read also covers a pending reconnect')
    chat.close()
    t.mock.timers.tick(15_000)
    await detail.flush()
    assert.deepEqual(reads.slice(3), [['work']])
  } finally { detail.close(); chat.close() }
  t.mock.timers.tick(30_000)
  assert.equal(reads.length, 4)
})

test('a shared read can recover after failure and keep its remaining reader live', async () => {
  const pending = deferred()
  let reads = 0
  const detail = setup(async () => {
    if (++reads === 1) throw new Error('Offline')
    return pending.promise
  })
  const chat = detail.open(['other', 'work'])
  try {
    await detail.flush()
    assert.equal(reads, 1)
    assert.equal(chat.unavailable.value, true)
    assert.equal(detail.unavailable.value, true)
    detail.emit('connect')
    await detail.flush()
    assert.equal(reads, 2)
    chat.close()
    detail.emit('agent_run.event', { data: { work_id: 'work', run_id: 'run', sequence: 1,
      kind: 'message', message: { type: 'text', stream_complete: true, content: 'New progress' } } })
    const work = detail.work_items.value[0]
    assert.equal(detail.resultFor(work).messages[0].content, 'New progress')
    pending.resolve([snapshot('other'), snapshot('work')])
    await detail.flush()
    assert.deepEqual(chat.snapshots.value, {})
    assert.equal(detail.unavailable.value, false)
    assert.deepEqual(Object.keys(detail.snapshots.value), ['work'])
    assert.equal(detail.resultFor(work).messages[0].content, 'New progress')
  } finally { detail.close(); chat.close() }
})

test('slow activity reads coalesce refreshes and still display live messages immediately', async () => {
  const pending = deferred()
  let calls = 0
  const state = setup(() => { calls++; return calls === 1 ? pending.promise : Promise.resolve([snapshot('work')]) })
  try {
    const first = state.refresh()
    for (let i = 0; i < 30; i++) await state.refresh()
    assert.equal(calls, 1, 'one read at a time even when updates outpace the server')
    state.emit('agent_run.event', { data: { work_id: 'work', run_id: 'run',
      sequence: 1, kind: 'message', message: { type: 'text', stream_id: 'text', stream_complete: true, content: 'Live progress' } } })
    assert.equal(state.resultFor(state.work_items.value[0]).messages[0].content, 'Live progress')
    pending.resolve([snapshot('work')])
    await first
    await state.flush()
    assert.equal(calls, 2, 'all pending updates produce one follow-up read')
    await vue.nextTick()
    state.emit('connect')
    await state.flush()
    assert.equal(calls, 3, 'a server handover reconciles the subscribed work')
    assert.equal(state.resultFor(state.work_items.value[0]).messages[0].content, 'Live progress')
  } finally { state.close() }
})

test('switching work_items rejects late activity and an empty selection makes no HTTP request', async () => {
  const pending = deferred()
  const requests = []
  const state = setup(ids => { requests.push(ids); return requests.length === 1 ? pending.promise : Promise.resolve([snapshot('new')]) })
  try {
    const original = Array.from({ length: 51 }, (_, index) => `old-${index}`)
    state.work_items.value = original.map(id => ({ ...state.work_items.value[0], id }))
    await vue.nextTick()
    const first = state.refresh()
    state.work_items.value = [{ ...state.work_items.value[0], id: 'new' }]
    await vue.nextTick()
    pending.resolve(original.slice(0, 50).map(snapshot))
    await first
    assert.deepEqual(state.snapshots.value, {})
    assert.deepEqual(requests, [original.slice(0, 50)], 'a superseded selection must stop before its next batch')
    await state.flush()
    assert.deepEqual(requests, [original.slice(0, 50), ['new']])
    assert.equal(state.snapshots.value.new.work_id, 'new')
    state.work_items.value = []
    await vue.nextTick()
    await state.flush()
    await state.refresh()
    assert.deepEqual(state.snapshots.value, {})
    assert.equal(requests.length, 2)
  } finally { state.close() }
})

test('hiding during a slow snapshot defers call history until the tab returns', async () => {
  const pending = deferred()
  const reads = []
  const state = setup(() => pending.promise, async params => { reads.push(params.getAll('work_ids')); return [] })
  try {
    const first = state.refresh()
    state.visibility.hidden = true
    state.visibility.dispatchEvent(new Event('visibilitychange'))
    pending.resolve([{ ...snapshot('work'), streams_ai_messages: false }])
    await first
    assert.deepEqual(reads, [])
    state.visibility.hidden = false
    state.visibility.dispatchEvent(new Event('visibilitychange'))
    await state.flush()
    assert.deepEqual(reads, [['work']])
  } finally { state.close() }
})

test('a failed call history reload cannot display messages from the preceding run', async () => {
  let run = 'run', fail = false
  const state = setup(async () => [{ ...snapshot('work'), run_id: run, streams_ai_messages: false }],
    async params => {
      if (fail) throw new Error('Offline')
      const id = params.get('agent_run_ids')
      return [{ work_id: 'work', agent_run_id: id, request_messages: [], response_text: id, completed_at: '2026-01-01T12:00:00Z' }]
    })
  try {
    const work = state.work_items.value[0]
    await state.refresh()
    assert.equal(state.resultFor(work).messages[0].content, 'run')
    run = 'replacement'
    fail = true
    await state.refresh()
    assert.equal(state.unavailable.value, true)
    assert.deepEqual(state.resultFor(work).messages, [])
    fail = false
    await state.refresh()
    assert.equal(state.resultFor(work).messages[0].content, 'replacement')
    assert.equal(state.unavailable.value, false)
  } finally { state.close() }
})

test('text-only fallback progress keeps activity fresh without reloading call histories', async () => {
  const state = setup(async () => [{ ...snapshot('work'), streams_ai_messages: false }])
  try {
    await state.refresh()
    const progress = payload => state.emit('llm_call.progress', payload)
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
