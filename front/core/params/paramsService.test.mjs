import assert from 'node:assert/strict'
import test from 'node:test'
import { loadTypescript } from '../../test-support/load-typescript.mjs'

const generatedAccess = loadTypescript(new URL('./generatedAccess.ts', import.meta.url), {})

function fixture(usesNativeWork, reply, status = 200) {
  const requests = []
  const service = loadTypescript(new URL('./services/paramsService.ts', import.meta.url), {
    '@/core/api': { __esModule: true, usesNativeWork, default: {
      async get(url) {
        requests.push({ url })
        return { status, data: { params: reply } }
      },
      async put(url, payload) {
        requests.push({ url, payload })
        if (status !== 200) throw Object.assign(new Error('Forbidden'), { status })
        return { status, data: reply[0] }
      },
    } },
    '../generatedAccess': generatedAccess,
  }).paramsService
  return { service, requests }
}

test('Rust Work preferences retain labels and prompt metadata through read then save', async () => {
  const prompt = { default_value: 'Reference prompt', default_changed: true, customized: true }
  const { service, requests } = fixture(true, [
    { name: 'ai.work-objective-system-prompt', value: 'Custom prompt', prompt },
    { name: 'WORK_ROOT_RESERVE_TOKENS', value: '4000' },
    { name: 'WORK_VENDOR_OPTION', value: 'keep name' },
  ])
  const response = await service.getParamsList()
  assert.deepEqual(response.data.params.map(({ name }) => name), [
    'ai.task-objective-system-prompt', 'TASK_ROOT_RESERVE_TOKENS', 'WORK_VENDOR_OPTION',
  ])
  assert.deepEqual(response.data.params[0].prompt, prompt)
  const payload = { value: null, prompt_action: 'keep_custom' }
  const saved = await service.updateParam(response.data.params[0].name, payload)
  assert.deepEqual(requests, [{ url: '/params' }, { url: '/params/ai.work-objective-system-prompt', payload }])
  assert.equal(saved.data.name, response.data.params[0].name)
  assert.deepEqual(saved.data.prompt, prompt)
})

test('Work aliases stay off Python, and the native service preserves a privilege refusal', async () => {
  const data = [{ name: 'TASK_ROOT_RESERVE_TOKENS', value: '4000' }]
  const legacy = fixture(false, data)
  const payload = { value: '4000' }
  assert.deepEqual((await legacy.service.getParamsList()).data.params, data)
  await legacy.service.updateParam('TASK_ROOT_RESERVE_TOKENS', payload)
  assert.equal(legacy.requests[1].url, '/params/TASK_ROOT_RESERVE_TOKENS')
  const native = fixture(true, data, 403)
  await assert.rejects(native.service.updateParam('TASK_ROOT_RESERVE_TOKENS', payload), { status: 403 })
  assert.equal(native.requests[0].url, '/params/WORK_ROOT_RESERVE_TOKENS')
})
