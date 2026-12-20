import assert from 'node:assert/strict'
import test from 'node:test'
import { setTimeout } from 'node:timers/promises'
import * as vue from 'vue'
import * as pinia from 'pinia'
import { deferred, loadTypescript } from '../../../test-support/load-typescript.mjs'
import { sessionStoreScope } from '../../../test-support/session-store.mjs'

const { isCatalogueAccessDenied } = sessionStoreScope()

function setup() {
  const events = new EventTarget()
  let generation = 'first'
  let now = 0
  const reads = [], writes = []
  const allowed = vue.ref(true)
  const isConnected = vue.ref(false), broadcasts = []
  let invalidate, peer
  const { useDocumentIcons } = loadTypescript(new URL('./documentIcons.ts', import.meta.url), {
    vue, pinia,
    '@/core/api': { AUTH_TOKEN_CHANGED_EVENT: 'token', sessionGeneration: () => generation },
    '@/core/authorize': { privileges: {}, usePrivilegeStore: () => ({ hasAnyPrivilege: () => allowed.value }) },
    '@/core/util/facade': {
      isCatalogueAccessDenied,
      broadcastImageChange: (group, id) => broadcasts.push({ group, id }),
      onPeerImageChange(group, listener) { peer = listener; return () => { peer = undefined } },
    },
    '@/core/websocket': { websocket: {
      isConnected,
      onEvent(subject, action, callback) { if (subject === 'document' && action === 'invalidate') invalidate = callback },
      offEvent() { invalidate = undefined },
    } },
    '../services/documentService': { documentService: {
      resolveDocumentIcons(ids, signal) { const result = deferred(); reads.push({ ids, signal, ...result }); return result.promise },
      saveDocumentIcon(id, icon) { const result = deferred(); writes.push({ id, icon, ...result }); return result.promise },
    } },
  }, { window: events, Date: { now: () => now } })
  const store = useDocumentIcons(pinia.createPinia())
  return { store, reads, writes, allowed, isConnected, broadcasts, peer: id => peer(id), subscribed: () => Boolean(invalidate),
    advance: ms => { now += ms }, invalidate: () => invalidate(), replaceSession() {
    generation = 'other-tab'
    events.dispatchEvent(new Event('storage'))
  }, token(next = generation, detail = 'renewed') {
    generation = next; events.dispatchEvent(new CustomEvent('token', { detail }))
  }, close() { store.$dispose() } }
}

test('only mounted icons subscribe to access changes and reopening rechecks missed changes', async () => {
  const state = setup()
  const { store, reads } = state
  try {
    assert.equal(state.subscribed(), false)
    const closeList = store.retain('shared'), closeEditor = store.retain('shared')
    assert.equal(state.subscribed(), true)
    await setTimeout(5)
    reads[0].resolve({ shared: 'emoji:1F680' })
    await setTimeout(0)
    closeList()
    await vue.nextTick()
    assert.equal(state.subscribed(), true)
    closeEditor()
    const closeReplacement = store.retain('shared')
    await vue.nextTick()
    assert.equal(store.icons.shared, 'emoji:1F680', 'replacing a view during the same render keeps its icon')
    closeReplacement()
    await vue.nextTick()
    assert.equal(state.subscribed(), false)
    const close = store.retain('shared')
    assert.equal(state.subscribed(), true)
    assert.equal('shared' in store.icons, false, 'access could have changed while no reader was listening')
    await setTimeout(5)
    assert.deepEqual(reads[1].ids, ['shared'])
    reads[1].resolve({ shared: null })
    await setTimeout(0)
    assert.equal(store.icons.shared, null)
    state.allowed.value = false
    assert.equal(state.subscribed(), false)
    close()
  } finally { state.close() }
})

test('long navigation bounds inactive icons while both sides of a document view can retain a large image', async () => {
  const state = setup()
  const { store, reads } = state
  try {
    const releaseTree = store.retain('selected'), releaseEditor = store.retain('selected')
    const image = 'data:image/png;base64,' + 'A'.repeat(3 * 1024 * 1024)
    for (let page = 0; page < 3; page++) {
      const release = Array.from({ length: 499 }, (_, index) => store.retain(`${page}-${index}`))
      await setTimeout(5)
      assert.equal(reads.length, page + 1)
      reads[page].resolve(page ? {} : { selected: image })
      await setTimeout(0)
      for (const close of release) close()
      if (!page) releaseTree()
    }
    assert.ok(Object.keys(store.icons).length <= 513)
    assert.ok(Object.keys(store.errors).length <= 513)
    assert.equal(store.icons.selected?.length, image.length)
    const releaseRecent = store.retain('2-498')
    releaseEditor()
    assert.ok(!('selected' in store.icons), 'oversized images do not survive their last reader')
    const releaseOld = store.retain('0-0')
    await setTimeout(5)
    assert.deepEqual(reads[3].ids, ['0-0'])
    releaseRecent()
    releaseOld()
  } finally { state.close() }
})

