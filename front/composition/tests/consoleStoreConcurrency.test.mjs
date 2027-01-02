import * as vue from 'vue'
import assert from 'node:assert/strict'
import test from 'node:test'
import * as pinia from 'pinia'
import { deferred, loadTypescript } from '../../test-support/load-typescript.mjs'
import { sessionStoreScope } from '../../test-support/session-store.mjs'
import { sessionReadCache } from '../../test-support/session-read-cache.mjs'

const connections = loadTypescript(new URL('../../app/connection/contracts.ts', import.meta.url), {})

test('guest navigation never starts executor availability reads after logout', () => {
  let token = null
  let requests = 0
  const store = { availability: null, loadAvailability: () => { requests++ } }
  const { default: navigation } = loadTypescript(new URL('../../app/console/navigation.ts', import.meta.url), {
    '@/core/authorize': { privileges: {} },
    '@/core/api': { getStoredAccessToken: () => token },
    './stores/consoleStore': { useConsoleStore: () => store },
  })
  const visible = navigation.admin.children.executor.visible
  assert.equal(visible(), false)
  assert.equal(requests, 0)
  token = 'synthetic-session'
  visible()
  assert.equal(requests, 1)
  token = null
  assert.equal(visible(), false)
  assert.equal(requests, 1)
})

test('executor status and availability reject old reads after retry and session replacement', async () => {
  const window = new EventTarget(), statuses = [], availability = []
  let session = 'first'
  const scope = sessionStoreScope(window, () => session)
  const { useConsoleStore } = loadTypescript(new URL('../../app/console/stores/consoleStore.ts', import.meta.url), {
    vue, pinia, '@/core/api': { sessionGeneration: () => session }, '@/core/util/facade': { ...scope, ...sessionReadCache(window) },
    '../services/consoleService': { consoleService: {
      status() { const request = deferred(); statuses.push(request); return request.promise },
      availability() { const request = deferred(); availability.push(request); return request.promise },
    } },
  }, { window })
  const store = useConsoleStore(pinia.createPinia())
  try {
    const old = store.refresh(), latest = store.refresh()
    statuses[1].resolve({ data: { ok: true, result: { version: 'current' } } }); await latest
    statuses[0].reject(Error('obsolete failure')); await old
    assert.equal(store.status.version, 'current'); assert.equal(store.error, '')
    const previousAvailability = store.loadAvailability(), previousStatus = store.refresh()
    session = 'second'; window.dispatchEvent(new Event('auth'))
    const currentAvailability = store.loadAvailability(), currentStatus = store.refresh()
    availability[1].resolve({ data: { in_use: true } }); await currentAvailability
    statuses[3].resolve({ data: { ok: true, result: { version: 'other session' } } }); await currentStatus
    availability[0].resolve({ data: { in_use: false } }); await previousAvailability
    statuses[2].reject(Error('previous session')); await previousStatus
    assert.equal(store.availability, true); assert.equal(store.status.version, 'other session')
    assert.equal(store.error, ''); assert.equal(store.loading, false)
    const failed = store.refresh(); statuses[4].reject(Error('current outage')); await failed
    assert.equal(store.error, 'current outage')
    assert.equal(scope.storeRequests(store).refresh.error.message, 'current outage')
  } finally { store.$dispose() }
})

