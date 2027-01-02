import assert from 'node:assert/strict'
import test from 'node:test'
import * as vue from 'vue'
import { deferred, loadTypescript } from '../../test-support/load-typescript.mjs'
import { sessionReadCache } from '../../test-support/session-read-cache.mjs'

test('connection labels and parameter editors share only in-flight mail approvers in the same session', async () => {
  const window = new EventTarget()
  let generation = 'first', delay = false
  const late = deferred(), requests = []
  const api = { get(path, options) {
    assert.equal(path, '/mail/approvers')
    requests.push(options?.signal)
    if (delay) return late.promise
    return Promise.resolve({ data: requests.length === 1 ? [
      { id: 8, label: 'Synthetic reviewer', email: 'reviewer@example.test' },
    ] : [] })
  } }
  const { mailService } = loadTypescript(new URL('../../app/connection/services/mailService.ts', import.meta.url), {
    '@/core/api': { __esModule: true, default: api, sessionGeneration: () => generation, AUTH_TOKEN_CHANGED_EVENT: 'auth' },
    '@/core/util/facade': sessionReadCache(window),
  })
  const { loadUserOptions } = loadTypescript(new URL('../serviceParameterChoices.ts', import.meta.url), {
    '@/app/connection': { mailService },
  })
  const [list, form, choices] = await Promise.all([
    mailService.listApprovers(), mailService.listApprovers(), loadUserOptions(),
  ])
  assert.equal(requests.length, 1)
  list.data[0].label = 'Changed locally'
  assert.equal(form.data[0].label, 'Synthetic reviewer')
  assert.deepEqual(choices, [{ value: '8', label: 'Synthetic reviewer · reviewer@example.test' }])

  delay = true
  const previous = loadUserOptions()
  await Promise.resolve()
  assert.equal(requests.length, 2)
  generation = 'second'
  window.dispatchEvent(new Event('auth'))
  delay = false
  late.resolve({ data: form.data })
  await assert.rejects(previous, { name: 'AbortError' })
  assert.equal(requests[1].aborted, true)
  assert.deepEqual(await loadUserOptions(), [])
  assert.equal(requests.length, 3)
})

test('leaving a connection form keeps other readers active and revoking access cancels the last reader', async () => {
  const window = new EventTarget()
  const access = vue.reactive({
    privileges: ['CONNECTION_EDIT'],
    hasAnyPrivilege: codes => codes.some(code => access.privileges.includes(code)),
  })
  const requests = [], errors = []
  const api = { get(_path, { signal }) {
    const response = deferred()
    requests.push({ signal, response })
    return response.promise
  } }
  const { mailService } = loadTypescript(new URL('../../app/connection/services/mailService.ts', import.meta.url), {
    '@/core/api': { __esModule: true, default: api, sessionGeneration: () => 'current', AUTH_TOKEN_CHANGED_EVENT: 'auth' },
    '@/core/util/facade': sessionReadCache(window),
  })
  const { useMailApprovers } = loadTypescript(new URL('../../app/connection/useMailApprovers.ts', import.meta.url), {
    vue,
    './services/mailService': { mailService },
    '@/core/authorize': { privileges: { CONNECTION_EDIT: 'CONNECTION_EDIT' }, usePrivilegeStore: () => access },
  })
  const scope = vue.effectScope()
  const formOpen = vue.ref(true)
  const labels = users => users.map(user => user.label)
  const [list, form] = scope.run(() => [
    useMailApprovers(() => true, labels, error => errors.push(error)),
    useMailApprovers(() => formOpen.value, labels, error => errors.push(error)),
  ])
  const settle = () => new Promise(resolve => setImmediate(resolve))
  await settle()
  formOpen.value = false
  await settle()
  assert.equal(requests.length, 1)
  assert.equal(requests[0].signal.aborted, false)
  requests[0].response.resolve({ data: [{ id: 8, label: 'First reviewer' }] })
  await settle()
  assert.deepEqual(list.choices.value, ['First reviewer'])
  assert.deepEqual(form.choices.value, [])
  formOpen.value = true
  await settle()
  access.privileges = []
  await settle()
  assert.equal(requests[1].signal.aborted, true)
  requests[1].response.resolve({ data: [{ id: 8, label: 'Old reviewer' }] })
  await settle()
  assert.deepEqual(list.choices.value, [])
  assert.deepEqual(form.choices.value, [])
  assert.equal(form.loading.value, false)
  access.privileges = ['CONNECTION_EDIT']
  await settle()
  assert.equal(requests.length, 3)
  window.dispatchEvent(new CustomEvent('auth', { detail: null }))
  await settle()
  assert.equal(requests[2].signal.aborted, true)
  assert.equal(form.loading.value, false)
  assert.deepEqual(errors, [])
  scope.stop()
})
