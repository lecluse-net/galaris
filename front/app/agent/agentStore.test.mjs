import * as vue from 'vue'
import assert from 'node:assert/strict'
import test from 'node:test'
import * as pinia from 'pinia'
import * as axios from 'axios'
import { setImmediate } from 'node:timers/promises'
import { loadTypescript, deferred } from '../../test-support/load-typescript.mjs'
import { sessionReadCache } from '../../test-support/session-read-cache.mjs'
import { sessionStoreScope } from '../../test-support/session-store.mjs'

function setup() {
  let generation = 'one'
  const requests = []
  const selections = []
  const window = new EventTarget()
  const cache = sessionReadCache(window)
  const api = { sessionGeneration: () => generation, AUTH_TOKEN_CHANGED_EVENT: 'auth', __esModule: true,
    default: { get() { const pending = deferred(); requests.push(pending); return pending.promise } } }
  const services = loadTypescript(new URL('./services/agentService.ts', import.meta.url), {
    '@/core/api': api, '@/core/util/facade': cache,
  })
  const titleLabels = loadTypescript(new URL('./titleLabels.ts', import.meta.url), {})
  const { useAgentStore } = loadTypescript(new URL('./stores/agentStore.ts', import.meta.url), {
    vue, pinia, axios,
    '@/core/api': api,
    '@/core/util/facade': { ...sessionStoreScope(window, api.sessionGeneration), ...cache },
    '@/core/team/facade': { useTeamStore: () => ({ agentGroups: [] }) },
    '../services/agentSelectionService': { getAgentSelection(scope) {
      const request = deferred(); selections.push({ scope, ...request }); return request.promise
    } },
    '../titleLabels': titleLabels,
    '../services/teamService': {},
    '../services/agentService': services,
  })
  const store = useAgentStore(pinia.createPinia())
  return { store, requests, selections, switchSession: () => { generation = 'two'; window.dispatchEvent(new Event('auth')) }, close: () => store.$dispose() }
}

test('simultaneous page and widget loads share one agents request and all await its data', async () => {
  const state = setup()
  try {
    const loads = Array.from({ length: 30 }, () => state.store.fetchAgents())
    await setImmediate()
    assert.equal(state.requests.length, 1)
    state.requests[0].resolve({ data: [{ id: 1 }] })
    await Promise.all(loads)
    assert.deepEqual(state.store.agents.map(agent => agent.id), [1])
    await state.store.fetchAgents()
    assert.equal(state.requests.length, 1, 'reopening reuses the fresh catalogue')
    const reopen = state.store.fetchAgents(true)
    await setImmediate()
    assert.equal(state.requests.length, 2, 'explicit refresh retrieves current data')
    state.requests[1].resolve({ data: [{ id: 2 }] })
    await reopen
    assert.deepEqual(state.store.agents.map(agent => agent.id), [2])
  } finally { state.close() }
})

test('a late failure from the previous session cannot empty the new session agents', async () => {
  const state = setup()
  try {
    const old = state.store.fetchAgents()
    await setImmediate()
    state.switchSession()
    const current = state.store.fetchAgents()
    await setImmediate()
    assert.equal(state.requests.length, 2)
    state.requests[1].resolve({ data: [{ id: 2 }] })
    await current
    state.requests[0].reject(new Error('Superseded session'))
    await old
    assert.deepEqual(state.store.agents.map(agent => agent.id), [2])
    assert.equal(state.store.error, null)
  } finally { state.close() }
})

test('forced catalogue refresh wins over a late response and a denied refresh removes old options', async () => {
  const state = setup()
  try {
    const old = state.store.fetchAgents()
    await setImmediate()
    const refresh = state.store.fetchAgents(true)
    await setImmediate()
    state.requests[1].resolve({ data: [{ id: 2 }] })
    await refresh
    state.requests[0].resolve({ data: [{ id: 1 }] })
    await old
    assert.deepEqual(state.store.agents.map(agent => agent.id), [2])
    const unavailable = state.store.fetchAgents(true)
    await setImmediate()
    state.requests[2].reject(new Error('Temporary outage'))
    await unavailable
    assert.deepEqual(state.store.agents.map(agent => agent.id), [2])
    const denied = state.store.fetchAgents(true)
    await setImmediate()
    state.requests[3].reject(Object.assign(new Error('forbidden'), { isAxiosError: true, response: { status: 403 } }))
    await denied
    assert.deepEqual(state.store.agents, [])
    const retry = state.store.fetchAgents()
    await setImmediate()
    state.requests[4].resolve({ data: [] })
    await retry
    await state.store.fetchAgents()
    assert.equal(state.requests.length, 5, 'empty lists are cacheable but errors are not')
  } finally { state.close() }
})

test('agent choices share a loaded scope and discard an older role response', async () => {
  const { store, selections, switchSession, close } = setup()
  try {
    const old = store.loadSelection('management')
    await setImmediate()
    switchSession()
    const current = [store.loadSelection('management'), store.loadSelection('management'), store.loadSelection('teams')]
    await setImmediate()
    assert.deepEqual(selections.map(read => read.scope), ['management', 'management', 'teams'])
    selections[1].resolve([{ id: 2, label: 'Managed agent', has_avatar: false }])
    selections[2].resolve([{ id: 3, label: 'Team agent', has_avatar: false }])
    await Promise.all(current)
    selections[0].resolve([{ id: 1, label: 'Old role', has_avatar: false }])
    await old
    await store.loadSelection('management')
    assert.equal(selections.length, 3)
    assert.deepEqual(store.selections.management.map(agent => agent.id), [2])
    assert.deepEqual(store.selections.teams.map(agent => agent.id), [3])
    const denied = store.loadSelection('management', true)
    await setImmediate()
    selections[3].reject({ isAxiosError: true, response: { status: 403 } })
    await assert.rejects(denied)
    assert.equal(store.selections.management, undefined)
    assert.deepEqual(store.selections.teams.map(agent => agent.id), [3])
  } finally { close() }
})
