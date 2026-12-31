import type { Component } from 'vue'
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
export let teamContributions: TeamContribution[] = []
export function configureTeams(items: TeamContribution[]) {
  teamContributions = items
}

export function useTeamCatalogueReaders(available: () => TeamContribution[] | undefined) {
  const teams = useTeamStore()
  return useActiveCatalogueReader(available, definitions => {
    const releases = [teams.retainTeams(), ...definitions.map(definition => definition.retain?.())]
    return () => { for (const release of releases) release?.() }
  })
}
