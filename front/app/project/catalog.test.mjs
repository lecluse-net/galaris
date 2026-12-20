import assert from 'node:assert/strict'
import test from 'node:test'
import { setImmediate } from 'node:timers/promises'
import * as vue from 'vue'
import { deferred, loadTypescript } from '../../test-support/load-typescript.mjs'
import { sessionReadCache } from '../../test-support/session-read-cache.mjs'

function setup() {
  const window = new EventTarget()
  let session = 'one'
  const reads = []
  const api = {
    post(path, _, { signal }) {
      if (path === '/project/share_project') return Promise.resolve({ data: {} })
      const read = { path, signal, ...deferred() }
      reads.push(read)
      return read.promise
    },
  }
  const auth = { api, AUTH_TOKEN_CHANGED_EVENT: 'auth', sessionGeneration: () => session }
  const cache = sessionReadCache(window)
  const service = loadTypescript(new URL('./service.ts', import.meta.url), {
    '@/core/api': auth,
    '@/core/util/facade': cache,
  }, { window })
  return { service, window, auth, cache, projectService: service.projectService, reads,
    renew() { window.dispatchEvent(new CustomEvent('auth', { detail: 'renewed' })) },
    replaceSession(next = 'two', event = 'auth') { session = next; window.dispatchEvent(new Event(event)) } }
}

const catalog = () => ({ projects: [{ id: 1, icon: 'folder', can_write: true }], principals: [{ id: 1 }] })

test('project list and task dialog share a live catalogue request but reopen under current grants', async () => {
  const { projectService, reads } = setup()
  const panel = new AbortController()
  const listing = projectService.taskCatalog(panel.signal)
  const dialog = projectService.taskCatalog()
  const settings = projectService.catalog()
  await setImmediate()
  assert.equal(reads.length, 1)
  panel.abort()
  await assert.rejects(listing, { name: 'AbortError' })
  assert.equal(reads[0].signal.aborted, false)
  reads[0].resolve({ data: catalog() })
  const [detail, config] = await Promise.all([dialog, settings])
  detail.projects[0].can_write = false
  assert.deepEqual(config, catalog())
  const reopened = projectService.taskCatalog()
  await setImmediate()
  assert.equal(reads.length, 2)
  reads[1].resolve({ data: { projects: [], principals: [] } })
  assert.deepEqual(await reopened, { projects: [], principals: [] })
})

test('a project sharing change supersedes pending options and a different session cannot inherit them', async () => {
  const { projectService, reads, replaceSession } = setup()
  const first = projectService.taskCatalog(new AbortController().signal)
  await setImmediate()
  await projectService.shareProject({ id: 1, lock_version: 1 }, {})
  const afterChange = projectService.taskCatalog()
  await setImmediate()
  assert.equal(reads[0].signal.aborted, true)
  assert.equal(reads.length, 2)
  reads[0].resolve({ data: catalog() })
  const restricted = { projects: [], principals: [] }
  reads[1].resolve({ data: restricted })
  assert.deepEqual(await Promise.all([first, afterChange]), [restricted, restricted])
  const stale = projectService.catalog()
  await setImmediate()
  replaceSession()
  await assert.rejects(stale, { name: 'AbortError' })
  const next = projectService.catalog()
  await setImmediate()
  assert.equal(reads.length, 4)
  reads[2].resolve({ data: catalog() })
  reads[3].resolve({ data: restricted })
  assert.deepEqual(await next, restricted)
})

test('legacy icon lookup is shared only by task readers and never modifies settings', async () => {
  const { projectService, reads } = setup()
  const first = projectService.taskCatalog()
  const second = projectService.taskCatalog()
  const settings = projectService.catalog()
  await setImmediate()
  reads[0].resolve({ data: { projects: [{ id: 1 }] } })
  await setImmediate()
  assert.deepEqual(reads.map(read => read.path), ['/project/catalog', '/project/projects'])
  reads[1].resolve({ data: [{ id: 1, icon: 'folder' }] })
  assert.equal((await first).projects[0].icon, 'folder')
  assert.equal((await second).projects[0].icon, 'folder')
  assert.equal((await settings).projects[0].icon, undefined)
})

