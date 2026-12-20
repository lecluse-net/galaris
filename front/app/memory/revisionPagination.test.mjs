import assert from 'node:assert/strict'
import test from 'node:test'
import { deferred } from '../../test-support/load-typescript.mjs'
import { memoryStore } from '../../test-support/memory-store.mjs'

test('revision pages are bounded and a late page cannot replace another item', async () => {
  const pending = deferred()
  const calls = []
  const service = {
    getItem: async id => ({ id }), listLinks: async () => [],
    listRevisions: async (id, agentId, limit, offset = 0) => {
      calls.push({ id, limit, offset })
      if (offset) return pending.promise
      return Array.from({ length: limit }, (_, index) => ({ revision: index + 1 }))
    },
  }
  const store = memoryStore(service)
  store.selectedAgentId = 1
  await store.openItem('first')
  const more = store.loadMoreRevisions()
  await store.openItem('second')
  pending.resolve([{ revision: 999 }])
  await more
  assert.equal(store.currentItem.id, 'second')
  assert.equal(store.revisions.length, 50)
  assert.deepEqual(calls, [
    { id: 'first', limit: 50, offset: 0 }, { id: 'first', limit: 50, offset: 50 },
    { id: 'second', limit: 50, offset: 0 },
  ])
})

for (const trigger of ['memory.invalidate', 'connect']) test(`${trigger} rechecks a pending detail without applying stale failures or another agent's response`, async () => {
  const first = deferred(), later = deferred(), callbacks = {}
  let reads = 0, hold = false
  let firstSignal
  const service = {
    getItem: async (id, _, __, signal) => {
      reads++
      if (reads === 1) { firstSignal = signal; return first.promise }
      if (hold) { hold = false; return later.promise }
      return { id }
    },
    listLinks: async () => [], listRevisions: async () => [],
    temporalDefaults: async () => ({ timezone: 'UTC' }),
    browse: async () => ({ hits: [], total: 0, has_more: false }),
    listFindings: async () => [],
  }
  const store = memoryStore(service, { events: callbacks })
  store.selectedAgentId = 7
  const opening = store.openItem('first').catch(error => error)
  callbacks[trigger]()
  assert.equal(firstSignal?.aborted, true)
  assert.equal(reads, 2)
  assert.equal(store.currentItem, null)
  await new Promise(setImmediate)
  assert.equal(store.currentItem.id, 'first')
  await store.openItem('second')
  first.reject(new Error('Synthetic obsolete request failure'))
  assert.match((await opening).message, /obsolete request/)
  assert.equal(store.currentItem.id, 'second')
  assert.equal(store.error, null)
  assert.equal(store.detailError, null)

  hold = true
  callbacks[trigger]()
  assert.equal(store.currentItem, null)
  store.selectedAgentId = 8
  await store.openItem('another-agent')
  later.resolve({ id: 'second' })
  await new Promise(setImmediate)
  assert.equal(store.currentItem.id, 'another-agent')
  assert.equal(store.selectedAgentId, 8)
  store.closeDetail()
  const previous = reads
  callbacks[trigger]()
  await new Promise(setImmediate)
  assert.equal(reads, previous, 'Closed detail views must not be reloaded')
  assert.equal(store.currentItem, null)
  store.$dispose()
})

test('access bursts hide detail immediately, repeat one obsolete check and never reopen after closing during a save', async t => {
  t.mock.timers.enable({ apis: ['setTimeout'] })
  const pending = deferred(), write = deferred(), callbacks = {}
  let reads = 0
  const service = {
    getItem: async id => ++reads === 2 ? pending.promise : { id, revision: reads },
    listLinks: async () => [], listRevisions: async () => [],
    temporalDefaults: async () => ({ timezone: 'UTC' }),
    browse: async () => ({ hits: [], total: 0, has_more: false }),
    listFindings: async () => [], updateItem: async () => write.promise,
  }
  const store = memoryStore(service, { events: callbacks })
  t.after(() => store.$dispose())
  store.selectedAgentId = 7
  await store.openItem('current')
  for (let i = 0; i < 10; i++) callbacks['memory.invalidate']()
  assert.equal(store.currentItem, null)
  assert.equal(store.detailLoading, true)
  t.mock.timers.tick(500)
  await new Promise(setImmediate)
  pending.resolve({ id: 'old', revision: 2 })
  await new Promise(setImmediate)
  assert.equal(reads, 3)
  assert.equal(store.currentItem.revision, 3)
  const saving = store.updateItem('current', {})
  store.closeDetail()
  write.resolve({ id: 'current' })
  await saving
  assert.equal(store.currentItem, null)
  assert.equal(reads, 3)
})

test('a denied reread clears the item, related data and findings before any socket event', async t => {
  const denied = { isAxiosError: true, response: { status: 403 } }
  let allowed = true
  const store = memoryStore({
    getItem: async id => { if (!allowed) throw denied; return { id } },
    listLinks: async () => [{ id: 'target' }], listRevisions: async () => [{ revision: 1 }],
    temporalDefaults: async () => ({ timezone: 'UTC' }),
    browse: async () => ({ hits: [{ item: { id: 'private' } }], total: 1, has_more: false }),
    listFindings: async () => [{ id: 'private-finding', primary_item_id: 'private' }],
  })
  t.after(() => store.$dispose())
  store.selectedAgentId = 7
  await store.search()
  await store.openItem('private')
  assert.equal(store.currentItem.id, 'private')
  allowed = false
  await assert.rejects(store.openItem('private'), reason => reason === denied)
  assert.equal(store.currentItem, null)
  assert.equal(store.detailLoading, false)
  assert.deepEqual(store.hits, [])
  assert.deepEqual(store.links, [])
  assert.deepEqual(store.revisions, [])
  assert.deepEqual(store.findings, [])
})
