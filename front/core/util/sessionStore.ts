import { getCurrentInstance, onActivated, onDeactivated, reactive, ref, toRaw, watch } from 'vue'
import { isAxiosError } from 'axios'
import type { Pinia, StateTree, StoreDefinition, StoreGeneric, _GettersTree } from 'pinia'
import { AUTH_TOKEN_CHANGED_EVENT, sessionGeneration } from '@/core/api'

export interface StoreRequestState { pending: number; error: unknown }
const requests = new WeakMap<object, Record<string, StoreRequestState>>()
const requestVersions = new WeakMap<object, Map<string, symbol>>()

interface CatalogueRead {
  loadedAt?: number
  pending?: Promise<void>
  replacement?: Promise<void>
  controller?: AbortController
}
const catalogueReads = new WeakMap<object, Map<string, CatalogueRead>>()
const catalogueReaders = new WeakMap<object, Map<string, number>>()

/** Components own their subscriptions, independently from session-owned data. */
export function retainStoreCatalogue(store: object, key: string, onUnused?: () => void): () => void {
  const identity = toRaw(store)
  let readers = catalogueReaders.get(identity)
  if (!readers) { readers = new Map(); catalogueReaders.set(identity, readers) }
  readers.set(key, (readers.get(key) ?? 0) + 1)
  let released = false
  return () => {
    if (released || catalogueReaders.get(identity) !== readers) return
    released = true
    const remaining = readers.get(key)! - 1
    if (remaining) readers.set(key, remaining)
    else {
      readers.delete(key)
      onUnused?.()
    }
  }
}

export function hasStoreCatalogueReader(store: object, key: string): boolean {
  return catalogueReaders.get(toRaw(store))?.has(key) ?? false
}

/** Leave the snapshot cached while a view is hidden, but stop live refreshes. */
export function useActiveCatalogueReader<T>(source: () => T | undefined, retain: (value: T) => () => void) {
  const active = ref(true)
  if (getCurrentInstance()) {
    onDeactivated(() => { active.value = false })
    onActivated(() => { active.value = true })
  }
  watch(() => active.value ? source() : undefined, (value, _, cleanup) => {
    if (value !== undefined) cleanup(retain(value))
  }, { immediate: true, flush: 'sync' })
  return active
}

export interface CatalogueReadState {
  pending: boolean
  hasSnapshot: boolean
  accessDenied: boolean
  error: unknown
}
const catalogueStates = new WeakMap<object, Map<string, CatalogueReadState>>()
const emptyCatalogueState = (): CatalogueReadState => ({ pending: false, hasSnapshot: false, accessDenied: false, error: null })

export function storeCatalogueReadState(store: object, key: string): Readonly<CatalogueReadState> {
  return catalogueReadState(toRaw(store), key)
}

function catalogueReadState(identity: object, key: string): CatalogueReadState {
  let states = catalogueStates.get(identity)
  if (!states) { states = new Map(); catalogueStates.set(identity, states) }
  let state = states.get(key)
  if (!state) { state = reactive(emptyCatalogueState()); states.set(key, state) }
  return state
}

function clearCatalogueStates(identity: object): void {
  const reads = catalogueReads.get(identity)
  catalogueReads.delete(identity)
  for (const entry of reads?.values() ?? []) entry.controller?.abort()
  for (const state of catalogueStates.get(identity)?.values() ?? []) Object.assign(state, emptyCatalogueState())
}

export function isCatalogueAccessDenied(error: unknown): boolean {
  const status = isAxiosError(error) ? error.response?.status : undefined
  return status === 401 || status === 403
}

