import api from '@/core/api'
import { websocket } from '@/core/websocket'
import { privileges as p, type usePrivilegeStore } from '@/core/authorize'
import type { MailAccount } from '@/app/connection/services/webmail'

export function watchMailbox(id: number, refresh: () => void) {
  const changed = (connection: unknown) => { if (connection === id) refresh() }
  websocket.onEvent('mail', 'invalidate', changed)
  return () => websocket.offEvent('mail', 'invalidate', changed)
}

export const workActions = ['delegate', 'summarize', 'prepareReply', 'extract', 'workFromMail'] as const
export type WorkspaceAction = typeof workActions[number] | 'eventFromMail' | 'taskFromMail' | 'addSender' | 'saveDocument' | 'saveFile' | 'runProcess'
export type Sender = { display_name: string; userId?: number }
type Contact = Sender & { email: string | null }

export function workspaceActions(access: ReturnType<typeof usePrivilegeStore>, account: MailAccount, hasFiles: boolean) {
  const values: { key: WorkspaceAction; icon: string }[] = []
  if (account.shared) return values
  if (access.hasPrivilege(p.CALENDAR_EDIT)) values.push({ key: 'eventFromMail', icon: 'event' })
  if (access.hasPrivilege(p.CONTACT_EDIT)) values.push({ key: 'addSender', icon: 'person_add' })
  if (access.hasPrivilege(p.PROJECT_EDIT)) values.push({ key: 'taskFromMail', icon: 'add_task' })
  if (access.hasPrivilege(p.DOCUMENT_EDIT)) values.push({ key: 'saveDocument', icon: 'description' })
  if (hasFiles && access.hasPrivilege(p.FILE_EDIT)) values.push({ key: 'saveFile', icon: 'drive_file_move' })
  if (access.hasPrivilege(p.WORK_EDIT)) {
    const icons = ['support_agent', 'summarize', 'auto_awesome', 'data_object', 'work']
    workActions.forEach((key, index) => values.push({ key, icon: icons[index]! }))
  }
  if (access.hasAnyPrivilege([p.PROCESS_LAUNCH, p.PROCESS_ADMIN]) && access.hasAnyPrivilege([p.PROCESS_READ, p.PROCESS_ADMIN])) {
    values.push({ key: 'runProcess', icon: 'account_tree' })
  }
  return values
}

async function personalBook(existing: boolean, signal?: AbortSignal) {
  return (await api.get<{ connection_id: number | null }>('/address-books/personal', { params: { existing }, signal })).data.connection_id
}

export async function lookupSender(account: MailAccount, email: string, signal: AbortSignal): Promise<Sender | undefined> {
  const key = email?.trim().toLowerCase()
  if (!key || account.shared) return
  try {
    if (account.agent_id) {
      const { contactService } = await import('@/app/memory/services/contactService')
      const { items } = await contactService.list({ agentId: account.agent_id, query: key }, signal)
      const match = items.find(c => c.identities.some(i => i.namespace === 'mail' && i.external_id.toLowerCase() === key))
      if (!match) return
      return { display_name: match.display_name, userId: match.identities.find(i => i.kind === 'galaris_user')?.galaris_user_id ?? undefined }
    }
    const book = await personalBook(true, signal)
    if (!book) return
    const { data } = await api.get<{ items: Contact[] }>(`/address-books/${book}/contacts`, { params: { query: key }, signal })
    return data.items.find(c => c.email?.toLowerCase() === key)
  } catch {
    // Sender enrichment is optional. The message remains readable offline.
    return undefined
  }
}

export async function saveSender(display_name: string, email: string) {
  const book = await personalBook(false)
  if (!book) throw new Error('Missing personal address book')
  await api.post(`/address-books/${book}/contacts`, { display_name, email })
}

export async function saveFile(agent_id: number, blob: Blob, filename: string) {
  const form = new FormData()
  form.append('upload', blob, filename)
  await api.post('/file-share/files', form, { params: { agent_id } })
}

export interface Workflow { label: string; code?: string; external?: string }

export async function workflows(agent: number) {
  const [{ catalogueService }, { processService }] = await Promise.all([
    import('@/app/process/services/catalogueService'), import('@/app/process/services/processService'),
  ])
  const options: Workflow[] = []
  for (let page = 1; ; page++) {
    const { items, total } = await catalogueService.list({ page, page_size: 50, search: '', archive: 'active', sort_by: 'label', descending: false })
    for (const item of items) if (item.code) options.push({ label: item.label, code: item.code })
    if (!items.length || page * 50 >= total) break
  }
  for (const definition of await processService.definitions(agent)) {
    if (definition.agent_id === agent && definition.engine_process_id) {
      options.push({ label: definition.label + ' · n8n', external: definition.engine_process_id })
    }
  }
  return options
}

export async function launchWorkflow(choice: Workflow, agent_id: number, idempotency_key: string, input: Record<string, unknown>) {
  const path = choice.code ? '/processes/internal/definitions/' + encodeURIComponent(choice.code) + '/runs' : '/processes/runs'
  return (await api.post<{ run_id: string }>(path, { agent_id, input, idempotency_key, workflow_id: choice.external })).data
}
