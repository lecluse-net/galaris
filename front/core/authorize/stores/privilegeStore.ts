import { defineStore } from 'pinia'
import { ref, computed, onScopeDispose, watch } from 'vue'
import { privilegeService } from '@/core/authorize/services/privilege.service'
import { useAuthStore } from '@/core/user/facade'
import { invalidateSessionReads, notifyPrivilegeChange, onSessionReadInvalidation } from '@/core/util/facade'
import { useAuthorizeStore } from '@/core/authorize/stores/authorizeStore'

/**
 * Store for managing current user's privileges.
 *
 * Features:
 * - Lazy loading: Privileges are loaded only when needed (hasPrivilege called)
 * - Auto-refresh: Privileges are cleared and reloaded when:
 *   - User logs in/out
 *   - User switches role
 * - Reactive: Components using hasPrivilege() will react to privilege changes
 */
export const usePrivilegeStore = defineStore('privilege', () => {
    const authStore = useAuthStore()
    const authorizeStore = useAuthorizeStore()

    // State
    const privileges = ref<string[]>([])
    const loaded = ref(false)
    const loading = ref(false)
    let attempted = false
    let revision = 0
    let pending: Promise<void> | null = null
    let initialized = false
    let initialRead: { userId: number | undefined; token: string | null } | undefined
    let beforeRefresh: { codes: Set<string>; fromPeer: boolean } | undefined

    function invalidateChangedPrivileges(next?: readonly string[]): void {
        const previous = beforeRefresh?.codes
        const fromPeer = beforeRefresh?.fromPeer
        beforeRefresh = undefined
        if (previous && (!next || next.length !== previous.size || next.some(code => !previous.has(code)))) {
            // The new permissions may mount pages which immediately read authorized catalogues.
            invalidateSessionReads('privileges', undefined, next ? code => {
                if (!previous.has(code)) return undefined
                return next.includes(code) ? 'retained' : 'revoked'
            } : undefined)
            if (!fromPeer) notifyPrivilegeChange(next ? 'recheck' : 'clear')
        }
    }

    // Getters
    /**
     * Check if the user has a specific privilege.
     * Triggers lazy loading if privileges haven't been loaded yet.
     */
    const hasPrivilege = computed(() => {
        return (privilegeCode: string): boolean => {
            // Ensure privileges are loaded before checking
            if (!attempted && !loaded.value && !loading.value && authStore.isAuthenticated) {
                // Trigger async load (don't await, let it happen in background)
                void loadPrivileges()
            }
            return allPrivileges.value.includes(privilegeCode)
        }
    })

    function hasAnyPrivilege(codes: readonly string[]): boolean {
        return codes.some(code => hasPrivilege.value(code))
    }

    /**
     * Get all privilege codes for the current role,
     * including implicit "user" or "guest".
     */
    const allPrivileges = computed(() => {
        const result = [...privileges.value]
        if (authStore.isAuthenticated) {
            result.push('user')
        } else {
            result.push('guest')
        }
        return result
    })

    /**
     * Check if privileges have been loaded.
     */
    const isLoaded = computed(() => loaded.value)

    /**
     * Check if privileges are currently being loaded.
     */
    const isLoading = computed(() => loading.value)

    // Actions
    /**
     * Load privileges from the server.
     * This is called automatically when hasPrivilege is used and data isn't loaded.
     */
    async function loadPrivileges(): Promise<void> {
        if (!authStore.isAuthenticated) {
            privileges.value = []
            loaded.value = false
            return
        }

        if (pending) return pending
        if (!initialized) initialRead = { userId: authStore.user?.id, token: authStore.token }
        const requestRevision = revision
        attempted = true
        loading.value = true
        pending = (async () => {
            try {
                const data = await privilegeService.getMyPrivileges()
                if (requestRevision !== revision) return
                invalidateChangedPrivileges(data)
                privileges.value = data
                loaded.value = true
            } catch (e) {
                if (requestRevision !== revision) return
                invalidateChangedPrivileges()
                console.error('Failed to load privileges', e)
                privileges.value = []
                loaded.value = false
            } finally {
                if (requestRevision === revision) {
                    loading.value = false
                    pending = null
                }
            }
        })()
        return pending
    }

    /**
     * Clear privileges from memory.
     * Called automatically on logout or when we need to force a refresh.
     */
    function clearPrivileges(): void {
        revision += 1
        beforeRefresh = undefined
        initialRead = undefined
        pending = null
        // Synchronous catalogue watchers can consult hasPrivilege as each ref
        // changes. Enable lazy loading only once the reset is complete.
        attempted = true
        privileges.value = []
        loaded.value = false
        loading.value = false
        attempted = false
    }

    /**
     * Force a refresh of privileges from the server.
     */
    async function recheckPrivileges(fromPeer: boolean): Promise<void> {
        const codes = beforeRefresh?.codes ?? new Set(privileges.value)
        clearPrivileges()
        if (authStore.isAuthenticated) beforeRefresh = { codes, fromPeer }
        await loadPrivileges()
    }

    function refreshPrivileges(): Promise<void> {
        return recheckPrivileges(false)
    }

    onScopeDispose(onSessionReadInvalidation('peer-privileges', () => {
        if (authStore.isAuthenticated) void recheckPrivileges(true)
    }))

    /**
     * Initialize watchers for auto-refresh.
     * Should be called once when the app starts.
     */
    function init(): void {
        if (initialized) return
        initialized = true
        // The shell can request privileges before the role is decoded at startup.
        const reuse = initialRead && authStore.isAuthenticated && initialRead.userId === authStore.user?.id
            && initialRead.token === authStore.token && (pending !== null || loaded.value)
        initialRead = undefined
        // Invalidate the previous request before loading a new identity/role.
        watch(
            [() => authStore.isAuthenticated, () => authStore.user?.id, () => authorizeStore.activeRole?.id],
            ([authenticated, userId, roleId], [wasAuthenticated, previousUserId, previousRoleId]) => {
                clearPrivileges()
                if (!authenticated) return
                // Renewal can revoke the current role without changing the session generation.
                // Even roles with identical privilege codes may see different resources.
                if (wasAuthenticated && userId === previousUserId && roleId !== previousRoleId) {
                    invalidateSessionReads('privileges')
                    notifyPrivilegeChange('clear')
                }
                void loadPrivileges()
            },
            { immediate: !reuse }
        )
    }

    return {
        // State (read-only)
        privileges: allPrivileges,
        loaded: isLoaded,
        loading: isLoading,
        // Getters
        hasPrivilege,
        hasAnyPrivilege,
        // Actions
        loadPrivileges,
        clearPrivileges,
        refreshPrivileges,
        init
    }
})
