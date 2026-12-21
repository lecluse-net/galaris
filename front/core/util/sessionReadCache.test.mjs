import assert from 'node:assert/strict'
import test from 'node:test'
import { setImmediate } from 'node:timers/promises'
import { deferred } from '../../test-support/load-typescript.mjs'
import { sessionReadCache, sessionResources } from '../../test-support/session-read-cache.mjs'

test('fresh reads coalesce, expire, evict within the byte budget and never retain failures', async t => {
  t.mock.timers.enable({ apis: ['Date'], now: 0 })
  const { createSessionReadCache } = sessionReadCache()
  const cache = createSessionReadCache({ group: 'images', maxAgeMs: key => key.startsWith('versioned:') ? Infinity : 60_000, maxEntries: 2, maxBytes: 4, size: value => value.length })
  let calls = 0
  const read = key => cache.read(key, async () => { calls++; return 'abc' })
  await Promise.all(Array.from({ length: 50 }, () => read('a')))
  assert.equal(calls, 1)
  await read('a')
  assert.equal(calls, 1)
  await read('b') // Each fits; both together exceed the byte budget.
  await read('a')
  assert.equal(calls, 3)
  t.mock.timers.tick(60_001)
  await read('a')
  assert.equal(calls, 4)
  await read('versioned:a')
  t.mock.timers.tick(24 * 60 * 60_000)
  await read('versioned:a')
  assert.equal(calls, 5)
  await assert.rejects(cache.read('error', async () => { throw Error('offline') }), /offline/)
  assert.equal(await cache.read('error', async () => 'ok'), 'ok')
  t.mock.timers.setTime(1)
  assert.equal(await cache.read('error', async () => 'updated'), 'updated', 'The clock moved behind the last read')
})

test('one cancelled reader leaves transport alive; the last cancellation aborts it', async () => {
  const { createSessionReadCache } = sessionReadCache()
  const cache = createSessionReadCache({ group: 'images', maxAgeMs: 60_000, maxEntries: 2 })
  const response = deferred()
  let transport
  const load = signal => { transport = signal; return response.promise }
  const one = new AbortController(), two = new AbortController()
  const first = cache.read('a', load, one.signal)
  const second = cache.read('a', load, two.signal)
  await setImmediate()
  const rejectedFirst = assert.rejects(first, { name: 'AbortError' })
  one.abort()
  await rejectedFirst
  assert.equal(transport.aborted, false)
  const rejectedSecond = assert.rejects(second, { name: 'AbortError' })
  two.abort()
  await rejectedSecond
  assert.equal(transport.aborted, true)
  response.resolve('old')
  await setImmediate()
  assert.equal(await cache.read('a', async () => 'new'), 'new')
})

test('unversioned readers share portraits while a newer revision supersedes pending old bytes', async () => {
  const { createSessionReadCache } = sessionReadCache()
  const cache = createSessionReadCache({ group: 'images', maxAgeMs: 60_000, maxEntries: 3 })
  const response = deferred()
  const first = cache.read('7', () => response.promise, undefined, 'one')
  const unknown = cache.read('7', () => assert.fail('duplicate read'))
  response.resolve('first portrait')
  assert.deepEqual(await Promise.all([unknown, first]), ['first portrait', 'first portrait'])
  assert.equal(await cache.read('7', () => assert.fail('duplicate read'), undefined, 'one'), 'first portrait')

  const stale = deferred()
  const old = cache.read('7', () => stale.promise, undefined, 'two')
  const rejected = assert.rejects(old, { name: 'AbortError' })
  await setImmediate()
  assert.equal(await cache.read('7', async () => 'new portrait', undefined, 'three'), 'new portrait')
  stale.resolve('old portrait')
  await rejected
  assert.equal(await cache.read('7', () => assert.fail('duplicate read')), 'new portrait')

  const unversioned = deferred()
  const pending = cache.read('8', () => unversioned.promise)
  const superseded = assert.rejects(pending, { name: 'AbortError' })
  await setImmediate()
  assert.equal(await cache.read('8', async () => 'verified portrait', undefined, 'one'), 'verified portrait')
  unversioned.resolve('unversioned portrait')
  await superseded
  assert.equal(await cache.read('8', () => assert.fail('duplicate read')), 'verified portrait')
})

test('only an explicitly matching portrait revision can bypass the one-minute recheck', async t => {
  t.mock.timers.enable({ apis: ['Date'], now: 0 })
  const window = new EventTarget()
  const cache = sessionReadCache(window)
  let requests = 0
  const images = sessionResources({
    AUTH_TOKEN_CHANGED_EVENT: 'auth', getStoredAccessToken: () => null, sessionGeneration: () => 'synthetic',
    api: { get: async () => ({ status: 200, data: new Blob([String(++requests)]) }) },
  }, cache, window)
  const read = async (id, version) => (await images.readSessionImage('portraits', id, '/image', { version })).text()
  assert.equal(await read('chat'), '1')
  assert.equal(await read('manager', 'one'), '2')
  t.mock.timers.tick(59_999)
  assert.equal(await read('chat'), '1')
  assert.equal(await read('manager'), '2')
  t.mock.timers.tick(1)
  assert.equal(await read('chat'), '3')
  assert.equal(await read('manager', 'one'), '2')
  assert.equal(await read('manager'), '4')
})

