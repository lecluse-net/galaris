import { defineAsyncComponent } from 'vue'
import { useTeamStore } from './stores/teamStore'
import { teamService } from './services/teamService'

import type { Component } from 'vue'

export interface UserTeams {
  manager: Component
  catalogue(): { id: number; name: string; manager_user_id: number | null }[]
  retainCatalogue(): () => void
  loadCatalogue(): Promise<void>
  listMemberships(userId: number): Promise<{ id: number; name: string; manager_user_id: number | null }[]>
  membership(teamId: number, userId: number, present: boolean): Promise<void>
  assignManager(teamId: number, userId: number): Promise<void>
}

export const userTeams = {
  catalogue: () => useTeamStore().teams,
  retainCatalogue: () => useTeamStore().retainTeams(),
  async loadCatalogue() { await useTeamStore().load() },
  listMemberships: (userId: number) => teamService.list(userId),
  membership: (teamId: number, userId: number, present: boolean) => useTeamStore().setHumanMembership(teamId, userId, present),
  assignManager: (teamId: number, userId: number) => useTeamStore().assignManager(teamId, userId),
  manager: defineAsyncComponent(() => import('./components/TeamManager.vue')),
} satisfies UserTeams
