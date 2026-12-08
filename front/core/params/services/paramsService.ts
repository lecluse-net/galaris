import api, { usesNativeWork } from '@/core/api'
import type { AxiosResponse } from 'axios'
import { parameterAccess } from '../generatedAccess'

// Parameter response. Labels and descriptions are frontend translations keyed by
// parameter name and are no longer returned by the API.
export interface ParamItem {
    name: string
    value: string | null
    secret: boolean
    configured: boolean
    prompt: PromptParamMetadata | null
}

export interface PromptParamMetadata {
    default_value: string
    customized: boolean
    default_changed: boolean
}

export type PromptAction = 'keep_custom' | 'use_default'

// Parameter-list response.
export interface ParamsListResponse {
    params: ParamItem[]
}

// Parameter update payload.
export interface ParamUpdate {
    value: string | null
    clear_secret?: boolean
    prompt_action?: PromptAction
}

export interface ParamUpdateResponse extends ParamItem {
    status: string
}

const legacyObjective = 'ai.task-objective-system-prompt'
const nativeObjective = 'ai.work-objective-system-prompt'

/** Keep the shared preference catalogue unchanged while Rust owns canonical Work keys. */
function nativeName(previous: string): string {
    if (previous === legacyObjective) return nativeObjective
    return previous.startsWith('TASK_') && Object.hasOwn(parameterAccess, previous)
        ? `WORK_${previous.slice(5)}` : previous
}

function preferenceItem<T extends ParamItem>(item: T): T {
    if (item.name === nativeObjective) return { ...item, name: legacyObjective }
    if (!item.name.startsWith('WORK_')) return item
    const previous = `TASK_${item.name.slice(5)}`
    return Object.hasOwn(parameterAccess, previous) ? { ...item, name: previous } : item
}

// Parameter API.
export const paramsService = {
    /**
     * Return every parameter name and value.
     */
    async getParamsList(): Promise<AxiosResponse<ParamsListResponse>> {
        const response = await api.get<ParamsListResponse>('/params')
        return usesNativeWork
            ? { ...response, data: { ...response.data, params: response.data.params.map(preferenceItem) } }
            : response
    },

    /**
     * Update a parameter value.
     * @param name Parameter name.
     * @param update Payload containing the new value.
     */
    async updateParam(name: string, update: ParamUpdate): Promise<AxiosResponse<ParamUpdateResponse>> {
        const key = usesNativeWork ? nativeName(name) : name
        const response = await api.put<ParamUpdateResponse>(`/params/${encodeURIComponent(key)}`, update)
        return usesNativeWork ? { ...response, data: preferenceItem(response.data) } : response
    },

    async sendPlatformSmtpTest(recipient: string): Promise<void> {
        await api.post('/auth/platform-smtp/test', { recipient })
    },
}