test('a permission change forgets known portraits and cancels pending bytes without reloading former readers', async () => {
  const window = new EventTarget()
  const cache = sessionReadCache(window)
  const pending = deferred(), entered = deferred()
  let requests = 0
  const images = sessionResources({
    AUTH_TOKEN_CHANGED_EVENT: 'auth', getStoredAccessToken: () => null, sessionGeneration: () => 'synthetic',
    api: { get: async () => {
      if (++requests === 2) { entered.resolve(); return pending.promise }
      return { status: 200, data: new Blob([String(requests)]) }
    } },
  }, cache, window)
  const read = id => images.readSessionImage('portraits', id, '/image', { version: 'same' })
  await read('visible')
  const abandoned = read('closed')
  await entered.promise
  cache.invalidateSessionReads('privileges')
  pending.resolve({ status: 200, data: new Blob(['obsolete']) })
  await assert.rejects(abandoned, { name: 'AbortError' })
  await setImmediate()
  assert.equal(requests, 2)
  assert.equal(await (await read('visible')).text(), '3')
  assert.equal(await (await read('closed')).text(), '4')
})

test('session changes and mutations invalidate both endpoint caches and reject late responses', async () => {
  const window = new EventTarget()
  const { createSessionReadCache, invalidateSessionReads } = sessionReadCache(window)
  const options = { group: 'avatar', maxAgeMs: Infinity, maxEntries: 3 }
  const chat = createSessionReadCache(options), admin = createSessionReadCache(options)
  assert.equal(await chat.read('7', async () => 'chat'), 'chat')
  assert.equal(await admin.read('7', async () => 'admin'), 'admin')
  await admin.read('8', async () => 'unrelated')
  const unrelated = admin.read('8', async () => 'unneeded')
  invalidateSessionReads('avatar', '7')
  assert.equal(await unrelated, 'unrelated')
  assert.equal(await chat.read('7', async () => 'chat-new'), 'chat-new')
  const response = deferred()
  const pending = admin.read('7', () => response.promise)
  await setImmediate()
  const rejected = assert.rejects(pending, { name: 'AbortError' })
  window.dispatchEvent(new Event('auth'))
  await rejected
  response.resolve('stale')
  await setImmediate()
  assert.equal(await admin.read('7', async () => 'new-session'), 'new-session')
  assert.equal(await chat.read('7', async () => 'new-session-chat'), 'new-session-chat')
  const cached = chat.read('7', async () => 'unneeded')
  const cancelledHit = assert.rejects(cached, { name: 'AbortError' })
  window.dispatchEvent(new Event('auth'))
  await cancelledHit
})

test('image notifications carry only a group and key and follow the current session without echoes', { timeout: 5000 }, async t => {
  const sent = []
  class Channel extends BroadcastChannel {
    constructor(name) { super(name); t.after(() => this.close()) }
    postMessage(data) { sent.push(data); super.postMessage(data) }
  }
  function tab(session) {
    const window = Object.assign(new EventTarget(), { BroadcastChannel: Channel })
    const cache = sessionReadCache(window)
    const images = sessionResources({
      AUTH_TOKEN_CHANGED_EVENT: 'auth', getStoredAccessToken: () => 'synthetic', sessionGeneration: () => session,
    }, cache, window)
    return { ...images, cache, switchTo(next) {
      session = next
      window.dispatchEvent(new CustomEvent('auth', { detail: 'renewed' }))
    } }
  }
  const first = tab('one'), peer = tab('one'), other = tab('two')
  const changes = [], received = deferred()
  peer.onPeerImageChange('document-icon', key => { changes.push(key); received.resolve() })
  peer.switchTo('two')
  first.broadcastImageChange('document-icon', 'private')
  other.broadcastImageChange('document-icon', 'shared')
  await received.promise
  assert.deepEqual(changes, ['shared'])
  const avatar = deferred()
  peer.cache.onSessionReadInvalidation('agent-avatar', avatar.resolve)
  await other.invalidateSessionImages('agent-avatar', '7')
  assert.equal(await avatar.promise, '7')
  assert.deepEqual(sent, [
    { group: 'document-icon', key: 'private' }, { group: 'document-icon', key: 'shared' },
    { group: 'agent-avatar', key: '7' },
  ])
})

