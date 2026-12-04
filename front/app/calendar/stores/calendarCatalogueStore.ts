import { defineStore } from 'pinia'
import { activeStoreCatalogueKeys, hasStoreCatalogueRead, invalidateStoreCatalogue, isCatalogueAccessDenied, loadStoreCatalogue, onSessionReadInvalidation, withSessionScope } from '@/core/util/facade'
import { sessionGeneration } from '@/core/api'
import { calendarService, type CalendarConnection, type CalendarFeed } from '../services/calendarService'

export const useCalendarCatalogueStore = withSessionScope(defineStore('calendar-catalogue', {
  state: () => ({
    connections: [] as CalendarConnection[],
    byAgent: {} as Partial<Record<number, CalendarFeed[]>>,
    failed: {} as Partial<Record<number, boolean>>,
  }),
  actions: {
    loadConnections(force = false): Promise<void> {
      return loadStoreCatalogue(this, 'connections', async current => {
        const connections = await calendarService.connections()
        if (current()) this.connections = connections
      }, force, () => {
        this.connections = []
        this.byAgent = {}
        for (const key of activeStoreCatalogueKeys(this)) {
          if (!key.startsWith('agent:')) continue
          this.failed[Number(key.slice('agent:'.length))] = true
          invalidateStoreCatalogue(this, key)
        }
      })
    },
    loadFeeds(agent: number, force = false): Promise<void> {
      return loadStoreCatalogue(this, `agent:${agent}`, async current => {
        try { await this.loadConnections() }
        catch (error) {
          if (current()) this.failed[agent] = true
          throw error
        }
        if (!current()) return
        const connections = this.connections.filter(connection => connection.agent_id === agent)
        const grouped = new Map<number, CalendarFeed[]>()
        if (connections.length > 1) {
          const existing = await calendarService.listForAgent(agent).catch(() => [])
          if (!current()) return
          for (const feed of existing) {
            const rows = grouped.get(feed.connection_id) ?? []
            rows.push(feed)
            grouped.set(feed.connection_id, rows)
          }
        }
        const results = await Promise.allSettled(connections.map(connection => (
          grouped.get(connection.id) ?? calendarService.list(connection.id)
        )))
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
      }, force, () => { delete this.byAgent[agent] })
    },
    async updateFeed(feed: CalendarFeed, data: Parameters<typeof calendarService.updateFeed>[1]): Promise<void> {
      const session = sessionGeneration()
      const saved = await calendarService.updateFeed(feed.id, data)
      if (session !== sessionGeneration()) return
      invalidateStoreCatalogue(this, `agent:${feed.agent_id}`, true)
      const rows = this.byAgent[feed.agent_id]
      if (rows) this.byAgent[feed.agent_id] = rows.map(row => row.id === feed.id ? saved : row)
    },
    async deleteFeed(feed: CalendarFeed): Promise<void> {
      const session = sessionGeneration()
      await calendarService.deleteFeed(feed.id)
      if (session !== sessionGeneration()) return
      invalidateStoreCatalogue(this, `agent:${feed.agent_id}`, true)
      const rows = this.byAgent[feed.agent_id]
      if (rows) this.byAgent[feed.agent_id] = rows.filter(row => row.id !== feed.id)
    },
  },
}), {
  subscribe(store) {
    return onSessionReadInvalidation('calendar-connections', () => {
      if (!hasStoreCatalogueRead(store, 'connections')) return
      const session = sessionGeneration()
      const keys = activeStoreCatalogueKeys(store).filter(key => key.startsWith('agent:'))
      for (const key of keys) invalidateStoreCatalogue(store, key)
      void store.loadConnections(true).then(() => {
        if (session === sessionGeneration()) {
          return Promise.allSettled(keys.map(key => store.loadFeeds(Number(key.slice('agent:'.length)))))
        }
      }).catch(() => undefined)
    })
  },
})
