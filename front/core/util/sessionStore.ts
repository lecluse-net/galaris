import { reactive, toRaw } from 'vue'
import { isAxiosError } from 'axios'
import type { Pinia, StateTree, StoreDefinition, StoreGeneric, _GettersTree } from 'pinia'
import { AUTH_TOKEN_CHANGED_EVENT, sessionGeneration } from '@/core/api'

export interface StoreRequestState { pending: number; error: unknown }
const requests = new WeakMap<object, Record<string, StoreRequestState>>()
const requestVersions = new WeakMap<object, Map<string, symbol>>()

interface CatalogueRead { pending?: Promise<void>; loaded: boolean }
const catalogueReads = new WeakMap<object, Map<string, CatalogueRead>>()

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
  for (const state of catalogueStates.get(identity)?.values() ?? []) Object.assign(state, emptyCatalogueState())
}

export function isCatalogueAccessDenied(error: unknown): boolean {
  const status = isAxiosError(error) ? error.response?.status : undefined
  return status === 401 || status === 403
}

/** Deduplicate catalogue reads while the store itself owns the reactive data. */
export function loadStoreCatalogue(
  store: object, key: string, load: (current: () => boolean) => Promise<void>, force = false,
  clearOnDenied?: () => void,
): Promise<void> {
  const identity = toRaw(store)
  let reads = catalogueReads.get(identity)
  if (!reads) { reads = new Map(); catalogueReads.set(identity, reads) }
  const existing = reads.get(key)
  if (!force && existing?.pending) return existing.pending
  if (!force && existing?.loaded) return Promise.resolve()

  const session = sessionGeneration()
  const entry: CatalogueRead = { loaded: existing?.loaded ?? false }
  const state = catalogueReadState(identity, key)
  const current = () => session === sessionGeneration()
    && catalogueReads.get(identity)?.get(key) === entry
  reads.set(key, entry)
  const pending = Promise.resolve().then(async () => {
    if (!current()) return
    try {
      await load(current)
      if (current()) {
        entry.loaded = true
        Object.assign(state, { hasSnapshot: true, accessDenied: false, error: null })
      }
    } catch (error) {
      if (current()) {
        entry.loaded = false
        if (isCatalogueAccessDenied(error)) {
          state.accessDenied = true
          state.hasSnapshot = false
          clearOnDenied?.()
        }
        state.error = error
        throw error
      }
    }
  }).finally(() => {
    delete entry.pending
    if (current()) state.pending = false
  })
  entry.pending = pending
  state.pending = true
  return pending
}

export function invalidateStoreCatalogue(store: object, key: string, updatedInPlace = false): void {
  const identity = toRaw(store)
  const reads = catalogueReads.get(identity)
  if (!reads) return
  if (updatedInPlace && reads.get(key)?.loaded) reads.set(key, { loaded: true })
  else reads.delete(key)
  const state = catalogueStates.get(identity)?.get(key)
  if (state) state.pending = false
}

export function hasStoreCatalogueRead(store: object, key: string): boolean {
  const identity = toRaw(store)
  const entry = catalogueReads.get(identity)?.get(key)
  return Boolean(entry && (entry.pending || catalogueStates.get(identity)?.get(key)?.hasSnapshot))
}

export function activeStoreCatalogueKeys(store: object): string[] {
  const identity = toRaw(store)
  return Array.from(catalogueReads.get(identity) ?? [])
    .filter(([key, entry]) => Boolean(entry.pending || catalogueStates.get(identity)?.get(key)?.hasSnapshot))
    .map(([key]) => key)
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
    subscribe?: (store: ReturnType<typeof definition>) => () => void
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
      catalogueReads.delete(identity)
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
    const unsubscribeCatalogue = options.subscribe?.(store)
    const dispose = store.$dispose
    store.$dispose = () => {
      unsubscribe()
      unsubscribeCatalogue?.()
      pending.clear()
      window.removeEventListener(AUTH_TOKEN_CHANGED_EVENT, sessionChanged)
      window.removeEventListener('storage', sessionChanged)
      requests.delete(identity)
      requestVersions.delete(identity)
      catalogueReads.delete(identity)
      clearCatalogueStates(identity)
      catalogueStates.delete(identity)
      dispose()
    }
    return store
  }
  return Object.assign(useStore, definition)
}
