import { defineStore } from 'pinia'
import { ref, computed, watch } from 'vue'
import { jwtDecode } from 'jwt-decode'
import { useAuthStore } from '@/core/user/facade'
import { authorizeService, type Assignment, type AssignmentWithRole, type Role } from '@/core/authorize/services/authorize.service'
import { sessionGeneration, SupersededSessionError } from '@/core/api'
import { localizedAuthorizeLabel } from '../presentation'
import { useAuthorizeCatalogueStore } from './authorizeCatalogueStore'

export const useAuthorizeStore = defineStore('authorize', () => {
    const authStore = useAuthStore()
    const catalogue = useAuthorizeCatalogueStore()
    const activeRole = ref<{ id: number; code: string; display_name?: string } | null>(null)
    const assignments = ref<AssignmentWithRole[] | null>(null)
    const loading = ref(false)
    let initialized = false
    let assignmentRevision = 0
    let retryAssignments = false

    const roleLabel = computed(() => {
        const role = activeRole.value
        if (!role || (assignments.value && !assignments.value.some(row => row.role_id === role.id))) return ''
        return localizedAuthorizeLabel(catalogue.rolesById.get(role.id) ?? role)
    })
    const presentedAssignments = computed(() => (assignments.value ?? []).map(assignment => {
        const role = catalogue.rolesById.get(assignment.role_id)
        return role && role !== assignment.role ? { ...assignment, role } : assignment
    }))

    function decodeRoleFromToken(tokenStr: string) {
        try {
            const decoded: any = jwtDecode(tokenStr)
            if (decoded.role_id) {
                activeRole.value = {
                    id: decoded.role_id,
                    code: decoded.role_code,
                    display_name: decoded.role_name
                }
            } else {
                activeRole.value = null
            }
        } catch (e) {
            console.error('Invalid token for role decoding', e)
            activeRole.value = null
        }
    }

    async function refreshAssignments() {
        const request = ++assignmentRevision
        retryAssignments = false
        assignments.value = null
        const userId = authStore.user?.id
        if (!authStore.isAuthenticated || userId == null) return
        const generation = sessionGeneration()
        const current = () => request === assignmentRevision && generation === sessionGeneration()
            && authStore.isAuthenticated && authStore.user?.id === userId
        try {
            const result = await authorizeService.getUserAssignments(userId)
            if (!current()) return
            assignments.value = result

            if (!activeRole.value && result.length > 0) {
                const preferred = result.find(assignment => assignment.is_default) ?? result[0]
                await switchRole(preferred.role_id)
            }
        } catch (e) {
            if (!current()) return
            retryAssignments = true
            console.error('Failed to fetch assignments', e)
        }
    }

    // Apply committed changes directly to a complete list. Supersede any older read otherwise.
    function addAssignment(assignment: Assignment, role: Role) {
        const user = authStore.user
        if (!authStore.isAuthenticated || !user || user.id !== assignment.user_id) return
        if (!assignments.value || !activeRole.value) return refreshAssignments()
        assignments.value = [
            ...assignments.value.filter(row => row.role_id !== role.id),
            { ...assignment, role, user },
        ]
    }

    function removeAssignedRole(roleId: number) {
        if (assignments.value) {
            assignments.value = assignments.value.filter(row => row.role_id !== roleId)
        } else if (assignmentRevision > 0) {
            void refreshAssignments()
        }
    }

    async function setDefaultAssignment(assignmentId: number) {
        const generation = sessionGeneration()
        try {
            await authorizeService.setDefaultAssignment(assignmentId)
            if (generation !== sessionGeneration()) throw new SupersededSessionError()
            // A grant can be followed by a default change before the menu has reloaded.
            if (!assignments.value?.some(row => row.id === assignmentId)) return refreshAssignments()
            assignments.value = assignments.value.map(a => ({
                ...a,
                is_default: a.id === assignmentId
            }))
        } catch (e) {
            console.error('Failed to set default assignment', e)
            throw e
        }
    }

    async function switchRole(roleId: number) {
        let generation = sessionGeneration()
        loading.value = true
        try {
            const response = await authorizeService.switchRole(roleId)
            // Update token in authStore (Identity + Context)
            if (generation !== sessionGeneration()) throw new SupersededSessionError()
            const loadingUser = authStore.setToken(response.access_token)
            generation = sessionGeneration()
            await loadingUser
        } catch (err) {
            console.error('Switch role failed', err)
            throw err
        } finally {
            if (generation === sessionGeneration()) loading.value = false
        }
    }

    function init() {
        if (initialized) return
        initialized = true
        // Watch for token changes to update active role
        watch(() => authStore.token, (newToken) => {
            if (newToken) {
                const previousRoleId = activeRole.value?.id
                decodeRoleFromToken(newToken)
                if (retryAssignments && activeRole.value?.id === previousRoleId) void refreshAssignments()
            } else {
                activeRole.value = null
            }
        }, { immediate: true })

        // Profile edits and token renewal with the same role leave assignments unchanged.
        watch(
            [() => authStore.isAuthenticated ? authStore.user?.id : null, () => activeRole.value?.id],
            refreshAssignments,
            { immediate: true },
        )
    }

    return {
        activeRole,
        assignments: presentedAssignments,
        roleLabel,
        loading,
        addAssignment,
        removeAssignedRole,
        switchRole,
        setDefaultAssignment,
        init
    }
})
