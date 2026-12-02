import { defineAsyncComponent } from 'vue'
import type { TeamContribution } from '@/core/team'
import { teamService } from './services/teamService'
import { useAgentStore } from './stores/agentStore'

export default {
  key: 'agents',
  labelKey: 'team.agents',
  component: defineAsyncComponent(() => import('./components/TeamAgentMembers.vue')),
  privilege: 'TEAM_ACCESS',
  catalogue: () => useAgentStore().teamMembers,
  load: () => useAgentStore().loadTeamMembers(),
  setMembership: teamService.membership,
} satisfies TeamContribution
