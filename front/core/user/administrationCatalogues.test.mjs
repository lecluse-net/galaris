import assert from 'node:assert/strict'
import test from 'node:test'
import * as pinia from 'pinia'
import { deferred, loadTypescript } from '../../test-support/load-typescript.mjs'
import { sessionStoreScope } from '../../test-support/session-store.mjs'
import { sessionReadCache } from '../../test-support/session-read-cache.mjs'

const settle = () => new Promise(resolve => setImmediate(resolve))

function administration(t) {
  const window = new EventTarget()
  const sessionGeneration = () => 'same-session'
  const util = { ...sessionStoreScope(window, sessionGeneration), ...sessionReadCache(window) }
  const reads = []
  const state = { revision: 1 }
  const api = {
    async get(path, { signal } = {}) {
      reads.push({ path, signal })
      const id = state.revision
      await state.delay
      if (path === '/teams') return { data: [{ id, name: `Team ${id}`, human_members: [] }] }
      if (path === '/authorize/role-options') return { data: [{ id, code: `ROLE_${id}` }] }
      if (path === '/authorize/roles') return { data: [{ id, code: `ROLE_${id}`, privileges: [] }] }
      if (path === '/authorize/privileges' || path === '/authorize/privilege-lists') return { data: [{ id }] }
      throw new Error(`Unexpected request to ${path}`)
    },
    async post(path, values) {
      assert.ok(['/authorize/roles', '/teams'].includes(path))
      await state.delay
      return { data: { id: 8, ...values } }
    },
  }
  const load = (name, dependencies = {}) => loadTypescript(new URL(name, import.meta.url), {
    pinia, '@/core/api': { __esModule: true, default: api, sessionGeneration },
    '@/core/util/facade': util, ...dependencies,
  }, { window })
  const instance = pinia.createPinia()
  const access = load('../authorize/catalogueAccess.ts')
  const roles = load('../authorize/stores/authorizeCatalogueStore.ts', {
    '../catalogueAccess': access,
    '../services/authorize.service': load('../authorize/services/authorize.service.ts'),
  }).useAuthorizeCatalogueStore(instance)
  const teams = load('../team/stores/teamStore.ts', {
    '@/core/authorize/facade': access,
    '../services/teamService': load('../team/services/teamService.ts'),
    '@/core/util/composition/people/userAvatarEvents': { observeUserAvatarChanges: refresh => { state.avatar = refresh; return () => {} } },
  }).useTeamStore(instance)
  t.after(() => { teams.$dispose(); roles.$dispose() })
  const open = () => Promise.all([teams.load(), roles.loadRoleOptions()])
  return { teams, roles, reads, state, open, invalidate: util.invalidateSessionReads }
}

test('profile and role changes invalidate closed directory filters and reopen with fresh authorized options', async t => {
  const { teams, roles, reads, state, open, invalidate } = administration(t)
  await open()
  reads.length = 0
  state.revision++
  invalidate('team-summaries')
  await roles.createRole({ code: 'NEW_ROLE' })
  await settle()
  assert.deepEqual(reads.map(read => read.path), [])
  assert.deepEqual(teams.teams, [])
  assert.equal(roles.roleOptions, null)
  await Promise.all([open(), open()])
  assert.deepEqual(reads.map(read => read.path).sort(), ['/authorize/role-options', '/teams'])
  assert.equal(teams.teams[0].name, 'Team 2')
  assert.deepEqual(roles.roleOptions.map(role => role.code), ['ROLE_2'])
})

test('active filters share one update per change and stop refreshing after the last reader leaves', async t => {
  const { teams, roles, reads, state, open } = administration(t)
  const closeFilters = [teams.retainTeams(), roles.retainRoleOptions()]
  const closeEditor = [teams.retainTeams(), roles.retainRoleOptions()]
  await open()
  reads.length = 0
  for (const release of closeEditor) release()
  state.revision++
  await state.avatar()
  await roles.createRole({ code: 'NEW_ROLE' })
  await settle()
  assert.deepEqual(reads.map(read => read.path).sort(), ['/authorize/role-options', '/teams'])
  assert.equal(teams.teams[0].name, 'Team 2')
  assert.equal(roles.roleOptions[0].code, 'ROLE_2')
  for (const release of closeFilters) release()
  await state.avatar()
  await roles.createRole({ code: 'ANOTHER_ROLE' })
  await settle()
  assert.equal(reads.length, 2)
})

test('changed privileges clear administration data even when old reads and writes complete later', async t => {
  const { teams, roles, reads, state, open, invalidate } = administration(t)
  await Promise.all([open(), roles.loadRoles(), roles.loadPrivileges(), roles.loadPrivilegeLists(),
    teams.loadAgentGroups(async () => [{ id: 1, name: 'Previous team' }])])
  const delayed = deferred()
  state.delay = delayed.promise
  reads.length = 0
  const pending = Promise.all([teams.load(true), roles.loadRoleOptions(true), roles.loadRoles(true),
    roles.loadPrivileges(true), roles.loadPrivilegeLists(true), teams.save({ name: 'Previous team' }),
    roles.createRole({ code: 'PREVIOUS_ROLE' })])
  await settle()
  invalidate('privileges')
  delayed.resolve()
  await pending
  await state.avatar()
  assert.deepEqual(teams.teams, [])
  assert.deepEqual(teams.agentGroups, [])
  assert.equal(roles.roleOptions, null)
  assert.deepEqual(roles.roles, [])
  assert.deepEqual(roles.privileges, [])
  assert.deepEqual(roles.privilegeLists, [])
  assert.equal(reads.length, 5)
  assert.ok(reads.every(read => read.signal.aborted))
  state.revision++
  await open()
  assert.equal(teams.teams[0].name, 'Team 2')
  assert.equal(roles.roleOptions[0].code, 'ROLE_2')
})
