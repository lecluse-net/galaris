import api from '@/core/api'
import { invalidateSessionReads } from '@/core/util/facade'

export interface TeamWrite { name: string; description: string; manager_user_id?: number }
export interface Team extends Omit<TeamWrite, 'manager_user_id'> {
  id: number; order: number; human_count: number; human_members: Human[]
  manager_user_id: number | null; manager: Human | null
}
export interface Human { id: number; label: string; active: boolean; avatar_url: string | null }
export interface HumanSelection { id: number; teams: { id: number; name: string; order: number }[] }
export const teamService = {
  async humanSelection(signal?: AbortSignal): Promise<HumanSelection[]> {
    return (await api.get<HumanSelection[]>('/teams/human-selection', { signal })).data
  },
  async myTeams(userId: number, signal?: AbortSignal): Promise<HumanSelection['teams']> {
    const { data } = await api.get<HumanSelection[]>('/teams/human-selection', { params: { self_only: true }, signal })
    return data.find(item => item.id === userId)?.teams ?? []
  },
  async list(userId?: number, signal?: AbortSignal): Promise<Team[]> {
    return (await api.get<Team[]>('/teams', { params: { user_id: userId }, signal })).data
  },
  async save(data: TeamWrite, id?: number): Promise<Team> {
    const response = id ? await api.put<Team>(`/teams/${id}`, data) : await api.post<Team>('/teams', data)
    invalidateSessionReads('agent-selection')
    return response.data
  },
  async remove(id: number): Promise<void> {
    await api.delete(`/teams/${id}`)
    invalidateSessionReads('agent-selection')
    invalidateSessionReads('agent-catalogue')
  },
  async move(id: number, target: number, after: boolean): Promise<void> {
    await api.put(`/teams/${id}/position`, { target_team_id: target, after })
    invalidateSessionReads('agent-selection')
  },
  async humans(search = '', activeOnly?: boolean): Promise<Human[]> {
    return (await api.get<Human[]>('/teams/humans', { params: { search, active_only: activeOnly } })).data
  },
  async members(id: number): Promise<Human[]> { return (await api.get<Human[]>(`/teams/${id}/humans`)).data },
  async membership(team: number, human: number, present: boolean): Promise<void> {
    await api.put(`/teams/${team}/humans/${human}`, { present })
    invalidateSessionReads('agent-selection')
    invalidateSessionReads('agent-catalogue')
  },
  async assignManager(team: number, human: number): Promise<void> {
    await api.put(`/teams/${team}/manager`, { user_id: human })
  },
}
