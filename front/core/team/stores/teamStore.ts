import { defineStore } from 'pinia'
import { captureAdministrationAccess, observeAdministrationAccess } from '@/core/authorize/facade'
import {
  hasStoreCatalogueRead, hasStoreCatalogueReader, invalidateStoreCatalogue, loadStoreCatalogue,
  onSessionReadInvalidation, retainStoreCatalogue, withSessionScope,
} from '@/core/util/facade'
import { observeUserAvatarChanges } from '@/core/util/composition/people/userAvatarEvents'
import { teamService, type Team, type TeamWrite } from '../services/teamService'

type TeamOption = Pick<Team, 'id' | 'name' | 'order'>

export const useTeamStore = withSessionScope(defineStore('team', {
  state: () => ({ accessRevision: 0, teams: [] as Team[], agentGroups: [] as TeamOption[], loading: false }),
  actions: {
    retainTeams(): () => void {
      return retainStoreCatalogue(this, 'teams')
    },
    load(force = false): Promise<void> {
      return loadStoreCatalogue(this, 'teams', async (current, signal) => {
        const teams = await teamService.list(undefined, signal)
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
      const current = captureAdministrationAccess(this)
      const row = await teamService.save(values, id)
      if (current()) {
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
      const current = captureAdministrationAccess(this)
      await teamService.remove(id)
      if (!current()) return
      invalidateStoreCatalogue(this, 'teams', true)
      invalidateStoreCatalogue(this, 'agent-groups', true)
      this.teams = this.teams.filter(team => team.id !== id)
      this.agentGroups = this.agentGroups.filter(team => team.id !== id)
    },
    async move(id: number, target: number, after: boolean): Promise<void> {
      const current = captureAdministrationAccess(this)
      await teamService.move(id, target, after)
      if (!current()) return
      invalidateStoreCatalogue(this, 'agent-groups', true)
      await this.load(true)
      if (!current()) return
      const order = new Map(this.teams.map(team => [team.id, team.order]))
      this.agentGroups = this.agentGroups.map(group => ({ ...group, order: order.get(group.id) ?? group.order }))
        .sort((a, b) => a.order - b.order || a.name.localeCompare(b.name) || a.id - b.id)
    },
    async refreshSummaries(): Promise<void> {
      if (!hasStoreCatalogueRead(this, 'teams')) return
      if (!hasStoreCatalogueReader(this, 'teams')) {
        invalidateStoreCatalogue(this, 'teams')
        this.teams = []
        return
      }
      await this.load(true).catch(() => undefined)
    },
    async setHumanMembership(team: number, human: number, present: boolean, deferRefresh = false): Promise<void> {
      const current = captureAdministrationAccess(this)
      await teamService.membership(team, human, present)
      if (!current()) return
      if (deferRefresh) invalidateStoreCatalogue(this, 'teams')
      else await this.refreshSummaries()
    },
    async assignManager(team: number, human: number): Promise<void> {
      const current = captureAdministrationAccess(this)
      await teamService.assignManager(team, human)
      if (!current()) return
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
  subscribe(store, reset) {
    const privileges = observeAdministrationAccess(store, reset)
    const accountChanged = onSessionReadInvalidation('team-summaries', () => { void store.refreshSummaries() })
    const photoChanged = observeUserAvatarChanges(() => store.refreshSummaries())
    return () => { privileges(); accountChanged(); photoChanged() }
  },
})
