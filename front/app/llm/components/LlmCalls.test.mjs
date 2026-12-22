import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import test from 'node:test'
import { parse, compileScript } from '@vue/compiler-sfc'
import * as vue from 'vue'
import ts from 'typescript'
import { createVisiblePoller } from '../../../core/util/visiblePolling.ts'
import { deferred, loadTypescript } from '../../../test-support/load-typescript.mjs'
import { applyLlmCallProgress, isNewerCallRevision } from '../progress.ts'

function setup(t, component = 'LlmCalls') {
  const { descriptor } = parse(readFileSync(new URL(`./${component}.vue`, import.meta.url), 'utf8'))
  const code = ts.transpileModule(compileScript(descriptor, { id: 'calls-races' }).content, {
    compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 },
  }).outputText
  const mounted = [], cleanups = [], history = []
  const document = Object.assign(new EventTarget(), { hidden: false })
  const cleanup = () => cleanups.forEach(fn => fn())
  let session = 'A'
  const access = vue.reactive({ allowed: true })
  const requests = new Map(), notices = []
  const connections = new Set()
  const dependencies = {
    vue: { ...vue, onMounted(fn) { mounted.push(fn) }, onBeforeUnmount(fn) { cleanups.push(fn) } },
    'vue-i18n': { useI18n: () => ({ t: key => key }) },
    quasar: { useQuasar: () => ({ notify: notice => notices.push(notice) }) },
    '@/core/api': { sessionGeneration: () => session },
    '@/core/util': { showConfirmationDialog: () => assert.fail('No confirmation is expected while loading calls') },
    '@/core/util/facade': { createVisiblePoller, onSessionReadInvalidation: () => () => {} },
    '@/core/authorize': { usePrivilegeStore: () => ({ hasPrivilege: () => true, hasAnyPrivilege: () => access.allowed }), privileges: {} },
    '@/core/websocket': { websocket: {
      createWebsocket() {}, onEvent() {}, offEvent() {},
      onConnect: fn => connections.add(fn), offConnect: fn => connections.delete(fn),
    } },
    './LlmCallWorkDetail.vue': {},
    '../progress': { applyLlmCallProgress, isNewerCallRevision },
    '../services/llmCallService': { llmCallService: { getByWork(id) { const r = deferred(); requests.set(id, r); return r.promise } } },
  }
  if (component === 'LlmActivityPanel') {
    dependencies['@/app/agent'] = { useAgentChoices: () => ({ agents: [], fetchAgents: async () => {} }) }
    dependencies['@/app/agent/facade'] = {}
    dependencies['./LlmCall.vue'] = {}
    dependencies['../workColors'] = {}
    dependencies['@/core/api'].api = { get(path, { signal }) {
      if (path === '/llm-calls/running') return Promise.resolve({ data: [] })
      assert.equal(path, '/llm-calls/history')
      const read = deferred()
      history.push({ ...read, signal })
      return read.promise
    } }
    dependencies['../services/llmCallService'] = loadTypescript(new URL('../services/llmCallService.ts', import.meta.url), dependencies)
  }
  dependencies['../useLlmCallProgress'] = loadTypescript(new URL('../useLlmCallProgress.ts', import.meta.url), {
    vue: dependencies.vue,
    '@/core/api': dependencies['@/core/api'],
    '@/core/websocket': dependencies['@/core/websocket'],
    '@/core/authorize': dependencies['@/core/authorize'],
    './services/llmCallService': dependencies['../services/llmCallService'],
    './progress': dependencies['../progress'],
  })
  dependencies['../useLlmInvalidation'] = loadTypescript(new URL('../useLlmInvalidation.ts', import.meta.url),
    dependencies, { document })
  const exports = {}
  new Function('require', 'exports', 'document', code)(name => {
    assert.ok(name in dependencies, name)
    return dependencies[name]
  }, exports, document)
  const scope = vue.effectScope()
  const props = vue.reactive({ workId: 'first', externalCalls: [], loading: false, error: '' })
  const state = scope.run(() => exports.default.setup(props, { expose() {} }))
  mounted.forEach(fn => fn())
  t.after(() => { cleanup(); scope.stop() })
  return { state, props, requests, notices, access, history, document, close: () => cleanup(), switchSession: () => { session = 'B' },
    reconnect() { for (const fn of connections) fn() } }
}

