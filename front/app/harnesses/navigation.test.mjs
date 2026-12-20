import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import test from 'node:test'
import { parse, compileScript } from '@vue/compiler-sfc'
import * as vue from 'vue'
import ts from 'typescript'
import { loadTypescript } from '../../test-support/load-typescript.mjs'
import { sessionReadCache } from '../../test-support/session-read-cache.mjs'
import { sessionStoreScope } from '../../test-support/session-store.mjs'

const { descriptor } = parse(readFileSync(new URL('./components/HarnessEditor.vue', import.meta.url), 'utf8'))
const code = ts.transpileModule(compileScript(descriptor, { id: 'navigation-test' }).content, {
  compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 },
}).outputText

function setup(initial = 'first') {
  const route = vue.reactive({ params: { id: initial } })
  const access = vue.reactive({ revision: 0, allowed: true })
  const cache = sessionReadCache()
  const requests = []
  const notifications = []
  const redirects = []
  let beforeUnmount
  function request(id) {
    return new Promise((resolve, reject) => requests.push({ id, resolve, reject }))
  }
  const modules = {
    vue: { ...vue, useId: () => 'editor', onBeforeUnmount: fn => { beforeUnmount = fn } },
    quasar: { useQuasar: () => ({ notify: value => notifications.push(value) }) },
    'vue-i18n': { useI18n: () => ({ t: key => key }) },
    'vue-router': { useRoute: () => route, useRouter: () => ({ replace: async path => redirects.push(path) }) },
    '@/core/authorize': {
      privileges: { HARNESS_CONFIG_EDIT: 'edit', AGENT_MANAGE_ALL: 'global' },
      usePrivilegeStore: () => ({ hasPrivilege: () => access.allowed }),
    },
    '@/core/util/facade': { ...cache, ...sessionStoreScope(), onReadSessionChanged: reset => cache.onSessionReadInvalidation('session', reset) },
    '@/core/util': {}, '@/core/params': {},
    '../branding': { harnessBrand: () => ({ icon: 'test' }) },
    '../services/harnessService': { harnessService: { catalogEntry: request } },
    '../stores/harnessCatalogueStore': { useHarnessCatalogueStore: () => ({
      get accessRevision() { return access.revision },
      entries: [],
      async loadEntries() { this.entries = (await request('catalog')).data },
      async update(id, payload) { return (await request({ id, payload })).data },
    }) },
  }
  modules['./useHarnessProjection'] = loadTypescript(new URL('./components/useHarnessProjection.ts', import.meta.url), modules)
  const module = { exports: {} }
  new Function('require', 'module', 'exports', code)(name => {
    assert.ok(name in modules, `Unexpected dependency ${name}`)
    return modules[name]
  }, module, module.exports)
  const scope = vue.effectScope()
  const state = scope.run(() => module.exports.default.setup({}, { expose() {}, emit() {} }))
  return {
    state, requests, notifications, redirects,
    async changeScope(allowed = true, roleChanged = false) {
      access.allowed = allowed
      access.revision++
      cache.invalidateSessionReads('privileges', undefined, roleChanged ? undefined : () => allowed ? 'retained' : 'revoked')
      await vue.nextTick()
    },
    async go(id) { route.params.id = id; await vue.nextTick() },
    stop() { beforeUnmount(); scope.stop() },
  }
}

function entry(id) {
  return { id, name: id, provider_code: 'openai_messages', enabled: true, base_url: '', model: null, settings: {}, token_configured: false }
}
async function resolve(request, data) {
  request.resolve({ data })
  await vue.nextTick()
  await vue.nextTick()
}

test('switching external harness entries reloads the reused editor', async t => {
  const page = setup()
  t.after(page.stop)
  await resolve(page.requests[0], entry('first'))
  await page.go('second')
  assert.equal(page.requests[1].id, 'second')
  assert.equal(page.state.entry.value, null)
  await resolve(page.requests[1], entry('second'))
  assert.equal(page.state.form.name, 'second')
})

