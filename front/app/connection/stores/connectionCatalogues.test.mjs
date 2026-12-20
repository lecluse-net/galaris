import assert from 'node:assert/strict'
import test from 'node:test'
import * as pinia from 'pinia'
import * as vue from 'vue'
import * as axios from 'axios'
import { deferred, loadTypescript } from '../../../test-support/load-typescript.mjs'
import { sessionStoreScope } from '../../../test-support/session-store.mjs'
import { sessionReadCache } from '../../../test-support/session-read-cache.mjs'

const settle = () => new Promise(resolve => setImmediate(resolve))

function catalogues(t) {
  const window = new EventTarget()
  const state = { session: 'first', reads: [], revision: 1 }
  const sessionGeneration = () => state.session
  const api = {
    async patch() { ++state.revision; return { data: {} } },
    async post() { ++state.revision; return { data: [] } },
    async put() { ++state.revision; return { data: undefined } },
    async get(path, { params }) {
      const agent = params?.agent_id ?? params?.connection_id
      state.reads.push([path, agent])
      const label = `Synthetic version ${state.revision}`
      if (path === '/connections/permission-options') return { data: [{ id: 1, agent_id: 1, service_label: label }] }
      if (path === '/calendars/connection-options') return { data: Array.from({ length: 50 }, (_, index) =>
        ({ id: index + 1, agent_id: index + 1, label })) }
      if (path === '/calendars/personal') return { data: [{ id: 51, connection_id: 51, agent_id: null, label }] }
      if (path === '/calendars') return { data: [{ id: agent, connection_id: agent, agent_id: agent, label }] }
      if (path === '/file-share/browser/schemes') return { data: [{ scheme: 'shared', label }] }
      throw new Error(`Unexpected request to ${path}`)
    },
  }
  const load = (name, dependencies = {}) => loadTypescript(new URL(name, import.meta.url), {
    pinia, '@/core/api': { __esModule: true, api, default: api, sessionGeneration },
    '@/core/util/facade': util, ...dependencies,
  }, { window })
  const util = { ...sessionStoreScope(window, sessionGeneration), ...sessionReadCache(window) }
  const instance = pinia.createPinia()
  const files = load('../../file_share/stores/fileSchemeStore.ts', {
    '../services/fileBrowserService': load('../../file_share/services/fileBrowserService.ts'),
  }).useFileSchemeStore(instance)
  const calendar = load('../../calendar/stores/calendarCatalogueStore.ts', {
    '../services/calendarService': load('../../calendar/services/calendarService.ts'),
  }).useCalendarCatalogueStore(instance)
  const contracts = { '../contracts': { CONNECTIONS_CHANGED_EVENT: 'connection-changed' } }
  const service = load('../services/connectionService.ts', contracts)
  const connections = service.default
  const permissions = load('./connectionStore.ts', {
    ...contracts, vue, axios, '../services/connectionService': service,
  }).useConnectionStore(instance)
  t.after(() => { files.$dispose(); calendar.$dispose(); permissions.$dispose() })
  return {
    files, calendar, permissions, service, state, window, api, invalidate: util.invalidateSessionReads,
    open: agent => Promise.all([files.load(agent), calendar.loadFeeds(agent)]),
    retain(agent) {
      const release = [calendar.retainConnections(), calendar.retainFeeds(agent), files.retain(agent)]
      return () => release.forEach(stop => stop())
    },
    async change() {
      state.reads.length = 0
      await connections.updateConnection(1, { active: true })
      await settle()
    },
  }
}

test('connection changes invalidate previously visited agents without fetching inactive catalogues', async t => {
  const { files, calendar, state, open, change } = catalogues(t)
  for (let agent = 1; agent <= 50; agent++) await open(agent)
  await change()
  assert.equal(state.reads.length, 0)
  assert.deepEqual(files.byAgent, {})
  assert.deepEqual(calendar.byAgent, {})
  assert.deepEqual(calendar.connections, [])
  await open(1)
  assert.equal(state.reads.length, 3)
  assert.equal(files.byAgent[1][0].label, 'Synthetic version 2')
  assert.equal(calendar.byAgent[1][0].label, 'Synthetic version 2')
})

test('permission options are refreshed only while open, including after a Service removal', async t => {
  const { files, calendar, permissions, open, state, change } = catalogues(t)
  await permissions.loadPermissionOptions()
  await change()
  assert.equal(state.reads.length, 0)
  assert.equal(permissions.permissionOptions, null)
  const release = permissions.retainPermissionOptions()
  await permissions.loadPermissionOptions()
  assert.equal(permissions.permissionOptions[0].service_label, 'Synthetic version 2')
  await change()
  assert.equal(state.reads.length, 1)
  assert.equal(permissions.permissionOptions[0].service_label, 'Synthetic version 3')
  release()
  await open(1)
  state.reads.length = 0
  permissions.forgetDeletedTool(1)
  await settle()
  assert.equal(state.reads.length, 0)
  assert.equal(permissions.permissionOptions, null)
  assert.deepEqual(files.byAgent, {})
  assert.deepEqual(calendar.byAgent, {})
})

