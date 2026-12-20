import assert from 'node:assert/strict'
import test from 'node:test'
import { setImmediate } from 'node:timers/promises'
import * as vue from 'vue'
import * as pinia from 'pinia'
import { loadTypescript, deferred } from '../../test-support/load-typescript.mjs'

function setup({ deferProfile = false } = {}) {
  const previous = { window: globalThis.window, localStorage: globalThis.localStorage }
  const storage = new Map()
  globalThis.localStorage = { getItem: key => storage.get(key) ?? null, setItem: (key, value) => storage.set(key, value), removeItem: key => storage.delete(key) }
  globalThis.window = new EventTarget()
  let generation = 'initial'
  const requests = []
  const logins = []
  const localeLoads = []
  const profileWrites = []
  const profileResponses = []
  const authService = {
    async login() {
      generation = 'login-pending'
      const pending = deferred()
      logins.push(pending)
      const response = await pending.promise
      this.saveToken(response.access_token)
      return response
    },
    saveToken(token) {
      generation = `next-${token}`
      storage.set('access_token', token)
      window.dispatchEvent(new CustomEvent('token', { detail: token }))
    },
    getCurrentUser() { const pending = deferred(); requests.push(pending); return pending.promise },
    getToken: () => storage.get('access_token'),
    async updateProfile(value) {
      profileWrites.push(value)
      if (deferProfile) { const pending = deferred(); profileResponses.push(pending); return pending.promise }
      return { id: 1, ...value }
    },
  }
  const { useAuthStore } = loadTypescript(new URL('./stores/authStore.ts', import.meta.url), {
    vue, pinia,
    '../services/authService': { authService },
    '@/core/api': { sessionGeneration: () => generation, AUTH_TOKEN_CHANGED_EVENT: 'token', SupersededSessionError: class extends Error {} },
    '@/core/i18n': { applyUserLocale: async () => true,
      setLocale(locale, isCurrent) {
        const pending = deferred()
        localeLoads.push({ locale, pending })
        return pending.promise.then(() => isCurrent())
      },
      i18n: { global: { t: key => key } } },
  })
  const store = useAuthStore(pinia.createPinia())
  return { store, requests, logins, localeLoads, profileWrites, profileResponses, storage, sessionGeneration: () => generation, changeGeneration() { generation = 'changed' }, close() {
    store.$dispose(); globalThis.window = previous.window; globalThis.localStorage = previous.localStorage
  } }
}

function startAuthorization(state) {
  const reads = []
  const { useAuthorizeStore } = loadTypescript(new URL('../authorize/stores/authorizeStore.ts', import.meta.url), {
    vue, pinia,
    'jwt-decode': { jwtDecode: token => ({ role_id: Number(token.split('-')[1]), role_code: 'synthetic' }) },
    '@/core/user/facade': { useAuthStore: () => state.store },
    '@/core/api': { sessionGeneration: state.sessionGeneration, SupersededSessionError: class extends Error {} },
    '@/core/authorize/services/authorize.service': { authorizeService: {
      getUserAssignments(userId) {
        const request = deferred()
        reads.push({ ...request, userId })
        return request.promise
      },
      async setDefaultAssignment(id) { return { id, is_default: true } },
    } },
    '../presentation': { localizedAuthorizeLabel: role => role.code },
    './authorizeCatalogueStore': { useAuthorizeCatalogueStore: () => ({ rolesById: new Map() }) },
  })
  const authorize = useAuthorizeStore(pinia.createPinia())
  authorize.init()
  return { authorize, reads }
}

test('preference changes and profile edits keep the role menu without reloading assignments', async () => {
  const state = setup()
  state.store.$patch({ token: 'role-1', user: { id: 1, document_library_mode: 'folders' } })
  const { authorize, reads } = startAuthorization(state)
  try {
    reads[0].resolve([{ id: 4, role_id: 1 }])
    await vue.nextTick()
    await state.store.setDocumentLibraryMode('topics')
    assert.equal(state.store.documentLibraryMode, 'topics')
    assert.equal(reads.length, 1)
    await state.store.updateProfile({ display_name: 'Synthetic name' })
    state.store.token = 'role-1-renewal'
    await vue.nextTick()
    assert.equal(reads.length, 1)
    assert.equal(authorize.assignments[0].id, 4)
  } finally { authorize.$dispose(); state.close() }
})

