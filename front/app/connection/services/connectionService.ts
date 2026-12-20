import api, { sessionGeneration, SupersededSessionError } from '@/core/api'
import type { AxiosRequestConfig, AxiosResponse } from 'axios'
import type { ServiceIcon } from '@/app/services'
import { invalidateSessionReads } from '@/core/util/facade'
import { CONNECTIONS_CHANGED_EVENT } from '../contracts'

export function notifyConnectionsChanged(owner: 'agent' | 'personal' = 'agent'): void {
    if (owner === 'agent') {
        invalidateSessionReads('connection-options')
        invalidateSessionReads('console-availability')
        invalidateSessionReads('calendar-connections')
        invalidateSessionReads('file-schemes')
    } else {
        invalidateSessionReads('calendar-connections', 'personal')
    }
    window.dispatchEvent(new Event(CONNECTIONS_CHANGED_EVENT))
}

function connectionsChanged<T>(response: T): T {
    notifyConnectionsChanged()
    return response
}

function parametersChanged<T>(connectionId: number, names: string[], response: T): T {
    // The configuration may be committed separately after creating the account.
    invalidateSessionReads('calendar-connections', String(connectionId))
    invalidateSessionReads('file-schemes')
    if (names.includes('host')) invalidateSessionReads('console-availability')
    return response
}

// =============================================================================
// Parent Connection table contracts.
// =============================================================================

export interface Connection {
    id: number
    service_id: number
    agent_id: number
    active: boolean
    managed?: boolean
}

export interface PersonalConnection {
    id: number
    user_id: number
    service_id: number
    service_label: string
    service_code: string
    active: boolean
    params: Record<string, unknown>
    configured_params: string[]
}

export interface PersonalDraft {
    service_id: number
    active: boolean
    params: Record<string, string | null>
}

export type FileGrant = {
    connection_id: number
    service_code: string
    locator: string
    can_write: boolean
    kind: 'file_folder' | 'file'
}

async function collect<T>(path: string, signal: AbortSignal, params: Record<string, string | boolean>) {
    const rows: T[] = []
    const limit = 500
    while (!signal.aborted) {
        const { data } = await api.get<T[]>(path, { signal, params: { ...params, limit, skip: rows.length } })
        rows.push(...data)
        if (data.length < limit) break
    }
    return rows
}

export const personalConnections = {
    list(signal: AbortSignal, activeOnly = false, managed = false) {
        return collect<PersonalConnection>('/connections/personal', signal, { active_only: activeOnly, managed })
    },
    users(signal: AbortSignal) {
        return collect<{ id: number; label: string }>('/connections/user-options', signal, {})
    },
    async sharedFiles(signal: AbortSignal): Promise<FileGrant[]> {
        const groups = await Promise.all((['file_folder', 'file'] as const).map(async kind => {
            const rows = await collect<Omit<FileGrant, 'kind'>>('/connections/shared', signal, { kind })
            return rows.map(row => ({ ...row, kind }))
        }))
        return groups.flat()
    },
    async create(userId: number, draft: PersonalDraft) {
        const { data } = await api.post<{ id: number }>('/connections', { ...draft, user_id: userId })
        notifyConnectionsChanged('personal')
        return data.id
    },
    async update(id: number, changes: Partial<Omit<PersonalDraft, 'service_id'>>) {
        await api.patch(`/connections/personal/${id}`, changes)
        notifyConnectionsChanged('personal')
    },
    async remove(id: number) {
        await api.delete(`/connections/personal/${id}`)
        notifyConnectionsChanged('personal')
    },
}

export interface ConnectionOverview extends Connection {
    params: Record<string, unknown>
    configured_params: string[]
}

export interface PermissionConnectionOption extends Connection {
    service_icon?: ServiceIcon | null
    service_code: string
    service_label: string
    service_can_edit: boolean
    service_can_disable: boolean
}

export async function permissionConnectionOptions(skip: number, limit: number, signal?: AbortSignal): Promise<PermissionConnectionOption[]> {
    return (await api.get<PermissionConnectionOption[]>('/connections/permission-options', { params: { skip, limit }, signal })).data
}

