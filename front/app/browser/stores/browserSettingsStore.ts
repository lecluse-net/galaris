import { computed, onScopeDispose, ref, watch } from 'vue'
import { defineStore } from 'pinia'
import { sessionGeneration } from '@/core/api'
import { useAuthStore } from '@/core/user/facade'
import { privileges, usePrivilegeStore } from '@/core/authorize'
import { CONNECTIONS_CHANGED_EVENT } from '@/app/connection/contracts'
import { fetchBrowserAvailability } from '../services/browserService'

export const useBrowserSettingsStore = defineStore('browserSettings', () => {
    const auth = useAuthStore()
    const access = usePrivilegeStore()
    const canAccess = computed(() => access.hasPrivilege(privileges.BROWSER_CONFIG_ACCESS)
        || access.hasPrivilege(privileges.BROWSER_CONFIG_EDIT))
    const available = ref<boolean | null>(null)
    const loading = ref(false)
    const failed = ref(false)
    let active: AbortController | undefined

    async function refresh(): Promise<void> {
        active?.abort()
        active = undefined
        if (!auth.token || !canAccess.value) {
            available.value = null
            loading.value = false
            failed.value = false
            return
        }
        const request = new AbortController()
        active = request
        loading.value = true
        failed.value = false
        try {
            const enabled = await fetchBrowserAvailability(request.signal)
            if (!request.signal.aborted) available.value = enabled
        } catch {
            if (!request.signal.aborted) {
                available.value = null
                failed.value = true
            }
        } finally {
            if (active === request) {
                active = undefined
                loading.value = false
            }
        }
    }

    watch([() => auth.token ? sessionGeneration() : null, canAccess], () => {
        available.value = null
        void refresh()
    }, { immediate: true })
    const onRefresh = (event: Event) => {
        if (!active || event.type === CONNECTIONS_CHANGED_EVENT) void refresh()
    }
    for (const event of ['focus', 'online', CONNECTIONS_CHANGED_EVENT]) {
        window.addEventListener(event, onRefresh)
    }
    onScopeDispose(() => {
        active?.abort()
        for (const event of ['focus', 'online', CONNECTIONS_CHANGED_EVENT]) {
            window.removeEventListener(event, onRefresh)
        }
    })
    return { available, loading, failed, canAccess, refresh }
})