/** A maximum age is checked only on reads. Zero joins an in-flight refresh, while force supersedes it. */
export function loadStoreCatalogue(
  store: object, key: string, load: (current: () => boolean, signal: AbortSignal) => Promise<void>, force = false,
  clearOnDenied?: () => void, maxAgeMs = Infinity,
): Promise<void> {
  const identity = toRaw(store)
  let reads = catalogueReads.get(identity)
  if (!reads) { reads = new Map(); catalogueReads.set(identity, reads) }
  const existing = reads.get(key)
  // Keep the most recently used snapshots last, including cache hits.
  if (existing) { reads.delete(key); reads.set(key, existing) }
  if (!force && existing?.pending) return existing.pending
  if (!force && existing?.loadedAt !== undefined) {
    if (maxAgeMs === Infinity) return Promise.resolve()
    const age = Date.now() - existing.loadedAt
    if (age >= 0 && age < maxAgeMs) return Promise.resolve()
  }

  const session = sessionGeneration()
  const controller = new AbortController()
  const entry: CatalogueRead = { loadedAt: existing?.loadedAt, controller }
  const state = catalogueReadState(identity, key)
  const current = () => session === sessionGeneration()
    && catalogueReads.get(identity)?.get(key) === entry
  reads.set(key, entry)
  const pending = Promise.resolve().then(async () => {
    if (!current()) return entry.replacement
    try {
      await load(current, controller.signal)
      if (current()) {
        entry.loadedAt = Date.now()
        Object.assign(state, { hasSnapshot: true, accessDenied: false, error: null })
      }
    } catch (error) {
      if (current()) {
        delete entry.loadedAt
        if (isCatalogueAccessDenied(error)) {
          state.accessDenied = true
          state.hasSnapshot = false
          clearOnDenied?.()
        }
        state.error = error
        throw error
      }
    }
    return entry.replacement
  }).finally(() => {
    delete entry.pending
    delete entry.controller
    if (current()) state.pending = false
  })
  entry.pending = pending
  // A mounted view may still be awaiting its first read to choose a default.
  if (existing?.pending && hasStoreCatalogueReader(store, key)) existing.replacement = pending
  existing?.controller?.abort()
  state.pending = true
  return pending
}

/** Pass true for in-place edits and 'discard' when removing the data and its diagnostics. */
export function invalidateStoreCatalogue(store: object, key: string, mode: boolean | 'discard' = false): void {
  const identity = toRaw(store)
  const reads = catalogueReads.get(identity)
  if (!reads) return
  const previous = reads.get(key)
  if (mode === true && previous?.loadedAt !== undefined) reads.set(key, { loadedAt: previous.loadedAt })
  else reads.delete(key)
  previous?.controller?.abort()
  const state = catalogueStates.get(identity)?.get(key)
  if (state && mode === 'discard') Object.assign(state, emptyCatalogueState())
  else if (state) state.pending = false
}

export function hasStoreCatalogueRead(store: object, key: string): boolean {
  const identity = toRaw(store)
  const entry = catalogueReads.get(identity)?.get(key)
  return Boolean(entry && (entry.pending || catalogueStates.get(identity)?.get(key)?.hasSnapshot))
}

export function activeStoreCatalogueKeys(store: object): string[] {
  const identity = toRaw(store)
  const states = catalogueStates.get(identity)
  // A mounted reader must request its data again after a session or privilege
  // reset. An unrelated write cannot reauthorize it.
  return Array.from(catalogueReaders.get(identity)?.keys() ?? []).filter(key => {
    const state = states?.get(key)
    return state && (state.pending || state.hasSnapshot || state.error !== null)
  })
}

/** Unobserved projections can only keep a bounded set of completed, valid snapshots. */
export function pruneStoreCatalogues(store: object, drop: (key: string) => void, keep = 0): void {
  const identity = toRaw(store)
  const states = catalogueStates.get(identity)
  if (!states) return
  const retained = new Set(catalogueReaders.get(identity)?.keys())
  if (keep > 0) {
    for (const [key, read] of Array.from(catalogueReads.get(identity) ?? []).reverse()) {
      if (retained.has(key) || read.loadedAt === undefined || read.pending) continue
      retained.add(key)
      if (--keep === 0) break
    }
  }
  for (const [key, state] of states) {
    if (retained.has(key)) continue
    invalidateStoreCatalogue(store, key)
    states.delete(key)
    Object.assign(state, emptyCatalogueState())
    drop(key)
  }
}

/** Per-action diagnostics; aggregate loading flags remain compatible with existing consumers. */
export function storeRequests(store: object): Readonly<Record<string, StoreRequestState>> {
  const identity = toRaw(store)
  let state = requests.get(identity)
  if (!state) { state = reactive({}); requests.set(identity, state) }
  return state
}