test('executor navigation retries an outage on recovery, not on each render, and refreshes after provisioning', async () => {
  const window = new EventTarget()
  const reads = []
  const api = {
    get() { const request = deferred(); reads.push(request); return request.promise },
    post: async () => ({ data: { connection_id: 3 } }),
    delete: async () => ({ data: null }),
    put: async () => ({ data: {} }),
    patch: async () => ({ data: {} }),
  }
  const dependencies = {
    vue, pinia, '@/core/api': { __esModule: true, default: api, sessionGeneration: () => 'first', getStoredAccessToken: () => 'token' },
    '@/core/util/facade': { ...sessionStoreScope(window, () => 'first'), ...sessionReadCache(window),
      invalidateSessionImages: async () => {} },
  }
  const service = loadTypescript(new URL('../../app/console/services/consoleService.ts', import.meta.url), dependencies)
  const { agentService } = loadTypescript(new URL('../../app/agent/services/agentService.ts', import.meta.url), dependencies)
  const { default: accounts, personalConnections } = loadTypescript(new URL('../../app/connection/services/connectionService.ts', import.meta.url), {
    ...dependencies, '../contracts': connections,
  }, { window })
  const { useConsoleStore } = loadTypescript(new URL('../../app/console/stores/consoleStore.ts', import.meta.url), {
    ...dependencies, '../services/consoleService': service,
  }, { window })
  const store = useConsoleStore(pinia.createPinia())
  const { default: navigation } = loadTypescript(new URL('../../app/console/navigation.ts', import.meta.url), {
    ...dependencies, '@/core/authorize': { privileges: {} }, './stores/consoleStore': { useConsoleStore: () => store },
  })
  const visible = vue.computed(navigation.admin.children.executor.visible)
  try {
    assert.equal(visible.value, false)
    reads[0].reject(Error('transient outage'))
    await new Promise(resolve => setImmediate(resolve))
    assert.equal(visible.value, false)
    await store.loadAvailability()
    assert.equal(reads.length, 1)
    window.dispatchEvent(new Event('online'))
    window.dispatchEvent(new Event('focus'))
    assert.equal(visible.value, false)
    assert.equal(reads.length, 2)
    reads[1].resolve({ data: { in_use: false } })
    await new Promise(resolve => setImmediate(resolve))
    window.dispatchEvent(new Event('online'))
    assert.equal(visible.value, false)
    assert.equal(reads.length, 2, 'A confirmed negative result survives network events')
    await service.consoleService.provision(7)
    assert.equal(visible.value, false)
    assert.equal(reads.length, 3, 'Provisioning from Connections invalidates the previous answer')
    reads[2].resolve({ data: { in_use: true } })
    await new Promise(resolve => setImmediate(resolve))
    assert.equal(visible.value, true)
    await personalConnections.update(9, { active: false })
    assert.equal(visible.value, true)
    assert.equal(reads.length, 3, 'Personal accounts cannot change the agent executor')
    await accounts.updateConnection(3, { active: true })
    assert.equal(visible.value, true, 'Keep the confirmed menu entry while checking the new configuration')
    assert.equal(reads.length, 4)
    await accounts.updateConnection(3, { active: false })
    assert.equal(visible.value, true)
    assert.equal(reads.length, 5)
    reads[4].resolve({ data: { in_use: false } })
    reads[3].resolve({ data: { in_use: true } })
    await new Promise(resolve => setImmediate(resolve))
    assert.equal(visible.value, false, 'The last disabled account cannot be restored by a late probe')
    await agentService.updateAgent(7, { first_name: 'Synthetic' })
    await accounts.updateParam(3, 'port', { param_value: '22' })
    assert.equal(visible.value, false)
    assert.equal(reads.length, 5, 'Unrelated changes cannot affect executor visibility')
    await accounts.createOrUpdateParamsBulk(3, { host: 'ssh-executor' })
    assert.equal(visible.value, false)
    assert.equal(reads.length, 6, 'The host can be written after creation of the account')
    reads[5].resolve({ data: { in_use: true } })
    await new Promise(resolve => setImmediate(resolve))
    assert.equal(visible.value, true)
    await agentService.deleteAgent(7)
    assert.equal(visible.value, true)
    assert.equal(reads.length, 7)
    reads[6].resolve({ data: { in_use: false } })
    await new Promise(resolve => setImmediate(resolve))
    assert.equal(visible.value, false, 'Deleting the last agent removes the executor entry')
  } finally { store.$dispose() }
})
