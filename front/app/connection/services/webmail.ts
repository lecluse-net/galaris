import { isAxiosError } from 'axios'
import api, { AUTH_TOKEN_CHANGED_EVENT, isCancelledRequest, sessionGeneration } from '@/core/api'
import { createSessionReadCache, invalidateSessionReads, isCatalogueAccessDenied, onSessionReadInvalidation } from '@/core/util/facade'

export type MailAccount = {
  id: number
  owner: string
  agent_id: number | null
  user_id: number | null
  avatar_url: string | null
  has_avatar: boolean
  service: string
  email: string | null
  shared: boolean
  live_updates?: boolean
}

export type Folder = {
  name: string
  label: string
  role: 'inbox' | 'sent' | 'drafts' | 'archive' | 'junk' | 'trash' | null
  selectable: boolean
  writable: boolean
  delimiter?: string | null
  leaf?: string
  unread?: number
  manageable?: boolean
  shared?: boolean
  inherited_from?: string | null
}
export type FolderEdit = { action: 'create'; parent: string | null; name: string }
  | { action: 'rename'; source: string; parent: string | null; name: string }
  | { action: 'delete'; source: string }
  | { action: 'empty'; source: string; role: 'trash' | 'junk' }
export type Summary = {
  ref: string
  message_id?: string
  in_reply_to?: string
  references?: string[]
  preview?: string
  mailbox?: string
  labels?: number[]
  subject: string
  date: string | null
  from_address: string
  from_name: string
  to_addresses: string[]
  seen: boolean
  flagged: boolean
  has_attachments: boolean
}
export type Attachment = { part_id: string; content_id?: string; filename: string; size: number; media_type?: string }
export type Message = Summary & {
  html_body?: string
  cc_addresses: string[]
  reply_to_addresses: string[]
  body: string
  next_body_offset: number | null
  attachments: Attachment[]
}
export type FileData = { filename: string; content_base64: string; media_type?: string }
export type DraftContent = {
  to: string
  cc: string
  bcc: string
  subject: string
  body: string
  html_body?: string
  attachments: FileData[]
  reply_to_ref?: string
}
export type Draft = { id: string; revision: number; content: DraftContent }
export type DraftRow = Pick<Draft, 'id' | 'revision'> & {
  updated_at: string
  send_at?: string
  send_state?: string
  preview: { to: string; subject: string; body: string; has_attachments: boolean }
}
export type Mode = 'new' | 'reply' | 'all' | 'forward'
export type Change = { action: 'flags'; seen?: boolean; flagged?: boolean; label?: [number, boolean] } | { action: 'trash' } | { action: 'move'; mailbox: string }
export type Search = { text: string; from_address: string; to_address: string; subject: string; since?: string; before?: string; unread?: boolean; flagged?: boolean; has_attachments?: boolean }
export type Grant = { connection_id: number; locator: string; can_write: boolean }
export type MailShareSource = { id: number; service: string; folders: string[]; messages: number }
export type Activity = { id: string; kind: 'work' | 'process'; engine?: string; label: string; status: string; created_at: string }
export type Preferences = {
  compact: boolean; threads: boolean; textOnly: boolean; external: boolean; shortcuts: boolean
  readDelay: number; undoSeconds: number; signature: string; templates: { name: string; body: string }[]
  snoozed: Record<string, string>
}
type Result = { status: 'scheduled' | 'sent' | 'error' | 'uncertain'; rejected_recipients?: number; archived?: boolean }
const base = (id: number) => '/connections/' + id + '/mail'
// A snapshot is always obtained from the server with the live session and grants.
const snapshot = { 'X-Mail-Cache': 'prefer' }

type MailPage = { messages: Summary[]; next_cursor: string | null; refresh?: boolean; checkpoint?: string }
type MailCheck = MailPage | { unchanged: true }
const draftPath = (id: number, draft: string) => base(id) + '/drafts/' + draft
export const addresses = (raw: string) => raw.split(/[,;\n]/).map(s => s.trim()).filter(Boolean)