/** Result of saving a draft or adopting an existing connection for an action. */
export interface ConnectionActionResult extends Connection {
    savedParams?: Pick<ConnectionParamsResponse, 'params' | 'configured_params'>
}

export interface ConnectionCreate {
    service_id: number
    agent_id: number
    active?: boolean
    params?: Record<string, string | null>
}

export interface ConnectionUpdate {
    service_id?: number
    agent_id?: number
    active?: boolean
    params?: Record<string, string | null>
}

// =============================================================================
// ConnectionParam EAV table contracts.
// =============================================================================

export interface ConnectionParam {
    id: number
    connection_id: number
    param_name: string
    param_value: string | null
}

export interface ConnectionParamCreate {
    connection_id: number
    param_name: string
    param_value: string | null
}

export interface ConnectionParamUpdate {
    param_value: string | null
}

export interface ConnectionParamsResponse {
    connection_id: number
    service_id: number
    agent_id: number
    params: Record<string, unknown>
    configured_params: string[]
}

export interface ConnectionParamBulkCreate {
    connection_id: number
    params: Record<string, string | null>
}

export interface AgentByParamResponse {
    agent_ids: number[]
    count: number
}

export interface RefreshToolCatalogsResponse {
    created: number
    agents_scanned: number
    agents_refreshed: number
    agent_failures: number
    source_failures: number
    tools_discovered: number
    documents_indexed: number
    embeddings_refreshed: number
    documents_pruned: number
    semantic_available: boolean
    degradation_reason: string | null
    complete: boolean
}

// =============================================================================
// MCP test contracts.
// =============================================================================

export interface McpToolInfo {
    name: string
    description: string
}

export interface TestMcpToolsResponse {
    success: boolean
    message: string
    tools: McpToolInfo[]
}

export interface ConnectionTestResult {
    status: 'success' | 'error' | 'unsupported'
    checks: { protocol: string; status: ConnectionTestResult['status']; message: string }[]
}

// =============================================================================
// MCP function authorization contracts by connection.
// =============================================================================

// "default" means no saved rule: a connection uses the global policy, and a tool
// uses the software policy returned as default_state. Other values are explicit rules.
export type FunctionState = 'default' | 'enabled' | 'disabled' | 'ask'
export type EffectiveFunctionState = Exclude<FunctionState, 'default'>

export interface ConnectionFunctionInfo {
    key: string
    name: string
    description: string
    source: 'native' | 'external'
    connection_state: FunctionState
    global_state: FunctionState
    effective: boolean
    capability_kind: 'tool' | 'resource' | 'prompt'
    effective_state: EffectiveFunctionState
    default_state: EffectiveFunctionState
    state_source: 'connection' | 'tool' | 'native_default' | 'external_default'
}

export interface ConnectionFunctionsResponse {
    success: boolean
    message: string
    functions: ConnectionFunctionInfo[]
}

export interface FunctionStateResolved {
    local_override_count?: number
    name: string
    connection_state: FunctionState
    global_state: FunctionState
    effective: boolean
    effective_state: EffectiveFunctionState
    default_state: EffectiveFunctionState
    state_source: ConnectionFunctionInfo['state_source']
}

export type FunctionPolicyChange = { scope: 'connection'; state: FunctionState } | { scope: 'global'; state: EffectiveFunctionState }

// Global and local choices for one capability share an ordered write stream,
// including when its connection changes or the manager is reopened.
const functionPolicyWrites = new Map<string, Promise<AxiosResponse<FunctionStateResolved>>>()

export async function waitForFunctionPolicyWrites(toolId: number): Promise<void> {
    await Promise.allSettled([...functionPolicyWrites.entries()]
        .filter(([key]) => key.startsWith(`${toolId}:`))
        .map(([, pending]) => pending))
}

