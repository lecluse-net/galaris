import assert from 'node:assert/strict'
import test from 'node:test'
import * as vue from 'vue'
import { deferred } from '../../test-support/load-typescript.mjs'
import { memoryStore } from '../../test-support/memory-store.mjs'

const page = id => ({ hits: [{ item: { id } }], total: 1, has_more: false })

test('memory loading starts independent requests together and publishes one consistent page', async () => {
  const defaults = deferred(), browse = deferred(), findings = deferred(), calls = []
  const store = memoryStore({
    temporalDefaults: () => { calls.push('defaults'); return defaults.promise },
    browse: params => { calls.push(['browse', params]); return browse.promise },
    listFindings: agentId => { calls.push(['findings', agentId]); return findings.promise },
  })
  store.selectedAgentId = 7
  store.query = 'Synthetic query'
  const loading = store.search()
  try {
    assert.equal(calls.length, 3, 'Items and findings must start without waiting for temporal defaults')
    assert.deepEqual(calls.find(call => Array.isArray(call) && call[0] === 'findings'), ['findings', 7])
    const params = calls.find(call => Array.isArray(call) && call[0] === 'browse')[1]
    assert.equal(params.agentId, 7)
    assert.equal(params.query, 'Synthetic query')
    assert.equal(store.loading, true)
    assert.deepEqual(store.hits, [])
  } finally {
    defaults.resolve({ timezone: 'UTC' })
    browse.resolve(page('current'))
    findings.resolve([{ id: 'current-finding' }])
    await loading
    store.$dispose()
  }
  assert.equal(store.hits[0].item.id, 'current')
  assert.equal(store.findings[0].id, 'current-finding')
  assert.equal(store.loading, false)
})

test('parallel memory loads discard another agent and superseded search responses', async () => {
  const oldBrowse = deferred(), oldFindings = deferred(), currentBrowse = deferred()
  void oldFindings.promise.catch(() => {})
  let firstSignal
  const store = memoryStore({
    temporalDefaults: async () => ({ timezone: 'UTC' }),
    browse: ({ agentId }) => agentId === 7 ? oldBrowse.promise : currentBrowse.promise,
    listFindings: (agentId, _, signal) => {
      if (agentId === 7) { firstSignal = signal; return oldFindings.promise }
      return Promise.resolve([{ id: 'current-finding' }])
    },
  })
  store.selectedAgentId = 7
  const previous = store.search()
  store.selectedAgentId = 8
  store.query = 'Current query'
  const current = store.search()
  assert.equal(firstSignal?.aborted, true)
  oldBrowse.resolve(page('private-old-agent'))
  oldFindings.reject(new Error('Synthetic stale failure'))
  await previous
  assert.deepEqual(store.hits, [])
  assert.equal(store.loading, true)
  assert.equal(store.error, null)
  currentBrowse.resolve(page('current-agent'))
  await current
  assert.equal(store.hits[0].item.id, 'current-agent')
  assert.equal(store.findings[0].id, 'current-finding')
  assert.equal(store.loading, false)
  store.$dispose()
})

test('paging uses one findings list until expiry, a write, disconnect or an explicit refresh', async t => {
  t.mock.timers.enable({ apis: ['Date'], now: 1_000 })
  const connected = vue.ref(true)
  let reads = 0, browses = 0
  const store = memoryStore({
    temporalDefaults: async () => ({ timezone: 'UTC' }),
    browse: async () => ({ ...page(++browses), total: 500 }),
    listFindings: async () => ++reads === 1 ? [] : [{ id: reads, primary_item_id: 'a', related_item_id: 'b' }],
    dismissFinding: async () => ({}),
  }, { connected })
  t.after(() => store.$dispose())
  store.selectedAgentId = 7
  for (let page = 1; page <= 5; page++) await store.search({ page })
  assert.equal(browses, 5)
  assert.equal(reads, 1, 'An empty result is a valid snapshot')
  store.setListVisible(false)
  assert.equal(store.setListVisible(true), false, 'A short graph visit needs no extra browse')
  store.setListVisible(false)
  t.mock.timers.tick(30_001)
  assert.equal(reads, 1)
  assert.equal(store.setListVisible(true), true, 'An expired list must refresh on returning')
  await store.search({ page: 6 })
  assert.equal(reads, 2)
  assert.equal(store.findingsFor('a')[0].id, 2)
  assert.equal(store.findingsFor('b')[0].id, 2)
  await store.resolveFinding(store.findings[0], 'dismiss')
  await new Promise(setImmediate)
  assert.equal(store.findings[0].id, 3)
  await store.search({ refreshFindings: true })
  assert.equal(store.findings[0].id, 4)
  connected.value = false
  await store.search({ page: 2 })
  assert.equal(store.findings[0].id, 5)
  connected.value = true
  await store.search({ refreshFindings: true })
  const before = reads
  t.mock.timers.setTime(1_000)
  await store.search({ page: 3 })
  assert.equal(reads, before + 1, 'Clock correction invalidates the future snapshot')
})

test('rapid page changes share a pending findings read and discard stale pages', async t => {
  const pending = deferred(), browses = []
  let reads = 0
  const store = memoryStore({
    temporalDefaults: async () => ({ timezone: 'UTC' }),
    browse: async ({ offset, signal }) => { browses.push(signal); return { ...page(offset), total: 100 } },
    listFindings: () => { reads++; return pending.promise },
  })
  t.after(() => store.$dispose())
  store.selectedAgentId = 7
  const first = store.search({ page: 1 })
  const last = store.search({ page: 2 })
  pending.resolve([{ id: 'shared' }])
  await Promise.all([first, last])
  assert.equal(reads, 1)
  assert.equal(browses[0].aborted, true)
  assert.equal(store.hits[0].item.id, 50)
  assert.equal(store.findings[0].id, 'shared')
})

