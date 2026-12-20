import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import test from 'node:test'
import { setImmediate } from 'node:timers/promises'
import { compileScript, parse } from '@vue/compiler-sfc'
import * as pinia from 'pinia'
import ts from 'typescript'
import * as vue from 'vue'
import { deferred, loadTypescript } from '../../../test-support/load-typescript.mjs'
import { sessionReadCache } from '../../../test-support/session-read-cache.mjs'
import { sessionStoreScope } from '../../../test-support/session-store.mjs'

function setup(t) {
  const window = new EventTarget()
  const cache = { ...sessionStoreScope(window), ...sessionReadCache(window) }
  const auth = vue.reactive({ isAuthenticated: true })
  const reads = []
  const responses = {
    '/llm-providers': [{ id: 1, name: 'Provider' }],
    '/llm-providers/catalog': { items: [{ key: 'local', code: 'local', capabilities: ['chat'],
      connection: { id: 1, is_active: true } }], users: [{ id: 2 }], active_user_count: 1 },
    '/llm-providers/1': { id: 1, name: 'Provider' },
    '/llm-providers/1/resources': { models: [] },
    '/llm-providers/llms': [{ id: 1, label: 'Model' }],
    '/llm-profiles': { profiles: [{ id: 3 }, { id: 4 }], current_profile_id: 3, default_fallback_profile_id: 4 },
    '/llm/me/options': { profiles: [{ id: 3 }], current_profile_id: 3, voices: [] },
    '/llm/me/native-voices': { native_voices: [] },
  }
  const api = {
    get: async (path, { signal } = {}) => {
      reads.push({ path, signal })
      assert.ok(path in responses)
      return { data: await responses[path] }
    },
    put: async (_, data) => ({ data: { id: 1, ...data } }),
    delete: async () => ({}),
  }
  const deps = { vue, pinia, '@/core/util/facade': cache,
    '@/core/api': { __esModule: true, default: api, sessionGeneration: () => 'synthetic-session' } }
  for (const name of ['llmProviderService', 'llmProfileService', 'personalLlmService']) {
    deps['../services/' + name] = loadTypescript(new URL('../services/' + name + '.ts', import.meta.url), deps)
  }
  const helpers = loadTypescript(new URL('./catalogues.ts', import.meta.url), deps)
  deps['./catalogues'] = helpers
  const root = pinia.createPinia()
  const providerStore = loadTypescript(new URL('./llmProviderStore.ts', import.meta.url), deps)
  const provider = providerStore.useLLMProviderStore(root)
  const profileStore = loadTypescript(new URL('./llmProfileStore.ts', import.meta.url), deps)
  const profile = profileStore.useLLMProfileStore(root)
  t.after(() => { provider.$dispose(); profile.$dispose() })
  function openPanel(name, allowed = () => auth.isAuthenticated) {
    const source = readFileSync(new URL('../components/' + name + '.vue', import.meta.url), 'utf8')
    const { descriptor } = parse(source)
    const code = ts.transpileModule(compileScript(descriptor, { id: 'models' }).content, {
      compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 },
    }).outputText
    const modules = { ...deps, '../stores/llmProviderStore': providerStore, '../stores/llmProfileStore': profileStore,
      '../providerUi': loadTypescript(new URL('../providerUi.ts', import.meta.url), deps),
      '../stores/catalogues': helpers, '@/core/user': { useAuthStore: () => auth }, './PersonalChatGptConnection.vue': {},
      '@/core/authorize': { privileges: {}, usePrivilegeStore: () => ({ hasAnyPrivilege: allowed, hasPrivilege: allowed }) },
      '@/core/util': {}, './LlmCapabilityRefresh.vue': {}, quasar: { useQuasar: () => ({}) },
      'vue-i18n': { useI18n: () => ({ t: key => key }) } }
    const exports = {}
    new Function('require', 'exports', code)(name => modules[name], exports)
    pinia.setActivePinia(root)
    exports.default.setup({ embedded: true }, { expose() {}, emit() {} })
  }
  function logout() {
    auth.isAuthenticated = false
    window.dispatchEvent(new CustomEvent('auth', { detail: null }))
  }
  return { provider, profile, api, reads, responses, cache, openPanel, auth, logout, ...helpers }
}