export function saveFunctionPolicy(
    connection: Connection,
    capability: Pick<ConnectionFunctionInfo, 'name' | 'capability_kind'>,
    change: FunctionPolicyChange,
): Promise<AxiosResponse<FunctionStateResolved>> {
    const key = `${connection.service_id}:${JSON.stringify([capability.capability_kind, capability.name])}`
    const generation = sessionGeneration()
    const config: AxiosRequestConfig & { _sessionGeneration: string } = { _sessionGeneration: generation }
    const previous = functionPolicyWrites.get(key)
    const write = (previous ? previous.catch(() => undefined) : Promise.resolve()).then(() => {
        if (generation !== sessionGeneration()) throw new SupersededSessionError()
        return api.put<FunctionStateResolved>(`/connections/${connection.id}/capabilities`, {
            function_name: capability.name,
            capability_kind: capability.capability_kind,
            state: change.state,
            ...(change.scope === 'global' ? { global_policy: true, inherit_connection: true } : {}),
        }, config)
    })
    functionPolicyWrites.set(key, write)
    const cleanup = () => {
        if (functionPolicyWrites.get(key) === write) functionPolicyWrites.delete(key)
    }
    void write.then(cleanup, cleanup)
    return write
}

// Reopening Permissions must not read the previous scope while its save is still in flight.
const connectionScopeWrites = new Map<string, Promise<AxiosResponse<void>>>()

export async function waitForConnectionScopeWrites(agentId: number, connectionId?: number): Promise<boolean> {
    const prefix = `${sessionGeneration()}:${agentId}:`
    const pending = [...connectionScopeWrites.entries()].filter(([key]) => connectionId === undefined
        ? key.startsWith(prefix) : key === `${prefix}${connectionId}`)
    if (!pending.length) return false
    await Promise.allSettled(pending.map(([, write]) => write))
    return true
}

export function saveConnectionScope(connectionId: number, agentId: number,
    parameter: 'management-scope' | 'work-delegation-scope', value: string | null): Promise<AxiosResponse<void>> {
    const generation = sessionGeneration()
    const key = `${generation}:${agentId}:${connectionId}`
    const config: AxiosRequestConfig & { _sessionGeneration: string } = { _sessionGeneration: generation }
    const previous = connectionScopeWrites.get(key)
    const write = (previous ? previous.catch(() => undefined) : Promise.resolve()).then(() => {
        if (generation !== sessionGeneration()) throw new SupersededSessionError()
        return api.put<void>(`/connections/${connectionId}/${parameter}`, { value }, config)
    }).then(response => {
        if (parameter === 'management-scope' && generation === sessionGeneration()) {
            invalidateSessionReads('file-schemes', String(agentId))
        }
        return response
    })
    connectionScopeWrites.set(key, write)
    const cleanup = () => {
        if (connectionScopeWrites.get(key) === write) connectionScopeWrites.delete(key)
    }
    void write.then(cleanup, cleanup)
    return write
}

// =============================================================================
// Service
// =============================================================================

