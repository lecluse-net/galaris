import { defineStore } from 'pinia'
import {
  hasStoreCatalogueRead, hasStoreCatalogueReader, invalidateStoreCatalogue, loadStoreCatalogue, retainStoreCatalogue, withSessionScope,
} from '@/core/util/facade'
import { captureAdministrationAccess, observeAdministrationAccess } from '../catalogueAccess'
import { authorizeService, type Privilege, type PrivilegeList, type PrivilegeListCreate, type Role, type RoleCreate, type RoleUpdate, type RoleWithPrivileges } from '../services/authorize.service'

export const useAuthorizeCatalogueStore = withSessionScope(defineStore('authorize-catalogue', {
  state: () => ({
    accessRevision: 0,
    roles: [] as RoleWithPrivileges[],
    roleOptions: null as Role[] | null,
    privilegeLists: [] as PrivilegeList[],
    privileges: [] as Privilege[],
  }),
  getters: {
    rolesById: state => new Map<number, Role>([...(state.roleOptions ?? []), ...state.roles].map(role => [role.id, role])),
  },
  actions: {
    retainRoleOptions(): () => void {
      return retainStoreCatalogue(this, 'role-options')
    },
    loadRoles(force = false): Promise<void> {
      return loadStoreCatalogue(this, 'roles', async (current, signal) => {
        const rows = await authorizeService.listRoles(signal)
        if (current()) this.roles = rows
      }, force, () => { this.roles = [] })
    },
    loadRoleOptions(force = false): Promise<void> {
      return loadStoreCatalogue(this, 'role-options', async (current, signal) => {
        const rows = await authorizeService.assignmentRoleOptions(signal)
        if (current()) this.roleOptions = rows
      }, force, () => { this.roleOptions = null })
    },
    loadPrivilegeLists(force = false): Promise<void> {
      return loadStoreCatalogue(this, 'privilege-lists', async (current, signal) => {
        const rows = await authorizeService.listPrivilegeLists(signal)
        if (current()) this.privilegeLists = rows
      }, force, () => { this.privilegeLists = [] })
    },
    loadPrivileges(force = false): Promise<void> {
      return loadStoreCatalogue(this, 'privileges', async (current, signal) => {
        const rows = await authorizeService.listPrivileges(signal)
        if (current()) this.privileges = rows
      }, force, () => { this.privileges = [] })
    },
    async createRole(values: RoleCreate): Promise<Role> {
      const current = captureAdministrationAccess(this)
      const role = await authorizeService.createRole(values)
      if (current()) this.replaceRole({ ...role, privileges: [] })
      return role
    },
    async updateRole(id: number, values: RoleUpdate): Promise<void> {
      const current = captureAdministrationAccess(this)
      const role = await authorizeService.updateRole(id, values)
      if (current()) this.replaceRole({ ...role, privileges: this.roles.find(row => row.id === id)?.privileges ?? [] })
    },
    async deleteRole(id: number): Promise<void> {
      const current = captureAdministrationAccess(this)
      await authorizeService.deleteRole(id)
      if (current()) this.removeRole(id)
    },
    async setRolePrivilege(roleId: number, privilegeId: number, enabled: boolean): Promise<void> {
      const current = captureAdministrationAccess(this)
      const role = enabled ? await authorizeService.addPrivilegesToRole(roleId, [privilegeId])
        : await authorizeService.removePrivilegesFromRole(roleId, [privilegeId])
      if (current()) this.replaceRole(role, false)
    },
    replaceRole(role: RoleWithPrivileges, refreshOptions = true): void {
      invalidateStoreCatalogue(this, 'roles', true)
      const index = this.roles.findIndex(row => row.id === role.id)
      if (index >= 0) this.roles.splice(index, 1, role)
      else this.roles.push(role)
      const reloadOptions = refreshOptions && hasStoreCatalogueRead(this, 'role-options')
      if (reloadOptions && !hasStoreCatalogueReader(this, 'role-options')) {
        invalidateStoreCatalogue(this, 'role-options')
        this.roleOptions = null
        return
      }
      if (this.roleOptions) {
        this.roleOptions = this.roleOptions.map(row => row.id === role.id
          ? { ...row, code: role.code, display_name: role.display_name } : row)
      }
      if (reloadOptions) void this.loadRoleOptions(true).catch(() => undefined)
    },
    removeRole(id: number): void {
      invalidateStoreCatalogue(this, 'roles', true)
      invalidateStoreCatalogue(this, 'role-options', true)
      this.roles = this.roles.filter(row => row.id !== id)
      if (this.roleOptions) this.roleOptions = this.roleOptions.filter(row => row.id !== id)
    },
    replacePrivilegeList(list: PrivilegeList): void {
      invalidateStoreCatalogue(this, 'privilege-lists', true)
      const index = this.privilegeLists.findIndex(row => row.id === list.id)
      if (index < 0) this.privilegeLists.push(list)
      else this.privilegeLists.splice(index, 1, list)
    },
    setPrivilegeListIds(ids: ReadonlySet<number>, listId: number | null): void {
      if (!ids.size) return
      invalidateStoreCatalogue(this, 'privileges', true)
      invalidateStoreCatalogue(this, 'roles', true)
      const apply = (row: Privilege) => ids.has(row.id) ? { ...row, privilege_list_id: listId } : row
      this.privileges = this.privileges.map(apply)
      this.roles = this.roles.map(role => ({ ...role, privileges: role.privileges.map(apply) }))
    },
    async savePrivilegeList(values: PrivilegeListCreate, id?: number): Promise<void> {
      const current = captureAdministrationAccess(this)
      const list = id === undefined ? await authorizeService.createPrivilegeList(values)
        : await authorizeService.updatePrivilegeList(id, values)
      if (current()) this.replacePrivilegeList(list)
    },
    async deletePrivilegeList(id: number): Promise<void> {
      const current = captureAdministrationAccess(this)
      await authorizeService.deletePrivilegeList(id)
      if (!current()) return
      const removed = this.privilegeLists.find(list => list.id === id)
      this.setPrivilegeListIds(new Set([
        ...removed?.privileges.map(privilege => privilege.id) ?? [],
        ...this.privileges.filter(privilege => privilege.privilege_list_id === id).map(privilege => privilege.id),
      ]), null)
      invalidateStoreCatalogue(this, 'privilege-lists', true)
      this.privilegeLists = this.privilegeLists.filter(list => list.id !== id)
    },
    async setListPrivilege(listId: number, privilegeId: number, enabled: boolean): Promise<void> {
      const current = captureAdministrationAccess(this)
      const list = enabled ? await authorizeService.addPrivilegesToList(listId, [privilegeId])
        : await authorizeService.removePrivilegesFromList(listId, [privilegeId])
      if (!current()) return
      const wasInList = this.privilegeLists.find(row => row.id === listId)?.privileges.some(row => row.id === privilegeId)
      this.replacePrivilegeList(list)
      if (enabled && list.privileges.some(row => row.id === privilegeId)) {
        this.privilegeLists = this.privilegeLists.map(row => row.id === listId ? row
          : { ...row, privileges: row.privileges.filter(privilege => privilege.id !== privilegeId) })
        this.setPrivilegeListIds(new Set([privilegeId]), listId)
      } else if (!enabled && wasInList && !list.privileges.some(row => row.id === privilegeId)) {
        this.setPrivilegeListIds(new Set([privilegeId]), null)
      }
    },
  },
}), {
  subscribe(store, reset) { return observeAdministrationAccess(store, reset) },
})
