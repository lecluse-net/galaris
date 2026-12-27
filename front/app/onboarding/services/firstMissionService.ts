import api from '@/core/api'
import { readDialogueAgentMemberships } from '@/core/util/composition/people/personMemberships'

export interface MissionAgent { agent_id: number; display_name: string; active: boolean; team_heading?: string; without_team?: boolean }
export interface MissionJob { room: string; client: string; text: string; message: string | null }
export interface MissionWork { id: string; label: string; status: string; paused: boolean }
export interface MissionDocument { id: string; label: string; uri: string }

export const firstMissionService = {
  async agents(signal: AbortSignal): Promise<MissionAgent[]> {
    const status = (await api.get<{ enabled: boolean; chat_enabled: boolean }>('/chat/status', { signal })).data
    if (!status.enabled || !status.chat_enabled) return []
    const agents = (await api.get<{ agents: MissionAgent[] }>('/chat/recipients', { params: { page: 1, page_size: 500 }, signal })).data.agents.filter(agent => agent.active)
    let memberships: Awaited<ReturnType<typeof readDialogueAgentMemberships>>
    try { memberships = await readDialogueAgentMemberships(signal) }
    catch (error) { if (signal.aborted) throw error; return agents }
    const eligible = new Set(agents.map(agent => agent.agent_id))
    const visible = [...agents, ...memberships.filter(agent => agent.label && !eligible.has(agent.id))
      .map(agent => ({ agent_id: agent.id, display_name: agent.label, active: false }))]
    const byId = new Map(memberships.map(agent => [agent.id, agent.teams ?? []]))
    const teams = [...new Map(memberships.flatMap(agent => (agent.teams ?? []).map(team => [team.id, team] as const))).values()]
      .sort((a, b) => a.order - b.order || a.id - b.id)
    const unassigned = visible.filter(agent => !byId.get(agent.agent_id)?.length)
    return [
      ...teams.flatMap(team => visible.filter(agent => byId.get(agent.agent_id)?.some(value => value.id === team.id))
        .map((agent, index) => ({ ...agent, team_heading: index === 0 ? team.name : undefined }))),
      ...unassigned.map((agent, index) => ({ ...agent, without_team: index === 0 })),
    ]
  },
  async createRoom(agent: number, label: string): Promise<string> {
    return (await api.post<{ id: string }>('/chat/rooms', { agent_id: agent, label, topic_id: null, show_last_message: true })).data.id
  },
  async send(job: MissionJob, language: string): Promise<string> {
    return (await api.post<{ id: string }>(`/chat/rooms/${job.room}/messages`, {
      client_message_id: job.client, text: job.text, language, work_requested: true,
    })).data.id
  },
  async progress(job: MissionJob, signal: AbortSignal): Promise<{ work_items: MissionWork[]; documents: MissionDocument[] }> {
    const work_items = (await api.get<{ items: MissionWork[] }>(`/chat/rooms/${job.room}/work`, {
      params: { page: 1, page_size: 50 }, signal,
    })).data.items
    const documents = job.message ? (await api.get<{ items: MissionDocument[] }>(`/chat/rooms/${job.room}/documents`, {
      params: { from_message_id: job.message, page: 1, page_size: 50 }, signal,
    })).data.items : []
    return { work_items, documents }
  },
}