test('project readers ignore token renewal and revalidate on project, reconnect and session events', async () => {
  const { service, projectService, reads, window, auth, cache, renew, replaceSession } = setup()
  const events = new EventTarget()
  const websocket = {
    createWebsocket() {},
    onEvent: (topic, action, fn) => events.addEventListener(topic + '.' + action, fn),
    offEvent: (topic, action, fn) => events.removeEventListener(topic + '.' + action, fn),
    onConnect: fn => events.addEventListener('connect', fn),
    offConnect: fn => events.removeEventListener('connect', fn),
  }
  const { useProjectReader } = loadTypescript(new URL('./useProjectReader.ts', import.meta.url), {
    vue, '@/core/api': auth, '@/core/util/facade': cache, './service': service,
    '@/core/websocket': { websocket }, '@/core/authorize': { usePrivilegeStore: () => ({ hasAnyPrivilege: () => true }) },
  }, { window })
  const renderer = vue.createRenderer({ createComment: () => ({}), insert() {}, remove() {}, parentNode() {}, nextSibling() {} })
  const results = []
  let resets = 0
  function mount() {
    const app = renderer.createApp({ setup() {
      const { revision } = useProjectReader(() => { resets++ })
      vue.watch(revision, async (_, __, cleanup) => {
        const controller = new AbortController()
        cleanup(() => controller.abort())
        try {
          const value = await projectService.taskCatalog(controller.signal)
          results.push(value.projects.length)
        } catch (error) {
          if (!controller.signal.aborted) throw error
        }
      }, { immediate: true })
      return () => null
    } })
    app.mount({})
    return app
  }
  const panel = mount(), task = mount()
  await setImmediate()
  assert.equal(reads.length, 1)
  renew()
  await setImmediate()
  assert.equal(reads.length, 1, 'a pending read must survive token renewal')
  assert.equal(reads[0].signal.aborted, false)
  events.dispatchEvent(new Event('project.invalidate'))
  await setImmediate()
  assert.equal(reads.length, 2)
  assert.equal(reads[0].signal.aborted, true)
  reads[0].resolve({ data: catalog() })
  reads[1].resolve({ data: { projects: [] } })
  await setImmediate()
  assert.deepEqual(results, [0, 0])
  renew()
  window.dispatchEvent(new Event('storage'))
  await setImmediate()
  assert.equal(reads.length, 2, 'renewal must leave loaded data and drafts intact')
  panel.unmount()
  events.dispatchEvent(new Event('connect'))
  await setImmediate()
  assert.equal(reads.length, 3)
  reads[2].resolve({ data: catalog() })
  await setImmediate()
  assert.deepEqual(results, [0, 0, 1])
  assert.equal(resets, 0)
  replaceSession()
  assert.equal(resets, 1, 'another session must clear the remaining reader immediately')
  await setImmediate()
  assert.equal(reads.length, 4)
  replaceSession('three', 'storage')
  assert.equal(resets, 2)
  assert.equal(reads[3].signal.aborted, true)
  await setImmediate()
  assert.equal(reads.length, 5)
  reads[3].resolve({ data: catalog() })
  reads[4].resolve({ data: { projects: [] } })
  await setImmediate()
  assert.deepEqual(results, [0, 0, 1, 0])
  cache.invalidateSessionReads('privileges')
  assert.equal(resets, 3, 'a role change in the same session must invalidate project access')
  await setImmediate()
  assert.equal(reads.length, 6)
  window.dispatchEvent(new CustomEvent('auth', { detail: null }))
  assert.equal(resets, 4, 'logout must clear drafts even before the session key changes')
  assert.equal(reads[5].signal.aborted, true)
  task.unmount()
  cache.invalidateSessionReads('privileges')
  events.dispatchEvent(new Event('project.invalidate'))
  replaceSession('four')
  await setImmediate()
  assert.equal(reads.length, 6)
  assert.equal(resets, 4)
})
