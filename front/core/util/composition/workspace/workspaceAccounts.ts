/** Compose the signed-in user, service catalogue and connection scopes for workspace views. */
import { computed, onBeforeUnmount, onMounted, ref, shallowRef, watch, type Ref } from 'vue'
import { useAuthStore } from '@/core/user'
import { AUTH_TOKEN_CHANGED_EVENT, sessionGeneration } from '@/core/api'
import { retainStoreCatalogue, useActiveCatalogueReader } from '@/core/util/facade'
import { privileges, usePrivilegeStore } from '@/core/authorize'
import { useServiceStore } from '@/app/services/facade'
import { CONNECTIONS_CHANGED_EVENT, personalConnections, type PersonalConnection, type FileGrant } from '@/app/connection'

export type WorkspaceAccount = {
  id: number
  label: string
  kind: 'personal' | 'shared'
  grants: FileGrant[]
}

export function accountLabel(account: PersonalConnection): string {
  const identity = [account.params.email, account.params.login, account.params.username]
    .find(value => typeof value === 'string' && value.trim())
  return [account.service_label, identity, '#' + account.id].filter(Boolean).join(' · ')
}

export function useWorkspaceOwner() {
  const auth = useAuthStore()
  return computed(() => auth.user?.id)
}

export function useWorkspaceAccounts({ files, enabled, selfOnly = false }: { files?: Ref<boolean>; enabled?: Ref<boolean>; selfOnly?: boolean } = {}) {
  const auth = useAuthStore()
  const access = usePrivilegeStore()
  const catalogue = useServiceStore()
  const canView = computed(() => access.hasAnyPrivilege([privileges.CONNECTION_ACCESS, privileges.CONNECTION_EDIT]))
  const canManage = computed(() => access.hasPrivilege(privileges.CONNECTION_EDIT))
  const canBrowse = computed(() => access.hasAnyPrivilege([privileges.FILE_ACCESS, privileges.FILE_EDIT]))
  const owner = useWorkspaceOwner()
  const active = useActiveCatalogueReader(
    () => enabled?.value !== false && owner.value && canView.value && (!files || (files.value && canBrowse.value))
      ? 'connection-options' : undefined,
    key => retainStoreCatalogue(catalogue, key),
  )
  const services = computed(() => catalogue.connectionOptions.filter(service => service.can_disable
    && (service.has_mail || service.has_calendar || service.has_carddav || service.has_file_share)))
  const managementScope = computed(() => {
    if (files || selfOnly || !canManage.value) return 'self'
    if (access.hasPrivilege(privileges.CONNECTION_MANAGE_ALL)) return 'all'
    return access.hasPrivilege(privileges.CONNECTION_MANAGE_TEAM) ? 'team' : 'self'
  })
  const users = shallowRef<{ id: number; label: string }[]>([])
  const accounts = shallowRef<PersonalConnection[]>([])
  const grants = shallowRef<FileGrant[]>([])
  const loading = ref(false)
  const failed = ref(false)
  const session = ref(0)
  const fileAccounts = computed(() => {
    const result: WorkspaceAccount[] = accounts.value.filter(row => row.active
      && services.value.some(service => service.id === row.service_id && service.has_file_share))
      .map(row => ({ kind: 'personal', label: accountLabel(row), id: row.id, grants: [] }))
    const shared = new Map<number, WorkspaceAccount>()
    for (const grant of grants.value) {
      const id = grant.connection_id
      const group: WorkspaceAccount = shared.get(id) ?? { id, kind: 'shared', label: grant.service_code + ' · #' + id, grants: [] }
      group.grants.push(grant)
      shared.set(id, group)
    }
    return result.concat([...shared.values()])
  })

  let pending: AbortController | undefined
  async function reload() {
    pending?.abort()
    const request = new AbortController()
    pending = request
    users.value = []
    accounts.value = []
    grants.value = []
    failed.value = loading.value = false
    const user = owner.value
    if (!active.value || enabled?.value === false || !user || (files ? !files.value || !canBrowse.value : !canView.value)) return
    loading.value = true
    const personal = async () => {
      if (!canView.value) return
      const managed = managementScope.value !== 'self'
      const [rows, options] = await Promise.all([
        personalConnections.list(request.signal, !!files, managed),
        managed ? personalConnections.users(request.signal) : [{ id: user, label: auth.userDisplayName ?? '' }],
        catalogue.loadConnectionOptions(),
      ])
      if (request.signal.aborted) return
      const allowed = new Set(options.map(option => option.id))
      users.value = options
      accounts.value = rows.filter(row => allowed.has(row.user_id))
    }
    const shared = async () => {
      if (!files) return
      const rows = await personalConnections.sharedFiles(request.signal)
      if (!request.signal.aborted) grants.value = rows
    }
    const results = await Promise.allSettled([personal(), shared()])
    if (request.signal.aborted) return
    failed.value = results.some(result => result.status === 'rejected')
    loading.value = false
  }
  let generation = sessionGeneration()
  function reset(event: Event) {
    const next = sessionGeneration()
    if (generation === next && (event as CustomEvent).detail !== null) return
    generation = next
    session.value++
  }
  watch([owner, canView, canManage, managementScope, canBrowse, active, session, () => enabled?.value, () => files?.value,
    () => files?.value && access.hasPrivilege(privileges.FILE_EDIT)], reload, { immediate: true, flush: 'sync' })
  const onConnectionsChanged = () => { void reload() }
  onMounted(() => {
    window.addEventListener(AUTH_TOKEN_CHANGED_EVENT, reset)
    window.addEventListener(CONNECTIONS_CHANGED_EVENT, onConnectionsChanged)
  })
  onBeforeUnmount(() => {
    pending?.abort()
    window.removeEventListener(AUTH_TOKEN_CHANGED_EVENT, reset)
    window.removeEventListener(CONNECTIONS_CHANGED_EVENT, onConnectionsChanged)
  })
  return { accounts, services, users, managementScope, fileAccounts, canManage, canView, canBrowse, owner, session, loading, failed, reload }
}
