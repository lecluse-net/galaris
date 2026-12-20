import { defineAsyncComponent } from 'vue'
import type { UserTeams } from '@/core/user'
import { useTeamStore } from './stores/teamStore'
import { teamService } from './services/teamService'

export default {
  catalogue: () => useTeamStore().teams,
  retainCatalogue: () => useTeamStore().retainTeams(),
  async loadCatalogue() { await useTeamStore().load() },
  listMemberships: (userId: number) => teamService.list(userId),
  membership: (teamId: number, userId: number, present: boolean) => useTeamStore().setHumanMembership(teamId, userId, present),
  assignManager: (teamId: number, userId: number) => useTeamStore().assignManager(teamId, userId),
  manager: defineAsyncComponent(() => import('./components/TeamManager.vue')),
} satisfies UserTeams