export default {
    testConnection(connectionId: number): Promise<AxiosResponse<ConnectionTestResult>> {
        return api.post(`/connections/${connectionId}/test`)
    },

    getConnectionOverviews(skip = 0, limit = 500): Promise<AxiosResponse<ConnectionOverview[]>> {
        return api.get('/connections/overview', { params: { skip, limit } })
    },

    getConnections(
        service_id?: number,
        agent_id?: number,
        active_only?: boolean,
        skip?: number,
        limit?: number
    ): Promise<AxiosResponse<Connection[]>> {
        const params: Record<string, unknown> = {}
        if (service_id !== undefined) params.service_id = service_id
        if (agent_id !== undefined) params.agent_id = agent_id
        if (active_only !== undefined) params.active_only = active_only
        if (skip !== undefined) params.skip = skip
        params.limit = limit ?? 500
        return api.get('/connections', { params })
    },

    getConnection(id: number): Promise<AxiosResponse<Connection>> {
        return api.get(`/connections/${id}`)
    },

    createConnection(connection: ConnectionCreate): Promise<AxiosResponse<Connection>> {
        return api.post('/connections', connection).then(connectionsChanged)
    },

    updateConnection(id: number, connection: ConnectionUpdate): Promise<AxiosResponse<Connection>> {
        return api.patch(`/connections/${id}`, connection).then(connectionsChanged)
    },

    deleteConnection(id: number): Promise<AxiosResponse<void>> {
        return api.delete(`/connections/${id}`).then(connectionsChanged)
    },

    // Create missing internal connections, reload every live MCP catalog and rebuild its index.
    refreshToolCatalogs(): Promise<AxiosResponse<RefreshToolCatalogsResponse>> {
        return api.post('/connections/refresh-tools').then(connectionsChanged)
    },

    getConnectionParams(
        connectionId: number,
        decrypt: boolean = false
    ): Promise<AxiosResponse<ConnectionParamsResponse>> {
        return api.get(`/connections/${connectionId}/params`, { params: { decrypt } })
    },

    getSingleParam(connectionId: number, paramName: string): Promise<AxiosResponse<ConnectionParam>> {
        return api.get(`/connections/${connectionId}/params/${paramName}`)
    },

    createOrUpdateParam(param: ConnectionParamCreate): Promise<AxiosResponse<ConnectionParam>> {
        return api.post(`/connections/${param.connection_id}/params`, param)
            .then(response => parametersChanged(param.connection_id, [param.param_name], response))
    },

    createOrUpdateParamsBulk(
        connectionId: number,
        params: Record<string, string | null>
    ): Promise<AxiosResponse<ConnectionParam[]>> {
        const payload: ConnectionParamBulkCreate = { connection_id: connectionId, params }
        return api.post(`/connections/${connectionId}/params/bulk`, payload)
            .then(response => parametersChanged(connectionId, Object.keys(params), response))
    },

    updateParam(
        connectionId: number,
        paramName: string,
        update: ConnectionParamUpdate
    ): Promise<AxiosResponse<ConnectionParam>> {
        return api.patch(`/connections/${connectionId}/params/${paramName}`, update)
            .then(response => parametersChanged(connectionId, [paramName], response))
    },

    deleteParam(connectionId: number, paramName: string): Promise<AxiosResponse<void>> {
        return api.delete(`/connections/${connectionId}/params/${paramName}`)
            .then(response => parametersChanged(connectionId, [paramName], response))
    },

    findAgentsByParam(
        toolId: number,
        paramName: string,
        paramValue: string
    ): Promise<AxiosResponse<AgentByParamResponse>> {
        return api.get('/connections/find-by-param', {
            params: { service_id: toolId, param_name: paramName, param_value: paramValue }
        })
    },

    testMcpTools(
        service_id: number,
        params: Record<string, string | null>
    ): Promise<AxiosResponse<TestMcpToolsResponse>> {
        return api.post<TestMcpToolsResponse>('/connections/test-mcp-tools', { service_id, params })
    },

    getConnectionFunctions(connectionId: number): Promise<AxiosResponse<ConnectionFunctionsResponse>> {
        return api.get(`/connections/${connectionId}/functions`)
    },

    // Persist a function state directly at connection level.
    setConnectionFunctionState(
        connectionId: number,
        functionName: string,
        state: FunctionState,
        capabilityKind: 'tool' | 'resource' | 'prompt' = 'tool'
    ): Promise<AxiosResponse<FunctionStateResolved>> {
        return api.put(`/connections/${connectionId}/capabilities`, { state, function_name: functionName, capability_kind: capabilityKind })
    },

    // Persist the global state, optionally returning this connection to inheritance.
    setToolFunctionState(
        connectionId: number,
        functionName: string,
        state: FunctionState,
        capabilityKind: 'tool' | 'resource' | 'prompt' = 'tool',
        inheritConnection: boolean = false
    ): Promise<AxiosResponse<FunctionStateResolved>> {
        return api.put(`/connections/${connectionId}/capabilities`, {
            state, function_name: functionName, capability_kind: capabilityKind, global_policy: true,
            inherit_connection: inheritConnection,
        })
    }
}
