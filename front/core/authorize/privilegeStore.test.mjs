import assert from 'node:assert/strict'
import test from 'node:test'
import * as vue from 'vue'
import * as pinia from 'pinia'
import { loadTypescript, deferred } from '../../test-support/load-typescript.mjs'
import { sessionReadCache } from '../../test-support/session-read-cache.mjs'

function setup() {
  const auth = vue.reactive({ isAuthenticated: true, user: { id: 1 } })
  const authorize = vue.reactive({ activeRole: { id: 1 } })
  const requests = []
  const notifications = []
  const cache = { ...sessionReadCache(), notifyPrivilegeChange: action => notifications.push(action) }
  const { usePrivilegeStore } = loadTypescript(new URL('./stores/privilegeStore.ts', import.meta.url), {
    vue, pinia,
    '@/core/util/facade': cache,
    '@/core/user/facade': { useAuthStore: () => auth },
    '@/core/authorize/stores/authorizeStore': { useAuthorizeStore: () => authorize },
    '@/core/authorize/services/privilege.service': { privilegeService: {
      getMyPrivileges() { const pending = deferred(); requests.push(pending); return pending.promise },
    } },
  })
  const store = usePrivilegeStore(pinia.createPinia())
  return { store, auth, authorize, requests, cache, notifications, close: () => store.$dispose() }
}

test('only a current privilege change invalidates authorized choices and peer checks never echo', async () => {
  const { store, requests, cache, notifications, close } = setup()
  const changes = []
  const readsOnGrant = []
  const stop = cache.onSessionReadInvalidation('privileges', (key, refreshed) => {
    changes.push({ key, view: refreshed?.('view'), edit: refreshed?.('edit'), run: refreshed?.('run') })
  })
  const stopPage = vue.watch(() => store.privileges.includes('run'), granted => {
    if (granted) readsOnGrant.push(changes.length)
  })
  try {
    const first = store.loadPrivileges()
    requests[0].resolve(['view', 'edit'])
    await first
    const unchanged = store.refreshPrivileges()
    requests[1].resolve(['edit', 'view'])
    await unchanged
    assert.deepEqual(changes, [])
    assert.deepEqual(notifications, [])
    const changed = store.refreshPrivileges()
    requests[2].resolve(['view', 'run'])
    await changed
    assert.deepEqual(changes, [{ key: undefined, view: 'retained', edit: 'revoked', run: undefined }])
    assert.deepEqual(readsOnGrant, [1], 'a newly mounted page must never read the previous authorized snapshot')
    assert.deepEqual(notifications, ['recheck'])

    cache.invalidateSessionReads('peer-privileges')
    const recheck = store.loadPrivileges()
    assert.equal(requests.length, 4)
    requests[3].resolve(['view'])
    await recheck
    assert.equal(changes.at(-1).run, 'revoked')
    assert.deepEqual(notifications, ['recheck'])

    cache.invalidateSessionReads('peer-privileges')
    const failed = store.loadPrivileges()
    requests[4].reject(new Error('Network Error'))
    await failed
    assert.equal(store.hasPrivilege('view'), false)
    assert.equal(changes.at(-1).view, undefined)
    assert.deepEqual(notifications, ['recheck'])
  } finally { stopPage(); stop(); close() }
})

test('a renewed token invalidates authorized choices only when the role changes, including loss of role', async () => {
  const { store, auth, authorize, requests, cache, close } = setup()
  const invalidations = []
  const stop = cache.onSessionReadInvalidation('privileges', (_, refreshed) => {
    assert.equal(refreshed, undefined, 'a new role cannot renew reads of the old one')
    invalidations.push([...store.privileges])
  })
  try {
    auth.token = 'first'
    store.init()
    requests[0].resolve(['agent.view'])
    await vue.nextTick()
    auth.token = 'renewed'
    authorize.activeRole = { id: 1 }
    await vue.nextTick()
    assert.equal(requests.length, 1)
    assert.deepEqual(invalidations, [])

    for (const [index, role] of [null, { id: 2 }, { id: 3 }].entries()) {
      auth.token = `renewed-${index}`
      authorize.activeRole = role
      await vue.nextTick()
      assert.equal(invalidations.length, index + 1, 'drop old catalogues before the privilege response')
      assert.deepEqual(invalidations[index], ['user'])
      requests[index + 1].resolve(role ? ['agent.view'] : [])
      await vue.nextTick()
      assert.equal(store.hasPrivilege('agent.view'), role !== null)
    }
    assert.equal(invalidations.length, 3)
  } finally { stop(); close() }
})

