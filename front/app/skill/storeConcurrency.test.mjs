import * as vue from 'vue'
import assert from 'node:assert/strict'
import test from 'node:test'
import * as pinia from 'pinia'
import { deferred, loadTypescript } from '../../test-support/load-typescript.mjs'
import { sessionStoreScope } from '../../test-support/session-store.mjs'
import { sessionReadCache } from '../../test-support/session-read-cache.mjs'

function setup(service, cache = sessionReadCache()) {
  const { useSkillStore } = loadTypescript(new URL('./stores/skillStore.ts', import.meta.url), {
    vue, pinia, '@/core/api': { sessionGeneration: () => 'synthetic-session' },
    '@/core/util/facade': { ...sessionStoreScope(), ...cache },
    '@/app/agent': { useAgentStore: () => ({}) },
    '../services/skillService': { skillService: service },
  })
  return useSkillStore(pinia.createPinia())
}

test('a late skill write invalidates hidden category counts and updates a mounted reader just once', async () => {
  let reads = 0, writes = 0
  const store = setup({
    async getCategories() {
      reads++
      return { data: [{ id: 3, label: 'Synthetic skills', skill_count: writes }] }
    },
    async createSkill() { return { data: { id: ++writes, category_id: 3 } } },
  })
  try {
    const leave = store.retainCatalogue()
    await store.fetchCategories()
    const pending = store.createSkill({ category_id: 3 })
    leave()
    await pending
    assert.equal(reads, 1, 'do not refresh an unmounted category list')
    assert.deepEqual(store.categories, [])
    const release = store.retainCatalogue()
    await store.fetchCategories()
    assert.equal(store.categories[0].skill_count, 1)
    await store.createSkill({ category_id: 3 })
    assert.equal(store.categories[0].skill_count, 2)
    assert.equal(reads, 3)
    release()
    await store.fetchCategories()
    assert.equal(reads, 3, 'a fresh snapshot survives reopening')
  } finally { store.$dispose() }
})

test('an access change forgets skills and categories before late reads and writes can restore them', async () => {
  const cache = sessionReadCache(), delayed = deferred(), writing = deferred()
  let reads = 0
  const store = setup({
    getCategories: () => ++reads === 2 ? delayed.promise : Promise.resolve({ data: [{ id: reads }] }),
    getSkills: async () => ({ data: [{ id: 1, category_id: 1 }] }),
    createCategory: () => writing.promise,
  }, cache)
  try {
    await Promise.all([store.fetchCategories(), store.fetchSkills()])
    const old = store.fetchCategories(true), write = store.createCategory('Obsolete')
    await Promise.resolve()
    cache.invalidateSessionReads('privileges')
    assert.deepEqual(store.categories, [])
    assert.deepEqual(store.skills, [])
    assert.equal(reads, 2)
    await store.fetchCategories()
    delayed.resolve({ data: [{ id: 2 }] })
    writing.resolve({ data: { category: { id: 4, label: 'Obsolete' } } })
    await Promise.all([old, write])
    assert.deepEqual(store.categories, [{ id: 3 }])
  } finally { store.$dispose() }
})

test('file contents always belong to the latest selected path, including binary selection and close', async () => {
  const reads = new Map()
  const store = setup({ getFileContent: (_id, path) => { const read = deferred(); reads.set(path, read); return read.promise } })
  store.currentSkill = { id: 1 }
  const first = store.openFile({ path: 'a.md', text: true }), second = store.openFile({ path: 'b.md', text: true })
  reads.get('b.md').resolve({ data: { content: 'Synthetic B' } }); await second
  reads.get('a.md').resolve({ data: { content: 'Synthetic A' } }); await first
  assert.equal(store.currentPath, 'b.md'); assert.equal(store.currentContent, 'Synthetic B')
  for (const close of [() => store.openFile({ path: 'binary.png', text: false }), () => store.clearCurrent()]) {
    const pending = store.openFile({ path: 'pending.md', text: true })
    await close()
    reads.get('pending.md').resolve({ data: { content: 'Obsolete content' } }); await pending
    assert.equal(store.currentContent, ''); assert.equal(store.contentLoading, false)
  }
  store.$dispose()
})

test('opening another skill discards the old file list and content as one selection', async () => {
  const old = deferred(), current = deferred()
  const store = setup({ getFiles: async () => ({ data: [{ path: 'SKILL.md', text: true }] }),
    getFileContent: id => id === 1 ? old.promise : current.promise })
  const first = store.openSkill({ id: 1 })
  await Promise.resolve()
  const second = store.openSkill({ id: 2 })
  current.resolve({ data: { content: 'Synthetic second skill' } }); assert.equal(await second, true)
  old.resolve({ data: { content: 'Synthetic first skill' } }); assert.equal(await first, false)
  assert.equal(store.currentSkill.id, 2); assert.equal(store.currentContent, 'Synthetic second skill')
  store.$dispose()
})
