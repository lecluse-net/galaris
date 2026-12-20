import assert from 'node:assert/strict'
import test from 'node:test'
import * as vue from 'vue'
import { deferred, loadTypescript } from '../../test-support/load-typescript.mjs'
import { sessionReadCache, sessionResources } from '../../test-support/session-read-cache.mjs'
import { sessionStoreScope } from '../../test-support/session-store.mjs'

function setup(readKeywords = () => ['Planning']) {
  const window = new EventTarget()
  const cache = sessionReadCache(window), reads = [], keywordRequests = []
  const access = { privileges: ['TOPIC_EDIT'], status: 200 }
  let generation = 'first'
  const auth = { AUTH_TOKEN_CHANGED_EVENT: 'auth', sessionGeneration: () => generation }
  const resources = sessionResources(auth, cache)
  const util = { ...resources, ...cache, ...sessionStoreScope(window, auth.sessionGeneration) }
  const { topicService } = loadTypescript(new URL('./services/topicService.ts', import.meta.url), {
    '@/core/util/facade': util,
    '@/core/authorize/facade': { usePrivilegeStore: () => access },
    '@/core/api': { ...auth, api: {
      get: async (path, options) => {
        if (path === '/topics/keywords') {
          keywordRequests.push(options?.signal)
          return { data: await readKeywords(keywordRequests.length) }
        }
        const ids = options.params.getAll('ids'); reads.push(ids)
        if (access.pending) return access.pending.promise
        if (access.status !== 200) throw { isAxiosError: true, response: { status: access.status } }
        return { data: ids.map(id => ({ id, title: `Synthetic ${reads.length}: ${id}` })) }
      },
      post: async (_path, input) => ({ data: { ...input, id: 'synthetic-new' } }),
      put: async (_path, input) => ({ data: input }),
      delete: async () => {},
    } },
  }, { window })
  const { useTopicRefs } = loadTypescript(new URL('./composables/useTopicRefs.ts', import.meta.url), {
    vue, '@/core/api': auth, '@/core/util/facade': util, '../services/topicService': { topicService },
  }, { window })
  return { topicService, useTopicRefs, cache, reads, keywordRequests, access, window, changeSession() {
    generation = 'second'
    window.dispatchEvent(new Event('auth'))
  } }
}

test('reference catalogues coalesce, expire and invalidate after every kind of topic mutation', async t => {
  t.mock.timers.enable({ apis: ['Date'], now: 0 })
  const { topicService, reads, keywordRequests } = setup()
  const first = await Promise.all([topicService.refs(['b', 'a', 'a']), topicService.refs(['a', 'b'])])
  assert.deepEqual(first[0], first[1]); assert.equal(reads.length, 1)
  first[0][0].title = 'A consumer edit'
  assert.notEqual((await topicService.refs(['a', 'b']))[0].title, 'A consumer edit')
  const [dialog, split] = await Promise.all([topicService.listKeywords(), topicService.listKeywords()])
  dialog.push('Unsaved')
  assert.deepEqual(split, ['Planning'])
  assert.deepEqual(await topicService.listKeywords(), ['Planning'])
  assert.equal(keywordRequests.length, 1)
  t.mock.timers.tick(60_001)
  await topicService.refs(['a', 'b']); assert.equal(reads.length, 2)
  await topicService.listKeywords()
  assert.equal(keywordRequests.length, 2)
  for (const mutate of [
    () => topicService.create({ title: 'Synthetic', keywords: [] }),
    () => topicService.update({ id: 'a', revision: 1 }, { title: 'Synthetic', keywords: [] }),
    () => topicService.remove('a'),
    () => topicService.merge('a', 'b'),
    () => topicService.split('a', { title: 'Synthetic', keywords: [], memory_item_ids: [] }),
  ]) {
    const count = reads.length, keywordCount = keywordRequests.length
    await mutate(); await topicService.refs(['a', 'b'])
    assert.equal(reads.length, count + 1)
    await topicService.listKeywords()
    assert.equal(keywordRequests.length, keywordCount + 1)
  }
})

test('focus and reconnect cannot cancel a fresh keyword read after the previous list expired', async t => {
  t.mock.timers.enable({ apis: ['Date'], now: 0 })
  const fresh = deferred()
  const { topicService, window, keywordRequests } = setup(n => n === 1 ? ['Old'] : fresh.promise)
  await topicService.listKeywords()
  t.mock.timers.tick(60_001)
  const reopening = topicService.listKeywords()
  await Promise.resolve()
  window.dispatchEvent(new Event('focus'))
  window.dispatchEvent(new Event('online'))
  fresh.resolve(['Fresh'])
  assert.deepEqual(await reopening, ['Fresh'])
  assert.deepEqual(await topicService.listKeywords(), ['Fresh'])
  assert.equal(keywordRequests.length, 2)
})

