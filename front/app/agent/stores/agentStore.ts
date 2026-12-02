import { hasStoreCatalogueRead, invalidateStoreCatalogue, loadStoreCatalogue, onSessionReadInvalidation, withSessionScope, storeRequestFailure } from '@/core/util/facade'
import { defineStore } from 'pinia'
import { sessionGeneration } from '@/core/api'
import { useTeamStore } from '@/core/team/facade'
import { titleLabel } from '../titleLabels'
import { agentService, titleService, agentGroupService, type Agent, type AgentCreate, type AgentUpdate, type Title, type TitleCreate, type TitleUpdate, type ExecutorDriverInfo } from '../services/agentService'
import { getAgentSelection as readAgentSelection, type AgentSelectionOption, type AgentSelectionScope } from '../services/agentSelectionService'
import { teamService, type TeamAgent } from '../services/teamService'

interface AgentState {
    agents: Agent[]
    titles: Title[]

    selections: Partial<Record<AgentSelectionScope, AgentSelectionOption[]>>
    selectionLoading: Partial<Record<AgentSelectionScope, boolean>>
    selectionErrors: Partial<Record<AgentSelectionScope, unknown>>
    selectedAgentId: number | null
    drivers: ExecutorDriverInfo[]
    teamMembers: TeamAgent[]
    skillAgents: SkillAgentOption[]
    currentAgent: Agent | null
    currentTitle: Title | null
    loading: boolean
    error: unknown
}

export interface SkillAgentOption { id: number; code: string; label: string; driver: string }

function cancelled(error: unknown): boolean {
    return error instanceof DOMException && error.name === 'AbortError'
}

