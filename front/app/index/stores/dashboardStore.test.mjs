import assert from 'node:assert/strict'
import test from 'node:test'
import * as vue from 'vue'
import * as pinia from 'pinia'
import { loadTypescript, deferred } from '../../../test-support/load-typescript.mjs'
import { sessionStoreScope } from '../../../test-support/session-store.mjs'

function setup(t) {
  const auth = vue.reactive({ isAuthenticated: true, user: { id: 1 } })
  const authorize = vue.reactive({ activeRole: { id: 1 } })
  const access = vue.reactive({ privileges: ['DASHBOARD_ACCESS'] })
  const window = new EventTarget()
  let session = 'first'
  const requests = []
  const { useDashboardStore } = loadTypescript(new URL('./dashboardStore.ts', import.meta.url), {
    vue, pinia,
    '@/core/api': { AUTH_TOKEN_CHANGED_EVENT: 'token', sessionGeneration: () => session },
    '@/core/util/facade': sessionStoreScope(window, () => session),
    '@/core/user': { useAuthStore: () => auth },
    '@/core/authorize': { useAuthorizeStore: () => authorize, usePrivilegeStore: () => access,
      privileges: { DASHBOARD_ACCESS: 'DASHBOARD_ACCESS', WORK_EDIT: 'WORK_EDIT' } },
    '../services/dashboardService': { dashboardService: { getDashboard(month, signal) {
      const response = deferred(); requests.push({ month, signal, ...response }); return response.promise
    } } },
  }, { window })
  const store = useDashboardStore(pinia.createPinia())
  t.after(() => store.$dispose())
  return { store, auth, authorize, access, requests,
    switchSession() { session = 'second'; window.dispatchEvent(new Event('token')) } }
}
const payload = (month, work_items = 1) => ({ month, totals: { work_items }, available_months: [month], agents: [], daily_usage: [] })

async function finish(state, index, work_items = 1) {
  state.requests[index].resolve(payload(state.requests[index].month, work_items))
  await vue.nextTick()
}

test('dashboard consumers share requests and reuse a visited month; refresh reads fresh data', async t => {
  const s = setup(t)
  const first = s.store.selectMonth('2026-07')
  const second = s.store.selectMonth('2026-07')
  assert.equal(s.requests.length, 1)
  assert.equal(s.store.loading, true)
  await finish(s, 0)
  await Promise.all([first, second])
  const august = s.store.selectMonth('2026-08'); await finish(s, 1); await august
  await s.store.selectMonth('2026-07')
  assert.equal(s.requests.length, 2)
  assert.equal(s.store.data.month, '2026-07')
  assert.ok(s.store.availableMonths.includes(s.store.selectedMonth))
  const refresh = s.store.fetchDashboard(); await finish(s, 2, 9); await refresh
  assert.equal(s.store.data.totals.work_items, 9)
})

test('a refresh invalidates older reads, including pending comparisons, without duplicating concurrent refreshes', async t => {
  const s = setup(t)
  const old = s.store.selectMonth('2026-07')
  const comparison = s.store.selectMonth('2026-08')
  const fresh = s.store.fetchDashboard('2026-07')
  const same = s.store.fetchDashboard('2026-07')
  assert.equal(s.requests.length, 3)
  assert.equal(s.requests[0].signal.aborted, true)
  assert.equal(s.requests[1].signal.aborted, true)
  await finish(s, 2, 9)
  await Promise.all([fresh, same])
  await finish(s, 0)
  await finish(s, 1)
  await Promise.all([old, comparison])
  assert.equal(s.store.data.totals.work_items, 9)
  assert.deepEqual(s.store.availableMonths, ['2026-07'])
  const revisit = s.store.selectMonth('2026-08')
  assert.equal(s.requests.length, 4)
  await finish(s, 3, 10)
  await revisit
  assert.equal(s.store.data.totals.work_items, 10)
})

test('dashboard cache expires and evicts the least recently visited month', async t => {
  const s = setup(t)
  const now = Date.now()
  t.mock.method(Date, 'now', () => now)
  for (let month = 1; month <= 7; month++) {
    const request = s.store.selectMonth(`2026-0${month}`); await finish(s, month - 1); await request
  }
  await s.store.selectMonth('2026-02')
  assert.equal(s.requests.length, 7)
  const evicted = s.store.selectMonth('2026-01'); await finish(s, 7); await evicted
  t.mock.method(Date, 'now', () => now + 30_001)
  const expired = s.store.selectMonth('2026-01'); await finish(s, 8); await expired
  assert.equal(s.requests.length, 9)
})

test('a denied dashboard read removes all monthly snapshots and allows a new authorized read', async t => {
  const s = setup(t)
  const first = s.store.selectMonth('2026-07'); await finish(s, 0); await first
  const next = s.store.selectMonth('2026-08')
  s.requests[1].reject({ isAxiosError: true, response: { status: 403 } })
  await next
  assert.equal(s.store.error.response.status, 403)
  assert.equal(s.store.data, null)
  assert.deepEqual(s.store.availableMonths, [])
  const retry = s.store.selectMonth('2026-07')
  assert.equal(s.requests.length, 3)
  await finish(s, 2, 8); await retry
  assert.equal(s.store.data.totals.work_items, 8)
  assert.equal(s.store.error, null)
})

test('late month responses and errors cannot overwrite the current selection, including A-B-A', async t => {
  const s = setup(t)
  const a = s.store.selectMonth('2026-07')
  const b = s.store.selectMonth('2026-08')
  const again = s.store.selectMonth('2026-07')
  assert.equal(s.requests.length, 2)
  await finish(s, 0); await Promise.all([a, again])
  s.requests[1].reject(new Error('old month')); await b
  assert.equal(s.store.data.month, '2026-07')
  assert.equal(s.store.error, null)
  assert.equal(s.store.loading, false)
  const c = s.store.selectMonth('2026-09')
  assert.equal(s.store.data, null, 'the previous month must not appear under the new selection')
  s.requests[2].reject(new Error('offline')); await c
  assert.equal(s.store.error.message, 'offline')
  const retry = s.store.selectMonth('2026-09'); await finish(s, 3); await retry
  assert.equal(s.store.error, null)
})

for (const change of ['session', 'role', 'privileges', 'logout', 'dispose']) {
  test(`dashboard invalidates cached and pending responses after ${change}`, async t => {
    const s = setup(t)
    const initial = s.store.selectMonth('2026-06'); await finish(s, 0); await initial
    const old = s.store.selectMonth('2026-07')
    if (change === 'session') s.switchSession()
    if (change === 'role') s.authorize.activeRole = { id: 2 }
    if (change === 'privileges') s.access.privileges = []
    if (change === 'logout') s.auth.isAuthenticated = false
    if (change === 'dispose') s.store.$dispose()
    assert.equal(s.store.data, null)
    assert.equal(s.requests[1].signal.aborted, true)
    await finish(s, 1, 999); await old
    assert.equal(s.store.data, null, 'old account data must not reappear')
    if (change === 'session' || change === 'role') {
      await finish(s, 2, 2)
      assert.equal(s.store.data.totals.work_items, 2)
      const revisit = s.store.selectMonth('2026-06'); await finish(s, 3, 3); await revisit
      assert.equal(s.store.data.totals.work_items, 3)
    } else {
      assert.equal(s.requests.length, 2)
    }
  })
}