const flush = () => new Promise(resolve => setImmediate(resolve))
const page = { data: { page: 1, page_size: 50, total: 1, items: [{ id: 'matching' }] } }

test('a late history failure cannot erase calls from a newer activity filter', async t => {
  const { history, state, access } = setup(t, 'LlmActivityPanel')
  state.toggleErrorsOnly()
  history[1].resolve(page)
  await flush()
  history[0].reject(new Error('stale failure'))
  await flush()
  assert.equal(state.recentCalls.value[0].id, 'matching')
  assert.equal(state.error.value, '')
  assert.equal(history[0].signal.aborted, true)
  state.toggleErrorsOnly()
  access.allowed = false
  await vue.nextTick()
  assert.equal(history[2].signal.aborted, true)
  history[2].resolve(page)
  await flush()
  assert.deepEqual([...state.recentCalls.value], [])
})

test('the activity journal shares one read for hidden notices, visibility recovery and timer refresh', async t => {
  t.mock.timers.enable({ apis: ['setTimeout'] })
  const { history, document, reconnect } = setup(t, 'LlmActivityPanel')
  history[0].resolve(page)
  await flush()
  document.hidden = true
  document.dispatchEvent(new Event('visibilitychange'))
  reconnect()
  reconnect()
  t.mock.timers.tick(60_000)
  assert.equal(history.length, 1)
  document.hidden = false
  document.dispatchEvent(new Event('visibilitychange'))
  history[1].resolve(page)
  await flush()
  t.mock.timers.tick(29_900)
  assert.equal(history.length, 2)
  reconnect()
  t.mock.timers.tick(500)
  assert.equal(history.length, 3)
  history[2].resolve(page)
  await flush()
  t.mock.timers.tick(30_000)
  assert.equal(history.length, 4)
})

test('a reconnect retains visible calls while recovering updates missed during deployment', async t => {
  t.mock.timers.enable({ apis: ['setTimeout'] })
  const c = setup(t)
  const initial = c.requests.get('first')
  initial.resolve([{ id: 'existing' }])
  await vue.nextTick()
  c.reconnect()
  t.mock.timers.tick(1000)
  assert.equal(c.state.calls.value[0].id, 'existing')
  const refreshed = c.requests.get('first')
  assert.notEqual(refreshed, initial)
  refreshed.resolve([{ id: 'new' }, { id: 'existing' }])
  await vue.nextTick()
  assert.deepEqual(c.state.calls.value.map(call => call.id), ['new', 'existing'])
})

test('LLM calls reject old success/error after selection, session change and closure', async t => {
  const c = setup(t)
  c.props.workId = 'second'; await vue.nextTick()
  c.requests.get('second').resolve([{ id: 'second' }]); await vue.nextTick(); await vue.nextTick()
  c.requests.get('first').reject(new Error('old')); await vue.nextTick(); await vue.nextTick()
  assert.equal(c.state.calls.value[0].id, 'second')
  assert.equal(c.state.internalLoading.value, false)
  assert.deepEqual(c.notices, [])
  c.props.workId = 'third'; await vue.nextTick()
  c.switchSession()
  c.requests.get('third').resolve([{ id: 'wrong-account' }]); await vue.nextTick(); await vue.nextTick()
  assert.deepEqual([...c.state.calls.value], [])
  c.props.workId = 'fourth'; await vue.nextTick()
  c.close()
  c.requests.get('fourth').reject(new Error('closed')); await vue.nextTick(); await vue.nextTick()
  assert.deepEqual(c.notices, [])
})

test('revoking call access clears history and ignores the in-flight response', async t => {
  const c = setup(t)
  c.access.allowed = false
  await vue.nextTick()
  c.requests.get('first').resolve([{ id: 'revoked' }])
  await vue.nextTick(); await vue.nextTick()
  assert.deepEqual([...c.state.calls.value], [])
  assert.equal(c.state.internalLoading.value, false)
  assert.deepEqual(c.notices, [])
})