test('scope changes keep authorized connection drafts, drop revoked data and fence late reads', async t => {
  const page = setup()
  t.after(page.stop)
  await resolve(page.requests[0], entry('first'))
  page.state.form.name = 'Edited locally'
  page.state.form.token = 'synthetic-token'
  await page.changeScope()
  const stale = page.requests.at(-1)
  await page.changeScope()
  await resolve(page.requests.at(-1), { ...entry('first'), assigned_agents: 1 })
  await resolve(stale, { ...entry('first'), assigned_agents: 8 })
  assert.equal(page.state.form.name, 'Edited locally')
  assert.equal(page.state.form.token, 'synthetic-token')
  assert.equal(page.state.entry.value.assigned_agents, 1)
  await page.changeScope(true, true)
  assert.equal(page.state.form.token, '', 'the same permissions under a different role must not retain credentials')
  await resolve(page.requests.at(-1), entry('first'))
  assert.equal(page.state.form.name, 'first')
  page.state.form.token = 'new-token'
  await page.changeScope()
  await page.changeScope(false)
  await resolve(page.requests.at(-1), entry('first'))
  assert.equal(page.requests.length, 5)
  assert.equal(page.state.entry.value, null)
  assert.equal(page.state.form.name, '')
  assert.equal(page.state.form.token, '')
  await page.changeScope()
  await resolve(page.requests.at(-1), entry('first'))
  assert.equal(page.state.form.name, 'first')
  assert.equal(page.state.form.token, '')
  page.state.form.token = 'denied-token'
  await page.changeScope()
  page.requests.at(-1).reject({ isAxiosError: true, response: { status: 403 } })
  await vue.nextTick()
  assert.equal(page.state.form.token, '', 'the server can deny an individual entry independently of the grants')
})

test('rapid navigation ignores the previous response and keeps the current spinner', async t => {
  const page = setup()
  t.after(page.stop)
  await page.go('second')
  await resolve(page.requests[0], entry('first'))
  assert.equal(page.state.entry.value, null)
  assert.equal(page.state.loading.value, true)
  await resolve(page.requests[1], entry('second'))
  assert.equal(page.state.form.name, 'second')
})

test('late errors from the previous harness never redirect the current page', async t => {
  const page = setup()
  t.after(page.stop)
  await page.go('second')
  await resolve(page.requests[1], entry('second'))
  page.requests[0].reject(new Error('old request'))
  await vue.nextTick()
  assert.equal(page.state.form.name, 'second')
  assert.deepEqual(page.redirects, [])
  assert.deepEqual(page.notifications, [])
})

test('new harness clears previous fields, tokens and dialogs', async t => {
  const page = setup()
  t.after(page.stop)
  await resolve(page.requests[0], entry('first'))
  page.state.form.token = 'unsaved-secret'
  page.state.showToken.value = true
  page.state.deleteDialog.value = true
  await page.go('new')
  assert.equal(page.requests.length, 1)
  assert.equal(page.state.form.token, '')
  assert.equal(page.state.showToken.value, false)
  assert.equal(page.state.deleteDialog.value, false)
  assert.equal(page.state.entry.value, null)
  assert.equal(page.state.form.name, 'harnesses.catalog.defaultApiName')
})


test('leaving the page invalidates outstanding requests', async () => {
  const page = setup()
  page.stop()
  page.requests[0].reject(new Error('old page'))
  await vue.nextTick()
  assert.deepEqual(page.redirects, [])
  assert.deepEqual(page.notifications, [])
})

test('disabling still requires confirmation before its automatic save', async t => {
  const page = setup('external')
  t.after(page.stop)
  await resolve(page.requests[0], entry('external'))
  page.state.requestEnabledChange(false)
  assert.equal(page.state.disableDialog.value, true)
  assert.equal(page.requests.length, 1)
  const confirmed = page.state.confirmDisable()
  assert.equal(page.requests[1].id.payload.enabled, false)
  await resolve(page.requests[1], { ...entry('external'), enabled: false })
  await confirmed
  assert.equal(page.state.form.enabled, false)
})

test('failed toggle persistence preserves the previous activation state', async t => {
  const page = setup('external')
  t.after(page.stop)
  await resolve(page.requests[0], { ...entry('external'), enabled: false })
  const updating = page.state.persistEnabled(true)
  page.requests[1].reject(new Error('unavailable'))
  await updating
  assert.equal(page.state.form.enabled, false)
  assert.equal(page.state.activationBusy.value, false)
  assert.equal(page.notifications[0].type, 'negative')
})