test('active topic labels clear on access changes and refresh only once, including a denied read', async t => {
  const { useTopicRefs, cache, reads, access, window } = setup()
  const scope = vue.effectScope()
  t.after(() => scope.stop())
  const [first, second] = scope.run(() => [useTopicRefs(), useTopicRefs()])
  await Promise.all([first.resolveTopicRefs(['a']), second.resolveTopicRefs(['a'])])
  assert.equal(first.topicTitle('a'), 'Synthetic 1: a')
  assert.equal(second.topicTitle('a'), 'Synthetic 1: a')
  access.privileges = []
  access.status = 403
  cache.invalidateSessionReads('privileges')
  window.dispatchEvent(new Event('focus'))
  assert.equal(first.topicTitle('a'), '')
  await new Promise(resolve => setImmediate(resolve))
  assert.equal(second.topicTitle('a'), '')
  assert.equal(reads.length, 2)
  access.status = 200
  cache.invalidateSessionReads('privileges')
  access.privileges = ['DOCUMENT_ACCESS']
  await new Promise(resolve => setImmediate(resolve))
  assert.equal(first.topicTitle('a'), 'Synthetic 3: a')
  assert.equal(second.topicTitle('a'), 'Synthetic 3: a')
  assert.equal(reads.length, 3)
})

test('a topic reference refusal drops earlier labels across views without retrying, unlike a transient outage', async t => {
  const { useTopicRefs, reads, access } = setup()
  const scope = vue.effectScope()
  t.after(() => scope.stop())
  const [first, second] = scope.run(() => [useTopicRefs(), useTopicRefs()])
  await Promise.all([first.resolveTopicRefs(['a']), second.resolveTopicRefs(['b'])])
  access.status = 503
  await first.resolveTopicRefs(['new'])
  assert.ok(first.topicTitle('a'))
  assert.ok(second.topicTitle('b'))
  access.status = 403
  await first.resolveTopicRefs(['new'])
  assert.equal(first.topicTitle('a'), '')
  assert.equal(second.topicTitle('b'), '')
  assert.equal(reads.length, 4)
  access.status = 200
  await second.resolveTopicRefs(['b'])
  assert.equal(second.topicTitle('b'), 'Synthetic 5: b')
})

test('a late response cannot overwrite a refreshed title or repopulate another session', async t => {
  const { topicService, useTopicRefs, cache, reads, access, changeSession } = setup()
  const scope = vue.effectScope()
  t.after(() => scope.stop())
  const labels = scope.run(() => useTopicRefs())
  const late = deferred()
  access.pending = late
  const former = labels.resolveTopicRefs(['a'])
  await Promise.resolve()
  access.pending = undefined
  cache.invalidateSessionReads('privileges')
  await new Promise(resolve => setImmediate(resolve))
  assert.equal(labels.topicTitle('a'), 'Synthetic 2: a')
  late.resolve({ data: [{ id: 'a', title: 'Obsolete' }] })
  await former
  assert.equal(labels.topicTitle('a'), 'Synthetic 2: a')
  await topicService.update({ id: 'a', revision: 1 }, { title: 'Current', keywords: [] })
  await new Promise(resolve => setImmediate(resolve))
  assert.equal(labels.topicTitle('a'), 'Synthetic 3: a')
  changeSession()
  cache.invalidateSessionReads('privileges')
  await new Promise(resolve => setImmediate(resolve))
  assert.equal(labels.topicTitle('a'), '')
  assert.equal(reads.length, 3)
})

test('keyword choices reject stale reads, retry failures and recheck after access or connectivity changes', async () => {
  const pending = deferred()
  const { topicService, keywordRequests, access, window, changeSession } = setup(number => {
    if (number === 1) return pending.promise
    if (number === 2) throw new Error('Temporary outage')
    return number === 3 ? [] : ['Choice ' + number]
  })
  const old = topicService.listKeywords()
  await Promise.resolve()
  await topicService.remove('old')
  pending.resolve(['Old choice'])
  await assert.rejects(old, { name: 'AbortError' })
  await assert.rejects(topicService.listKeywords(), /Temporary outage/)
  assert.deepEqual(await topicService.listKeywords(), [])
  assert.deepEqual(await topicService.listKeywords(), [])
  assert.equal(keywordRequests.length, 3)
  access.privileges = ['TOPIC_ACCESS']
  assert.deepEqual(await topicService.listKeywords(), ['Choice 4'])
  changeSession()
  assert.deepEqual(await topicService.listKeywords(), ['Choice 5'])
  window.dispatchEvent(new Event('focus'))
  assert.deepEqual(await topicService.listKeywords(), ['Choice 6'])
  window.dispatchEvent(new Event('online'))
  assert.deepEqual(await topicService.listKeywords(), ['Choice 7'])
  topicService.invalidateKeywords()
  assert.deepEqual(await topicService.listKeywords(), ['Choice 8'])
})

test('a late privilege change discards keyword results and oversized catalogues remain usable without retention', async () => {
  const pending = deferred()
  const large = Array.from({ length: 2_000 }, (_, i) => String(i).padStart(80, 'a'))
  const { topicService, access, keywordRequests } = setup(number =>
    number === 1 ? pending.promise : number === 2 ? large : ['Current'])
  const old = topicService.listKeywords()
  await Promise.resolve()
  access.privileges = ['TOPIC_ACCESS']
  pending.resolve(['Expired'])
  await assert.rejects(old, { name: 'AbortError' })
  assert.deepEqual(await topicService.listKeywords(), large)
  assert.deepEqual(await topicService.listKeywords(), ['Current'])
  assert.equal(keywordRequests.length, 3)
})

test('more than 500 topic references are returned without exceeding the API batch limit', async () => {
  const { topicService, reads } = setup()
  const ids = Array.from({ length: 1201 }, (_, index) => `topic-${index}`)
  const result = await topicService.refs(ids)
  assert.deepEqual(new Set(result.map(item => item.id)), new Set(ids))
  assert.deepEqual(reads.map(batch => batch.length), [500, 500, 201])
})
