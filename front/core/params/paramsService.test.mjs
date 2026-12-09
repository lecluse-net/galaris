import assert from 'node:assert/strict'
import test from 'node:test'
import { loadTypescript } from '../../test-support/load-typescript.mjs'


function fixture(reply, status = 200) {
  const requests = []
  const service = loadTypescript(new URL('./services/paramsService.ts', import.meta.url), {
    '@/core/api': { __esModule: true, default: {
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
  }).paramsService
  return { service, requests }
}

test('Work preferences retain labels and prompt metadata through read then save', async () => {
  const prompt = { default_value: 'Reference prompt', default_changed: true, customized: true }
  const { service, requests } = fixture([
    { name: 'ai.work-objective-system-prompt', value: 'Custom prompt', prompt },
    { name: 'WORK_ROOT_RESERVE_TOKENS', value: '4000' },
    { name: 'WORK_VENDOR_OPTION', value: 'keep name' },
  ])
  const response = await service.getParamsList()
  assert.deepEqual(response.data.params.map(({ name }) => name), [
    'ai.work-objective-system-prompt', 'WORK_ROOT_RESERVE_TOKENS', 'WORK_VENDOR_OPTION',
  ])
  assert.deepEqual(response.data.params[0].prompt, prompt)
  const payload = { value: null, prompt_action: 'keep_custom' }
  const saved = await service.updateParam(response.data.params[0].name, payload)
  assert.deepEqual(requests, [{ url: '/params' }, { url: '/params/ai.work-objective-system-prompt', payload }])
  assert.equal(saved.data.name, response.data.params[0].name)
  assert.deepEqual(saved.data.prompt, prompt)
})

test('a refusal when saving a Work preference reaches the caller unchanged', async () => {
  const { service, requests } = fixture([], 403)
  const payload = { value: '4000' }
  await assert.rejects(service.updateParam('WORK_ROOT_RESERVE_TOKENS', payload), { status: 403 })
  assert.deepEqual(requests, [{ url: '/params/WORK_ROOT_RESERVE_TOKENS', payload }])
})