test('zero freshness shares only concurrent catalogues and partitions scopes', async () => {
  const { createSessionReadCache } = sessionReadCache()
  const cache = createSessionReadCache({ group: 'catalogue', maxAgeMs: 0, maxEntries: 0 })
  let calls = 0
  const load = async () => ++calls
  assert.deepEqual(await Promise.all([cache.read('management', load), cache.read('management', load), cache.read('teams', load)]), [1, 1, 2])
  assert.equal(await cache.read('management', load), 3)
})

test('active readers observe a single session transition per login, account switch or cross-tab logout', () => {
  let token = null
  let generation = 'signed-out'
  const window = new EventTarget()
  const { onReadSessionChanged } = sessionResources({
    AUTH_TOKEN_CHANGED_EVENT: 'auth', getStoredAccessToken: () => token, sessionGeneration: () => generation,
  }, sessionReadCache(window), window)
  const transitions = []
  const stop = onReadSessionChanged(authenticated => transitions.push(authenticated))
  const stored = key => window.dispatchEvent(Object.assign(new Event('storage'), { key }))
  const changed = () => window.dispatchEvent(new CustomEvent('auth', { detail: token }))

  stored(null)
  assert.deepEqual(transitions, [], 'an already signed-out tab has nothing to purge')
  generation = 'first'
  token = 'signed-in'
  changed()
  token = 'renewed'
  changed()
  stored('access_token')
  assert.deepEqual(transitions, [true])
  generation = 'second'
  token = 'another-login'
  stored('galaris:session-generation')
  stored('access_token')
  assert.deepEqual(transitions, [true, true])
  token = null
  generation = 'signed-out'
  stored('galaris:session-generation')
  stored('access_token')
  changed()
  assert.deepEqual(transitions, [true, true, false])
  stop()
  token = 'signed-in'
  generation = 'third'
  changed()
  assert.deepEqual(transitions, [true, true, false])
})

test('readers mounted before cookie renewal keep their current generation and honor local and cross-tab logout', () => {
  for (const logout of ['before renewal', 'after renewal', 'another tab']) {
    const window = new EventTarget()
    let generation = 'current'
    const { onReadSessionChanged } = sessionResources({
      AUTH_TOKEN_CHANGED_EVENT: 'auth', getStoredAccessToken: () => null, sessionGeneration: () => generation,
    }, sessionReadCache(window), window)
    const transitions = []
    const stop = onReadSessionChanged(authenticated => transitions.push(authenticated))
    const changed = detail => window.dispatchEvent(new CustomEvent('auth', { detail }))
    if (logout === 'after renewal') changed('renewed')
    assert.deepEqual(transitions, [])
    if (logout === 'another tab') {
      generation = 'signed-out'
      for (const key of ['galaris:session-generation', 'access_token']) {
        window.dispatchEvent(Object.assign(new Event('storage'), { key }))
      }
      assert.deepEqual(transitions, [false])
    } else changed(null)
    changed(null)
    assert.deepEqual(transitions, [false])
    stop()
  }
})

test('token renewal keeps a pending read alive while switching identity discards its cache', async () => {
  const window = new EventTarget()
  const { createSessionReadCache } = sessionReadCache(window)
  let generation = 'one'
  const cache = createSessionReadCache({ group: 'catalogue', sessionKey: () => generation, maxAgeMs: 60_000, maxEntries: 1 })
  const response = deferred()
  const read = cache.read('all', () => response.promise)
  await setImmediate()
  window.dispatchEvent(new Event('auth'))
  response.resolve('renewed')
  assert.equal(await read, 'renewed')
  assert.equal(await cache.read('all', async () => 'unneeded'), 'renewed')
  generation = 'two'
  window.dispatchEvent(new Event('auth'))
  assert.equal(await cache.read('all', async () => 'new identity'), 'new identity')
  generation = 'changed in another tab'
  assert.equal(await cache.read('all', async () => 'other tab'), 'other tab')
  const hit = cache.read('all', async () => 'unneeded')
  generation = 'changed before cached read completes'
  await assert.rejects(hit, { name: 'AbortError' })

  const delayed = deferred()
  let transport
  const pending = cache.read('all', signal => { transport = signal; return delayed.promise })
  await setImmediate()
  const cancelled = assert.rejects(pending, { name: 'AbortError' })
  const stored = key => window.dispatchEvent(Object.assign(new Event('storage'), { key }))
  stored('access_token')
  assert.equal(transport.aborted, false, 'a peer renewing the same login keeps the request alive')
  generation = 'another account'
  stored('galaris:session-generation')
  assert.equal(transport.aborted, true, 'switching accounts must cancel without waiting for another read')
  await cancelled
  delayed.resolve('previous account')
  await setImmediate()
  assert.equal(await cache.read('all', async () => 'current account'), 'current account')
})
