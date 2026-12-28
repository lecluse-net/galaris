import assert from 'node:assert/strict'
import test from 'node:test'
import { loadTypescript } from '../../../test-support/load-typescript.mjs'

const id = '1c678955-ba62-41dc-80cf-efd2ad6f1c79'
const row = { id, label: 'Synthetic historical Work', revision: 2, source_work_id: id }
const activity = { work_id: id, source_work_id: id, live: null,
  startup_timing: { work_id: id, queue_wait_upper_bound_seconds: 5 } }

test('work commands request the UI language and isolate missing model errors from other conflicts', async () => {
  const calls = []
  const { workService, workModelError } = loadTypescript(new URL('./workService.ts', import.meta.url), {
    '@/core/i18n': { i18n: { global: { locale: { value: 'fr' } } } },
    '@/core/api': {
      api: { async post(url, body, options) { calls.push(options.headers['Accept-Language']); return { data: row } } },
      apiResponseDetail: error => error.response.data.detail,
    },
  })
  await workService.run(id)
  await workService.resume(id)
  await workService.retry(id, row.revision)
  assert.deepEqual(calls, ['fr', 'fr', 'fr'])
  const error = { response: { status: 409, data: { code: 'work_model_unconfigured', detail: 'Synthetic setting' } } }
  assert.equal(workModelError(error), 'Synthetic setting')
  error.response.status = 403
  assert.equal(workModelError(error), null)
  error.response.status = 409
  error.response.data.code = 'other_conflict'
  assert.equal(workModelError(error), null)
})

test('Work reopens earlier records and their attempts through the canonical API', async () => {
  const calls = []
  const { workService } = loadTypescript(new URL('./workService.ts', import.meta.url), {
    '@/core/i18n': { i18n: {} },
    '@/core/api': { api: {
      async get(url) {
        calls.push(['GET', url])
        if (url.endsWith('/budget')) return { data: { scope: 'work_tree', recorded_tokens: 10 } }
        return { data: url.startsWith('/work/recent?') ? { items: [row], total: 1, summary: {} } : row }
      },
      async post(url, body) {
        calls.push(['POST', url, body])
        return { data: [activity] }
      },
      async delete(url) { calls.push(['DELETE', url]) },
    } },
  })
  const page = await workService.getRecent(0, 50)
  assert.equal(page.items[0].id, id)
  assert.equal(page.items[0].source_work_id, id)
  const work = await workService.getFull(page.items[0].id)
  assert.equal(work.revision, 2)
  assert.deepEqual(await workService.getActivity([work.id]), [activity])
  assert.deepEqual(await workService.getBudget(work.id), { scope: 'work_tree', recorded_tokens: 10 })
  await workService.cleanup()
  assert.deepEqual(calls, [
    ['GET', '/work/recent?skip=0&limit=50'], ['GET', `/work/${id}/full`],
    ['POST', '/work/activity', { work_ids: [id] }],
    ['GET', `/work/${id}/budget`], ['DELETE', '/work/cleanup'],
  ])
})