test('parameter saves can complete a missing calendar without refreshing unrelated options', async t => {
  const { files, calendar, permissions, service, api, open, state, retain, window } = catalogues(t)
  const get = api.get
  api.get = async (path, config) => {
    if (path === '/calendars' && state.revision === 1) return { data: [] }
    return get(path, config)
  }
  const release = retain(1), releaseOptions = permissions.retainPermissionOptions()
  await Promise.all([open(1), permissions.loadPermissionOptions()])
  assert.deepEqual(calendar.byAgent[1], [])
  state.reads.length = 0
  await service.default.createOrUpdateParamsBulk(1, { url: 'https://calendar.example.test' })
  await settle()
  assert.deepEqual(state.reads.map(([path]) => path).sort(), ['/calendars', '/file-share/browser/schemes'])
  assert.equal(calendar.byAgent[1][0].label, 'Synthetic version 2')
  assert.equal(files.byAgent[1][0].label, 'Synthetic version 2')
  state.reads.length = 0
  let notified = false
  window.addEventListener('connection-changed', () => { notified = true })
  await service.personalConnections.update(2, { active: true })
  await settle()
  assert.ok(notified)
  assert.equal(state.reads.length, 0)
  await service.saveConnectionScope(2, 2, 'management-scope', null)
  await settle()
  assert.equal(state.reads.length, 0)
  await service.saveConnectionScope(1, 1, 'management-scope', null)
  await settle()
  assert.deepEqual(state.reads, [['/file-share/browser/schemes', 1]])
  releaseOptions()
  release()
})

test('personal connection changes refresh the open calendar and discard it when closed', async t => {
  const { calendar, service, api, state, invalidate } = catalogues(t)
  const get = api.get
  const external = { id: 52, connection_id: 52, agent_id: null, label: 'Connected calendar' }
  api.get = async (path, config) => {
    const response = await get(path, config)
    if (path === '/calendars/connection-options' && state.revision === 2) response.data.push(external)
    if (path === '/calendars' && config.params.connection_id === external.id) return { data: [external] }
    return response
  }
  const close = calendar.retainFeeds(null)
  await Promise.all([calendar.loadFeeds(1), calendar.loadFeeds(null)])
  await service.personalConnections.update(52, { active: true })
  await settle()
  assert.deepEqual(calendar.personal.map(feed => feed.id), [51, 52])
  assert.equal(calendar.byAgent[1][0].label, 'Synthetic version 1')
  close()
  state.reads.length = 0
  await service.personalConnections.update(52, { active: false })
  await settle()
  assert.deepEqual(calendar.personal, [])
  assert.deepEqual(state.reads, [])
  const stop = calendar.retainFeeds(null)
  await calendar.loadFeeds(null)
  assert.deepEqual(calendar.personal.map(feed => feed.id), [51])
  state.reads.length = 0
  invalidate('privileges')
  await service.personalConnections.update(52, { active: true })
  await settle()
  assert.deepEqual(calendar.personal, [])
  assert.deepEqual(state.reads, [])
  stop()
})

test('open projections deduplicate refreshes and keep only a bounded, reusable history', async t => {
  const { files, calendar, state, open, change, retain } = catalogues(t)
  const closeFirst = retain(1), closeSecond = retain(1)
  await Promise.all([open(1), open(1)])
  assert.equal(state.reads.length, 3)
  closeFirst()
  closeFirst()
  for (let agent = 2; agent <= 50; agent++) {
    const close = retain(agent)
    await open(agent)
    close()
  }
  assert.ok(Object.keys(files.byAgent).length <= 9)
  assert.ok(Object.keys(calendar.byAgent).length <= 9)
  assert.ok(Object.keys(calendar.failed).length <= 9)
  state.reads.length = 0
  const closeRecent = retain(50)
  await Promise.all([open(1), open(50)])
  assert.equal(state.reads.length, 0)
  closeRecent()
  await change()
  assert.deepEqual(state.reads.map(([path, agent]) => agent ?? path).sort(), ['/calendars/connection-options', 1, 1])
  assert.deepEqual(Object.keys(files.byAgent), ['1'])
  assert.deepEqual(Object.keys(calendar.byAgent), ['1'])
  assert.equal(files.byAgent[1][0].label, 'Synthetic version 2')
  assert.equal(calendar.byAgent[1][0].label, 'Synthetic version 2')
  closeSecond()
  await change()
  assert.equal(state.reads.length, 0)
})

