import { defineStore } from 'pinia'
import {
  activeStoreCatalogueKeys, hasStoreCatalogueReader, invalidateStoreCatalogue, isCatalogueAccessDenied, loadStoreCatalogue,
  onSessionReadInvalidation, pruneStoreCatalogues, retainStoreCatalogue, storeCatalogueReadState, withSessionScope,
} from '@/core/util/facade'
import { sessionGeneration } from '@/core/api'
import { calendarService, type CalendarConnection, type CalendarFeed } from '../services/calendarService'

const catalogueMaxAgeMs = 300_000
const feedKey = (agent: number | null) => agent === null ? 'personal' : `agent:${agent}`

// Individual reads can provision a missing feed and lock the account. Bound
// concurrent probes even when the grouped endpoint is temporarily unavailable.
async function readSources(connections: CalendarConnection[], signal: AbortSignal, grouped?: Map<number, CalendarFeed[]>) {
  const results: PromiseSettledResult<CalendarFeed[]>[] = []
  let next = 0
  async function worker() {
    while (next < connections.length && !signal.aborted) {
      const index = next++, id = connections[index]!.id
      try {
        const value = grouped?.get(id) ?? await calendarService.list(id, signal)
        results[index] = { status: 'fulfilled', value }
      } catch (reason) {
        results[index] = { status: 'rejected', reason }
      }
    }
  }
  await Promise.all(Array.from({ length: Math.min(4, connections.length) }, worker))
  return results
}