test('assignment reads follow role and account changes and cannot restore a revoked menu', async () => {
  const state = setup()
  state.store.$patch({ token: 'role-1', user: { id: 1 } })
  const { authorize, reads } = startAuthorization(state)
  try {
    state.store.token = 'role-2'
    await vue.nextTick()
    assert.equal(reads.length, 2)
    reads[1].resolve([{ id: 2, role_id: 2 }])
    await vue.nextTick()
    reads[0].resolve([{ id: 1, role_id: 1 }])
    await vue.nextTick()
    assert.deepEqual(authorize.assignments.map(row => row.id), [2])
    state.store.user = { id: 3 }
    await vue.nextTick()
    assert.equal(reads[2].userId, 3)
    assert.deepEqual(authorize.assignments, [])
    state.store.token = null
    await vue.nextTick()
    reads[2].resolve([{ id: 3, role_id: 2 }])
    await vue.nextTick()
    assert.deepEqual(authorize.assignments, [])
  } finally { authorize.$dispose(); state.close() }
})

test('saving a new default while assignments load cannot restore the old default', async () => {
  const state = setup()
  state.store.$patch({ token: 'role-1', user: { id: 1 } })
  const { authorize, reads } = startAuthorization(state)
  try {
    const saved = authorize.setDefaultAssignment(2)
    await vue.nextTick()
    reads[0].resolve([{ id: 1, role_id: 1, is_default: true }])
    reads[1]?.resolve([{ id: 1, role_id: 1, is_default: false }, { id: 2, role_id: 2, is_default: true }])
    await saved
    assert.equal(authorize.assignments.find(row => row.is_default)?.id, 2)
    await authorize.setDefaultAssignment(1)
    assert.equal(authorize.assignments.find(row => row.is_default)?.id, 1)
    assert.equal(reads.length, 2)
  } finally { authorize.$dispose(); state.close() }
})

test('confirmed grants and revocations update a loaded menu without another read', async () => {
  const state = setup()
  state.store.$patch({ token: 'role-1', user: { id: 1 } })
  const { authorize, reads } = startAuthorization(state)
  try {
    reads[0].resolve([{ id: 1, role_id: 1 }])
    await vue.nextTick()
    assert.equal(authorize.roleLabel, 'synthetic')
    const role = { id: 2, code: 'reader' }
    const grant = { id: 2, user_id: 1, role_id: 2, is_default: false }
    await authorize.addAssignment({ ...grant, user_id: 3 }, role)
    assert.deepEqual(authorize.assignments.map(row => row.id), [1])
    await authorize.addAssignment(grant, role)
    assert.deepEqual(authorize.assignments.map(row => row.id), [1, 2])
    authorize.removeAssignedRole(1)
    assert.deepEqual(authorize.assignments.map(row => row.id), [2])
    assert.equal(authorize.roleLabel, '')
    assert.equal(reads.length, 1)
  } finally { authorize.$dispose(); state.close() }
})

test('a failed assignment read can recover when a token is renewed without a role change', async () => {
  const state = setup()
  state.store.$patch({ token: 'role-1', user: { id: 1 } })
  const { authorize, reads } = startAuthorization(state)
  try {
    reads[0].reject(new Error('Network error'))
    await vue.nextTick()
    assert.equal(reads.length, 1)
    state.store.token = 'role-1-renewal'
    await vue.nextTick()
    assert.equal(reads.length, 2)
    reads[1].resolve([{ id: 1, role_id: 1 }])
    await vue.nextTick()
    assert.equal(authorize.assignments[0].id, 1)
  } finally { authorize.$dispose(); state.close() }
})

test('queued storage notifications from the previous account cannot cancel an explicit login', async () => {
  const state = setup()
  try {
    state.storage.set('access_token', 'account-a')
    const login = state.store.login({ email: 'synthetic-b@example.test', password: 'synthetic' })
    const outcome = login.then(value => ({ value }), error => ({ error }))
    // A refresh in another tab queued this event before login advanced the generation.
    const event = new Event('storage')
    Object.defineProperty(event, 'key', { value: 'access_token' })
    window.dispatchEvent(event)
    state.logins[0].resolve({ access_token: 'account-b', token_type: 'bearer' })
    await setImmediate()
    state.requests[0].resolve({ id: 1, email: 'synthetic-a@example.test' })
    state.requests[1]?.resolve({ id: 2, email: 'synthetic-b@example.test' })
    const result = await outcome
    assert.deepEqual(result, { value: { access_token: 'account-b', token_type: 'bearer' } })
    assert.equal(state.store.user.id, 2)
  } finally { state.close() }
})

