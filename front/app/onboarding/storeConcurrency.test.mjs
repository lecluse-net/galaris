import * as vue from 'vue'
import assert from 'node:assert/strict'
import test from 'node:test'
import * as pinia from 'pinia'
import { deferred, loadTypescript } from '../../test-support/load-typescript.mjs'
import { sessionStoreScope } from '../../test-support/session-store.mjs'

function setup(t) {
  const reads = []
  const window = new EventTarget()
  let session = 'synthetic-session'
  const sessionGeneration = () => session
  const { useOnboardingStore } = loadTypescript(new URL('./stores/onboardingStore.ts', import.meta.url), {
    vue, pinia, '@/core/api': { sessionGeneration }, '@/core/util/facade': sessionStoreScope(window, sessionGeneration),
    '../services/onboardingService': { __esModule: true, default: { getOverview: signal => { const read = deferred(); reads.push({ ...read, signal }); return read.promise } } },
  })
  const store = useOnboardingStore(pinia.createPinia())
  t.after(() => store.$dispose())
  return { store, reads, switchSession() {
    session = 'new-session'
    window.dispatchEvent(new Event('auth'))
  } }
}

test('overlapping setup reads share the current overview, and clearing or completing it permits a fresh read', async t => {
  const { store, reads } = setup(t)
  const old = store.fetchOverview(), joined = store.fetchOverview()
  assert.equal(reads.length, 1)
  store.clearState()
  assert.equal(reads[0].signal.aborted, true)
  const current = store.fetchOverview()
  reads[0].resolve({ language_configured: true, llm_provider: { has_data: true } }); await old
  await joined
  assert.equal(store.isLoaded, false)
  assert.equal(store.loading, true)
  reads[1].resolve({ language_configured: false, llm_provider: { has_data: false } }); await current
  assert.equal(store.languageConfigured, false); assert.equal(store.loading, false)
  const refresh = store.fetchOverview()
  assert.equal(reads.length, 3)
  reads[2].resolve({ language_configured: true, llm_provider: { has_data: true } }); await refresh
  assert.equal(store.languageConfigured, true)
})

test('setup clears obsolete access and cancels an earlier account read without blocking retry', async t => {
  const { store, reads, switchSession } = setup(t)
  t.mock.method(console, 'error', () => {})
  const ready = { language_configured: true, llm_provider: { has_data: true } }
  const first = store.fetchOverview()
  reads[0].resolve(ready); await first
  const denied = store.fetchOverview()
  reads[1].reject({ isAxiosError: true, response: { status: 403 } }); await denied
  assert.equal(store.isLoaded, false)
  assert.equal(store.error.response.status, 403)
  const retry = store.fetchOverview()
  switchSession()
  assert.equal(reads[2].signal.aborted, true)
  const current = store.fetchOverview()
  reads[2].resolve(ready); await retry
  assert.equal(store.isLoaded, false)
  assert.equal(store.loading, true)
  reads[3].resolve(ready); await current
  assert.equal(store.isLoaded, true)
  assert.equal(store.error, null)
})