test('active documents revalidate on revoked sharing and dormant entries are dropped on cross-tab identity changes', async t => {
  t.mock.timers.enable({ apis: ['setTimeout'] })
  async function advance(ms) {
    await vue.nextTick()
    t.mock.timers.tick(ms)
    await vue.nextTick()
  }
  const state = setup()
  const { store, reads } = state
  try {
    const close = store.retain('visible')
    const dormant = store.retain('dormant')
    await advance(5)
    reads[0].resolve({ visible: 'emoji:1F680', dormant: 'emoji:1F600' })
    await advance(0)
    dormant()
    state.isConnected.value = true
    await advance(5)
    assert.equal(store.icons.visible, 'emoji:1F680')
    assert.equal(reads.length, 1)
    state.isConnected.value = false
    await vue.nextTick()
    state.isConnected.value = true
    await advance(50)
    assert.equal(store.icons.visible, 'emoji:1F680')
    assert.deepEqual(reads[1].ids, ['visible'])
    reads[1].reject(new Error('Synthetic outage'))
    await advance(0)
    assert.equal(store.icons.visible, 'emoji:1F680')
    store.ensure('visible')
    await advance(5)
    assert.deepEqual(reads[2]?.ids, ['visible'])
    reads[2].reject({ isAxiosError: true, response: { status: 403 } })
    await advance(0)
    assert.equal('visible' in store.icons, false)
    store.ensure('visible')
    await advance(5)
    reads[3].resolve({ visible: 'emoji:1F600' })
    await advance(0)
    assert.equal(store.icons.visible, 'emoji:1F600')
    for (let i = 0; i < 4; i++) {
      state.invalidate()
      assert.deepEqual({ ...store.icons }, {})
      await advance(5)
    }
    assert.deepEqual({ ...store.icons }, {})
    await advance(50)
    assert.equal(reads.length, 5)
    assert.deepEqual(reads[4].ids, ['visible'])
    state.allowed.value = false
    reads[4].resolve({ visible: 'emoji:1F680' })
    await advance(0)
    assert.deepEqual({ ...store.icons }, {})
    close()
    state.allowed.value = true
    store.ensure('another')
    await advance(5)
    reads[5].resolve({ another: 'emoji:1F600' })
    await advance(0)
    assert.equal(store.icons.another, 'emoji:1F600')
    state.replaceSession()
    assert.deepEqual({ ...store.icons }, {})
  } finally { state.close() }
})

test('leaving a slow document list releases the transport for the next page without disturbing a shared reader', async () => {
  const state = setup()
  const { store, reads } = state
  try {
    const closeList = store.retain('old'), closeTree = store.retain('old')
    await setTimeout(5)
    closeList(); closeList()
    assert.equal(reads[0].signal.aborted, false)
    const closeNew = store.retain('next')
    closeTree()
    await setTimeout(5)
    assert.equal(reads[0].signal.aborted, true)
    assert.deepEqual(reads[1].ids, ['next'])
    reads[0].resolve({ old: 'emoji:1F680' })
    reads[1].resolve({ next: 'emoji:1F600' })
    await setTimeout(0)
    assert.deepEqual({ ...store.icons }, { next: 'emoji:1F600' })
    closeNew()
  } finally { state.close() }
})

test('a replaced read cannot stall navigation and reopening after an idle period refreshes the choice', async () => {
  const state = setup()
  const { store, reads, writes } = state
  try {
    const leave = store.retain('editing')
    await setTimeout(5)
    const saved = store.save('editing', 'emoji:1F680')
    leave()
    const next = store.retain('next')
    await setTimeout(5)
    assert.deepEqual(reads[1]?.ids, ['next'])
    writes[0].resolve({ icon: 'emoji:1F680' })
    await saved
    reads[0].resolve({ editing: null })
    reads[1].resolve({ next: null })
    await setTimeout(0)
    next()
    assert.equal(store.icons.editing, 'emoji:1F680')
    state.advance(20_000)
    store.retain('editing')()
    state.advance(10_001)
    const reopen = store.retain('editing')
    await setTimeout(5)
    assert.deepEqual(reads[2]?.ids, ['editing'])
    reads[2].resolve({ editing: null })
    await setTimeout(0)
    assert.equal(store.icons.editing, null)
    reopen()
    state.advance(-20_000)
    const restored = store.retain('editing')
    await setTimeout(5)
    assert.deepEqual(reads[3]?.ids, ['editing'], 'An idle entry from the future needs a fresh read')
    reads[3].resolve({ editing: null })
    restored()
  } finally { state.close() }
})

test('a peer change only reloads the affected active document and never echoes stale reads', async () => {
  const state = setup()
  const { store, reads, writes } = state
  try {
    const leave = store.retain('visible')
    const releaseOther = store.retain('other')
    const releaseDormant = store.retain('dormant')
    await setTimeout(5)
    reads[0].resolve({ visible: null, dormant: 'emoji:1F680', other: 'emoji:1F600' })
    await setTimeout(0)
    releaseDormant()
    state.peer('dormant')
    state.peer('visible')
    await setTimeout(5)
    assert.deepEqual(reads[1].ids, ['visible'])
    assert.equal('dormant' in store.icons, false)
    state.peer('visible')
    await setTimeout(5)
    reads[2].resolve({ visible: 'emoji:1F680' })
    reads[1].resolve({ visible: null })
    await setTimeout(0)
    assert.deepEqual({ ...store.icons }, { visible: 'emoji:1F680', other: 'emoji:1F600' })
    assert.deepEqual(state.broadcasts, [])
    const saved = store.save('visible', null)
    writes[0].resolve({ icon: null })
    await saved
    assert.deepEqual(state.broadcasts, [{ group: 'document-icon', id: 'visible' }])
    releaseOther()
    leave()
  } finally { state.close() }
})

