import { api } from '@/core/api'

export async function fetchBrowserAvailability(signal: AbortSignal): Promise<boolean> {
    const response = await api.get<{ enabled: boolean }>('/browser/status', { signal })
    return response.data.enabled
}
