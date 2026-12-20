import type { Component } from 'vue'
import { modules as activeModules } from '@/modules'
import { useActiveCatalogueReader } from '@/core/util/facade'
import { useTeamStore } from './stores/teamStore'

export interface TeamMember { id: number; label: string; team_ids: number[]; has_avatar: boolean }
export interface TeamContribution {
  key: string
  labelKey: string
  component: Component
  privilege: string
  catalogue(): TeamMember[]
  retain?(): () => void
  load(): Promise<void>
  setMembership(teamId: number, memberId: number, present: boolean): Promise<void>
}
export interface LoadedTeamContribution { definition: TeamContribution; members: TeamMember[] }
const sources = import.meta.glob<{ default: TeamContribution }>('../../app/*/team.ts', { eager: true })
export const teamContributions = Object.entries(sources)
  .filter(([path]) => activeModules.includes(`app/${path.split('/')[3]}`))
  .map(([, module]) => module.default)

export function useTeamCatalogueReaders(available: () => TeamContribution[] | undefined) {
  const teams = useTeamStore()
  return useActiveCatalogueReader(available, definitions => {
    const releases = [teams.retainTeams(), ...definitions.map(definition => definition.retain?.())]
    return () => { for (const release of releases) release?.() }
  })
}
