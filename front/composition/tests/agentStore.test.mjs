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
  const skillRequests = []
  const window = new EventTarget()
  const cache = sessionReadCache(window)
  const api = { sessionGeneration: () => generation, AUTH_TOKEN_CHANGED_EVENT: 'auth', __esModule: true,
    default: { get(path, options) {
      if (path === '/skills/agents') {
        skillRequests.push(path)
        return Promise.resolve({ data: [{ id: skillRequests.length }] })
      }
      const pending = deferred(), signal = options?.signal
      if (path === '/agents/selection') {
        selections.push({ scope: options.params.scope, signal, ...pending })
        return pending.promise.then(data => ({ data }))
      }
      requests.push({ signal, ...pending })
      return pending.promise
    } } }
  const catalogue = { ...sessionStoreScope(window, api.sessionGeneration), ...cache }
  const services = loadTypescript(new URL('../../app/agent/services/agentService.ts', import.meta.url), {
    '@/core/api': api, '@/core/util/facade': cache,
  })
  const titleLabels = loadTypescript(new URL('../../app/agent/titleLabels.ts', import.meta.url), {})
  const directory = loadTypescript(new URL('../../app/agent/stores/agentStore.ts', import.meta.url), {
    vue, pinia, axios,
    '@/core/api': api,
    '@/core/util/facade': catalogue,
    '@/core/user/facade': { useTeamStore: () => ({ agentGroups: [] }) },
    '../services/agentSelectionService': loadTypescript(new URL('../../app/agent/services/agentSelectionService.ts', import.meta.url), { '@/core/api': api }),
    '../titleLabels': titleLabels,
    '../services/teamService': loadTypescript(new URL('../../app/agent/services/teamService.ts', import.meta.url), {
      '@/core/api': api, '@/core/util/facade': cache,
    }),
    '../services/agentService': services,
  })
  const root = pinia.createPinia()
  const store = directory.useAgentStore(root)
  const useAgentStore = () => directory.useAgentStore(root)
  const choices = loadTypescript(new URL('../../app/agent/composables/useAgentChoices.ts', import.meta.url), {
    vue, '@/core/util/facade': catalogue, '../stores/agentStore': { ...directory, useAgentStore },
  })
  return { api, root, store, requests, selections, skillRequests, catalogue, useAgentStore, ...choices,
    getAgentSelection: directory.getAgentSelection,
    invalidate: () => cache.invalidateSessionReads('agent-selection'),
    logout: () => window.dispatchEvent(new CustomEvent('auth', { detail: null })),
    switchSession: () => { generation = 'two'; window.dispatchEvent(new Event('auth')) }, close: () => store.$dispose() }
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

test('changed privileges drop administrative agents and prevent old pages or details being published', async () => {
  const { store, catalogue, requests, close } = setup()
  try {
    const first = store.fetchAgents()
    await setImmediate()
    requests[0].resolve({ data: [{ id: 1 }] })
    await first
    const pending = store.fetchAgents(true)
    await setImmediate()
    const detail = store.fetchAgent(1)
    await setImmediate()
    catalogue.invalidateSessionReads('privileges')
    assert.deepEqual(store.agents, [])
    assert.equal(catalogue.storeCatalogueReadState(store, 'agents').hasSnapshot, false)
    assert.equal(requests[1].signal.aborted, true)
    requests[1].resolve({ data: Array.from({ length: 500 }, (_, id) => ({ id })) })
    requests[2].resolve({ data: { id: 1 } })
    await Promise.all([pending, detail])
    assert.equal(requests.length, 3, 'neither the next page nor an unobserved reload should run')
    assert.deepEqual(store.agents, [])
    assert.equal(store.currentAgent, null)
    const reopen = store.fetchAgents()
    await setImmediate()
    requests[3].resolve({ data: [{ id: 2 }] })
    await reopen
    assert.deepEqual(store.agents, [{ id: 2 }])
  } finally { close() }
})

