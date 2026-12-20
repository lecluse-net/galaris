import assert from 'node:assert/strict'
import test from 'node:test'
import * as vue from 'vue'
import { deferred, loadTypescript } from '../../test-support/load-typescript.mjs'
import { isMailMessage } from './presentation.ts'

function browser(get) {
  const service = loadTypescript(new URL('./services/fileBrowserService.ts', import.meta.url), {
    '@/core/api': { api: { get } },
    '@/core/util/facade': {},
  })
  return loadTypescript(new URL('./browserState.ts', import.meta.url), {
    vue: { ...vue, onBeforeUnmount() {} },
    './presentation': { isMailMessage },
    './services/fileBrowserService': service,
  })
}

test('managed directories read all files in bounded batches after the first page', async () => {
  const files = Array.from({ length: 3000 }, (_, index) => ({ uri: `file://${index}` }))
  const requests = []
  const { useFileDirectories } = browser(async (_path, { params }) => {
    requests.push(params)
    const start = Number(params.cursor ?? 0)
    const end = start + params.limit
    const next = end < files.length ? String(end) : null
    return { data: { entries: files.slice(start, end), next_cursor: next, truncated: !!next } }
  })
  const directories = useFileDirectories(7, true, () => undefined)
  await Promise.all([directories.load('file://'), directories.load('file://')])
  assert.deepEqual(directories.directory('file://').entries, files)
  assert.ok(requests.every(({ agent_id, management }) => agent_id === 7 && management))
  assert.equal(requests[0].limit, 50)
  assert.equal(requests.length, 7)
})

test('a late page preserves refreshed metadata and merges duplicate URIs in place', async () => {
  const { createDirectoryState, loadFilePages } = browser()
  const state = createDirectoryState()
  const next = deferred(), waiting = deferred()
  const load = loadFilePages(state, cursor => {
    if (cursor) {
      waiting.resolve()
      return next.promise
    }
    return { entries: [{ uri: 'a', name: 'Old' }, { uri: 'b' }], next_cursor: 'more', truncated: true }
  }, new AbortController().signal)
  await waiting.promise
  state.entries = [{ uri: 'a', name: 'Fresh' }, state.entries[1]]
  next.resolve({ entries: [{ uri: 'c' }, { uri: 'b', name: 'Updated' }], next_cursor: null, truncated: false })
  await load
  assert.deepEqual(state.entries, [{ uri: 'a', name: 'Fresh' }, { uri: 'b', name: 'Updated' }, { uri: 'c' }])
})