export const useAgentStore = withSessionScope(defineStore('agent', {
    state: (): AgentState => ({
        agents: [],
        titles: [],

        selections: {},
        selectionLoading: {},
        selectionErrors: {},
        selectedAgentId: null,
        drivers: [],
        teamMembers: [],
        skillAgents: [],
        currentAgent: null,
        currentTitle: null,
        loading: false,
        error: null
    }),
    getters: {
        groups: () => useTeamStore().agentGroups,
        getTitleLabel: (state) => (titleId: number, translate: (key: string) => string) => {
            const title = state.titles.find(t => t.id === titleId)
            return title ? titleLabel(title.label, translate) : ''
        },
        getGroupName: () => (groupId: number | null) => {
            if (groupId === null) return ''
            const group = useTeamStore().agentGroups.find(g => g.id === groupId)
            return group ? group.name : ''
        },
        sortedGroups: () => [...useTeamStore().agentGroups].sort((a, b) => {
            if (a.order !== b.order) return a.order - b.order
            return a.name.localeCompare(b.name)
        }),
        getFullName: (state) => (agent: Agent, translate: (key: string) => string) => {
            const title = state.titles.find(t => t.id === agent.title_id)
            const displayTitle = title ? titleLabel(title.label, translate) : ''
            return `${displayTitle} ${agent.first_name} ${agent.last_name}`.trim()
        },
        sortedAgents: (state) => [...state.agents].sort((a, b) => {
            if (!a.code && !b.code) return a.id - b.id
            if (!a.code) return 1
            if (!b.code) return -1
            return a.code.localeCompare(b.code)
        })
    },
    actions: {
        remember(id: number | null): void {
            if (id !== null) this.selectedAgentId = id
        },
        defaultAgentId(agents: readonly { id: number }[]): number | null {
            return agents.some(agent => agent.id === this.selectedAgentId)
                ? this.selectedAgentId : agents[0]?.id ?? null
        },
        loadSelection(scope: AgentSelectionScope, force = false): Promise<void> {
            return loadStoreCatalogue(this, `selection:${scope}`, async current => {
                this.selectionLoading[scope] = true
                delete this.selectionErrors[scope]
                try {
                    const agents = await readAgentSelection(scope)
                    if (current()) this.selections[scope] = agents
                } catch (error) {
                    if (!current()) return
                    this.selectionErrors[scope] = error
                    throw error
                } finally {
                    if (current()) this.selectionLoading[scope] = false
                }
            }, force, () => { delete this.selections[scope] })
        },
        refreshSelections(): void {
            for (const scope of ['catalogue', 'management', 'dialogue', 'teams'] as const) {
                if (hasStoreCatalogueRead(this, `selection:${scope}`)) {
                    void this.loadSelection(scope, true).catch(() => undefined)
                }
            }
        },
        loadTeamMembers(force = false): Promise<void> {
            return loadStoreCatalogue(this, 'team-members', async current => {
                const members = await teamService.agents()
                if (current()) this.teamMembers = members
            }, force, () => { this.teamMembers = [] })
        },
        loadSkillAgents(read: () => Promise<SkillAgentOption[]>, force = false): Promise<void> {
            return loadStoreCatalogue(this, 'skill-agents', async current => {
                const agents = await read()
                if (current()) this.skillAgents = agents
            }, force, () => { this.skillAgents = [] })
        },
        loadDrivers(force = false): Promise<void> {
            return loadStoreCatalogue(this, 'drivers', async current => {
                const { data } = await agentService.getDrivers()
                if (current()) this.drivers = data
            }, force, () => { this.drivers = [] })
        },
        // ==================== TITLES ====================
        async fetchTitles(force = false): Promise<void> {
            const reportFailure = storeRequestFailure(this, 'fetchTitles')
            try {
                await loadStoreCatalogue(this, 'titles', async current => {
                    this.error = null
                    try {
                        const { data } = await titleService.getTitles()
                        if (current()) this.titles = data
                    } catch (error) {
                        if (!current() || cancelled(error)) throw error
                        this.error = error
                        throw error
                    }
                }, force, () => { this.titles = [] })
            } catch (error) {
                if (!cancelled(error)) reportFailure(error)
            }
        },
        async fetchTitle(id: number): Promise<void> {
            const reportFailure = storeRequestFailure(this, 'fetchTitle')
            this.loading = true
            this.error = null
            try {
                const response = await titleService.getTitle(id)
                this.currentTitle = response.data
            } catch (error) {
                this.error = error
                console.error('Error fetching title:', error)
                reportFailure(error)
            } finally {
                this.loading = false
            }
        },
        async createTitle(title: TitleCreate): Promise<Title> {
            this.loading = true
            this.error = null
            try {
                const response = await titleService.createTitle(title)
                invalidateStoreCatalogue(this, 'titles', true)
                this.titles.push(response.data)
                return response.data
            } catch (error) {
                this.error = error
                console.error('Error creating title:', error)
                throw error
            } finally {
                this.loading = false
            }
        },
        async updateTitle(id: number, title: TitleUpdate): Promise<Title> {
            this.loading = true
            this.error = null
            try {
                const response = await titleService.updateTitle(id, title)
                invalidateStoreCatalogue(this, 'titles', true)
                const index = this.titles.findIndex(t => t.id === id)
                if (index !== -1) {
                    this.titles[index] = response.data
                }
                this.currentTitle = response.data
                return response.data
            } catch (error) {
                this.error = error
                console.error('Error updating title:', error)
                throw error
            } finally {
                this.loading = false
            }
        },
        async deleteTitle(id: number): Promise<void> {
            this.loading = true
            this.error = null
            try {
                await titleService.deleteTitle(id)
                invalidateStoreCatalogue(this, 'titles', true)
                this.titles = this.titles.filter(t => t.id !== id)
            } catch (error) {
                this.error = error
                console.error('Error deleting title:', error)
                throw error
            } finally {
                this.loading = false
            }
        },

        async fetchGroups(force = false): Promise<void> {
            const reportFailure = storeRequestFailure(this, 'fetchGroups')
            try {
                await useTeamStore().loadAgentGroups(async () => (await agentGroupService.getGroups()).data, force)
            } catch (error) {
                if (cancelled(error)) return
                this.error = error
                reportFailure(error)
            }
        },

        // ==================== AGENTS ====================
        async fetchAgents(force = false): Promise<void> {
            const reportFailure = storeRequestFailure(this, 'fetchAgents')
            try {
                await loadStoreCatalogue(this, 'agents', async current => {
                    this.error = null
                    try {
                        const { data } = await agentService.getAgents()
                        if (current()) this.agents = data
                    } catch (error) {
                        if (!current() || cancelled(error)) throw error
                        this.error = error
                        throw error
                    }
                }, force, () => { this.agents = [] })
            } catch (error) {
                if (!cancelled(error)) reportFailure(error)
            }
        },
        async fetchAgent(id: number): Promise<void> {
            const reportFailure = storeRequestFailure(this, 'fetchAgent')
            this.loading = true
            this.error = null
            try {
                const response = await agentService.getAgent(id)
                this.currentAgent = response.data
            } catch (error) {
                this.error = error
                console.error('Error fetching agent:', error)
                reportFailure(error)
            } finally {
                this.loading = false
            }
        },
        async createAgent(agent: AgentCreate): Promise<Agent> {
            const session = sessionGeneration()
            this.loading = true
            this.error = null
            try {
                const response = await agentService.createAgent(agent)
                if (session !== sessionGeneration()) return response.data
                invalidateStoreCatalogue(this, 'agents', true)
                this.agents.push(response.data)
                return response.data
            } catch (error) {
                this.error = error
                console.error('Error creating agent:', error)
                throw error
            } finally {
                this.loading = false
            }
        },
        async updateAgent(id: number, agent: AgentUpdate): Promise<Agent> {
            const session = sessionGeneration()
            this.loading = true
            this.error = null
            try {
                const response = await agentService.updateAgent(id, agent)
                if (session !== sessionGeneration()) return response.data
                const index = this.agents.findIndex(agent => agent.id === id)
                const previous = this.agents[index]
                const changedAccess = previous !== undefined && (
                    previous.user_id !== response.data.user_id
                    || JSON.stringify(previous.team_ids) !== JSON.stringify(response.data.team_ids)
                )
                invalidateStoreCatalogue(this, 'agents', !changedAccess)
                if (index !== -1) {
                    this.agents.splice(index, 1, response.data)
                }
                this.currentAgent = response.data
                const saved = response.data
                for (const options of Object.values(this.selections)) {
                    const agent = options?.find(item => item.id === saved.id)
                    if (agent) {
                        agent.label = `${saved.first_name} ${saved.last_name}`.trim()
                        agent.has_avatar = saved.has_avatar
                    }
                }
                if (changedAccess) await this.fetchAgents()
                return saved
            } catch (error) {
                this.error = error
                console.error('Error updating agent:', error)
                throw error
            } finally {
                this.loading = false
            }
        },
        async deleteAgent(id: number): Promise<void> {
            const session = sessionGeneration()
            this.loading = true
            this.error = null
            try {
                await agentService.deleteAgent(id)
                if (session !== sessionGeneration()) return
                invalidateStoreCatalogue(this, 'agents', true)
                this.agents = this.agents.filter(agent => agent.id !== id)
                for (const scope of ['catalogue', 'management', 'dialogue', 'teams'] as const) {
                    const options = this.selections[scope]
                    if (options) this.selections[scope] = options.filter(agent => agent.id !== id)
                }
            } catch (error) {
                this.error = error
                console.error('Error deleting agent:', error)
                throw error
            } finally {
                this.loading = false
            }
        }
    }
}), {
    flags: {"fetchTitles":"loading","fetchTitle":"loading","createTitle":"loading","updateTitle":"loading","deleteTitle":"loading","fetchGroups":"loading","fetchAgents":"loading","fetchAgent":"loading","createAgent":"loading","updateAgent":"loading","deleteAgent":"loading"},
    subscribe(store) {
        const selections = onSessionReadInvalidation('agent-selection', () => {
            store.refreshSelections()
            if (hasStoreCatalogueRead(store, 'team-members')) void store.loadTeamMembers(true).catch(() => undefined)
        })
        const catalogue = onSessionReadInvalidation('agent-catalogue', () => {
            if (hasStoreCatalogueRead(store, 'agents')) void store.fetchAgents(true)
        })
        return () => { selections(); catalogue() }
    },
})

/** Compatibility for consumers that need a detached snapshot or a cancellable read. */
export async function getAgentSelection(scope: AgentSelectionScope, signal?: AbortSignal): Promise<AgentSelectionOption[]> {
    signal?.throwIfAborted()
    const store = useAgentStore()
    const load = store.loadSelection(scope)
    if (signal) {
        await new Promise<void>((resolve, reject) => {
            const abort = () => reject(signal.reason)
            signal.addEventListener('abort', abort, { once: true })
            void load.then(resolve, reject).finally(() => signal.removeEventListener('abort', abort))
        })
    } else await load
    signal?.throwIfAborted()
    return (store.selections[scope] ?? []).map(option => ({ ...option, teams: option.teams?.map(team => ({ ...team })) }))
}
