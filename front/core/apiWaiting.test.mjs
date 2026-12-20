import assert from 'node:assert/strict'
import test from 'node:test'
import axios from 'axios'
import { deferred, loadTypescript } from '../test-support/load-typescript.mjs'
import * as thumbnailEvents from './util/resourceThumbnailEvents.ts'
import { sessionReadCache, sessionResources } from '../test-support/session-read-cache.mjs'
import * as documentFormatRegistry from '../app/document/formatRegistry.ts'

function setup({ token = 'test-token', get } = {}) {
  const events = new EventTarget()
  const entered = deferred()
  const response = deferred()
  const storage = new Map(token ? [['access_token', token]] : [])
  const transport = axios.create({
    adapter: 'fetch',
    env: {
      fetch: async request => {
        if (get && request.method === 'GET') return get(request)
        entered.resolve(request)
        return new Promise((resolve, reject) => {
          request.signal.addEventListener('abort', () => reject(request.signal.reason), { once: true })
          response.promise.then(resolve, reject)
        })
      },
    },
  })
  const facade = Object.assign((...args) => transport(...args), {
    ...axios,
    create: options => {
      Object.assign(transport.defaults, options, { baseURL: 'http://lab.test/api' })
      return transport
    },
    post: (...args) => transport.post(...args),
  })
  const loaded = loadTypescript(new URL('./api.ts', import.meta.url), {
    axios: { __esModule: true, default: facade },
    './i18n': { i18n: { global: { t: key => key } } },
  }, {
    localStorage: { getItem: key => storage.get(key) ?? null, setItem: (key, value) => storage.set(key, value), removeItem: key => storage.delete(key) },
    window: Object.assign(events, { location: { pathname: '/' } }),
    CustomEvent: class extends Event {},
  })
  // These HTTP-wait scenarios never render a resource preview. Fail explicitly
  // if that boundary is accidentally invoked rather than hiding it with a no-op.
  const unexpectedPreview = () => assert.fail('Resource preview invoked during an HTTP-wait scenario')
  const cacheHelpers = sessionReadCache()
  const resources = sessionResources(loaded, cacheHelpers)
  const dependencies = {
    '../formatRegistry': documentFormatRegistry,
    axios: { isAxiosError: axios.isAxiosError },
    '@/app/share/facade': loadTypescript(new URL('../app/share/ownerCache.ts', import.meta.url), {
      '@/core/util/facade': { ...cacheHelpers, ...resources },
    }),
    '@/core/api': { __esModule: true, default: loaded.api, api: loaded.api },
    '@/core/util': { attachmentReference: unexpectedPreview, browserResourceKind: unexpectedPreview },
    '@/core/util/facade': thumbnailEvents,
  }
  return {
    ...loaded, entered, response,
    canReload: () => events.dispatchEvent(new Event('galaris:before-update', { cancelable: true })),
    workbench: loadTypescript(new URL('../app/lab/services/labWorkbenchService.ts', import.meta.url), dependencies).labWorkbenchService,
    documents: loadTypescript(new URL('../app/document/services/documentService.ts', import.meta.url), dependencies).documentService,
    harness: loadTypescript(new URL('../app/harnesses/services/harnessService.ts', import.meta.url), dependencies).harnessService,
  }
}

const operations = {
  'benchmark analysis': client => client.workbench.analyze('dispatcher', 'synthetic-run', 'fr'),
  'document PDF': client => client.documents.exportDocumentPdf('synthetic-document', '<p>Test</p>', new AbortController().signal),
  'document dataset': client => client.documents.appDataset('synthetic-document', 1, 'test-app', 'rows', { operation: 'read' }, new AbortController().signal),
  'harness installation': client => client.harness.install(1, 'synthetic-harness'),
  'session renewal': client => client.refreshAccessToken(),
  'multipart upload': client => { const data = new FormData(); data.set('file', new Blob(['test']), 'test.txt'); return client.api.post('/files', data) },
}

for (const [name, operation] of Object.entries(operations)) {
  test(`${name} accepts a response after more than one hour`, async context => {
    context.mock.timers.enable({ apis: ['setTimeout'] })
    const client = setup()
    const pending = operation(client)
    // Observe rejections immediately, including the pre-fix timeout reproduction.
    const outcome = pending.then(value => ({ value }), error => ({ error }))
    const request = await client.entered.promise
    if (name === 'multipart upload') assert.equal(client.canReload(), false)
    context.mock.timers.tick(3_600_001)
    const aborted = request.signal.aborted
    client.response.resolve(new Response(JSON.stringify({ access_token: 'renewed', analysis_markdown: 'Analysis' }), { headers: { 'Content-Type': 'application/json' } }))
    const result = await outcome
    assert.equal(aborted, false, 'Elapsed time must not abort the HTTP request')
    assert.equal(result.error, undefined)
    assert.ok(result.value)
    if (name === 'multipart upload') assert.equal(client.canReload(), true)
  })
}

test('explicit cancellation still interrupts a waiting request', async () => {
  const client = setup()
  const controller = new AbortController()
  const pending = client.api.get('/memory/items', { signal: controller.signal })
  const rejected = assert.rejects(pending, error => client.isCancelledRequest(error))
  await client.entered.promise
  controller.abort()
  await rejected
})

test('a cold protected read waits for cookie restoration while public login, cancellation and logout remain independent', async () => {
  for (const outcome of ['restored', 'superseded', 'unavailable']) {
    const requests = []
    const client = setup({ token: null, get: request => {
      requests.push([new URL(request.url).pathname, request.headers.get('authorization')])
      return new Response('{}')
    } })
    const restore = client.refreshAccessToken()
    await client.entered.promise
    const read = client.api.get('/chat/status')
    const accounts = client.api.get('/auth/users')
    const controller = new AbortController()
    const cancelled = client.api.get('/documents', { signal: controller.signal })
    const interrupted = assert.rejects(cancelled, error => client.isCancelledRequest(error))
    await client.api.get('/auth/registration-status')
    controller.abort()
    await interrupted
    assert.deepEqual(requests, [['/api/auth/registration-status', null]])
    if (outcome === 'superseded') {
      client.saveAccessToken('another-account')
      client.response.resolve(new Response('{"access_token":"restored"}'))
      await Promise.all([restore, read, accounts].map(result => assert.rejects(result, client.SupersededSessionError)))
      assert.equal(requests.length, 1)
    } else {
      if (outcome === 'restored') {
        client.response.resolve(new Response('{"access_token":"restored"}'))
        await restore
      } else {
        const outage = new Error('Synthetic outage')
        client.response.reject(outage)
        await assert.rejects(restore, error => error.cause === outage)
      }
      await Promise.all([read, accounts])
      const expected = outcome === 'restored' ? 'Bearer restored' : null
      assert.deepEqual(requests.slice(1).sort(), [['/api/auth/users', expected], ['/api/chat/status', expected]])
    }
  }
})

test('a late response from the previous session is rejected', async () => {
  const client = setup()
  const pending = client.workbench.analyze('dispatcher', 'synthetic-run', 'fr')
  const rejected = assert.rejects(pending, error => error instanceof client.SupersededSessionError)
  await client.entered.promise
  client.invalidateSessionRequests()
  client.response.resolve(new Response('{}', { headers: { 'Content-Type': 'application/json' } }))
  await rejected
})
