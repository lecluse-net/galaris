import { webmail, type Draft, type FileData, type MailAccount, type Message, type Mode } from '../../services/webmail'

export const maxBytes = 20 * 1024 * 1024

export function fileData(blob: Blob, filename: string): Promise<FileData> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader()
    reader.onerror = () => reject(reader.error)
    reader.onload = () => resolve({ filename, media_type: blob.type, content_base64: String(reader.result).split(',')[1] ?? '' })
    reader.readAsDataURL(blob)
  })
}

export function draftFile(data: FileData): File {
  const bytes = Uint8Array.from(atob(data.content_base64), character => character.charCodeAt(0))
  return new File([bytes], data.filename, { type: data.media_type })
}

// Older drafts and the quoted part of replies contain literal text, including angle brackets.
export function plainMessageHtml(text: string): string {
  if (!text) return ''
  const paragraph = document.createElement('p')
  paragraph.textContent = text
  return paragraph.outerHTML.replace(/\r\n?|\n/g, '<br>')
}

export async function prepareDraft(account: MailAccount, mode: Mode, original: Message | undefined, signal: AbortSignal): Promise<Draft> {
  const draft: Draft = { id: crypto.randomUUID(), revision: 0,
    content: { to: '', cc: '', bcc: '', subject: '', body: '', attachments: [] } }
  if (mode === 'new' || !original) return draft
  const content = draft.content
  const forward = mode === 'forward'
  const prefix = forward ? 'Fwd: ' : 'Re: '
  content.subject = original.subject.toLowerCase().startsWith(prefix.toLowerCase()) ? original.subject : prefix + original.subject
  if (!forward) {
    content.reply_to_ref = original.ref
    const self = account.email?.toLowerCase()
    const ownMessage = original.from_address.toLowerCase() === self
    const targets = ownMessage ? original.to_addresses : original.reply_to_addresses?.length ? original.reply_to_addresses : [original.from_address]
    content.to = targets.join(', ')
    if (mode === 'all') {
      const used = new Set([self, ...targets.map(address => address.toLowerCase())])
      content.cc = [...original.to_addresses, ...original.cc_addresses].filter(address => {
        if (used.has(address.toLowerCase())) return false
        used.add(address.toLowerCase())
        return true
      }).join(', ')
    }
  }
  let text = original.body
  let offset = original.next_body_offset
  while (offset != null) {
    const more = await webmail.message(account.id, original.ref, signal, offset)
    text += more.body
    if (text.length > 490000 || (more.next_body_offset != null && more.next_body_offset <= offset)) throw new Error('Message too large')
    offset = more.next_body_offset
  }
  const header = [original.date, original.from_address, original.subject].filter(Boolean).join(' · ')
  content.body = '\n\n' + header + '\n' + text.replace(/^/gm, '> ')
  if (forward) {
    if (original.attachments.length > 20 || original.attachments.reduce((n, file) => n + file.size, 0) > maxBytes) {
      throw new Error('Attachments too large')
    }
    for (const file of original.attachments) {
      const blob = await webmail.file(account.id, original.ref, file, signal)
      content.attachments.push(await fileData(blob, file.filename))
    }
  }
  return draft
}