// Share only concurrent reads. Reopening must recheck grants and provider state.
const pending = {
  sessionEvent: AUTH_TOKEN_CHANGED_EVENT, sessionKey: sessionGeneration,
  group: 'webmail', maxAgeMs: 0, maxEntries: 0,
}
const grantPages = createSessionReadCache<Grant[]>(pending)
const headerReads = createSessionReadCache<Summary>(pending)
const headerKey = (id: number, reference: string) => JSON.stringify([id, reference])

export const webmail = {
  async sharedSources(signal: AbortSignal) {
    const sources = new Map<number, MailShareSource>()
    const limit = 500
    for (const kind of ['mail_folder', 'mail_message']) {
      for (let skip = 0; ; skip += limit) {
        const { data } = await api.get<(Grant & { service_code: string })[]>('/connections/shared', {
          signal, params: { kind, limit, skip },
        })
        signal.throwIfAborted()
        for (const grant of data) {
          const id = grant.connection_id
          const source: MailShareSource = sources.get(id) ?? { id, service: grant.service_code, folders: [], messages: 0 }
          if (kind === 'mail_folder') source.folders.push(grant.locator)
          else source.messages++
          sources.set(id, source)
        }
        if (data.length < limit) break
      }
    }
    return [...sources.values()]
  },
  async accounts(signal: AbortSignal) {
    const rows: MailAccount[] = []
    while (!signal.aborted) {
      const { data } = await api.get<MailAccount[]>('/mail/accounts', { signal, params: { limit: 500, skip: rows.length } })
      rows.push(...data)
      if (data.length < 500) break
    }
    return rows
  },
  async shared(id: number, signal: AbortSignal) {
    const rows: Grant[] = []
    const limit = 500
    for (let skip = 0; ; skip += limit) {
      const page = await grantPages.read(String(skip), async sharedSignal =>
        (await api.get<Grant[]>('/connections/shared', {
          signal: sharedSignal, params: { kind: 'mail_message', limit, skip },
        })).data, signal)
      // The endpoint orders by connection_id then locator. Later accounts cannot match.
      for (const { connection_id, locator, can_write } of page) {
        if (connection_id > id) return rows
        if (connection_id === id) rows.push({ connection_id, locator, can_write })
      }
      if (page.length < limit) return rows
    }
  },
  async preferences(id: number, signal: AbortSignal) {
    return (await api.get<{ revision: number; settings: Partial<Preferences> }>(base(id) + '/preferences', { signal })).data
  },
  async setPreferences(id: number, revision: number, settings: Preferences) {
    return (await api.put<{ revision: number }>(base(id) + '/preferences', { revision, settings })).data.revision
  },
  async counts(id: number, start: number, signal: AbortSignal, refresh = false) {
    return (await api.get<{ name: string; unread: number }[]>(base(id),
      { signal, headers: snapshot, params: { counts: true, start, refresh: refresh || undefined } })).data
  },
  async cancel(id: number, draft: Pick<Draft, 'id' | 'revision'>) {
    await api.patch(draftPath(id, draft.id), null, { params: { revision: draft.revision } })
  },
  async activity(id: number, reference: string, signal: AbortSignal) {
    return (await api.get<Activity[]>(base(id) + '/activity', { signal, params: { message_ref: reference } })).data
  },
  async link(id: number, reference: string, item: { work_id: string } | { run_id: string }) {
    await api.post(base(id) + '/activity', { message_ref: reference, ...item })
  },
  async folders(id: number, signal: AbortSignal, refresh = false) {
    const { data } = await api.get<Folder[] | { folders: Folder[]; refresh: true }>(base(id),
      { signal, headers: { 'X-Mail-Cache': refresh ? 'refresh' : 'display' } })
    return Array.isArray(data) ? { folders: data, refresh: false } : data
  },
  async editFolder(id: number, change: FolderEdit) {
    return (await api.post<{ name: string | null }>(base(id) + '/folders', change)).data.name
  },
  async page(id: number, mailbox: string, filters: Search, limit: number, cursor: string | undefined, signal: AbortSignal, refresh = false, monitor = false) {
    return (await api.get<MailPage>(base(id),
      { signal, headers: snapshot, params: { ...filters, mailbox, limit, cursor, previews: true, refresh: refresh || undefined, monitor: monitor || undefined } })).data
  },
  async check(id: number, mailbox: string, filters: Search, limit: number, cursor: string | undefined, signal: AbortSignal, checkpoint?: string) {
    return (await api.get<MailCheck>(base(id),
      { signal, headers: snapshot, params: { ...filters, mailbox, limit, cursor, previews: true, refresh: true, monitor: true, checkpoint } })).data
  },
  async headers(id: number, references: readonly string[], signal: AbortSignal) {
    const rows: (Summary | null)[] = []
    const generation = sessionGeneration()
    const keys = references.map(reference => headerKey(id, reference))
    const queue = new Set(keys.keys())
    // A write can finish while this header or a later one is loading. Revisit only
    // its original slot, keeping requests sequential and preserving grant order.
    const stop = onSessionReadInvalidation(pending.group, key => {
      keys.forEach((value, index) => { if (value === key) queue.add(index) })
    })
    try {
      for (const index of queue) {
        queue.delete(index)
        try {
          const row = await headerReads.read(keys[index]!, async sharedSignal =>
            (await api.get<Summary>(base(id), {
              signal: sharedSignal, params: { message_ref: references[index], header_only: true },
            })).data, signal)
          rows[index] = structuredClone(row)
        } catch (error) {
          signal.throwIfAborted()
          if (isCatalogueAccessDenied(error) || isCancelledRequest(error)
            || (isAxiosError(error) && !error.response)) throw error
          if (error instanceof DOMException && error.name === 'AbortError') {
            if (queue.has(index) && generation === sessionGeneration()) continue
            throw error
          }
          // A provider can remove a message while its grant still exists.
          rows[index] = null
        }
      }
      return rows
    } finally { stop() }
  },
  async message(id: number, reference: string, signal: AbortSignal, offset = 0) {
    return (await api.get<Message>(base(id), { signal, headers: snapshot, params: { message_ref: reference, body_offset: offset } })).data
  },
  async change(id: number, reference: string, input: Change) {
    const { data } = await api.patch<{ new_ref?: string; labels?: number[] }>(base(id), { message_ref: reference, ...input })
    invalidateSessionReads(pending.group, headerKey(id, reference))
    return data
  },
  async file(id: number, reference: string, part: Attachment, signal: AbortSignal) {
    const path = [base(id), 'attachment', encodeURIComponent(reference), part.part_id, encodeURIComponent(part.filename)].join('/')
    const blob = (await api.get<Blob>(path, { responseType: 'blob', signal })).data
    return part.media_type ? blob.slice(0, blob.size, part.media_type) : blob
  },
  async operations(target: { receipt_id: string } | { connection_id: number; message_ref: string }, signal: AbortSignal) {
    return (await api.get<Activity[]>('/mail/operations', { params: target, signal })).data
  },
  async drafts(id: number, limit: number, skip: number, signal: AbortSignal) {
    return (await api.get<DraftRow[]>(base(id) + '/drafts', { signal, params: { skip, limit } })).data
  },
  async draft(id: number, key: string, signal: AbortSignal) {
    return (await api.get<Draft>(draftPath(id, key), { signal })).data
  },
  async save(id: number, draft: Draft) {
    return (await api.put<{ revision: number }>(draftPath(id, draft.id),
      { revision: draft.revision, content: draft.content })).data.revision
  },
  async remove(id: number, draft: Pick<Draft, 'id' | 'revision'>) {
    await api.delete(draftPath(id, draft.id), { params: { revision: draft.revision } })
  },
  async send(id: number, draft: Draft, sendAt?: string) {
    const content = draft.content
    return (await api.post<Result>(base(id) + '/send', {
      ...content, send_at: sendAt, to: addresses(content.to), cc: addresses(content.cc), bcc: addresses(content.bcc),
      attachments: content.attachments.map(({ filename, content_base64 }) => ({ filename, content_base64 })),
      draft: [draft.id, draft.revision], idempotency_key: 'draft-' + draft.id + '-' + draft.revision,
    })).data
  },
}
