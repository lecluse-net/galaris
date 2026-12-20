import { defineAsyncComponent } from 'vue'
import type { TeamContribution } from '@/core/team'
import { retainStoreCatalogue } from '@/core/util/facade'
import { teamService } from './services/teamService'
import { useAgentStore } from './stores/agentStore'

export default {
  key: 'agents',
  labelKey: 'team.agents',
  component: defineAsyncComponent(() => import('./components/TeamAgentMembers.vue')),
  privilege: 'TEAM_ACCESS',
  catalogue: () => useAgentStore().teamMembers,
  retain: () => retainStoreCatalogue(useAgentStore(), 'team-members'),
  load: () => useAgentStore().loadTeamMembers(),
  setMembership: teamService.membership,
} satisfies TeamContribution
