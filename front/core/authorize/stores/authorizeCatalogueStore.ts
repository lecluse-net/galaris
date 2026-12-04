import { defineStore } from 'pinia'
import { sessionGeneration } from '@/core/api'
import { hasStoreCatalogueRead, invalidateStoreCatalogue, loadStoreCatalogue, withSessionScope } from '@/core/util/facade'
import { authorizeService, type Privilege, type PrivilegeList, type PrivilegeListCreate, type Role, type RoleCreate, type RoleUpdate, type RoleWithPrivileges } from '../services/authorize.service'

export const useAuthorizeCatalogueStore = withSessionScope(defineStore('authorize-catalogue', {
  state: () => ({
    roles: [] as RoleWithPrivileges[],
    roleOptions: null as Role[] | null,
    privilegeLists: [] as PrivilegeList[],
    privileges: [] as Privilege[],
  }),
  getters: {
    rolesById: state => new Map<number, Role>([...(state.roleOptions ?? []), ...state.roles].map(role => [role.id, role])),
  },
  actions: {
    loadRoles(force = false): Promise<void> {
      return loadStoreCatalogue(this, 'roles', async current => {
        const rows = await authorizeService.listRoles()
        if (current()) this.roles = rows
      }, force, () => { this.roles = [] })
    },
    loadRoleOptions(force = false): Promise<void> {
      return loadStoreCatalogue(this, 'role-options', async current => {
        const rows = await authorizeService.assignmentRoleOptions()
        if (current()) this.roleOptions = rows
      }, force, () => { this.roleOptions = null })
    },
    loadPrivilegeLists(force = false): Promise<void> {
      return loadStoreCatalogue(this, 'privilege-lists', async current => {
        const rows = await authorizeService.listPrivilegeLists()
        if (current()) this.privilegeLists = rows
      }, force, () => { this.privilegeLists = [] })
    },
    loadPrivileges(force = false): Promise<void> {
      return loadStoreCatalogue(this, 'privileges', async current => {
        const rows = await authorizeService.listPrivileges()
        if (current()) this.privileges = rows
      }, force, () => { this.privileges = [] })
    },
    async createRole(values: RoleCreate): Promise<Role> {
      const session = sessionGeneration()
      const role = await authorizeService.createRole(values)
      if (session === sessionGeneration()) this.replaceRole({ ...role, privileges: [] })
      return role
    },
    async updateRole(id: number, values: RoleUpdate): Promise<void> {
      const session = sessionGeneration()
      const role = await authorizeService.updateRole(id, values)
      if (session === sessionGeneration()) this.replaceRole({ ...role, privileges: this.roles.find(row => row.id === id)?.privileges ?? [] })
    },
    async deleteRole(id: number): Promise<void> {
      const session = sessionGeneration()
      await authorizeService.deleteRole(id)
      if (session === sessionGeneration()) this.removeRole(id)
    },
    async setRolePrivilege(roleId: number, privilegeId: number, enabled: boolean): Promise<void> {
      const session = sessionGeneration()
      const role = enabled ? await authorizeService.addPrivilegesToRole(roleId, [privilegeId])
        : await authorizeService.removePrivilegesFromRole(roleId, [privilegeId])
      if (session === sessionGeneration()) this.replaceRole(role, false)
    },
    replaceRole(role: RoleWithPrivileges, refreshOptions = true): void {
      invalidateStoreCatalogue(this, 'roles', true)
      const index = this.roles.findIndex(row => row.id === role.id)
      if (index >= 0) this.roles.splice(index, 1, role)
      else this.roles.push(role)
      if (this.roleOptions) {
        this.roleOptions = this.roleOptions.map(row => row.id === role.id
          ? { ...row, code: role.code, display_name: role.display_name } : row)
      }
      if (refreshOptions && hasStoreCatalogueRead(this, 'role-options')) void this.loadRoleOptions(true).catch(() => undefined)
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
      const session = sessionGeneration()
      const list = id === undefined ? await authorizeService.createPrivilegeList(values)
        : await authorizeService.updatePrivilegeList(id, values)
      if (session === sessionGeneration()) this.replacePrivilegeList(list)
    },
    async deletePrivilegeList(id: number): Promise<void> {
      const session = sessionGeneration()
      await authorizeService.deletePrivilegeList(id)
      if (session !== sessionGeneration()) return
      const removed = this.privilegeLists.find(list => list.id === id)
      this.setPrivilegeListIds(new Set([
        ...removed?.privileges.map(privilege => privilege.id) ?? [],
        ...this.privileges.filter(privilege => privilege.privilege_list_id === id).map(privilege => privilege.id),
      ]), null)
      invalidateStoreCatalogue(this, 'privilege-lists', true)
      this.privilegeLists = this.privilegeLists.filter(list => list.id !== id)
    },
    async setListPrivilege(listId: number, privilegeId: number, enabled: boolean): Promise<void> {
      const session = sessionGeneration()
      const list = enabled ? await authorizeService.addPrivilegesToList(listId, [privilegeId])
        : await authorizeService.removePrivilegesFromList(listId, [privilegeId])
      if (session !== sessionGeneration()) return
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
}))
