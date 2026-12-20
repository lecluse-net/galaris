import api from '@/core/api'

export interface ConnectionTest {
    ok: boolean
    code: string
    message: string
}

export const configurationService = {
    async defaults(signal?: AbortSignal): Promise<{ galaris_base_url: string }> {
        return (await api.get<{ galaris_base_url: string }>('/n8n/settings', { signal })).data
    },
    async test(): Promise<ConnectionTest> {
        return (await api.post<ConnectionTest>('/n8n/test')).data
    },
}
