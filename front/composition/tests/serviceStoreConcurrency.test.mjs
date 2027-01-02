import * as vue from 'vue'
import assert from 'node:assert/strict'
import test from 'node:test'
import { setImmediate } from 'node:timers/promises'
import * as pinia from 'pinia'
import { deferred, loadTypescript } from '../../test-support/load-typescript.mjs'
import { sessionStoreScope } from '../../test-support/session-store.mjs'
import { sessionReadCache } from '../../test-support/session-read-cache.mjs'

test('a late catalogue cannot undo a service mutation and the next read recovers', async () => {
  const reads = []
  const { useServiceStore } = loadTypescript(new URL('../../app/services/stores/serviceStore.ts', import.meta.url), {
    vue, pinia, '@/core/api': { sessionGeneration: () => 'synthetic-session' },
    '@/core/util/facade': { ...sessionStoreScope(), ...sessionReadCache() },
    '../services/serviceApi': { __esModule: true, default: {
      getServices: () => { const read = deferred(); reads.push(read); return read.promise },
      deleteService: async () => undefined,
      updateService: async id => ({ data: { id, label: 'Updated synthetic service' } }),
    } },
  })
  const store = useServiceStore(pinia.createPinia())
  store.services = [{ id: 1, label: 'Synthetic service' }]
  for (const mutate of [() => store.updateService(1, {}), () => store.deleteService(1)]) {
    const pending = store.fetchServices()
    await mutate()
    const expected = structuredClone(pinia.storeToRefs(store).services.value.map(value => ({ ...value })))
    reads.at(-1).resolve({ data: [{ id: 1, label: 'Obsolete service' }] }); await pending
    assert.deepEqual(store.services.map(value => ({ ...value })), expected)
  }
  const retry = store.fetchServices()
  await setImmediate()
  reads.at(-1).resolve({ data: [] }); await retry
  assert.deepEqual(store.services, []); assert.equal(store.loading, false)
  store.$dispose()
})

function serviceWorkspace(t) {
  const window = new EventTarget()
  let generation = 'first'
  const api = { __esModule: true, sessionGeneration: () => generation, AUTH_TOKEN_CHANGED_EVENT: 'auth' }
  const util = { ...sessionStoreScope(window, api.sessionGeneration), ...sessionReadCache(window) }
  const service = { id: 1, label: 'Synthetic service', can_disable: true, has_file_share: true, has_calendar: true }
  const reads = { accounts: 0, options: 0 }
  api.default = {
    async get(path) {
      if (path === '/connections/service-options') reads.options++
      else assert.equal(path, '/services')
      return { data: [{ ...service }] }
    },
    async put(path, update) {
      assert.equal(path, '/services/1')
      return { data: { ...Object.assign(service, update) } }
    },
  }
  const scope = vue.effectScope()
  const dependencies = { pinia, '@/core/api': api, '@/core/util/facade': util }
  const serviceApi = loadTypescript(new URL('../../app/services/services/serviceApi.ts', import.meta.url), dependencies)
  const { useServiceStore } = loadTypescript(new URL('../../app/services/stores/serviceStore.ts', import.meta.url), {
    ...dependencies, '../services/serviceApi': serviceApi,
  })
  const store = useServiceStore(pinia.createPinia())
  const enabled = vue.ref(true)
  const allowed = vue.ref(true)
  const { useWorkspaceAccounts } = loadTypescript(new URL('../workspace/workspaceAccounts.ts', import.meta.url), {
    ...dependencies,
    vue: { ...vue, onMounted: callback => callback(), onBeforeUnmount: vue.onScopeDispose },
    '@/core/user': { useAuthStore: () => ({ user: { id: 1 } }) },
    '@/core/authorize': { privileges: {}, usePrivilegeStore: () => ({
      hasAnyPrivilege: () => allowed.value, hasPrivilege: () => false,
    }) },
    '@/app/services/facade': { useServiceStore: () => store },
    './accountProvider': { connectionsChanged: 'connections', personalConnections: {
      list: async () => { reads.accounts++; return [{ id: 1, service_id: 1, user_id: 1 }] },
    } },
  }, { window })
  const workspace = scope.run(() => useWorkspaceAccounts({ enabled }))
  t.after(() => { scope.stop(); store.$dispose() })
  return { store, workspace, enabled, allowed, reads, util, api,
    renew(next = generation) {
      generation = next
      window.dispatchEvent(new CustomEvent('auth', { detail: 'synthetic-token' }))
    },
  }
}

test('service changes only reload open connection options and invalidate affected account catalogues', async t => {
  const { store, workspace, enabled, reads, util } = serviceWorkspace(t)
  const invalidated = []
  for (const key of ['connection-options', 'calendar-connections', 'file-schemes']) {
    t.after(util.onSessionReadInvalidation(key, () => invalidated.push(key)))
  }
  await store.fetchServices()
  await setImmediate()
  assert.equal(workspace.services.value[0].label, 'Synthetic service')
  enabled.value = false
  await store.updateService(1, { label: 'Renamed' })
  await setImmediate()
  assert.equal(reads.options, 1)
  assert.deepEqual(store.connectionOptions, [])
  assert.deepEqual(invalidated.sort(), ['calendar-connections', 'connection-options', 'file-schemes'])
  enabled.value = true
  await setImmediate()
  assert.equal(reads.options, 2)
  assert.equal(workspace.services.value[0].label, 'Renamed')
  await store.updateService(1, { label: 'Current' })
  await setImmediate()
  assert.equal(reads.options, 3)
  assert.equal(workspace.services.value[0].label, 'Current')
})

test('token renewal preserves account reads while privilege and session changes discard prior choices', async t => {
  const { store, allowed, renew, reads, util, api } = serviceWorkspace(t)
  await store.fetchServices()
  await setImmediate()
  renew()
  await setImmediate()
  assert.deepEqual(reads, { accounts: 1, options: 1 })
  const previous = deferred()
  const get = api.default.get
  let pendingSignal
  api.default.get = (path, { signal }) => {
    assert.equal(path, '/connections/service-options')
    pendingSignal = signal
    reads.options++
    return previous.promise
  }
  const pending = store.loadConnectionOptions(true)
  await setImmediate()
  allowed.value = false
  util.invalidateSessionReads('privileges')
  assert.equal(pendingSignal.aborted, true)
  previous.resolve({ data: [{ id: 2, label: 'Previous account' }] })
  await pending
  assert.deepEqual(store.services, [])
  assert.deepEqual(store.connectionOptions, [])
  assert.deepEqual(reads, { accounts: 1, options: 2 })
  api.default.get = get
  allowed.value = true
  await setImmediate()
  assert.deepEqual(reads, { accounts: 2, options: 3 })
  renew('second')
  await setImmediate()
  assert.deepEqual(reads, { accounts: 3, options: 4 })
})
