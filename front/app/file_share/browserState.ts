import { onBeforeUnmount, reactive, shallowReactive } from 'vue'
import { isMailMessage } from './presentation'
import { fileBrowserService, type FileEntry, type FileListing } from './services/fileBrowserService'

export interface DirectoryState {
  entries: FileEntry[]
  ancestors: FileEntry[]
  cursor: string | null
  loaded: boolean
  loading: boolean
  error: boolean
  incomplete: boolean
  version: number
}

export function createDirectoryState(): DirectoryState {
  return shallowReactive({ entries: [], ancestors: [], cursor: null, loaded: false, loading: false, error: false, incomplete: false, version: 0 })
}

export async function loadFilePages(
  state: DirectoryState,
  fetchPage: (cursor: string | null) => Promise<FileListing>,
  signal: AbortSignal,
  restart = false,
): Promise<void> {
  if (restart) state.cursor = null
  let cursor = state.cursor
  const cursors = new Set(cursor ? [cursor] : [])
  const entries = new Map<string, FileEntry>()
  let published: FileEntry[] | undefined
  state.loading = true
  state.error = false
  state.incomplete = false
  try {
    do {
      const result = await fetchPage(cursor)
      if (signal.aborted) return
      // Reindex only when resuming or when a metadata refresh replaced the list in flight.
      if (cursor && state.entries !== published) {
        entries.clear()
        for (const entry of state.entries) entries.set(entry.uri, entry)
      }
      for (const entry of result.entries) entries.set(entry.uri, entry)
      published = [...entries.values()]
      state.entries = published
      if (!cursor) state.version++
      if (!cursor || result.ancestors?.length) state.ancestors = result.ancestors ?? []
      // Providers can report truncation without a usable continuation.
      const next = result.next_cursor
      state.incomplete = next ? cursors.has(next) : result.truncated
      state.cursor = cursor = state.incomplete ? null : next
      state.loaded = true
      if (cursor) cursors.add(cursor)
      // IMAP lists its folders first, then pages through messages on scroll.
      if (result.entries.some(isMailMessage)) break
    } while (cursor)
  } catch {
    if (!signal.aborted) state.error = true
  } finally {
    if (!signal.aborted) state.loading = false
  }
}

export function useFileDirectories(agentId: number, management: boolean, recommendedLimit: (uri: string) => number | undefined) {
  const directories = reactive(new Map<string, DirectoryState>())
  const requests = new Map<string, { controller: AbortController; completion: Promise<void> }>()
  function directory(uri: string): DirectoryState {
    if (!directories.has(uri)) directories.set(uri, createDirectoryState())
    return directories.get(uri)!
  }
  function findDirectory(uri: string): DirectoryState | undefined {
    return directories.get(uri)
  }
  function cancel(uri: string): void {
    const request = requests.get(uri)
    if (!request) return
    request.controller.abort()
    requests.delete(uri)
    directory(uri).loading = false
  }
  function invalidate(uri: string): void {
    const prefix = uri.replace(/\/?$/, '/')
    // Cancel pending pages before a mutation refresh can publish stale paths again.
    for (const key of requests.keys()) cancel(key)
    for (const [key, state] of directories) {
      if (key === uri || key.startsWith(prefix)) directories.delete(key)
      else {
        state.entries = state.entries.filter(entry => entry.uri !== uri && !entry.uri.startsWith(prefix))
        state.version++
      }
    }
  }
  function load(uri: string, restart = false): Promise<void> {
    const pending = requests.get(uri)
    if (pending) return pending.completion
    const controller = new AbortController()
    const { signal } = controller
    // The managed root already scans 500 records per call. Keep the first page small.
    const limit = recommendedLimit(uri) ?? (uri === 'file://' ? 500 : undefined)
    const completion = loadFilePages(directory(uri),
      cursor => fileBrowserService.list(agentId, uri, cursor, signal, management, cursor ? limit : undefined),
      signal, restart)
      .finally(() => { if (!signal.aborted) requests.delete(uri) })
    requests.set(uri, { controller, completion })
    return completion
  }
  onBeforeUnmount(() => { for (const request of requests.values()) request.controller.abort() })
  return { directory, findDirectory, load, cancel, invalidate }
}
export type FileDirectories = ReturnType<typeof useFileDirectories>
