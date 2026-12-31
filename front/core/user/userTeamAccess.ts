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

export let userTeams: UserTeams | undefined
export function configureUserTeams(provider?: UserTeams) {
  userTeams = provider
}