test('opening after a long absence rechecks only the selected agent and coalesces simultaneous readers', async t => {
  let now = Date.now()
  t.mock.method(Date, 'now', () => now)
  const { files, calendar, state, open, retain } = catalogues(t)
  for (const agent of [1, 2]) {
    const close = retain(agent)
    await open(agent)
    close()
  }
  state.reads.length = 0
  const reopen = async () => {
    const close = retain(1), closeOther = retain(1)
    await Promise.all([open(1), open(1), calendar.loadConnections()])
    close()
    closeOther()
  }
  now += 10_000
  await reopen()
  assert.equal(state.reads.length, 0)
  now += 360_000
  state.revision++
  await settle()
  assert.equal(state.reads.length, 0)
  await reopen()
  assert.deepEqual(state.reads.map(([path, agent]) => agent ?? path).sort(), ['/calendars/connection-options', 1, 1])
  assert.equal(calendar.connections[0].label, 'Synthetic version 2')
  assert.equal(calendar.byAgent[1][0].label, 'Synthetic version 2')
  assert.equal(files.byAgent[1][0].label, 'Synthetic version 2')
  await reopen()
  assert.equal(state.reads.length, 3)
  now -= 86_400_000
  state.revision++
  await reopen()
  assert.equal(state.reads.length, 6, 'A clock correction cannot extend a five-minute cache by a day')
  assert.equal(calendar.byAgent[1][0].label, 'Synthetic version 3')
  assert.equal(files.byAgent[1][0].label, 'Synthetic version 3')
})

test('refreshing connection options also drops an inactive agent whose source was replaced elsewhere', async t => {
  const { calendar, api, open, retain, state } = catalogues(t)
  const close = retain(1), closeOther = retain(2)
  await Promise.all([open(1), open(2)])
  closeOther()
  state.reads.length = 0
  const get = api.get
  api.get = async (path, config) => {
    const result = await get(path, config)
    if (path === '/calendars/connection-options') result.data[1].id = 52
    if (path === '/calendars' && config.params.connection_id === 52) result.data[0].agent_id = 2
    return result
  }
  await Promise.all([calendar.loadConnections('refresh'), calendar.loadConnections('refresh')])
  assert.deepEqual(state.reads, [['/calendars/connection-options', undefined]])
  assert.equal(calendar.byAgent[2], undefined)
  const release = retain(2)
  await Promise.all([calendar.loadFeeds(1), calendar.loadFeeds(2)])
  assert.deepEqual(state.reads.slice(1), [['/calendars', 52]])
  assert.equal(calendar.byAgent[2][0].connection_id, 52)
  release()
  close()
})

test('a connection write supersedes a shared refresh in progress without accepting its late result', async t => {
  const { calendar, api, open, retain, change, state } = catalogues(t)
  const close = retain(1), wait = deferred(), get = api.get
  await open(1)
  const pending = []
  api.get = async (path, config) => {
    const result = await get(path, config)
    if (state.revision === 1) {
      pending.push(config.signal)
      await wait.promise
    }
    return result
  }
  const refresh = Promise.all([calendar.loadConnections('refresh'), calendar.loadConnections('refresh')])
  await settle()
  assert.equal(pending.length, 1)
  await change()
  assert.equal(pending[0].aborted, true)
  wait.resolve()
  await refresh
  assert.equal(state.reads.length, 3)
  assert.equal(calendar.connections[0].label, 'Synthetic version 2')
  assert.equal(calendar.byAgent[1][0].label, 'Synthetic version 2')
  close()
})

test('leaving the last reader cancels pending requests and late data cannot replace a reopened projection', async t => {
  const { files, calendar, state, open, retain, api } = catalogues(t)
  const close = retain(1), closeOther = retain(1)
  const pending = deferred(), signals = [], get = api.get
  api.get = async (path, config) => {
    const response = await get(path, config)
    if (path !== '/calendars/connection-options') {
      signals.push(config.signal)
      await pending.promise
    }
    return response
  }
  const old = open(1)
  await settle()
  assert.equal(signals.length, 2)
  close()
  assert.ok(signals.every(signal => !signal.aborted))
  closeOther()
  assert.ok(signals.every(signal => signal.aborted))
  api.get = get
  state.revision++
  const closeCurrent = retain(1)
  await open(1)
  pending.resolve()
  await old
  assert.equal(files.byAgent[1][0].label, 'Synthetic version 2')
  assert.equal(calendar.byAgent[1][0].label, 'Synthetic version 2')
  closeCurrent()
})

