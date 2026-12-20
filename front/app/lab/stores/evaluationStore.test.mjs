import assert from 'node:assert/strict'
import test from 'node:test'
import * as pinia from 'pinia'
import { deferred, loadTypescript } from '../../../test-support/load-typescript.mjs'
import { sessionReadCache } from '../../../test-support/session-read-cache.mjs'
import { sessionStoreScope } from '../../../test-support/session-store.mjs'

const settle = () => new Promise(resolve => setImmediate(resolve))

function setup(t) {
  const window = new EventTarget()
  const reads = []
  const sessionGeneration = () => 'synthetic'
  function request(path, options) {
    const response = deferred()
    reads.push({ ...response, path, signal: options?.signal })
    return response.promise
  }
  const api = { get: request, post: request }
  const scope = { ...sessionStoreScope(window, sessionGeneration), ...sessionReadCache(window) }
  const dependencies = {
    pinia, '@/core/api': { __esModule: true, default: api, sessionGeneration }, '@/core/util/facade': scope,
  }
  const { useEvaluationStore } = loadTypescript(new URL('./evaluationStore.ts', import.meta.url), {
    ...dependencies,
    '../services/evaluationService': loadTypescript(new URL('../services/evaluationService.ts', import.meta.url), dependencies),
    '../services/labWorkbenchService': loadTypescript(new URL('../services/labWorkbenchService.ts', import.meta.url), dependencies),
  })
  const store = useEvaluationStore(pinia.createPinia())
  t.after(() => store.$dispose())
  return { store, reads, ...scope }
}

test('model changes refresh the open Lab once and defer closed Lab reads until reopening', async t => {
  const { store, reads, invalidateSessionReads, retainStoreCatalogue } = setup(t)
  const work = retainStoreCatalogue(store, 'config'), benchmarks = retainStoreCatalogue(store, 'config')
  const first = Promise.all([store.loadConfig(), store.loadConfig()])
  await settle()
  assert.equal(reads.length, 1)
  reads[0].resolve({ data: { lab_llm_id: 1 } })
  await first
  work()
  invalidateSessionReads('llm-options')
  await settle()
  assert.equal(reads.length, 2)
  reads[1].resolve({ data: { lab_llm_id: 2 } })
  await settle()
  assert.equal(store.config.lab_llm_id, 2)
  benchmarks()
  invalidateSessionReads('llm-options')
  await settle()
  assert.equal(reads.length, 2, 'An unused Lab must not query the server on a model edit')
  assert.equal(store.config, null)
  const release = retainStoreCatalogue(store, 'config')
  const reopened = store.loadConfig()
  await settle()
  assert.equal(reads.length, 3)
  reads[2].resolve({ data: { lab_llm_id: 3 } })
  await reopened
  assert.equal(store.config.lab_llm_id, 3)
  release()
})

test('a change of Lab privileges drops protected data and rejects old role responses', async t => {
  const { store, reads, invalidateSessionReads } = setup(t)
  const descriptors = store.loadDescriptors()
  await settle()
  reads[0].resolve({ data: [{ key: 'planner' }] })
  await descriptors
  const first = store.loadAll()
  await settle()
  const config = reads.find(read => read.path === '/evaluation/config')
  const work = reads.find(read => read.path === '/evaluation/work')
  invalidateSessionReads('privileges')
  config.resolve({ data: { lab_llm_id: 8 } })
  work.resolve({ data: [{ work_id: 'old-work' }] })
  await settle()
  assert.deepEqual(reads.map(read => read.path).sort(), ['/evaluation/config', '/evaluation/mechanisms', '/evaluation/work'])
  await first
  assert.equal(config.signal.aborted, true)
  assert.equal(store.config, null)
  assert.deepEqual(store.descriptors, [])
  assert.deepEqual(store.work_items, [])
  assert.equal(store.selectedWorkId, null)
  assert.equal(store.loading, false)
  const retry = Promise.all([store.loadConfig(), store.loadDescriptors()])
  await settle()
  assert.equal(reads.length, 5)
  reads[3].resolve({ data: { lab_llm_id: 9 } })
  reads[4].resolve({ data: [{ key: 'dispatcher' }] })
  await retry
  assert.equal(store.config.lab_llm_id, 9)
  assert.equal(store.descriptors[0].key, 'dispatcher')
})

test('a submitted Lab analysis completes without rewriting another role’s work or progress', async t => {
  const { store, reads, invalidateSessionReads } = setup(t)
  const old = store.analyzeWork('previous', 'en', '')
  const history = store.loadDiagnoses('previous')
  const candidates = store.loadCandidates()
  invalidateSessionReads('privileges')
  const latest = store.analyzeWork('current', 'en', '')
  reads[0].resolve({ data: { id: 'previous-result' } })
  reads[1].resolve({ data: [{ id: 'previous-history' }] })
  reads[2].resolve({ data: [{ work_id: 'previous' }] })
  assert.equal((await old).id, 'previous-result')
  await Promise.all([history, candidates])
  assert.equal(store.analyzingWorkId, 'current')
  assert.equal(store.selectedDiagnosisId, null)
  assert.deepEqual(store.diagnoses, {})
  assert.deepEqual(store.candidates, [])
  reads[3].resolve({ data: { id: 'current-result' } })
  await latest
  assert.equal(store.selectedDiagnosisId, 'current-result')
  assert.equal(store.analyzingWorkId, null)
})
