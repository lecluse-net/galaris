import { api } from '@/core/api'
import type { FileEntry } from './fileBrowserService'
import type { WorkspaceAccount } from '@/core/util/composition/workspace/workspaceAccounts'

export type PersonalEntry = Pick<FileEntry, 'name' | 'is_collection' | 'size' | 'modified_at'> & { locator: string }
type Listing = { items: PersonalEntry[]; total: number }

// The provider accepts encoded relative paths. Axios handles the outer query encoding.
function relative(path: string) { return path.split('/').map(encodeURIComponent).join('/') }
function url(id: number) { return `/connections/${id}/files` }

export function folderAccess(account: WorkspaceAccount, path: string, write = false) {
  return account.kind === 'personal' || account.grants.some(grant => grant.kind === 'file_folder'
    && (!write || grant.can_write)
    && (grant.locator === '/' || path === grant.locator || path.startsWith(grant.locator + '/')))
}

export function canWriteFile(account: WorkspaceAccount, path: string) {
  return folderAccess(account, path, true) || account.grants.some(grant =>
    grant.kind === 'file' && grant.locator === path && grant.can_write)
}

export const personalFiles = {
  async browse(account: WorkspaceAccount, path: string, offset: number, limit: number, signal: AbortSignal): Promise<Listing> {
    if (!folderAccess(account, path)) {
      if (path) throw new Error('Unshared directory')
      // A direct file grant does not confer any access to its parent or siblings.
      const items = account.grants.slice(offset, offset + limit).map(grant => ({
        name: grant.locator, locator: grant.locator, is_collection: grant.kind === 'file_folder', size: null,
      }))
      return { items, total: account.grants.length }
    }
    return (await api.get<Listing>(url(account.id), {
      signal, params: { path: relative(path), offset, limit },
    })).data
  },
  async download(id: number, path: string, signal: AbortSignal) {
    return (await api.get<Blob>(url(id), {
      responseType: 'blob', signal, params: { path: relative(path), download: true },
    })).data
  },
  async rename(id: number, path: string, name: string) {
    await api.patch(url(id), { path: relative(path), name })
  },
  async remove(id: number, path: string) {
    await api.delete(url(id), { params: { path: relative(path) } })
  },
}
