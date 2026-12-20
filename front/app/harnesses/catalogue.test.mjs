import assert from 'node:assert/strict'
import test from 'node:test'
import * as pinia from 'pinia'
import { deferred, loadTypescript } from '../../test-support/load-typescript.mjs'
import { sessionReadCache } from '../../test-support/session-read-cache.mjs'
import { sessionStoreScope } from '../../test-support/session-store.mjs'

function setup(t) {
  const requests = []
  function request(url, options) {
    const pending = deferred()
    requests.push({ ...pending, url, signal: options?.signal })
    return pending.promise
  }
  const api = { __esModule: true, default: { get: request, post: request, put: request, delete: request }, sessionGeneration: () => 'same' }
  const util = { ...sessionStoreScope(), ...sessionReadCache() }
  const access = loadTypescript(new URL('../../core/authorize/catalogueAccess.ts', import.meta.url), {
    '@/core/api': api, '@/core/util/facade': util,
  })
  const service = loadTypescript(new URL('./services/harnessService.ts', import.meta.url), { '@/core/api': api })
  const { useHarnessCatalogueStore } = loadTypescript(new URL('./stores/harnessCatalogueStore.ts', import.meta.url), {
    pinia, '@/core/api': api, '@/core/util/facade': util, '@/core/authorize/facade': access, '../services/harnessService': service,
  })
  const store = useHarnessCatalogueStore(pinia.createPinia())
  t.after(() => store.$dispose())
  const load = () => Promise.all([store.loadEntries(), store.loadConfigurations(), store.loadPipelineOptions()])
  const reset = () => util.invalidateSessionReads('privileges')
  const read = () => [store.entries[0]?.assigned_agents, store.configurations[0]?.revision, store.pipelineOptions[0]?.label]
  function resolve(start, revision) {
    requests[start].resolve({ data: [{ id: 'api', assigned_agents: revision }] })
    requests[start + 1].resolve({ data: [{ provider_code: 'internal', revision }] })
    requests[start + 2].resolve({ data: [{ provider_code: 'internal', label: 'Option ' + revision }] })
  }
  return { requests, store, load, reset, read, resolve }
}

test('Harness reads share snapshots within one access scope and ignore obsolete responses after reopening', async t => {
  const { requests, load, reset, read, resolve } = setup(t)
  const initial = Promise.all([load(), load()])
  await Promise.resolve()
  assert.equal(requests.length, 3)
  resolve(0, 8)
  await initial
  await load()
  assert.deepEqual(read(), [8, 8, 'Option 8'])
  assert.equal(requests.length, 3)
  reset()
  assert.deepEqual(read(), [undefined, undefined, undefined])
  const stale = load()
  await Promise.resolve()
  reset()
  assert.ok(requests.slice(3).every(request => request.signal?.aborted))
  const current = load()
  await Promise.resolve()
  assert.equal(requests.length, 9)
  resolve(6, 1)
  await current
  resolve(3, 5)
  await stale
  assert.deepEqual(read(), [1, 1, 'Option 1'])
})

test('late Harness writes cannot restore another role’s entries, policy or pipeline options', async t => {
  const { store, requests, reset, load, read, resolve } = setup(t)
  const old = Promise.all([store.create({}), store.update('api', {}), store.remove('api'), store.saveConfiguration('internal', 1, {})])
  reset()
  const current = load()
  await Promise.resolve()
  resolve(4, 2)
  await current
  requests[0].resolve({ data: { id: 'created' } })
  requests[1].resolve({ data: { id: 'api', assigned_agents: 9 } })
  requests[2].resolve()
  requests[3].resolve({ data: { provider_code: 'internal', revision: 9, label: 'Outdated' } })
  await old
  assert.deepEqual(store.entries.map(entry => entry.id), ['api'])
  assert.deepEqual(read(), [2, 2, 'Option 2'])
})