/** Capture at action entry when its existing contract absorbs a read failure. */
export function storeRequestFailure(store: object, action: string): (error: unknown) => void {
  // Pinia devtools wraps an action's `this` in another proxy in development.
  const identity = toRaw(store)
  const versions = requestVersions.get(identity), version = versions?.get(action)
  const operation = requests.get(identity)?.[action]
  return error => {
    if (version && operation && versions?.get(action) === version && requests.get(identity)?.[action] === operation) {
      operation.error = error
    }
  }
}

/** Opt-in for session-owned snapshots, never for editor buffers or application preferences. */
export function withSessionScope<Id extends string, S extends StateTree, G extends _GettersTree<S>, A>(
  definition: StoreDefinition<Id, S, G, A>,
  options: {
    flags?: Partial<Record<keyof A, string>>
    reset?: (store: ReturnType<typeof definition>) => void
    subscribe?: (store: ReturnType<typeof definition>, reset: () => void) => () => void
  } = {},
): StoreDefinition<Id, S, G, A> {
  const installed = new WeakSet<object>()
  const useStore = (pinia?: Pinia | null, hot?: StoreGeneric) => {
    const store = definition(pinia, hot)
    const identity = toRaw(store)
    if (installed.has(store)) return store
    installed.add(store)
    const state = storeRequests(store) as Record<string, StoreRequestState>
    const flags = options.flags as Readonly<Record<string, string>> | undefined
    const pending = new Map<symbol, { action: string; flag?: string }>()
    const latest = new Map<string, symbol>()
    requestVersions.set(identity, latest)
    let session = sessionGeneration()
    function updateFlags(): void {
      const active = new Set([...pending.values()].map(value => value.flag))
      for (const flag of new Set(Object.values(flags ?? {}))) (store as StoreGeneric)[flag] = active.has(flag)
    }
    function reset(): void {
      clearCatalogueStates(identity)
      pending.clear()
      latest.clear()
      for (const action of Object.keys(state)) delete state[action]
      if (options.reset) options.reset(store)
      else store.$reset()
      updateFlags()
    }
    function sessionChanged(event?: Event): void {
      const next = sessionGeneration()
      if (next !== session || (event instanceof CustomEvent && event.detail === null)) {
        session = next
        reset()
      }
    }
    const unsubscribe = (store as StoreGeneric).$onAction(({ name, after, onError }) => {
      sessionChanged()
      // Synchronous query actions may run during rendering. Tracking them would
      // mutate a dependency of that render and cause a recursive update loop.
      if (!flags?.[name]) return
      const startedIn = session
      const key = Symbol(name), flag = flags?.[name]
      latest.set(name, key)
      state[name] ??= { pending: 0, error: null }
      const operation = state[name]!
      operation.pending++
      operation.error = null
      pending.set(key, { action: name, flag })
      function finish(error?: unknown): void {
        pending.delete(key)
        if (startedIn === session && state[name] === operation) {
          operation.pending--
          if (error !== undefined && latest.get(name) === key) operation.error = error
        } else if (error !== undefined && (store as StoreGeneric).error === error) {
          // HTTP rejects obsolete sessions before applying data. Its catch must
          // not replace the current session's diagnostics with that rejection.
          (store as StoreGeneric).error = null
        }
        updateFlags()
      }
      after(() => finish())
      onError(finish)
    }, true)
    window.addEventListener(AUTH_TOKEN_CHANGED_EVENT, sessionChanged)
    window.addEventListener('storage', sessionChanged)
    const unsubscribeCatalogue = options.subscribe?.(store, reset)
    const dispose = store.$dispose
    store.$dispose = () => {
      unsubscribe()
      unsubscribeCatalogue?.()
      pending.clear()
      window.removeEventListener(AUTH_TOKEN_CHANGED_EVENT, sessionChanged)
      window.removeEventListener('storage', sessionChanged)
      requests.delete(identity)
      requestVersions.delete(identity)
      catalogueReaders.delete(identity)
      clearCatalogueStates(identity)
      catalogueStates.delete(identity)
      dispose()
    }
    return store
  }
  return Object.assign(useStore, definition)
}
