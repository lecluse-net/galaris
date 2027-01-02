import assert from 'node:assert/strict'
import { isAxiosError } from 'axios'
import test from 'node:test'
import { loadTypescript, deferred } from '../../test-support/load-typescript.mjs'
import * as documentFormatRegistry from '../../app/document/formatRegistry.ts'
import { sessionReadCache, sessionResources } from '../../test-support/session-read-cache.mjs'

function setup() {
  const window = new EventTarget(), helpers = sessionReadCache(window)
  let generation = 'one', failure = false, delayed
  const calls = []
  const api = { get: async (url, options) => {
    calls.push({ url, options })
    if (failure) throw Error('offline')
    if (delayed) return delayed.promise
    const person = { kind: 'user', id: 1, label: generation, is_current_user: true }
    return { data: url.startsWith('/documents') ? { agents: [], users: [person] }
      : url.endsWith('/owner') ? { owner: person, options: [person], current_user_id: 1 } : [person] }
  } }
  const apiModule = { api, __esModule: true, default: api, AUTH_TOKEN_CHANGED_EVENT: 'auth',
    getStoredAccessToken: () => 'synthetic-token', sessionGeneration: () => generation }
  const resources = sessionResources(apiModule, helpers, window)
  const shared = loadTypescript(new URL('../../app/share/ownerCache.ts', import.meta.url), {
    '@/core/util/facade': { ...helpers, ...resources },
  })
  const valueContracts = loadTypescript(new URL('../../app/dataset/contracts.ts', import.meta.url), {
    './types': loadTypescript(new URL('../../app/dataset/types.ts', import.meta.url), {}),
  })
  const dependencies = { '../formatRegistry': documentFormatRegistry, axios: { isAxiosError }, '@/core/api': apiModule, '@/app/share/facade': shared, '@/app/dataset/contracts': valueContracts,
    '@/core/util/facade': { thumbnailReady: () => assert.fail('An owner catalogue must not load thumbnails') } }
  const documents = loadTypescript(new URL('../../app/document/services/documentService.ts', import.meta.url), dependencies).documentService
  const process = loadTypescript(new URL('../../app/process/services/nativeProcessService.ts', import.meta.url), dependencies).nativeProcessService
  const dataset = loadTypescript(new URL('../../app/dataset/services/datasetService.ts', import.meta.url), dependencies).datasetService
  return { calls, helpers, api,
    reads: { document: () => documents.listDocumentOwnerOptions(), process: () => process.ownerOptions(), dataset: () => dataset.owner('synthetic', 1) },
    documents, dataset,
    switchSession() { generation = 'two'; window.dispatchEvent(new Event('auth')) },
    fail(value) { failure = value }, delay() { delayed = deferred(); return delayed },
  }
}

for (const domain of ['document', 'process', 'dataset']) {
test(`${domain} owners share requests, isolate copies and expire after five minutes`, async t => {
  t.mock.timers.enable({ apis: ['Date'], now: 0 })
  const state = setup(), read = state.reads[domain]
  const copies = await Promise.all([read(), read(), read()])
  assert.equal(state.calls.length, 1, 'three concurrent openings need one request')
  const original = structuredClone(copies[0])
  const people = value => Array.isArray(value) ? value : value.users ?? value.options
  people(copies[0])[0].label = 'Local draft'
  assert.deepEqual(await read(), original)
  t.mock.timers.tick(299_999)
  await read()
  assert.equal(state.calls.length, 1, 'fresh openings reuse the catalogue')
  t.mock.timers.tick(2)
  await read()
  assert.equal(state.calls.length, 2, 'the next opening refreshes an expired catalogue')
  state.switchSession()
  assert.equal(people(await read())[0].label, 'two')
  assert.equal(state.calls.length, 3)
})
}

test('domains, searches, datasets and lock versions never share owner permissions', async () => {
  const state = setup()
  await Promise.all(Object.values(state.reads).map(read => read()))
  assert.equal(state.calls.length, 3)
  await state.documents.listDocumentOwnerOptions('another person')
  await state.dataset.owner('different', 1)
  await state.dataset.owner('synthetic', 2)
  assert.equal(state.calls.length, 6)
  for (const change of ['agent-selection', 'privileges']) {
    const before = state.calls.length
    state.helpers.invalidateSessionReads(change)
    assert.equal(state.calls.length, before, 'closed owner selectors stay idle')
    await Promise.all(Object.values(state.reads).map(read => read()))
    assert.equal(state.calls.length, before + 3, `${change} must invalidate all three domains without an agent page`)
  }
})

test('owner failures retry and obsolete session responses never populate the cache', async () => {
  const state = setup()
  state.fail(true)
  await assert.rejects(state.reads.process(), /offline/)
  state.fail(false)
  await state.reads.process()
  assert.equal(state.calls.length, 2)
  const delayed = state.delay()
  const pending = state.reads.document()
  const rejected = assert.rejects(pending, { name: 'AbortError' })
  state.switchSession()
  await rejected
  delayed.resolve({ data: { agents: [], users: [{ kind: 'user', id: 1, label: 'obsolete' }] } })
})