export const useCalendarCatalogueStore = withSessionScope(defineStore('calendar-catalogue', {
  state: () => ({
    connections: [] as CalendarConnection[],
    personal: [] as CalendarFeed[],
    byAgent: {} as Partial<Record<number, CalendarFeed[]>>,
    failed: {} as Partial<Record<number, boolean>>,
  }),
  actions: {
    retainConnections(): () => void {
      return retainStoreCatalogue(this, 'connections', () => this.prune(8))
    },
    retainFeeds(agent: number | null): () => void {
      return retainStoreCatalogue(this, feedKey(agent), () => this.prune(8))
    },
    prune(keep = 0): void {
      pruneStoreCatalogues(this, key => {
        if (key === 'connections') this.connections = []
        else if (key === 'personal') this.personal = []
        else {
          const agent = Number(key.slice('agent:'.length))
          delete this.byAgent[agent]
          delete this.failed[agent]
        }
      }, keep)
    },
    loadConnections(force: boolean | 'refresh' = false): Promise<void> {
      return loadStoreCatalogue(this, 'connections', async (current, signal) => {
        const connections = await calendarService.connections(signal)
        if (!current()) return
        // The options cover every agent. Forget changed inactive sources now,
        // without rereading those calendars or discarding unrelated snapshots.
        for (const agent of Object.keys(this.byAgent).map(Number)) {
          const key = `agent:${agent}`
          if (hasStoreCatalogueReader(this, key)) continue
          const previous = this.connections.filter(row => row.agent_id === agent)
          const next = connections.filter(row => row.agent_id === agent)
          if (previous.length === next.length && previous.every((row, i) => row.id === next[i]?.id)) continue
          invalidateStoreCatalogue(this, key, 'discard')
          delete this.byAgent[agent]
          delete this.failed[agent]
        }
        this.connections = connections
      }, force === true, () => {
        this.connections = []
        this.byAgent = {}
        this.prune()
        for (const key of activeStoreCatalogueKeys(this)) {
          if (!key.startsWith('agent:')) continue
          this.failed[Number(key.slice('agent:'.length))] = true
          invalidateStoreCatalogue(this, key)
        }
      }, force === 'refresh' ? 0 : catalogueMaxAgeMs)
    },
    loadFeeds(agent: number | null, force: boolean | 'refresh' = false): Promise<void> {
      if (agent === null) {
        return loadStoreCatalogue(this, 'personal', async (current, signal) => {
          // The personal read includes the built-in calendar and existing provider feeds.
          // Only new accounts still need individual initialization.
          const [feeds, options] = await Promise.allSettled([calendarService.personal(signal), this.loadConnections()])
          if (!current()) return
          if (feeds.status === 'rejected') throw feeds.reason
          if (options.status === 'rejected') {
            this.personal = feeds.value
            throw new Error('Calendar connection options unavailable', { cause: options.reason })
          }
          const known = new Set(feeds.value.map(feed => feed.connection_id))
          const missing = this.connections.filter(row => row.agent_id === null && !known.has(row.id))
          const results = await readSources(missing, signal)
          if (!current()) return
          this.personal = feeds.value.concat(results.flatMap(result => result.status === 'fulfilled'
            ? result.value.filter(feed => feed.agent_id === null) : []))
          const failure = results.find(result => result.status === 'rejected')
          if (failure) {
            // A denial for one provider must not clear the user's other calendars.
            if (isCatalogueAccessDenied(failure.reason)) throw new Error('Calendar connection unavailable', { cause: failure.reason })
            throw failure.reason
          }
        }, force === true, () => { this.personal = [] }, force === 'refresh' ? 0 : catalogueMaxAgeMs)
      }
      return loadStoreCatalogue(this, feedKey(agent), async (current, signal) => {
        try { await this.loadConnections() }
        catch (error) {
          if (current()) this.failed[agent] = true
          throw error
        }
        if (!current()) return
        const connections = this.connections.filter(connection => connection.agent_id === agent)
        const grouped = new Map<number, CalendarFeed[]>()
        if (connections.length > 1) {
          const existing = await calendarService.listForAgent(agent, signal).catch(error => {
            if (!isCatalogueAccessDenied(error)) return []
            if (current()) this.failed[agent] = true
            throw error
          })
          if (!current()) return
          for (const feed of existing) {
            const rows = grouped.get(feed.connection_id) ?? []
            rows.push(feed)
            grouped.set(feed.connection_id, rows)
          }
        }
        const results = await readSources(connections, signal, grouped)
        if (!current()) return
        const previous = this.byAgent[agent] ?? []
        this.byAgent[agent] = results.flatMap((result, index) => {
          if (result.status === 'fulfilled') return result.value
          if (isCatalogueAccessDenied(result.reason)) return []
          return previous.filter(feed => feed.connection_id === connections[index]?.id)
        })
        this.failed[agent] = results.some(result => result.status === 'rejected')
        const failure = results.find(result => result.status === 'rejected')
        if (failure) {
          const transient = results.find(result => result.status === 'rejected' && !isCatalogueAccessDenied(result.reason))
          if (transient?.status === 'rejected') throw transient.reason
          if (results.every(result => result.status === 'rejected')) throw failure.reason
          // A per-connection denial cannot revoke the other successful projections.
          throw new Error('Part of the calendar catalogue was unavailable', { cause: failure.reason })
        }
      }, force === true, () => { delete this.byAgent[agent] }, force === 'refresh' ? 0 : catalogueMaxAgeMs)
    },
    applyFeedChange(feed: CalendarFeed, saved?: CalendarFeed): void {
      invalidateStoreCatalogue(this, feedKey(feed.agent_id), true)
      const rows = feed.agent_id === null ? this.personal : this.byAgent[feed.agent_id]
      if (!rows) return
      const index = rows.findIndex(row => row.id === feed.id)
      if (index !== -1) rows.splice(index, 1, ...(saved ? [saved] : []))
    },
    async updateFeed(feed: CalendarFeed, data: Parameters<typeof calendarService.updateFeed>[1]): Promise<void> {
      const session = sessionGeneration()
      const saved = await calendarService.updateFeed(feed.id, data)
      if (session === sessionGeneration()) this.applyFeedChange(feed, saved)
    },
    async deleteFeed(feed: CalendarFeed): Promise<void> {
      const session = sessionGeneration()
      await calendarService.deleteFeed(feed.id)
      if (session === sessionGeneration()) this.applyFeedChange(feed)
    },
  },
}), {
  subscribe(store, reset) {
    const privileges = onSessionReadInvalidation('privileges', reset)
    const connections = onSessionReadInvalidation('calendar-connections', connectionId => {
      if (connectionId === 'personal') {
        const open = activeStoreCatalogueKeys(store).includes('personal')
        if (open || storeCatalogueReadState(store, 'connections').pending) void store.loadConnections(true).catch(() => undefined)
        else invalidateStoreCatalogue(store, 'connections')
        if (open) void store.loadFeeds(null, true).catch(() => undefined)
        else {
          invalidateStoreCatalogue(store, 'personal', 'discard')
          store.personal = []
        }
        return
      }
      if (connectionId !== undefined) {
        // Existing feeds are independent of account parameters. A missing feed
        // may now have the parameters required for its initial provisioning.
        const source = store.connections.find(row => row.id === Number(connectionId))
        if (!source) return
        const feeds = source.agent_id === null ? store.personal : store.byAgent[source.agent_id]
        if (feeds?.some(feed => feed.connection_id === source.id)) return
        const key = feedKey(source.agent_id)
        if (hasStoreCatalogueReader(store, key)) void store.loadFeeds(source.agent_id, true).catch(() => undefined)
        else {
          invalidateStoreCatalogue(store, key, 'discard')
          if (source.agent_id === null) store.personal = []
          else {
            delete store.byAgent[source.agent_id]
            delete store.failed[source.agent_id]
          }
        }
        return
      }
      store.prune()
      // Feed loads join the same options read, including while it is in flight.
      for (const key of activeStoreCatalogueKeys(store)) {
        if (key === 'connections') void store.loadConnections(true).catch(() => undefined)
        else if (key.startsWith('agent:')) void store.loadFeeds(Number(key.slice('agent:'.length)), true).catch(() => undefined)
      }
    })
    return () => { privileges(); connections() }
  },
})