test('hidden LLM panels defer invalidated reads until reactivation and share visible refreshes', async t => {
  const { provider, profile, reads, responses, cache, useLlmCatalogues, openPanel, auth, logout } = setup(t)
  const visible = vue.ref(true)
  const renderer = vue.createRenderer({
    createElement: () => ({}), createComment: () => ({}), insert() {}, remove() {}, parentNode() {}, nextSibling() {},
  })
  const panel = { setup() {
    openPanel('ProviderWorkspace')
    useLlmCatalogues(() => auth.isAuthenticated, [[provider, 'llms']], () => provider.fetchLLMs())
    openPanel('PersonalLlmSettings')
    return () => null
  } }
  const app = renderer.createApp({ render: () => vue.h(vue.KeepAlive, null, {
    default: () => visible.value ? vue.h(panel) : null,
  }) })
  app.mount({})
  const expected = ['/llm-providers/catalog', '/llm-providers/llms', '/llm/me/options'].sort()
  const details = ['/llm-providers/1', '/llm-providers/1/resources']
  const paths = () => reads.splice(0).map(read => read.path).sort()
  await setImmediate()
  assert.deepEqual(paths(), [...expected, ...details, '/llm/me/native-voices'].sort())
  visible.value = false
  await vue.nextTick()
  responses['/llm-providers/llms'] = [{ id: 1, label: 'Updated model' }]
  await provider.updateProvider(1, { name: 'Updated provider' })
  assert.deepEqual(paths(), [])
  assert.equal(profile.personalOptions, null)
  // Another panel needs the catalogue, but not the hidden provider's details.
  await provider.fetchCatalog()
  await setImmediate()
  assert.deepEqual(paths(), ['/llm-providers/catalog'])
  visible.value = true
  await setImmediate()
  assert.deepEqual(paths(), [...details, '/llm-providers/llms', '/llm/me/options'].sort())
  assert.equal(provider.llms[0].label, 'Updated model')
  visible.value = false
  await vue.nextTick()
  visible.value = true
  await setImmediate()
  assert.deepEqual(paths(), [])
  await provider.updateProvider(1, { name: 'Active provider' })
  assert.deepEqual(paths(), expected)
  cache.invalidateSessionReads('privileges')
  await setImmediate()
  assert.deepEqual(paths(), [...expected, ...details].sort())
  logout()
  await setImmediate()
  assert.deepEqual(paths(), [])
  assert.equal(profile.personalOptions, null)
  app.unmount()
  await provider.updateProvider(1, { name: 'Closed provider' })
  assert.deepEqual(paths(), [])
})

test('LLM privileges clear every projection and ignore old reads and writes until authorized again', async t => {
  const { provider, profile, api, reads, responses, cache, openPanel, useLlmCatalogues } = setup(t)
  const enabled = vue.ref(true)
  const views = vue.effectScope()
  views.run(() => {
    openPanel('ConfiguredLlmManager', () => enabled.value)
    useLlmCatalogues(() => enabled.value, [[profile, 'profiles'], [profile, 'personal-options']],
      () => Promise.all([profile.fetchProfiles(), profile.loadPersonalOptions()]))
  })
  t.after(() => views.stop())
  await setImmediate()
  assert.equal(reads.length, 5)
  const lateRead = deferred()
  responses['/llm-providers/catalog'] = lateRead.promise
  const pending = provider.fetchCatalog(true)
  const lateWrite = deferred()
  api.put = () => lateWrite.promise
  const edit = profile.updateProfile(3, { label: 'Private' })
  const failed = deferred()
  api.put = () => failed.promise
  const saving = assert.rejects(profile.saveProfileValues(4, {}), /Old profile/)
  await setImmediate()
  enabled.value = false
  cache.invalidateSessionReads('privileges')
  assert.equal(reads.at(-1).signal.aborted, true)
  lateRead.resolve({ items: [{ code: 'private' }], users: [{ id: 1 }], active_user_count: 1 })
  lateWrite.resolve({ data: { id: 3, label: 'Private' } })
  failed.reject(new Error('Old profile'))
  await Promise.all([pending, edit, saving])
  assert.equal(profile.error, null)
  assert.equal(reads.length, 6)
  assert.deepEqual([provider.catalogItems, provider.providerUsers, provider.providers, provider.llms, profile.profiles],
    [[], [], [], [], []])
  assert.equal(provider.activeUserCount, 0)
  assert.equal(profile.personalOptions, null)
  assert.equal(profile.currentProfileId, null)
  assert.equal(profile.defaultFallbackProfileId, null)
  responses['/llm-providers/catalog'] = { items: [], users: [], active_user_count: 0 }
  const oldModels = deferred()
  responses['/llm-providers/llms'] = oldModels.promise
  enabled.value = true
  await setImmediate()
  assert.equal(reads.length, 11)
  assert.equal(profile.currentProfileId, 3)
  responses['/llm-providers/llms'] = [{ id: 2, label: 'New model' }]
  cache.invalidateSessionReads('privileges')
  await setImmediate()
  assert.equal(reads.length, 16, 'a visible authorized panel must revalidate after privileges change')
  oldModels.resolve([{ id: 1, label: 'Private model' }])
  await setImmediate()
  assert.equal(provider.llms[0].label, 'New model')
})

test('deleting the current profile re-reads the replacement chosen by the server', async t => {
  const { profile, reads, responses } = setup(t)
  await profile.fetchProfiles()
  await profile.deleteProfile(3)
  responses['/llm-profiles'] = { profiles: [{ id: 4 }], current_profile_id: 4, default_fallback_profile_id: null }
  await profile.fetchProfiles()
  assert.equal(profile.currentProfileId, 4)
  assert.equal(reads.length, 2)
})