test('document changes during a browse do not publish an obsolete page before the single follow-up read', async t => {
  t.mock.timers.enable({ apis: ['setTimeout'] })
  const events = {}, browse = deferred(), findings = deferred()
  let pages = 0, reads = 0, firstSignal
  const store = memoryStore({
    temporalDefaults: async () => ({ timezone: 'UTC' }),
    browse: async () => ++pages === 1 ? browse.promise : page('current'),
    listFindings: async (_, __, signal) => {
      if (++reads === 1) { firstSignal = signal; return findings.promise }
      return [{ id: 'current' }]
    },
  }, { events })
  t.after(() => store.$dispose())
  store.selectedAgentId = 7
  const loading = store.search()
  for (let i = 0; i < 10; i++) events['document.update']({ data: { id: 'old' } })
  assert.equal(firstSignal.aborted, true)
  browse.resolve(page('old'))
  findings.resolve([{ id: 'old' }])
  await loading
  assert.deepEqual(store.hits, [])
  assert.deepEqual(store.findings, [])
  assert.equal(store.loading, true)
  t.mock.timers.tick(500)
  await new Promise(setImmediate)
  assert.equal(pages, 2)
  assert.equal(reads, 2)
  assert.equal(store.hits[0].item.id, 'current')
  assert.equal(store.findings[0].id, 'current')
  assert.equal(store.loading, false)
})

test('document bursts coalesce, hidden lists stay idle and revoked or obsolete findings never reappear', async t => {
  t.mock.timers.enable({ apis: ['setTimeout'] })
  const events = {}, window = new EventTarget()
  const pending = deferred()
  let session = 'one', reads = 0, browses = 0, denied = false
  const store = memoryStore({
    temporalDefaults: async () => ({ timezone: 'UTC' }),
    browse: async () => {
      browses++
      if (denied) throw { isAxiosError: true, response: { status: 403 } }
      return page(browses)
    },
    listFindings: async () => ++reads === 3 ? pending.promise : [{ id: reads }],
  }, { events, window, session: () => session })
  t.after(() => store.$dispose())
  store.selectedAgentId = 7
  await store.search()
  for (let i = 0; i < 10; i++) events['document.update']({ data: { id: String(i) } })
  t.mock.timers.tick(500)
  await new Promise(setImmediate)
  assert.equal(browses, 2)
  assert.equal(reads, 2)
  store.setListVisible(false)
  events['document.update']()
  t.mock.timers.tick(500)
  assert.equal(browses, 2)
  assert.equal(store.setListVisible(true), true)
  const previous = store.search()
  events['memory.invalidate']()
  assert.deepEqual(store.findings, [])
  t.mock.timers.tick(500)
  await new Promise(setImmediate)
  pending.resolve([{ id: 'outdated' }])
  await previous
  assert.equal(store.findings[0].id, 4)
  denied = true
  await assert.rejects(store.search({ page: 2 }))
  assert.deepEqual(store.findings, [])
  denied = false
  events.connect()
  t.mock.timers.tick(500)
  await new Promise(setImmediate)
  assert.equal(store.findings[0].id, 5)
  window.dispatchEvent(new CustomEvent('auth', { detail: 'renewed' }))
  assert.equal(store.findings[0].id, 5)
  session = 'two'
  window.dispatchEvent(new Event('storage'))
  assert.deepEqual(store.findings, [])
  assert.deepEqual(store.hits, [])
  store.selectedAgentId = 8
  await store.search()
  events['document.invalidate']()
  assert.deepEqual(store.findings, [])
  assert.deepEqual(store.hits, [])
  t.mock.timers.tick(500)
  await new Promise(setImmediate)
  assert.equal(store.findings[0].id, 7)
  store.leavePage()
  assert.deepEqual(Object.keys(events), [])
  t.mock.timers.tick(500)
  await new Promise(setImmediate)
  assert.deepEqual(store.findings, [])
  assert.deepEqual(store.hits, [])
  assert.equal(reads, 7)
  store.setListVisible(true)
  events.connect()
  t.mock.timers.tick(500)
  await new Promise(setImmediate)
  assert.equal(store.findings[0].id, 8)
})

test('parallel memory loading retains error recovery and clamps an obsolete page', async () => {
  let fail = true
  const offsets = []
  const store = memoryStore({
    temporalDefaults: async () => ({ timezone: 'UTC' }),
    browse: async ({ offset }) => { offsets.push(offset); return offset ? { hits: [], total: 1, has_more: false } : page('remaining') },
    listFindings: async () => { if (fail) throw new Error('Synthetic findings failure'); return [] },
  })
  store.selectedAgentId = 7
  await assert.rejects(store.search({ page: 4 }), /findings failure/)
  assert.equal(store.page, 1)
  assert.equal(store.loading, false)
  assert.deepEqual(store.hits, [])
  fail = false
  await store.search({ page: 4 })
  assert.equal(store.page, 1)
  assert.equal(store.total, 1)
  assert.equal(store.hits[0].item.id, 'remaining')
  assert.equal(offsets.at(-1), 0)
  assert.equal(store.error, null)
  store.$dispose()
})
