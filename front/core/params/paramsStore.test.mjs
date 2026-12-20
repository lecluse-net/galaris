import * as vue from 'vue'
import assert from 'node:assert/strict'
import test from 'node:test'
import * as pinia from 'pinia'
import * as axios from 'axios'
import { deferred, loadTypescript } from '../../test-support/load-typescript.mjs'
import { sessionReadCache } from '../../test-support/session-read-cache.mjs'
import { sessionStoreScope } from '../../test-support/session-store.mjs'

test('preferences reuse parameters across sections and keep saved changes until a refresh or session change', async t => {
  t.mock.timers.enable({ apis: ['Date'], now: 0 })
  const window = new EventTarget()
  let generation = 'one', value = 'initial', reads = 0, denied = false
  const parameter = () => ({ name: 'synthetic_setting', value, secret: false, configured: true, prompt: null })
  const api = { __esModule: true, AUTH_TOKEN_CHANGED_EVENT: 'auth', sessionGeneration: () => generation, default: {
    get: async () => {
      reads++
      if (denied === 'offline') throw Error('offline')
      if (denied) throw Object.assign(Error('forbidden'), { isAxiosError: true, response: { status: 403 } })
      return { data: { params: [parameter()] } }
    },
    put: async (_url, update) => { value = update.value; return { data: parameter() } },
  } }
  const services = loadTypescript(new URL('./services/paramsService.ts', import.meta.url), {
    '@/core/api': api, '@/core/util/facade': sessionReadCache(window),
    '../generatedAccess': { parameterAccess: {} },
  })
  const { useParamsStore } = loadTypescript(new URL('./stores/paramsStore.ts', import.meta.url), {
    vue, pinia, axios, '@/core/api': api, '../services/paramsService': services,
    '@/core/util/facade': { ...sessionStoreScope(window, api.sessionGeneration), ...sessionReadCache(window) },
  })
  const store = useParamsStore(pinia.createPinia())
  try {
    await Promise.all(Array.from({ length: 20 }, () => store.fetchParams()))
    await store.fetchParams()
    assert.equal(reads, 1)
    await store.updateParam('synthetic_setting', 'saved')
    await store.fetchParams()
    assert.equal(reads, 1)
    assert.equal(store.getParamValue('synthetic_setting'), 'saved')
    value = 'another client'
    await store.fetchParams(true)
    assert.equal(store.getParamValue('synthetic_setting'), 'another client')
    t.mock.timers.tick(300_001)
    await store.fetchParams()
    assert.equal(reads, 2)
    generation = 'two'
    window.dispatchEvent(new Event('auth'))
    denied = true
    await store.fetchParams()
    assert.deepEqual(store.params, [])
    denied = false
    await store.fetchParams()
    assert.equal(reads, 4)
    denied = 'offline'
    await store.fetchParams(true)
    assert.equal(store.getParamValue('synthetic_setting'), 'another client')
  } finally { store.$dispose() }
})

test('privilege changes clear settings before the next permitted read and cancel outdated responses', async t => {
  const window = new EventTarget()
  const util = { ...sessionStoreScope(window), ...sessionReadCache(window) }
  const reads = []
  const api = { __esModule: true, sessionGeneration: () => 'synthetic-session', default: {
    get: (_path, config) => {
      const read = deferred()
      reads.push({ ...read, signal: config?.signal })
      return read.promise
    },
  } }
  const services = loadTypescript(new URL('./services/paramsService.ts', import.meta.url), { '@/core/api': api })
  const { useParamsStore } = loadTypescript(new URL('./stores/paramsStore.ts', import.meta.url), {
    vue, pinia, '@/core/api': api, '../services/paramsService': services, '@/core/util/facade': util,
  })
  const store = useParamsStore(pinia.createPinia())
  t.after(() => store.$dispose())
  const response = value => ({ data: { params: [{ name: 'synthetic_setting', value }] } })
  const first = store.fetchParams()
  await vue.nextTick()
  reads[0].resolve(response('initial')); await first
  const previous = store.fetchParams(true)
  await vue.nextTick()
  util.invalidateSessionReads('privileges')
  assert.deepEqual(store.params, [])
  assert.equal(reads[1].signal.aborted, true)
  reads[1].resolve(response('obsolete')); await previous
  assert.deepEqual(store.params, [])
  assert.equal(reads.length, 2)
  const current = store.fetchParams()
  await vue.nextTick()
  reads[2].resolve(response('current')); await current
  assert.equal(store.getParamValue('synthetic_setting'), 'current')
})