test('directory changes refresh a visible administration page and invalidate a closed one until reopening', async () => {
  const { store, catalogue, requests, close } = setup()
  const change = () => catalogue.invalidateSessionReads('agent-catalogue')
  const status = catalogue.storeCatalogueReadState(store, 'agents')
  try {
    const first = store.fetchAgents()
    await setImmediate()
    requests[0].resolve({ data: [{ id: 1 }] })
    await first
    change()
    await setImmediate()
    assert.equal(requests.length, 1, 'a previous visit must not refetch the full directory')
    assert.deepEqual(store.agents, [])
    const release = store.retainAgents()
    const reopen = store.fetchAgents()
    await setImmediate()
    requests[1].resolve({ data: [{ id: 2 }] })
    await reopen
    change()
    await setImmediate()
    assert.equal(requests.length, 3)
    requests[2].resolve({ data: [{ id: 3 }] })
    await setImmediate()
    assert.deepEqual(store.agents, [{ id: 3 }])
    release()
    await store.fetchAgents()
    assert.equal(requests.length, 3, 'closing alone leaves a valid snapshot')
    change()
    await setImmediate()
    assert.equal(requests.length, 3)
    assert.deepEqual(store.agents, [])
    const retry = store.fetchAgents()
    await setImmediate()
    const outage = Object.assign(new Error('Synthetic outage'), { isAxiosError: true, response: { status: 503 } })
    requests[3].reject(outage)
    await retry
    assert.deepEqual(status, { pending: false, accessDenied: false, hasSnapshot: false, error: outage })
  } finally { close() }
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
    assert.equal(state.catalogue.storeCatalogueReadState(state.store, 'agents').hasSnapshot, true)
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

test('open team choices refresh after a change but stay empty on logout', async () => {
  const { selections, useAgentSelectionReader, invalidate, logout, close } = setup()
  const { useAgentTeamMetadata } = loadTypescript(new URL('../../app/agent/composables/useAgentTeamMetadata.ts', import.meta.url), {
    vue, './useAgentChoices': { useAgentSelectionReader },
  })
  const scope = vue.effectScope()
  const menu = scope.run(() => useAgentTeamMetadata(() => 'catalogue'))
  try {
    const opening = menu.open()
    await setImmediate()
    selections[0].resolve([{ id: 1 }])
    await opening
    invalidate()
    await setImmediate()
    selections[1].resolve([{ id: 2 }])
    await setImmediate()
    assert.deepEqual(menu.metadata.value, [{ id: 2 }])
    logout()
    await setImmediate()
    assert.equal(selections.length, 2, 'logout must never reauthorize an open popup')
    assert.deepEqual(menu.metadata.value, [])
  } finally { scope.stop(); close() }
})

test('a directory mutation forgets unused choices without refreshing previously visited scopes', async () => {
  const { api, root, store, selections, requests, skillRequests, catalogue, useAgentStore, invalidate, close } = setup()
  const { useSkillStore } = loadTypescript(new URL('../../app/skill/stores/skillStore.ts', import.meta.url), {
    vue, pinia, '@/core/api': api, '@/core/util/facade': catalogue, '@/app/agent': { useAgentStore },
    '../services/skillService': loadTypescript(new URL('../../app/skill/services/skillService.ts', import.meta.url), { '@/core/api': api }),
  })
  const skills = useSkillStore(root)
  try {
    const reads = ['catalogue', 'management', 'dialogue', 'teams'].map(scope => store.loadSelection(scope))
    reads.push(store.loadTeamMembers(), skills.fetchAgents())
    await setImmediate()
    for (const request of selections) request.resolve([{ id: 1 }])
    requests[0].resolve({ data: [{ id: 1 }] })
    await Promise.all(reads)
    invalidate()
    await setImmediate()
    assert.equal(selections.length, 4)
    assert.equal(requests.length, 1)
    assert.equal(skillRequests.length, 1)
    assert.deepEqual(store.selections, {})
    assert.deepEqual(store.teamMembers, [])
    assert.deepEqual(skills.agents, [])
    const reopen = store.loadSelection('teams')
    await setImmediate()
    assert.equal(selections[4].scope, 'teams')
    selections[4].resolve([{ id: 2 }])
    await reopen
    assert.deepEqual(store.selections.teams, [{ id: 2 }])
    const release = skills.retainAgents()
    try {
      await skills.fetchAgents()
      assert.deepEqual(skills.agents, [{ id: 2 }])
      catalogue.invalidateSessionReads('privileges')
      assert.deepEqual(skills.agents, [])
      await setImmediate()
      assert.deepEqual(skills.agents, [{ id: 3 }], 'one refresh even when the agent directory is mounted')
      assert.equal(skillRequests.length, 3)
      assert.equal(selections.length, 5)
    } finally { release() }
  } finally { skills.$dispose(); close() }
})

test('only mounted readers of the current scope refresh and a late response cannot restore dropped choices', async () => {
  const { store, requests, selections, catalogue, useAgentStore, useAgentChoices, invalidate, close } = setup()
  const { default: contribution } = loadTypescript(new URL('../../app/agent/team.ts', import.meta.url), {
    vue, '@/core/util/facade': catalogue, './stores/agentStore': { useAgentStore },
    './services/teamService': { teamService: {} },
  })
  const first = vue.effectScope(), second = vue.effectScope()
  const scope = vue.ref('management')
  const a = first.run(() => useAgentChoices())
  const b = second.run(() => useAgentChoices(() => scope.value))
  const release = contribution.retain()
  try {
    const request = new AbortController()
    const reads = [a.fetchAgents(), b.fetchAgents(request.signal), contribution.load()]
    await setImmediate()
    selections[0].resolve([{ id: 1 }])
    requests[0].resolve({ data: [{ id: 2 }] })
    await Promise.all(reads)
    first.stop()
    invalidate()
    await setImmediate()
    assert.equal(selections.length, 2)
    assert.equal(requests.length, 2)
    selections[1].resolve([{ id: 3 }])
    requests[1].resolve({ data: [{ id: 4 }] })
    await setImmediate()
    assert.deepEqual(b.agents, [{ id: 3 }])
    assert.deepEqual(contribution.catalogue(), [{ id: 4 }])
    release()
    scope.value = 'teams'
    const pending = b.fetchAgents()
    await setImmediate()
    invalidate()
    await setImmediate()
    assert.deepEqual(selections.map(record => record.scope), ['management', 'management', 'teams', 'teams'])
    assert.equal(requests.length, 2)
    assert.equal(selections[2].signal.aborted, true)
    second.stop()
    invalidate()
    assert.equal(selections[3].signal.aborted, true)
    selections[3].resolve([{ id: 5 }])
    selections[2].resolve([{ id: 6 }])
    await pending
    await setImmediate()
    assert.deepEqual(store.selections, {})
    assert.deepEqual(store.teamMembers, [])
    assert.deepEqual(store.selectionLoading, {})
  } finally { release(); first.stop(); second.stop(); close() }
})

test('cancellable file pickers share the choices without copying teams or refreshing after close', async () => {
  const { selections, useAgentChoices, invalidate, close } = setup()
  const open = vue.ref(true), scope = vue.effectScope()
  const picker = scope.run(() => useAgentChoices(undefined, () => open.value))
  const previous = new AbortController(), current = new AbortController()
  try {
    const abandoned = picker.fetchAgents(previous.signal)
    const pending = picker.fetchAgents(current.signal)
    previous.abort()
    await assert.rejects(abandoned, { name: 'AbortError' })
    await setImmediate()
    assert.equal(selections.length, 1)
    assert.equal(selections[0].signal.aborted, false)
    let teamReads = 0
    selections[0].resolve(Array.from({ length: 500 }, (_, id) => ({
      id, get teams() { teamReads++; return [{ id: 1 }] },
    })))
    await pending
    assert.equal(picker.agents[499].id, 499)
    assert.equal(teamReads, 0)
    open.value = false
    invalidate()
    await setImmediate()
    assert.equal(selections.length, 1)
    open.value = true
    const reopen = picker.fetchAgents(current.signal)
    await setImmediate()
    selections[1].resolve([])
    await reopen
    assert.deepEqual(picker.agents, [])
  } finally { scope.stop(); close() }
})

test('a detached selection follows a concurrent refresh and never reads the next session', async () => {
  const { getAgentSelection, store, selections, invalidate, switchSession, close } = setup()
  try {
    const detached = getAgentSelection('management')
    await setImmediate()
    invalidate()
    await setImmediate()
    assert.equal(selections.length, 2)
    selections[0].resolve([{ id: 1 }])
    await setImmediate()
    selections[1].resolve([{ id: 2, teams: [] }])
    assert.deepEqual(await detached, [{ id: 2, teams: [] }])

    const previous = getAgentSelection('teams')
    await setImmediate()
    switchSession()
    const fresh = store.loadSelection('teams')
    await setImmediate()
    selections[3].resolve([{ id: 4 }])
    await fresh
    selections[2].resolve([{ id: 3 }])
    await assert.rejects(previous, { name: 'AbortError' })
  } finally { close() }
})
