import assert from 'node:assert/strict'
import test from 'node:test'
import { loadTypescript } from '../../../test-support/load-typescript.mjs'

const id = '1c678955-ba62-41dc-80cf-efd2ad6f1c79'

function client(usesNativeWork) {
  const calls = []
  const prefix = usesNativeWork ? '/work' : '/tasks'
  const row = { id, label: 'Synthetic historical Work', revision: 2,
    ...(usesNativeWork ? { source_work_id: id } : { source_task_id: id }) }
  const timing = { queue_wait_upper_bound_seconds: 5 }
  const activity = usesNativeWork
    ? { work_id: id, source_work_id: id, startup_timing: { work_id: id, ...timing } }
    : { task_id: id, source_task_id: id, live: null, startup_timing: { task_id: id, ...timing } }
  const { taskService } = loadTypescript(new URL('./taskService.ts', import.meta.url), {
    '@/core/api': { usesNativeWork, api: {
      async get(url) {
        calls.push(['GET', url])
        if (url.endsWith('/budget')) return { data: { scope: usesNativeWork ? 'work_tree' : 'task_tree', recorded_tokens: 10 } }
        return { data: url.startsWith(`${prefix}/recent?`) ? { items: [row], total: 1, summary: {} } : row }
      },
      async post(url, body) {
        calls.push(['POST', url, body])
        return { data: [activity] }
      },
      async delete(url) {
        calls.push(['DELETE', url])
      },
    } },
  })
  return { calls, taskService, prefix }
}

test('the same Work screen can reopen earlier records and their attempts in each backend mode', async () => {
  for (const native of [true, false]) {
    const { taskService, calls, prefix } = client(native)
    const page = await taskService.getRecent(0, 50)
    assert.equal(page.items[0].id, id)
    assert.equal(page.items[0].source_task_id, id)
    const work = await taskService.getFull(page.items[0].id)
    assert.equal(work.revision, 2)
    const [activity] = await taskService.getActivity([work.id])
    assert.deepEqual(activity, { task_id: id, source_task_id: id, ...(native ? { parent_task_id: undefined } : {}),
      live: null, startup_timing: { task_id: id, queue_wait_upper_bound_seconds: 5 } })
    assert.deepEqual(await taskService.getBudget(work.id), { scope: 'task_tree', recorded_tokens: 10 })
    await taskService.cleanup()
    assert.deepEqual(calls, [
      ['GET', `${prefix}/recent?skip=0&limit=50`], ['GET', `${prefix}/${id}/full`],
      ['POST', `${prefix}/activity`, native ? { work_ids: [id] } : { task_ids: [id] }],
      ['GET', `${prefix}/${id}/budget`], ['DELETE', `${prefix}/cleanup`],
    ])
  }
})
