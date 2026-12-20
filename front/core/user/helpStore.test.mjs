import assert from 'node:assert/strict'
import test from 'node:test'
import { setImmediate } from 'node:timers/promises'
import * as pinia from 'pinia'
import * as vue from 'vue'
import { deferred, loadTypescript } from '../../test-support/load-typescript.mjs'

function help(t) {
  const window = new EventTarget()
  const account = vue.reactive({ isAuthenticated: true, user: { id: 5 } })
  let generation = 1
  const reads = [], writes = []
  function request(list) {
    const pending = deferred()
    list.push(pending)
    return pending.promise
  }
  const api = { get: () => request(reads), put: () => request(writes) }
  const service = loadTypescript(new URL('./services/helpService.ts', import.meta.url), {
    '@/core/api': { __esModule: true, default: api },
  })
  const { useHelpStore } = loadTypescript(new URL('./stores/helpStore.ts', import.meta.url), {
    pinia, vue, './authStore': { useAuthStore: () => account }, '../services/helpService': service,
    '@/core/api': { sessionGeneration: () => String(generation) },
  }, { window })
  const store = useHelpStore(pinia.createPinia())
  t.after(() => store.$dispose())
  return { store, window, reads, writes, changeSession: () => generation++ }
}

for (const event of ['focus', 'online']) {
  test(`a late help response cannot renew the cache after ${event}`, async t => {
    const { store, window, reads } = help(t)
    const first = store.load()
    window.dispatchEvent(new Event(event))
    const visit = () => Promise.all([store.load(), store.load()])
    const waiting = event === 'online' ? visit() : undefined
    assert.equal(reads.length, 1)
    reads[0].resolve({ data: [] })
    await first
    if (!waiting) assert.equal(reads.length, 1)
    const next = waiting ?? visit()
    await setImmediate()
    assert.equal(reads.length, 2)
    reads[1].resolve({ data: ['calendar'] })
    await next
    await store.load()
    assert.equal(reads.length, 2)
    assert.deepEqual(store.dismissed, ['calendar'])
  })
}

test('a new generation for the same account can read help again after an obsolete response', async t => {
  const { store, reads, changeSession } = help(t)
  const first = store.load()
  changeSession()
  reads[0].resolve({ data: ['previous'] })
  await first
  assert.equal(store.ready, false)
  const next = store.load()
  assert.equal(reads.length, 2)
  reads[1].resolve({ data: ['current'] })
  await next
  assert.equal(store.ready, true)
  assert.deepEqual(store.dismissed, ['current'])
})

test('a dismissal from the previous generation cannot block a retry by the same account', async t => {
  const { store, reads, writes, changeSession } = help(t)
  const initial = store.load()
  reads[0].resolve({ data: [] })
  await initial
  const saving = store.dismiss('calendar')
  changeSession()
  writes[0].resolve()
  await saving
  assert.deepEqual(store.pending, [])
  assert.deepEqual(store.dismissed, [])
  const retry = store.dismiss('calendar')
  assert.equal(writes.length, 2)
  writes[1].resolve()
  await retry
  assert.deepEqual(store.dismissed, ['calendar'])
})

test('a late response cannot release a newer help request or dismissal for the same account', async t => {
  const { store, reads, writes, changeSession } = help(t)
  const previous = store.load()
  changeSession()
  const current = store.load()
  assert.equal(reads.length, 2)
  reads[0].resolve({ data: ['previous'] })
  await previous
  const joined = store.load()
  assert.equal(reads.length, 2)
  reads[1].resolve({ data: [] })
  await Promise.all([current, joined])
  assert.deepEqual(store.dismissed, [])
  const original = store.dismiss('calendar')
  changeSession()
  const retry = store.dismiss('calendar')
  assert.equal(writes.length, 2)
  writes[0].resolve()
  await original
  assert.deepEqual(store.pending, ['calendar'])
  assert.deepEqual(store.dismissed, [])
  writes[1].resolve()
  await retry
  assert.deepEqual(store.pending, [])
  assert.deepEqual(store.dismissed, ['calendar'])
})
