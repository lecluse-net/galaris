import assert from 'node:assert/strict'
import test from 'node:test'
import { loadTypescript } from '../../../test-support/load-typescript.mjs'
import { sessionReadCache } from '../../../test-support/session-read-cache.mjs'

function service(get, domain = 'agentService') {
  return loadTypescript(new URL('./agentService.ts', import.meta.url), {
    '@/core/api': { __esModule: true, default: { get } }, '@/core/util/facade': sessionReadCache(),
  })[domain]
}

for (const [domain, getter] of [['agentService', 'getAgents'], ['titleService', 'getTitles'], ['agentGroupService', 'getGroups']]) {
test(`${domain} receives every page, including the reference after 500`, async () => {
  const requests = []
  const agents = Array.from({ length: 501 }, (_, id) => ({ id }))
  const api = service(async (url, { params }) => {
    requests.push({ url, ...params })
    return { data: agents.slice(params.skip, params.skip + params.limit), status: 200 }
  }, domain)
  const result = await api[getter]()
  assert.deepEqual(result.data, agents)
  assert.deepEqual(requests.map(item => item.skip), [0, 500])
})

test(`${domain} does not silently return an incomplete catalogue after a later page fails`, async () => {
  const api = service(async (_url, { params }) => {
    if (params.skip) throw new Error('offline')
    return { data: Array.from({ length: 500 }, (_, id) => ({ id })) }
  }, domain)
  await assert.rejects(api[getter](), /offline/)
})
}