test('a denied save drops only inaccessible icons without a socket event or an automatic retry', async () => {
  const state = setup()
  const { store, reads, writes } = state
  const cases = { unauthorized: 401, revoked: 403, invalid: 422, offline: null }
  try {
    const release = Object.keys(cases).map(id => store.retain(id))
    await setTimeout(5)
    reads[0].resolve(Object.fromEntries(reads[0].ids.map(id => [id, 'emoji:1F680'])))
    await setTimeout(0)
    for (const [id, status] of Object.entries(cases)) {
      const error = status ? { isAxiosError: true, response: { status } } : new Error('Offline')
      const save = store.save(id, null)
      writes.at(-1).reject(error)
      await assert.rejects(save, reason => reason === error)
      assert.ok(!store.saving[id])
    }
    await setTimeout(5)
    assert.deepEqual({ ...store.icons }, { invalid: 'emoji:1F680', offline: 'emoji:1F680' })
    assert.equal(reads.length, 1)
    assert.deepEqual(state.broadcasts, [])
    store.ensure('revoked')
    await setTimeout(5)
    assert.deepEqual(reads[1].ids, ['revoked'])
    reads[1].resolve({ revoked: 'emoji:1F600' })
    await setTimeout(0)
    assert.equal(store.icons.revoked, 'emoji:1F600')
    for (const close of release) close()
  } finally { state.close() }
})

test('token renewal retains cached icons, pending reads and writes without duplicate requests', async () => {
  const state = setup()
  try {
    state.store.ensure('cached'); state.store.ensure('cached')
    await setTimeout(5)
    state.reads[0].resolve({ cached: 'emoji:1F680' })
    await setTimeout(0)
    state.store.ensure('pending')
    await setTimeout(5)
    const write = state.store.save('cached', null)
    const session = state.store.session
    state.token()
    assert.equal(state.store.session, session)
    assert.equal(state.store.icons.cached, 'emoji:1F680')
    assert.equal(state.store.saving.cached, true)
    state.store.ensure('cached'); state.store.ensure('pending')
    state.reads[1].resolve({ pending: 'emoji:1F600' })
    state.writes[0].resolve({ icon: null })
    assert.equal(await write, true)
    await setTimeout(5)
    assert.equal(state.reads.length, 2)
    assert.equal(state.store.icons.pending, 'emoji:1F600')
    assert.equal(state.store.icons.cached, null)
    assert.equal(state.store.saving.cached, false)
  } finally { state.close() }
})

test('icons batch at 500, retry failed reads and retain a saved choice over late reads', async () => {
  const state = setup()
  try {
    for (let index = 0; index < 501; index++) state.store.ensure(`doc-${index}`)
    await setTimeout(5)
    assert.equal(state.reads[0].ids.length, 500)
    const write = state.store.save('doc-0', 'emoji:1F680')
    state.writes[0].resolve({ icon: 'emoji:1F680' })
    await write
    state.reads[0].resolve({ 'doc-0': null })
    await setTimeout(0)
    assert.deepEqual(state.reads[1].ids, ['doc-500'])
    state.reads[1].reject(new Error('Synthetic failure'))
    await setTimeout(0)
    assert.equal(state.store.icons['doc-0'], 'emoji:1F680')
    assert.equal(state.store.errors['doc-500'], true)
    state.store.ensure('doc-500')
    await setTimeout(5)
    state.reads[2].resolve({ 'doc-500': null })
    await setTimeout(0)
    assert.equal(state.store.icons['doc-500'], null)
    assert.equal(state.store.errors['doc-500'], false)
  } finally { state.close() }
})

for (const logout of [false, true]) test(`${logout ? 'logout' : 'a new session'} discards old icon reads and writes without blocking the new session`, async () => {
  const state = setup()
  try {
    state.store.ensure('doc')
    await setTimeout(5)
    const oldWrite = state.store.save('doc', 'emoji:1F680')
    state.token('second', logout ? null : 'other-account')
    assert.equal(state.reads[0].signal?.aborted, true)
    assert.deepEqual({ ...state.store.icons }, {})
    state.store.ensure('doc')
    await setTimeout(5)
    const currentWrite = state.store.save('doc', null)
    state.writes[1].resolve({ icon: null }); await currentWrite
    state.reads[1].resolve({ doc: 'emoji:1F600' })
    state.reads[0].resolve({ doc: 'emoji:1F680' })
    state.writes[0].resolve({ icon: 'emoji:1F680' })
    assert.equal(await oldWrite, false)
    await setTimeout(0)
    assert.equal(state.store.icons.doc, null)
    assert.equal(state.store.saving.doc, false)
  } finally { state.close() }
})
