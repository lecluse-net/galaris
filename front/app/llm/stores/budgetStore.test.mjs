import assert from 'node:assert/strict'
import test from 'node:test'
import * as vue from 'vue'
import * as pinia from 'pinia'
import { startVisiblePolling } from '../../../core/util/visiblePolling.ts'
import { deferred, loadTypescript } from '../../../test-support/load-typescript.mjs'
import { sessionStoreScope } from '../../../test-support/session-store.mjs'

function setup(t) {
  t.mock.timers.enable({ apis: ['setTimeout'] })
  const window = new EventTarget()
  const document = Object.assign(new EventTarget(), { hidden: false })
  const auth = vue.reactive({ isAuthenticated: true, user: { id: 1 } })
  const access = vue.reactive({ privileges: ['LLM_BUDGET_ADMIN'] })
  let generation = 'first'
  const reads = []
  const api = { get(path, { signal }) {
    assert.equal(path, '/llm-budget/me')
    const request = deferred()
    reads.push({ ...request, signal })
    return request.promise
  } }
  const service = loadTypescript(new URL('../services/budgetService.ts', import.meta.url), { '@/core/api': { api } })
  const { useBudgetStore } = loadTypescript(new URL('./budgetStore.ts', import.meta.url), {
    vue, pinia,
    '@/core/api': { AUTH_TOKEN_CHANGED_EVENT: 'token', sessionGeneration: () => generation },
    '@/core/user/facade': { useAuthStore: () => auth },
    '@/core/authorize': { usePrivilegeStore: () => access,
      privileges: { LLM_BUDGET_ADMIN: 'LLM_BUDGET_ADMIN', LLM_BUDGET_EDIT_OWN: 'LLM_BUDGET_EDIT_OWN' } },
    '@/core/util/facade': { ...sessionStoreScope(), startVisiblePolling: (fn, ms) => startVisiblePolling(fn, ms, document) },
    '../services/budgetService': service,
  }, { window })
  const store = useBudgetStore(pinia.createPinia())
  t.after(() => store.$dispose())
  return { store, reads, auth, access,
    toggle(hidden) { document.hidden = hidden; document.dispatchEvent(new Event('visibilitychange')) },
    token(next) { generation = next; window.dispatchEvent(new Event('token')) },
  }
}

async function respond(request, spent, user = 1) {
  request.resolve({ data: { account: { user_id: user, envelopes: [{ spent }] } } })
  await new Promise(resolve => setImmediate(resolve))
}

test('budget readers share one visible refresh cycle and release the account with the last view', async t => {
  const { store, reads, toggle } = setup(t)
  const sidebar = store.subscribe('sidebar')
  const page = store.subscribe('page')
  assert.equal(reads.length, 1)
  await respond(reads[0], '1')
  t.mock.timers.tick(30_000)
  assert.equal(reads.length, 2)
  page()
  assert.equal(reads[1].signal.aborted, false)
  await respond(reads[1], '2')
  assert.equal(store.overview.account.envelopes[0].spent, '2')
  toggle(true)
  t.mock.timers.tick(60_000)
  assert.equal(reads.length, 2)
  toggle(false)
  assert.equal(reads.length, 3)
  sidebar()
  assert.equal(reads[2].signal.aborted, true)
  await respond(reads[2], '3')
  t.mock.timers.tick(60_000)
  assert.equal(store.overview, undefined)
  assert.equal(reads.length, 3)
})

test('a budget write supersedes an older poll, errors allow retry and a denial drops the snapshot', async t => {
  const { store, reads } = setup(t)
  store.subscribe('page')
  const update = store.refresh(true)
  assert.equal(reads[0].signal.aborted, true)
  await respond(reads[1], '3')
  await update
  await respond(reads[0], '1')
  assert.equal(store.overview.account.envelopes[0].spent, '3')
  const offline = store.refresh()
  reads[2].reject(new Error('offline'))
  await offline
  assert.equal(store.failed, true)
  assert.equal(store.overview.account.envelopes[0].spent, '3')
  const retry = store.refresh()
  await respond(reads[3], '4')
  await retry
  assert.equal(store.failed, false)
  const denied = store.refresh()
  reads[4].reject({ isAxiosError: true, response: { status: 403 } })
  await denied
  assert.equal(store.overview, undefined)
  assert.equal(store.loading, false)
})

test('budget refresh isolates token renewal, role changes, session replacement and logout', async t => {
  const { store, reads, auth, access, token } = setup(t)
  store.subscribe('page')
  await respond(reads[0], '1')
  token('first')
  auth.user = { id: 1, language: 'fr' }
  assert.equal(reads.length, 1)
  access.privileges = []
  assert.equal(store.overview, undefined)
  token('second')
  assert.equal(reads[1].signal.aborted, true)
  await respond(reads[1], '9')
  assert.equal(store.overview, undefined)
  await respond(reads[2], '2')
  auth.user = { id: 2 }
  assert.equal(store.overview, undefined)
  auth.isAuthenticated = false
  await respond(reads[3], '3', 2)
  t.mock.timers.tick(30_000)
  assert.equal(store.overview, undefined)
  assert.equal(reads.length, 4)
})