test('document view preferences serialize rapid tab choices and keep the latest tab visible', async () => {
  const state = setup({ deferProfile: true })
  try {
    state.store.user = { id: 1, document_library_mode: 'folders' }
    const topics = state.store.setDocumentLibraryMode('topics')
    const agents = state.store.setDocumentLibraryMode('agents')
    assert.equal(state.store.documentLibraryMode, 'agents')
    await setImmediate()
    assert.equal(state.profileWrites.length, 1)
    state.profileResponses[0].resolve({ id: 1, document_library_mode: 'topics' })
    await topics
    assert.equal(state.store.documentLibraryMode, 'agents')
    await setImmediate()
    state.profileResponses[1].resolve({ id: 1, document_library_mode: 'agents' })
    await agents
    assert.deepEqual(state.profileWrites, [{ document_library_mode: 'topics' }, { document_library_mode: 'agents' }])
    assert.equal(JSON.parse(state.storage.get('user')).document_library_mode, 'agents')
  } finally { state.close() }
})

test('a rejected document view choice restores the last confirmed preference and can retry', async () => {
  const state = setup({ deferProfile: true })
  try {
    state.store.user = { id: 1, document_library_mode: 'folders' }
    const topics = state.store.setDocumentLibraryMode('topics')
    const agents = state.store.setDocumentLibraryMode('agents')
    const denied = assert.rejects(agents, /synthetic failure/)
    await setImmediate()
    state.profileResponses[0].resolve({ document_library_mode: 'topics' })
    await topics; await setImmediate()
    state.profileResponses[1].reject(new Error('synthetic failure'))
    await denied
    assert.equal(state.store.documentLibraryMode, 'topics')
    const retry = state.store.setDocumentLibraryMode('agents')
    await setImmediate()
    state.profileResponses[2].resolve({ document_library_mode: 'agents' })
    await retry
    assert.equal(state.store.documentLibraryMode, 'agents')
  } finally { state.close() }
})

test('a former account view save cannot overwrite a new account and its queue does not block it', async () => {
  const state = setup({ deferProfile: true })
  try {
    state.store.user = { id: 1, document_library_mode: 'folders' }
    const old = state.store.setDocumentLibraryMode('topics')
    await setImmediate()
    state.changeGeneration()
    state.store.user = { id: 2, document_library_mode: 'folders' }
    const current = state.store.setDocumentLibraryMode('agents')
    await setImmediate()
    state.profileResponses[1].resolve({ document_library_mode: 'agents' })
    await current
    state.profileResponses[0].resolve({ document_library_mode: 'topics' })
    await old
    assert.equal(state.store.user.id, 2)
    assert.equal(state.store.documentLibraryMode, 'agents')
    assert.equal(JSON.parse(state.storage.get('user')).id, 2)
  } finally { state.close() }
})

for (const reply of ['before save', 'after save']) test(`a profile read replying ${reply} cannot restore the tab preceding a document view change`, async () => {
  const state = setup({ deferProfile: true })
  try {
    state.store.token = 'active'
    state.store.user = { id: 1, document_library_mode: 'folders' }
    const read = state.store.fetchCurrentUser()
    const save = state.store.setDocumentLibraryMode('agents')
    await setImmediate()
    if (reply === 'after save') {
      state.profileResponses[0].resolve({ document_library_mode: 'agents' })
      await save
    }
    state.requests[0].resolve({ id: 1, document_library_mode: 'folders', display_name: 'Synthetic updated name' })
    await read
    assert.equal(state.store.documentLibraryMode, 'agents')
    if (reply === 'before save') {
      state.profileResponses[0].resolve({ document_library_mode: 'agents' })
      await save
    }
    assert.equal(state.store.user.display_name, 'Synthetic updated name')
  } finally { state.close() }
})

test('a changed role token reloads identity before completing the switch', async () => {
  const state = setup()
  try {
    state.store.user = { id: 1, email: 'one@example.com' }
    const pending = state.store.setToken('role-two')
    assert.equal(state.store.user, null)
    state.requests[0].resolve({ id: 1, email: 'one@example.com', language: 'fr' })
    await pending
    assert.equal(state.store.isAuthenticated, true)
    assert.equal(state.store.user.email, 'one@example.com')
  } finally { state.close() }
})

test('a language download from a former session cannot write the current profile', async () => {
  const state = setup()
  try {
    const pending = state.store.setLanguage('fr')
    state.changeGeneration()
    state.localeLoads[0].pending.resolve()
    await pending
    assert.deepEqual(state.profileWrites, [])
  } finally { state.close() }
})

test('an identity response from the former session cannot populate the store', async () => {
  const state = setup()
  try {
    state.store.token = 'old'
    const pending = state.store.fetchCurrentUser()
    state.changeGeneration()
    state.store.user = { id: 2, email: 'two@example.com' }
    state.requests[0].resolve({ id: 1, email: 'one@example.com' })
    await pending
    assert.equal(state.store.user.id, 2)
    assert.equal(localStorage.getItem('user'), null)
  } finally { state.close() }
})
