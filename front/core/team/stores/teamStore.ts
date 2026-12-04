import { defineStore } from 'pinia'
import { sessionGeneration } from '@/core/api'
import { hasStoreCatalogueRead, invalidateStoreCatalogue, loadStoreCatalogue, onSessionReadInvalidation, withSessionScope } from '@/core/util/facade'
import { observeUserAvatarChanges } from '@/userAvatarEvents'
import { teamService, type Team, type TeamWrite } from '../services/teamService'

type TeamOption = Pick<Team, 'id' | 'name' | 'order'>

export const useTeamStore = withSessionScope(defineStore('team', {
  state: () => ({ teams: [] as Team[], agentGroups: [] as TeamOption[], loading: false }),
  actions: {
    load(force = false): Promise<void> {
      return loadStoreCatalogue(this, 'teams', async current => {
        const teams = await teamService.list()
        if (current()) this.teams = teams
      }, force, () => { this.teams = [] })
    },
    loadAgentGroups(read: () => Promise<TeamOption[]>, force = false): Promise<void> {
      return loadStoreCatalogue(this, 'agent-groups', async current => {
        const groups = await read()
        if (current()) this.agentGroups = groups
      }, force, () => { this.agentGroups = [] })
    },
    async save(values: TeamWrite, id?: number): Promise<Team> {
      const session = sessionGeneration()
      const row = await teamService.save(values, id)
      if (session === sessionGeneration()) {
        invalidateStoreCatalogue(this, 'teams', true)
        const index = this.teams.findIndex(team => team.id === row.id)
        if (index >= 0) this.teams.splice(index, 1, row)
        else this.teams.push(row)
        this.teams.sort((a, b) => a.order - b.order || a.name.localeCompare(b.name) || a.id - b.id)
        invalidateStoreCatalogue(this, 'agent-groups', true)
        const group = { id: row.id, name: row.name, order: row.order }
        this.agentGroups = [...this.agentGroups.filter(item => item.id !== row.id), group]
          .sort((a, b) => a.order - b.order || a.name.localeCompare(b.name) || a.id - b.id)
      }
      return row
    },
    async remove(id: number): Promise<void> {
      const session = sessionGeneration()
      await teamService.remove(id)
      if (session !== sessionGeneration()) return
      invalidateStoreCatalogue(this, 'teams', true)
      invalidateStoreCatalogue(this, 'agent-groups', true)
      this.teams = this.teams.filter(team => team.id !== id)
      this.agentGroups = this.agentGroups.filter(team => team.id !== id)
    },
    async move(id: number, target: number, after: boolean): Promise<void> {
      const session = sessionGeneration()
      await teamService.move(id, target, after)
      if (session !== sessionGeneration()) return
      invalidateStoreCatalogue(this, 'agent-groups', true)
      await this.load(true)
      if (session !== sessionGeneration()) return
      const order = new Map(this.teams.map(team => [team.id, team.order]))
      this.agentGroups = this.agentGroups.map(group => ({ ...group, order: order.get(group.id) ?? group.order }))
        .sort((a, b) => a.order - b.order || a.name.localeCompare(b.name) || a.id - b.id)
    },
    async refreshSummaries(): Promise<void> {
      if (hasStoreCatalogueRead(this, 'teams')) await this.load(true).catch(() => undefined)
    },
    async setHumanMembership(team: number, human: number, present: boolean, deferRefresh = false): Promise<void> {
      const session = sessionGeneration()
      await teamService.membership(team, human, present)
      if (session !== sessionGeneration()) return
      if (deferRefresh) invalidateStoreCatalogue(this, 'teams')
      else await this.refreshSummaries()
    },
    async assignManager(team: number, human: number): Promise<void> {
      const session = sessionGeneration()
      await teamService.assignManager(team, human)
      if (session !== sessionGeneration()) return
      const row = this.teams.find(item => item.id === team)
      if (row && row.manager_user_id !== human) {
        row.manager_user_id = human
        row.manager = row.human_members.find(member => member.id === human) ?? null
      }
      await this.refreshSummaries()
    },
  },
}), {
  flags: { load: 'loading', loadAgentGroups: 'loading' },
  subscribe(store) {
    const accountChanged = onSessionReadInvalidation('team-summaries', () => { void store.refreshSummaries() })
    const photoChanged = observeUserAvatarChanges(() => store.refreshSummaries())
    return () => { accountChanged(); photoChanged() }
  },
})
