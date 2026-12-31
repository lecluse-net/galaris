import { api } from '@/core/api'
import type { SharingState, SharingUpdate } from '@/app/share'

export type ResourceKind = 'file' | 'file_folder' | 'mail_folder' | 'mail_message'

export const workspaceSharing = {
  async read(id: number, kind: ResourceKind, locator: string) {
    return (await api.get<SharingState>(`/connections/${id}/sharing`, { params: { kind, locator } })).data
  },
  async save(id: number, kind: ResourceKind, locator: string, data: SharingUpdate) {
    return (await api.put<SharingState>(`/connections/${id}/sharing`, data, { params: { kind, locator } })).data
  },
}