test('a same-session privilege change purges open and cached catalogues without requesting protected data', async t => {
  const { files, calendar, permissions, state, open, retain, api, invalidate, change } = catalogues(t)
  const close = retain(1), stop = permissions.retainPermissionOptions()
  await Promise.all([open(1), open(2), permissions.loadPermissionOptions()])
  const wait = deferred(), get = api.get, signals = []
  api.get = async (path, config) => {
    signals.push(config.signal)
    const response = await get(path, config)
    await wait.promise
    return response
  }
  const old = Promise.all([files.load(1, true), calendar.loadFeeds(1, true), permissions.loadPermissionOptions(true)])
  await settle()
  assert.equal(signals.length, 3)
  state.reads.length = 0
  invalidate('privileges')
  assert.deepEqual(files.byAgent, {})
  assert.deepEqual(calendar.byAgent, {})
  assert.deepEqual(calendar.connections, [])
  assert.deepEqual(calendar.failed, {})
  assert.equal(permissions.permissionOptions, null)
  assert.ok(signals.every(signal => signal.aborted))
  wait.resolve()
  await old
  await settle()
  assert.deepEqual(files.byAgent, {})
  assert.deepEqual(calendar.byAgent, {})
  assert.equal(state.reads.length, 0)
  api.get = get
  // Even a later unrelated write cannot authorize the old readers.
  await change()
  assert.equal(state.reads.length, 0)
  invalidate('file-schemes', '1')
  await settle()
  assert.equal(state.reads.length, 0)
  await Promise.all([open(1), permissions.loadPermissionOptions()])
  assert.equal(state.reads.length, 4)
  close()
  stop()
})

test('an active denied projection is dropped, retried after a new change and isolated across sessions', async t => {
  const { files, calendar, state, open, change, retain, window, api } = catalogues(t)
  const close = retain(1)
  await open(1)
  const get = api.get
  api.get = async () => { throw Object.assign(new Error('Denied'), { isAxiosError: true, response: { status: 403 } }) }
  await change()
  assert.deepEqual(calendar.connections, [])
  assert.deepEqual(calendar.byAgent, {})
  assert.equal(calendar.failed[1], true)
  assert.deepEqual(files.byAgent, {})
  api.get = get
  await change()
  assert.equal(files.byAgent[1][0].label, 'Synthetic version 3')
  assert.equal(calendar.byAgent[1][0].label, 'Synthetic version 3')
  await calendar.loadFeeds(null)
  assert.equal(calendar.personal[0].label, 'Synthetic version 3')
  state.session = 'second'
  window.dispatchEvent(new Event('storage'))
  assert.deepEqual(calendar.connections, [])
  assert.deepEqual(calendar.personal, [])
  assert.deepEqual(calendar.byAgent, {})
  assert.deepEqual(files.byAgent, {})
  await change()
  assert.equal(state.reads.length, 0)
  await open(1)
  assert.equal(files.byAgent[1][0].label, 'Synthetic version 4')
  assert.equal(calendar.byAgent[1][0].label, 'Synthetic version 4')
  await calendar.loadFeeds(null)
  assert.equal(calendar.personal[0].label, 'Synthetic version 4')
  close()
})

test('calendar fallback limits simultaneous probes and stops on a grouped access denial', async t => {
  const { calendar, api, retain } = catalogues(t)
  const close = retain(1), wait = deferred()
  const sources = Array.from({ length: 12 }, (_, index) => ({ id: index + 1, agent_id: 1 }))
  let status = 503, active = 0, peak = 0, probes = 0, denied
  const failure = code => Object.assign(new Error('Unavailable'), { isAxiosError: true, response: { status: code } })
  api.get = async (path, { params }) => {
    if (path === '/calendars/connection-options') return { data: sources }
    if (params.agent_id) throw failure(status)
    probes++
    peak = Math.max(peak, ++active)
    await wait.promise
    active--
    if (params.connection_id === denied) throw failure(403)
    return { data: [{ id: params.connection_id, connection_id: params.connection_id, agent_id: 1 }] }
  }
  const read = calendar.loadFeeds(1)
  await settle()
  wait.resolve()
  await read
  assert.equal(peak, 4)
  assert.deepEqual(calendar.byAgent[1].map(feed => feed.id), sources.map(source => source.id))
  denied = 2
  await assert.rejects(calendar.loadFeeds(1, true))
  assert.deepEqual(calendar.byAgent[1].map(feed => feed.id), sources.map(source => source.id).filter(id => id !== denied))
  status = 403
  const priorProbes = probes
  await assert.rejects(calendar.loadFeeds(1, true), /Unavailable/)
  assert.equal(probes, priorProbes)
  assert.equal(calendar.failed[1], true)
  assert.equal(calendar.byAgent[1], undefined)
  close()
})
