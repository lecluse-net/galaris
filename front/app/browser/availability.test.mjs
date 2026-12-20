import assert from 'node:assert/strict'
import test from 'node:test'
import * as pinia from 'pinia'
import * as vue from 'vue'
import { deferred, loadTypescript } from '../../test-support/load-typescript.mjs'

test('browser status shares recovery probes but a connection change supersedes the older response', async () => {
  const window = new EventTarget()
  const auth = vue.reactive({ token: 'synthetic-session' })
  let generation = 'first'
  const access = vue.reactive({ allowed: true, hasPrivilege: () => access.allowed })
  const reads = []
  const events = loadTypescript(new URL('../connection/contracts.ts', import.meta.url), {})
  const service = loadTypescript(new URL('./services/browserService.ts', import.meta.url), {
    '@/core/api': { api: { get(url, { signal }) { const request = deferred(); reads.push({ ...request, signal }); return request.promise } } },
  })
  const { useBrowserSettingsStore } = loadTypescript(new URL('./stores/browserSettingsStore.ts', import.meta.url), {
    pinia, vue, '@/core/api': { sessionGeneration: () => generation }, '@/core/user/facade': { useAuthStore: () => auth },
    '@/core/authorize': { privileges: {}, usePrivilegeStore: () => access },
    '@/app/connection/contracts': events, '../services/browserService': service,
  }, { window })
  const store = useBrowserSettingsStore(pinia.createPinia())
  const settle = () => new Promise(resolve => setImmediate(resolve))
  window.dispatchEvent(new Event('focus'))
  window.dispatchEvent(new Event('online'))
  auth.token = 'renewed'
  await settle()
  assert.equal(reads.length, 1)
  window.dispatchEvent(new Event(events.CONNECTIONS_CHANGED_EVENT))
  await settle()
  assert.equal(reads.length, 2)
  assert.equal(reads[0].signal.aborted, true)
  reads[1].resolve({ data: { enabled: true } })
  await settle()
  reads[0].resolve({ data: { enabled: false } })
  await settle()
  assert.equal(store.available, true)
  window.dispatchEvent(new Event('online'))
  await settle()
  assert.equal(reads.length, 3)
  generation = 'second'
  auth.token = 'changed-account'
  await settle()
  assert.equal(reads.length, 4)
  assert.equal(store.available, null)
  assert.equal(reads[2].signal.aborted, true)
  access.allowed = false
  reads[3].resolve({ data: { enabled: true } })
  reads[2].resolve({ data: { enabled: true } })
  await settle()
  assert.equal(store.available, null)
  assert.equal(store.loading, false)
  store.$dispose()
  access.allowed = true
  window.dispatchEvent(new Event('focus'))
  await settle()
  assert.equal(reads.length, 4)
})