test('concurrent consumers wait for the same privilege response', async () => {
  const state = setup()
  try {
    const first = state.store.loadPrivileges()
    let secondFinished = false
    const second = state.store.loadPrivileges().then(() => { secondFinished = true })
    await new Promise(resolve => setImmediate(resolve))
    assert.equal(secondFinished, false, 'page must wait until permissions are available')
    assert.equal(state.requests.length, 1)
    state.requests[0].resolve(['agent.view'])
    await Promise.all([first, second])
    assert.equal(state.store.hasPrivilege('agent.view'), true)
  } finally { state.close() }
})

test('a synchronous catalogue reader cannot restart a privilege read halfway through reset', async () => {
  const { store, requests, close } = setup()
  const first = store.loadPrivileges()
  requests[0].resolve(['view'])
  await first
  const stop = vue.watchSyncEffect(() => {
    const granted = store.hasPrivilege('view')
    return store.loaded && granted
  })
  try {
    const pending = store.refreshPrivileges()
    assert.equal(requests.length, 2)
    assert.equal(store.loading, true, 'a draft must wait for the replacement privileges')
    assert.equal(store.hasPrivilege('view'), false)
    requests[1].resolve(['view'])
    await pending
    assert.equal(store.hasPrivilege('view'), true)
    assert.equal(store.loading, false)
    store.clearPrivileges()
    assert.equal(requests.length, 2, 'clearing privileges alone must not trigger another read')
  } finally { stop(); close() }
})

for (const timing of ['pending', 'completed']) test(`initialization reuses a ${timing} lazy privilege read for the same account and token`, async () => {
  const state = setup()
  try {
    state.auth.token = 'synthetic-token'
    state.authorize.activeRole = null
    state.store.hasPrivilege('agent.view')
    assert.equal(state.requests.length, 1)
    if (timing === 'completed') {
      state.requests[0].resolve(['agent.view'])
      await vue.nextTick()
    }
    // The application decodes the role after restoring the session.
    state.authorize.activeRole = { id: 1 }
    state.store.init()
    assert.equal(state.requests.length, 1)
    state.requests[0].resolve(['agent.view'])
    await vue.nextTick()
    assert.equal(state.store.hasPrivilege('agent.view'), true)
  } finally { state.close() }
})

test('initialization discards a lazy privilege read made with an older token', async () => {
  const state = setup()
  try {
    state.auth.token = 'former-token'
    state.store.hasPrivilege('agent.delete')
    state.auth.token = 'replacement-token'
    state.store.init()
    assert.equal(state.requests.length, 2)
    state.requests[1].resolve([])
    state.requests[0].resolve(['agent.delete'])
    await vue.nextTick()
    assert.equal(state.store.loaded, true)
    assert.equal(state.store.hasPrivilege('agent.delete'), false)
  } finally { state.close() }
})

test('a role change during loading starts its own request and ignores the old response', async () => {
  const state = setup()
  try {
    state.store.init()
    state.authorize.activeRole = { id: 2 }
    await vue.nextTick()
    assert.equal(state.requests.length, 2)
    state.requests[1].resolve(['memory.view'])
    await state.store.loadPrivileges()
    state.requests[0].resolve(['agent.delete'])
    await vue.nextTick()
    assert.equal(state.store.hasPrivilege('memory.view'), true)
    assert.equal(state.store.hasPrivilege('agent.delete'), false)
  } finally { state.close() }
})

test('a failed privilege request cannot cause a render-driven request storm; explicit refresh recovers', async () => {
  const state = setup()
  const invalidations = []
  const unsubscribe = state.cache.onSessionReadInvalidation('privileges', (_, refreshed) => {
    invalidations.push(Boolean(refreshed))
  })
  let stop
  try {
    stop = vue.watchEffect(() => state.store.hasPrivilege('agent.view'))
    state.requests[0].reject(new Error('Network Error'))
    await new Promise(resolve => setImmediate(resolve))
    assert.equal(state.requests.length, 1, 'rendering denied controls must not retry the request')
    const retry = state.store.refreshPrivileges()
    state.requests[1].resolve(['agent.view'])
    await retry
    assert.equal(state.store.hasPrivilege('agent.view'), true)
    const failed = state.store.refreshPrivileges()
    state.requests[2].reject(new Error('Network Error'))
    await failed
    assert.equal(state.store.hasPrivilege('agent.view'), false)
    assert.equal(invalidations.at(-1), false, 'an unsuccessful refresh must purge private reads without renewing them')
    assert.deepEqual(state.notifications, ['recheck', 'clear'])
  } finally { unsubscribe(); stop?.(); state.close() }
})

test('logout discards an outstanding privilege response', async () => {
  const state = setup()
  try {
    state.store.init()
    state.auth.isAuthenticated = false
    state.auth.user = null
    await vue.nextTick()
    state.requests[0].resolve(['agent.delete'])
    await new Promise(resolve => setImmediate(resolve))
    assert.equal(state.store.hasPrivilege('agent.delete'), false)
    assert.deepEqual([...state.store.privileges], ['guest'])
  } finally { state.close() }
})
